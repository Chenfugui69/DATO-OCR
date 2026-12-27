// 图片编辑窗口（规格 03 §7）：长截图完成后、或从截图库打开一张图时用。
// 复用截图那套标注工具，工具条和二级菜单浮在画布下沿上面；图片可滚动查看。

import '@/views/annotate/annotate.css';
import '@/views/ocr/ocr.css';
import './editor.css';

import { getCurrentWindow } from '@tauri-apps/api/window';
import { Minus, Plus } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { useElementSize } from '@/lib/hooks';
import { editor, redact as redactIpc, reportError } from '@/lib/ipc';
import { isMac, shotUrl } from '@/lib/platform';
import { useSettings } from '@/lib/settings';
import { attachZoom, createStepper, createZoomGate, scrollPx, wheelPx, wheelTicks } from '@/lib/wheel';
import { DEFAULT_GROUPS, MID_ACTIONS, TAIL_ACTIONS, type EditorAction, type EditorDoc } from '@/lib/types';
import { Spinner } from '@/ui/controls';
import { notify, Tooltip } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';
import { blockDuringRedact, cancelRedact, redactBusy, runRedact, useChatRedact, useRedactBusy } from '@/views/annotate/autoRedact';
import { useRedactProfile } from '@/views/annotate/redactProfiles';
import { AnnotationEngine, toolOf } from '@/views/annotate/engine';
import { BRUSH_RANGE, defaultToolOptions, PEN_RANGE, watermarkOf, type Tool, type ToolOptions } from '@/views/annotate/model';
import { saveTemplate } from '@/views/annotate/templates';
import { bitmapSource } from '@/views/annotate/pixels';
import { brushSize, canPick, handleCursor, MAX_RING, SelectionOverlay, toolCursor } from '@/views/annotate/SelectionOverlay';
import { TextEditor, useEngineVersion } from '@/views/annotate/TextEditor';
import { GroupBar, SubToolbar, TOOL_KEYS, Toolbar, useGroupAnchor, useToolAnchor, type ActionId } from '@/views/annotate/Toolbar';

import { clampZoom, fitZoom, nextTarget, PAD, snapZoom, stepZoom, wholeZoom, zoomLimits, zoomOf, type Room, type Zoom } from './zoom';
import { CollageEditor } from './CollageEditor';
import { CollagePicker } from './CollagePicker';
import { switchDocument, type EditorDocuments } from './editorDocuments';
import { handOver, reportDrawn } from './handOver';
import { historyKey, isHeld, tooLongToPaste } from './keys';
import { releaseOnClose } from './release';

const engine = new AnnotationEngine();
/** 引擎里的标注画在哪份图上。换图时引擎晚一步才清空，不能只看页面拿到了哪份；去排版时标注还在引擎里，仍是原来那份 */
let drawnOn: string | null = null;
/** 图下面留的空：工具条离底 14、二级菜单在它上面 8（高 40），再留 12。按两条都在算，不跟着二级菜单开关变 ——
 *  变的话一点工具图就跳一下，滚动条忽有忽无还会让图重新缩放。工具条换成两行时跟着它的高度走 */
const bottomRoom = (barHeight: number) => 14 + barHeight + 8 + 40 + 12;
const NO_IMAGE = { width: 1, height: 1 };
/** 滚轮调粗细：一格一档 */
const wheelStep = createStepper();

const canScroll = (el: HTMLElement) => el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1;

/** 只在截图时有用的按钮（编辑一张已有的图没有长截图、录制、识别选区） */
const CAPTURE_ONLY = ['longshot', 'record', 'qr', 'table', 'formula'];
const EDITOR_HOTKEYS = { cancel: 'Ctrl+W' };

export default function EditorView() {
  const [{ image, layout }, setDocuments] = useState<EditorDocuments>({ image: null, layout: null });
  const sequence = useRef(0);
  const adopt = useCallback((d: EditorDoc | null) => {
    sequence.current++;
    setDocuments((prev) => switchDocument(prev, d));
  }, []);
  useEvent('editor-open', adopt);
  useEvent('editor-hand-over', ({ ask, docId }) => {
    handOver(ask, drawnOn === docId ? engine : null, redactBusy()).catch((err: unknown) => reportError('editor-hand-over', err));
  });
  useEffect(() => {
    const seq = sequence.current;
    editor.current().then((d) => {
      if (seq === sequence.current) adopt(d);
    }).catch(notify.error);
  }, [adopt]);

  useEffect(() => releaseOnClose(document, editor.current, () => sequence.current, () => adopt(null)), [adopt]);

  return (
    <>
      {(!layout || image) && <ImageEditor doc={image} paused={!!layout} />}
      {layout?.collage && (
        <CollageEditor key={layout.id} docId={layout.id} collage={layout.collage} canReturn={!!layout.previousId} />
      )}
    </>
  );
}

function ImageEditor({ doc, paused }: { doc: EditorDoc | null; paused: boolean }) {
  const { t } = useTranslation();
  const cfg = useSettings()?.capture;
  const groups = cfg?.toolbarGroups ?? DEFAULT_GROUPS;
  // 这些只在截图时有用（编辑一张已有的图没有长截图、录制、识别选区）；组里全是这些的组也就不显示了
  // 没设置上传接口：上传按钮也不放出来
  const editorHidden = [...(cfg?.toolbarHidden ?? []), ...CAPTURE_ONLY, ...(cfg?.upload?.endpoint?.trim() ? [] : ['upload'])];
  const redacting = useRedactBusy();
  useEngineVersion(engine);
  const [tool, setTool] = useState<Tool | null>(null);
  const toolRef = useRef(tool);
  toolRef.current = tool;
  /** 开着二级条的按钮组 */
  const [openGroup, setOpenGroup] = useState<string | null>(null);
  const [options, setOptions] = useState<ToolOptions>(defaultToolOptions);
  /** 识字、滚轮这些回调里读现在的选项 */
  const optionsRef = useRef(options);
  optionsRef.current = options;
  // 水印跟着选项走，画在标注层上一起导出
  useEffect(() => {
    engine.setWatermark(watermarkOf(options.watermark, engine.scale));
  }, [options.watermark]);
  // 选着打码的「模糊」：趁还没开始拖，先把看得到的算好
  const frost = tool === 'mosaic' && options.mosaic.mode === 'frost';
  useEffect(() => engine.expectFrost(frost), [frost]);
  const [ready, setReady] = useState(false);
  const profile = useRedactProfile(cfg, doc?.id);
  // 头像多大、昵称在哪按图自己的倍率算。engine.scale 是窗口所在那块屏的，只管笔画粗细：
  // 外接一倍屏上打开两倍屏截的图，拿它去找就全找不到
  const ownScale = doc?.scale ?? null;
  const chat = useChatRedact(ready ? engine.backdrop.pixels : null, profile.kinds, ownScale);
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState(false);
  const [picking, setPicking] = useState(false);
  useLayoutEffect(() => {
    if (paused) setPicking(false);
  }, [paused]);
  const exporting = useRef(false);
  const [box, setBox] = useState({ width: 800, height: 600 });
  /** 悬停时的指针；'tool' = 当前工具自己的指针 */
  const [hoverCursor, setHoverCursor] = useState('tool');
  const [zoom, setZoom] = useState<Zoom>('open');
  /** 按着空格：左键拖动是挪图，不画 */
  const [panKey, setPanKey] = useState(false);
  const main = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const committed = useRef<HTMLCanvasElement>(null);
  const drafting = useRef<HTMLCanvasElement>(null);

  /** 当前这张图解码出来的位图：换图、关窗时要 close()，不然整张图（长图几百兆）一直占着内存 */
  const bitmapRef = useRef<ImageBitmap | null>(null);
  /** 滚着缩放时没贴到 100% / 适应窗口之前的倍数；null = 从现在的倍数接着算 */
  const wheelZoom = useRef<number | null>(null);
  /** 缩放时按住不动的那一点：窗口里的位置、图上的位置。`due`：倍数刚变，排好之后要滚到位。`at`：上次滚到了哪，对不上就是用户又滚过了，要重新量 */
  const anchor = useRef<{ cx: number; cy: number; x: number; y: number; due: boolean; at: [number, number] } | null>(null);
  const ring = useRef<HTMLSpanElement>(null);

  /** 每换一次图加一：图还没解码完又换了 / 关了，迟到的位图直接丢掉 */
  const generation = useRef(0);

  /** 放掉当前的位图：先从引擎上摘下来（关掉的位图再画会抛错），再 close */
  const dropBitmap = useCallback(() => {
    engine.setBackdrop({ pixels: null, bitmap: null });
    bitmapRef.current?.close();
    bitmapRef.current = null;
  }, []);

  useLayoutEffect(() => {
    const gen = ++generation.current;
    engine.reset();
    drawnOn = doc?.id ?? null;
    setPicking(false);
    setReady(false);
    setShown(false);
    setTool(null);
    setZoom('open');
    wheelZoom.current = null;
    anchor.current = null;
    scroller.current?.scrollTo(0, 0);
    let stopReport: (() => void) | undefined;
    if (doc) {
      engine.setClip({ x: 0, y: 0, width: doc.width, height: doc.height });
      stopReport = reportDrawn(engine, (drawn) => void editor.drawn(doc.id, drawn).catch((err: unknown) => reportError('editor-drawn', err)));
      fetch(shotUrl(doc.imageId))
        .then((r) => r.blob())
        .then((b) => createImageBitmap(b, { colorSpaceConversion: 'none' }))
        .then((bitmap) => {
          if (gen !== generation.current) {
            bitmap.close();
            return;
          }
          bitmapRef.current = bitmap;
          engine.setBackdrop({ pixels: bitmapSource(bitmap), bitmap });
          setReady(true);
        })
        .catch((err: unknown) => {
          if (gen === generation.current) notify.error(err);
        });
    }
    const canvases = [committed.current, drafting.current];
    return () => {
      generation.current = gen + 1;
      drawnOn = null;
      stopReport?.();
      cancelRedact(true);
      engine.attach(null, null);
      dropBitmap();
      for (const canvas of canvases) {
        if (canvas) canvas.width = canvas.height = 0;
      }
    };
  }, [doc, dropBitmap]);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setBox({ width: el.clientWidth, height: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // 选中了已有标注：二级工具条显示它的样式，改了直接作用到它身上
  const picked = engine.selectedAnnotation;
  const pickedTool = picked ? toolOf(picked) : null;
  const subTool = pickedTool ?? tool;
  // 二级菜单、按钮组菜单浮在主工具条上面，中心对准对应的按钮，不超出窗口两边。
  // 窗口比工具条窄时各自换行，按钮不缩小
  const group = openGroup ? groups.find((g) => g.id === openGroup) : undefined;
  const subShown = !group && !!subTool;
  const dockRef = useRef<HTMLElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const subRef = useRef<HTMLDivElement>(null);
  const groupRef = useRef<HTMLDivElement>(null);
  const dockSize = useElementSize(dockRef, { width: 900, height: 44 });
  const barSize = useElementSize(barRef, { width: 600, height: 44 });
  const subSize = useElementSize(subRef, { width: 300, height: 40 }, [subShown]);
  const groupSize = useElementSize(groupRef, { width: 240, height: 40 }, [group?.id]);
  const toolAnchor = useToolAnchor(barRef, subTool, barSize.width);
  const groupAnchor = useGroupAnchor(barRef, group?.id ?? null, barSize.width);
  const floatLeft = (anchor: number | null, width: number) => {
    const at = (dockSize.width - barSize.width) / 2 + (anchor ?? barSize.width / 2) - width / 2;
    return Math.round(Math.max(0, Math.min(at, dockSize.width - width)));
  };
  const bottom = bottomRoom(barSize.height);

  // 图画多大、摆在哪。z：设备像素 / 图像像素（1 = 100%）；ds：一个 CSS 像素是图上几个像素
  const dpr = window.devicePixelRatio;
  engine.scale = dpr;
  const img = doc ?? NO_IMAGE;
  const room: Room = { ...box, bottom, dpr };
  const z = doc ? zoomOf(zoom, img, room) : 1;
  const ds = dpr / z;
  const stageW = doc ? doc.width / ds : 0;
  const stageH = doc ? doc.height / ds : 0;
  // 四边对齐到设备像素，100% 时才一个像素对一个像素
  const snap = (v: number) => Math.round(v * dpr) / dpr;
  const left = snap(Math.max(PAD, (box.width - stageW) / 2));
  const top = snap(Math.max(PAD, (box.height - bottom - stageH) / 2));
  const wide = stageW + PAD * 2 > box.width + 1;
  const scrollable = wide || top + stageH + bottom > box.height + 1;
  /** 滚动、缩放的回调里读这一次排好的样子 */
  const geo = useRef({ img, room, z, ds, left, top, stageW, stageH });
  geo.current = { img, room, z, ds, left, top, stageW, stageH };

  /** 画布只盖住看得见的那一块（超长图整张建画布太费显存），滚动、缩放时跟过去重画。每帧都来，直接改画布，不走 React */
  const place = useCallback(() => {
    const el = scroller.current;
    const c1 = committed.current;
    const c2 = drafting.current;
    if (!el || !c1 || !c2) return;
    const g = geo.current;
    const { dpr } = g.room;
    // 看得见的那块在图里的范围，取整到设备像素：画布的格子和屏幕的格子对齐
    const span = (scroll: number, view: number, at: number, size: number) => {
      const from = Math.max(0, Math.floor((scroll - at) * dpr));
      return [from, Math.max(1, Math.min(Math.ceil(size * dpr), Math.ceil((scroll - at + view) * dpr)) - from)] as const;
    };
    const [x, w] = span(el.scrollLeft, el.clientWidth, g.left, g.stageW);
    const [y, h] = span(el.scrollTop, el.clientHeight, g.top, g.stageH);
    for (const c of [c1, c2]) {
      if (c.width !== w) c.width = w;
      if (c.height !== h) c.height = h;
      c.style.cssText = `left:${x / dpr}px;top:${y / dpr}px;width:${w / dpr}px;height:${h / dpr}px`;
    }
    engine.setView({ x: x / g.z, y: y / g.z }, g.z);
  }, []);

  useLayoutEffect(() => {
    if (doc) engine.attach(committed.current, drafting.current);
  }, [doc]);

  // 和新的大小一起、在画出来之前就把位置摆好：晚一帧的话打码块会错开，底下的字闪一下
  useLayoutEffect(() => {
    const el = scroller.current;
    const a = anchor.current;
    if (el && a?.due) {
      const r = el.getBoundingClientRect();
      el.scrollLeft = left + a.x / ds - (a.cx - r.left);
      el.scrollTop = top + a.y / ds - (a.cy - r.top);
      a.due = false;
      a.at = [el.scrollLeft, el.scrollTop];
    }
    place();
  }, [place, doc, ds, left, top, stageW, stageH, box]);

  /** 记下缩放时要按住不动的点；在图外面就按最近的边 */
  const hold = useCallback((cx: number, cy: number) => {
    const el = scroller.current;
    if (!el) return;
    const a = anchor.current;
    // 一直用头一次量的：每帧重新量的话，滚动位置取整的误差会攒起来，图慢慢溜走
    if (a && a.cx === cx && a.cy === cy && a.at[0] === el.scrollLeft && a.at[1] === el.scrollTop) {
      a.due = true;
      return;
    }
    const g = geo.current;
    const r = el.getBoundingClientRect();
    const at = (p: number, scroll: number, off: number, size: number) => Math.max(0, Math.min(size, (p + scroll - off) * g.ds));
    anchor.current = {
      cx,
      cy,
      x: at(cx - r.left, el.scrollLeft, g.left, g.img.width),
      y: at(cy - r.top, el.scrollTop, g.top, g.img.height),
      due: true,
      at: [el.scrollLeft, el.scrollTop],
    };
  }, []);

  /** 滚轮、捏合，每帧一次。当场排好、画好，不等 React 排到下一帧 */
  const zoomBy = useCallback(
    (factor: number, cx: number, cy: number) => {
      const g = geo.current;
      const raw = clampZoom((wheelZoom.current ?? g.z) * factor, zoomLimits(g.img, g.room));
      wheelZoom.current = raw;
      const next = snapZoom(raw, fitZoom(g.img, g.room));
      if (next === g.z) return;
      hold(cx, cy);
      flushSync(() => setZoom(next));
    },
    [hold],
  );
  const stopWheelZoom = useRef<() => void>(() => undefined);
  /** 按键、点百分比：一步到位，看得见的那块的中心不动 */
  const zoomTo = useCallback(
    (next: Zoom) => {
      const el = scroller.current;
      if (!el) return;
      stopWheelZoom.current();
      wheelZoom.current = null;
      const g = geo.current;
      if (zoomOf(next, g.img, g.room) !== g.z) {
        const r = el.getBoundingClientRect();
        hold(r.left + el.clientWidth / 2, r.top + (el.clientHeight - g.room.bottom) / 2);
      }
      setZoom(next);
    },
    [hold],
  );
  const target = doc ? nextTarget(z, img, room) : null;
  const [minZoom, maxZoom] = zoomLimits(img, room);
  const changeZoom = useCallback((dir: 1 | -1) => {
    const g = geo.current;
    zoomTo(stepZoom(g.z, dir, zoomLimits(g.img, g.room)));
  }, [zoomTo]);
  const toggleZoom = useCallback(() => {
    const { img, room, z } = geo.current;
    const to = nextTarget(z, img, room);
    if (to) zoomTo(to === 'fit' ? 'fit' : to === 'actual' ? 1 : wholeZoom(img, room));
  }, [zoomTo]);

  /** 按着空格拖、中键拖、没拿工具时拖：挪图 */
  const pan = (e: React.PointerEvent) => {
    const el = scroller.current;
    if (!el) return;
    e.preventDefault();
    stopWheelZoom.current();
    const id = e.pointerId;
    const from = { x: e.clientX + el.scrollLeft, y: e.clientY + el.scrollTop };
    const move = (m: PointerEvent) => {
      if (m.pointerId === id) el.scrollTo(from.x - m.clientX, from.y - m.clientY);
    };
    const end = (m: PointerEvent) => {
      if (m.pointerId !== id) return;
      delete el.dataset.panning;
      el.removeEventListener('pointermove', move);
      el.removeEventListener('lostpointercapture', end);
    };
    el.dataset.panning = '';
    el.setPointerCapture(id);
    el.addEventListener('pointermove', move);
    // 松手、被系统打断都会走到这里
    el.addEventListener('lostpointercapture', end);
  };

  /** 手里的笔在屏幕上多粗 */
  const brush = brushSize(tool, options, z);
  const toPx = (e: { clientX: number; clientY: number }, stage: HTMLElement) => {
    const r = stage.getBoundingClientRect();
    const p = { x: (e.clientX - r.left) * ds, y: (e.clientY - r.top) * ds };
    // 放大着用笔画：不取整，不然一个图像像素一个台阶，线是抖的。别的都落在整数像素上，边才干净
    if (z > 1 && brush !== null && tool !== 'mosaic') return p;
    return { x: Math.round(p.x), y: Math.round(p.y) };
  };

  const finish = useCallback(
    async (action: EditorAction, shotIds?: number[]) => {
      if (!doc || exporting.current || blockDuringRedact()) return false;
      if (engine.text) engine.commitText();
      const gen = generation.current;
      exporting.current = true;
      setBusy(true);
      try {
        const layer = await engine.exportLayer();
        if (gen !== generation.current) return false;
        await editor.finish({ docId: doc.id, action, annotationAt: layer?.at ?? null, shotIds }, layer?.png ?? new Uint8Array());
        return gen === generation.current;
      } catch (err) {
        notify.error(err);
        return false;
      } finally {
        exporting.current = false;
        setBusy(false);
      }
    },
    [doc],
  );

  /** ✓ / Enter：复制后关窗。超过 8000px 的长图很多程序粘贴不了，改为保存（规格 03 §7）。 */
  const done = useCallback(async () => {
    if (!doc) return;
    if (tooLongToPaste(doc.height)) {
      notify.info(t('editor.tooLongSave'));
      void finish('save');
    } else if (await finish('copy')) {
      await editor.done(doc.id).catch(notify.error);
    }
  }, [doc, finish, t]);

  /** 自动打码：认原图里的字（不含已画的标注），手机号、邮箱这些原地盖上打码块；再点一下取消 */
  const autoRedact = async () => {
    if (!doc || exporting.current) return;
    const gen = generation.current;
    const added = await runRedact({
      engine,
      fetch: () => redactIpc.editorBlocks(doc.id),
      chat: chat.read,
      kinds: profile.kinds,
      clip: { x: 0, y: 0, width: doc.width, height: doc.height },
      scale: ownScale,
      mosaic: () => optionsRef.current.mosaic,
      stillValid: () => gen === generation.current,
    });
    // 切回框选：涂抹时点不中已有的打码块，框选时每一块都能直接点选、拖、删
    if (added && gen === generation.current) setOptions((o) => ({ ...o, mosaic: { ...o.mosaic, shape: 'rect' } }));
  };

  const pickTool = (next: Tool | null) => {
    if (engine.text) engine.commitText();
    engine.select(null);
    setTool(next);
    // 按钮组的菜单开着时换了工具：收起来，让位给工具的选项
    setOpenGroup(null);
  };

  const openPicker = useCallback(() => {
    if (!ready || exporting.current || blockDuringRedact()) return;
    if (engine.text) engine.commitText();
    setOpenGroup(null);
    setPanKey(false);
    setPicking(true);
  }, [ready]);

  const onAction = (id: ActionId) => {
    if (id === 'cancel') void getCurrentWindow().close();
    else if (id === 'done') void done();
    else if (id === 'collage') openPicker();
    else if (id !== 'longshot' && id !== 'record' && id !== 'undo' && id !== 'qr' && id !== 'table' && id !== 'formula') void finish(id);
  };

  // 滚轮。选着画笔 / 涂抹时：图能滚动，滚轮就只管滚图，按着 ⌥（Alt）滚才调粗细；整张图都在眼前、没什么可滚的，直接滚就是调粗细。
  // 停在工具条上滚，也照样滚图。监听要自己挂：React 挂的滚轮监听拦不住滚动，会一边调粗细一边滚图
  useEffect(() => {
    const area = main.current;
    if (!area) return;
    // ⌘ / Ctrl + 滚轮、触控板捏合：缩放。先挂，它认下的下面就不管了
    const zoomer = attachZoom(area, zoomBy, createZoomGate());
    stopWheelZoom.current = zoomer.stop;
    let goal = 0;
    let last = -Infinity;
    const onWheel = (e: WheelEvent) => {
      const el = scroller.current;
      if (!el || e.defaultPrevented) return;
      const overDock = dockRef.current?.contains(e.target as Node) ?? false;
      const o = optionsRef.current;
      const brush = toolRef.current === 'mosaic' && o.mosaic.shape === 'brush';
      if (!overDock && (toolRef.current === 'pen' || brush) && (e.altKey || !canScroll(el))) {
        e.preventDefault();
        const dir = -wheelStep(wheelPx(e).y);
        if (!dir) return;
        const clamp = (v: number, [lo, hi]: [number, number]) => Math.max(lo, Math.min(hi, v));
        setOptions((prev) =>
          brush
            ? { ...prev, mosaic: { ...prev.mosaic, brushSize: clamp(prev.mosaic.brushSize + dir * 4, BRUSH_RANGE) } }
            : { ...prev, pen: { ...prev.pen, lineWidth: clamp(prev.pen.lineWidth + dir, PEN_RANGE) } },
        );
        return;
      }
      const px = scrollPx(e).y;
      if (!overDock || !px) return;
      // 一整格的鼠标滚轮（Windows）要自己补上平滑，连着拨从上一格要去的地方接着加；macOS 的在 Rust 里已经拆成小步了。
      // 是不是一整格看拨了几格，不看多少像素：显示缩放 175% 时一格只有 57 像素
      if (isMac || wheelTicks(e) === 0 || document.documentElement.dataset.reducedMotion === 'true') {
        el.scrollTop += px;
        return;
      }
      goal = Math.max(0, Math.min(el.scrollHeight - el.clientHeight, (e.timeStamp - last < 200 ? goal : el.scrollTop) + px));
      last = e.timeStamp;
      el.scrollTo({ top: goal, behavior: 'smooth' });
    };
    area.addEventListener('wheel', onWheel, { passive: false });
    return () => {
      zoomer.detach();
      area.removeEventListener('wheel', onWheel);
    };
  }, [zoomBy]);

  // 按着空格拖动挪图。焦点是用键盘移过去的，空格照旧是按下那个按钮；鼠标点过的按钮也有焦点，那种不算
  // （得在拿到焦点的那一刻看：Chromium 一按键盘，:focus-visible 就变成真的了）
  useEffect(() => {
    if (picking || paused) return;
    let byKeyboard = false;
    const onFocus = (e: FocusEvent) => {
      byKeyboard = (e.target as Element).matches(':focus-visible');
    };
    const onSpace = (e: KeyboardEvent) => {
      if (e.key !== ' ' || engine.text) return;
      const at = e.target as Element | null;
      if (at?.closest?.('input, textarea, [contenteditable]') || (byKeyboard && at !== document.body)) return;
      e.preventDefault();
      setPanKey(e.type === 'keydown');
    };
    const off = () => setPanKey(false);
    window.addEventListener('focusin', onFocus);
    window.addEventListener('keydown', onSpace);
    window.addEventListener('keyup', onSpace);
    window.addEventListener('blur', off);
    return () => {
      window.removeEventListener('focusin', onFocus);
      window.removeEventListener('keydown', onSpace);
      window.removeEventListener('keyup', onSpace);
      window.removeEventListener('blur', off);
    };
  }, [picking, paused]);

  useEffect(() => {
    if (picking || paused) return;
    const onKey = (e: KeyboardEvent) => {
      if (engine.text || e.defaultPrevented) return;
      if (e.key === 'Enter' && (e.target as Element | null)?.closest?.('.ed-zoom-controls button:focus-visible')) return;
      // 水印文字之类的输入框里打字：不当快捷键
      if ((e.target as Element | null)?.closest?.('input, textarea')) return;
      if (isHeld(e)) return void e.preventDefault();
      if (e.key === 'Escape' && engine.waitingSecondClick) return void (e.preventDefault(), engine.cancelDraft());
      const ctrl = e.ctrlKey || e.metaKey;
      const k = e.key.toLowerCase();
      if ((e.key === 'Delete' || e.key === 'Backspace') && engine.selected) return void (e.preventDefault(), engine.deleteSelected());
      if (e.key === 'Escape' && engine.selected) return void (e.preventDefault(), engine.select(null));
      // Esc 只收按钮组的菜单，不关窗口：画了一半的标注没处找回来（关窗是 ⌘W）
      if (e.key === 'Escape') return setOpenGroup(null);
      if (ctrl && !e.altKey && '=+-_0'.includes(k)) {
        e.preventDefault();
        if (k === '0') return toggleZoom();
        return changeZoom(k === '=' || k === '+' ? 1 : -1);
      }
      const history = historyKey(e);
      if (history) return void (e.preventDefault(), history === 'undo' ? engine.undo() : engine.redo());
      // 选中的标注调图层：⌘] 上移、⌘[ 下移，加 Shift 直接到最上 / 最下
      if (ctrl && engine.selected && (e.code === 'BracketRight' || e.code === 'BracketLeft')) {
        e.preventDefault();
        const up = e.code === 'BracketRight';
        engine.reorderSelected(e.shiftKey ? (up ? 'top' : 'bottom') : up ? 'up' : 'down');
        return;
      }
      if (e.key === 'Enter') return void (e.preventDefault(), done());
      if (ctrl && k === 'c') return void (e.preventDefault(), finish('copy'));
      if (ctrl && k === 's') return void (e.preventDefault(), finish('save'));
      if (ctrl && k === 'p') return void (e.preventDefault(), finish('pin'));
      if (ctrl && k === 't') return void (e.preventDefault(), finish('translate'));
      if (ctrl && k === 'w') return void (e.preventDefault(), getCurrentWindow().close());
      if (!ctrl && !e.altKey) {
        if (k === 'b' && !e.repeat) return void (e.preventDefault(), openPicker());
        const next = (Object.keys(TOOL_KEYS) as Tool[]).find((x) => TOOL_KEYS[x] === e.key.toUpperCase());
        if (next) {
          engine.select(null);
          setOpenGroup(null);
          setTool((cur) => (cur === next ? null : next));
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [finish, done, toggleZoom, changeZoom, openPicker, picking, paused]);

  const zoomTip = t('editor.zoomTip', { key: isMac ? '⌘' : 'Ctrl' });
  const actionLabels = { collage: `${t('settings.page.collage')} · ${t('editor.pickerTitle')}` };
  const disabledActions = { done: busy, save: busy, upload: busy, collage: !ready || busy || redacting };
  return (
    <div className="ed-root" aria-hidden={paused || undefined} data-paused={paused || undefined}>
      <TitleBar
        title={t('editor.title')}
        detail={doc && `${doc.width} × ${doc.height}`}
        extra={
          doc && (
            <div className="ed-zoom-controls">
              <button type="button" className="ed-zoom-step" aria-label={t('clip.zoomOut')} disabled={z <= minZoom} onClick={() => changeZoom(-1)}>
                <Minus size={15} aria-hidden />
              </button>
              <Tooltip content={target ? `${t(`editor.zoom_${target}`)} · ${zoomTip}` : zoomTip} shortcut={target ? 'Ctrl+0' : undefined}>
                <button type="button" className="ed-zoom cn-numeric" aria-label={`${Math.round(z * 100)}%${target ? ` · ${t(`editor.zoom_${target}`)}` : ''}`} onClick={toggleZoom}>
                  {Math.round(z * 100)}%
                </button>
              </Tooltip>
              <button type="button" className="ed-zoom-step" aria-label={t('clip.zoomIn')} disabled={z >= maxZoom} onClick={() => changeZoom(1)}>
                <Plus size={15} aria-hidden />
              </button>
            </div>
          )
        }
      />
      <div ref={main} className="ed-main">
        {doc && !shown && (
          <div className="ed-loading">
            <Spinner size={20} />
          </div>
        )}
        {/* 按钮组的菜单开着时点图、点空处就收起，和截图界面一样 */}
        <div
          ref={scroller}
          className="ed-scroll"
          data-pan={panKey || (!tool && scrollable) || undefined}
          onScroll={place}
          onPointerDown={() => setOpenGroup(null)}
          onPointerDownCapture={(e) => {
            if (e.button !== 1 && !(e.button === 0 && panKey)) return;
            e.stopPropagation();
            pan(e);
          }}
          // Windows 上中键按下会变成"自动滚动"
          onMouseDown={(e) => e.button === 1 && e.preventDefault()}
        >
          {doc && (
            <div
              className="ed-stage-wrap"
              style={{ width: wide ? stageW + PAD * 2 : '100%', height: Math.max(top + stageH + bottom, box.height) }}
              onPointerDown={(e) => {
                if (e.target === e.currentTarget && e.button === 0 && !tool && scrollable) pan(e);
              }}
            >
              <div
                className="ed-stage"
                data-loading={!shown || undefined}
                style={{ left, top, width: stageW, height: stageH, cursor: hoverCursor !== 'tool' ? hoverCursor : tool || !scrollable ? toolCursor(tool, options, z) : undefined }}
                onPointerDown={(e) => {
                  if (e.button !== 0) return;
                  if (engine.text) {
                    engine.commitText();
                    return;
                  }
                  (e.target as Element).setPointerCapture(e.pointerId);
                  const p = toPx(e, e.currentTarget);
                  // 先看是不是点在已画好的标注上：拖控制点改大小、拖本体挪位置
                  const ah = engine.hitHandle(p, 7 * ds);
                  if (ah) return void engine.beginTransform(p, ah);
                  const hit = canPick(tool, options) ? engine.hit(p, 4 * ds) : null;
                  // 单击已有标注（包括文字）= 选中，可拖动、拖控制点缩放；双击文字才进入编辑
                  if (hit) {
                    engine.select(hit.id);
                    engine.beginTransform(p, 'move');
                    return;
                  }
                  engine.select(null);
                  if (!tool) return scrollable ? pan(e) : undefined;
                  if (tool === 'text') engine.startText(p, options);
                  else if (tool !== 'mosaic' || ready) engine.begin(tool, p, options);
                }}
                onPointerMove={(e) => {
                  if (ring.current) {
                    const r = e.currentTarget.getBoundingClientRect();
                    ring.current.style.transform = `translate(${e.clientX - r.left}px, ${e.clientY - r.top}px) translate(-50%, -50%)`;
                    ring.current.style.visibility = 'visible';
                  }
                  const p = toPx(e, e.currentTarget);
                  if (engine.drawing) return engine.update(p, e.shiftKey);
                  if (engine.transforming) return engine.updateTransform(p, e.shiftKey);
                  const ah = engine.hitHandle(p, 7 * ds);
                  const next = ah ? handleCursor(ah) : canPick(tool, options) && engine.hit(p, 4 * ds) ? 'move' : 'tool';
                  if (next !== hoverCursor) setHoverCursor(next);
                }}
                onPointerLeave={() => {
                  if (ring.current) ring.current.style.visibility = 'hidden';
                }}
                onPointerUp={() => {
                  if (engine.drawing) engine.end();
                  if (engine.transforming) engine.endTransform();
                }}
                onDoubleClick={(e) => {
                  const hit = engine.hit(toPx(e, e.currentTarget), 4 * ds);
                  if (hit?.kind === 'text') engine.editText(hit.id);
                }}
              >
                <img
                  src={shotUrl(doc.imageId)}
                  alt=""
                  draggable={false}
                  // 放到三倍以上是在看像素：一格一格的，不抹糊
                  style={{ width: stageW, height: stageH, imageRendering: z >= 3 ? 'pixelated' : undefined }}
                  onLoad={() => setShown(true)}
                  onError={() => setShown(true)}
                />
                {/* 位置、大小都是 place 直接改的 */}
                <canvas ref={committed} className="ed-canvas" />
                <canvas ref={drafting} className="ed-canvas" />
                {brush !== null && brush > MAX_RING && !panKey && (
                  <div className="ed-rings">
                    <span ref={ring} style={{ width: brush, height: brush, visibility: 'hidden' }} />
                  </div>
                )}
                <div className="ed-text-layer">
                  <SelectionOverlay engine={engine} displayScale={ds} />
                  <TextEditor engine={engine} displayScale={ds} />
                </div>
              </div>
            </div>
          )}
        </div>
        <footer
          ref={dockRef}
          className="ed-dock"
          data-toolbar-style={cfg?.toolbarStyle ?? 'flat'}
          data-wrapped={barSize.height > 60 || undefined}
          data-sub-wrapped={(subShown && subSize.height > 56) || undefined}
        >
          {group && (
            <GroupBar
              ref={groupRef}
              style={{ left: floatLeft(groupAnchor, groupSize.width) }}
              group={group}
              tool={tool}
              hidden={editorHidden}
              actionLabels={actionLabels}
              disabledActions={disabledActions}
              disabledTools={{ mosaic: !ready }}
              redacting={redacting}
              hints={chat.hint ? ['mosaic'] : undefined}
              onTool={pickTool}
              onAction={onAction}
              onClose={() => setOpenGroup(null)}
            />
          )}
          {subShown && subTool && (
            <SubToolbar
              ref={subRef}
              style={{ left: floatLeft(toolAnchor, subSize.width) }}
              tool={subTool}
              options={picked && pickedTool ? engine.optionsOf(picked, options) : options}
              sizeWheel={scrollable ? 'alt' : 'plain'}
              redact={{ ...profile, hint: chat.hint, busy: redacting, disabled: (!ready || busy) && !redacting, onRun: () => void autoRedact() }}
              onSaveTemplate={() => {
                const saved = saveTemplate(engine.annotations, engine.scale);
                if (!saved) notify.info(t('tools.templateNothing'));
                else {
                  setOptions((o) => ({ ...o, template: { selected: saved.id } }));
                  notify.success(t('tools.templateSaved'));
                }
                return !!saved;
              }}
              onChange={(o) => {
                // 选着一块框选的打码时点「涂抹」：是要接着涂，不是改这一块
                if (pickedTool === 'mosaic' && o.mosaic.shape === 'brush') pickTool('mosaic');
                else if (picked && pickedTool) engine.applyOptions(o);
                setOptions(o);
              }}
            />
          )}
          <Toolbar
            ref={barRef}
            tool={tool}
            onTool={pickTool}
            canUndo={engine.canUndo}
            onUndo={() => engine.undo()}
            // 顺序跟截图工具条用同一份设置；这里没有长截图和 GIF
            tools={cfg?.toolbarTools}
            hidden={editorHidden}
            groups={groups}
            openGroup={openGroup}
            onGroup={setOpenGroup}
            actions={[cfg?.toolbarActions?.length ? cfg.toolbarActions : MID_ACTIONS, cfg?.toolbarOrder?.length ? cfg.toolbarOrder : TAIL_ACTIONS]}
            onAction={onAction}
            disabledTools={{ mosaic: !ready }}
            actionLabels={actionLabels}
            disabledActions={disabledActions}
            redacting={redacting}
            chatHint={chat.hint}
            // 这里 Esc 不关窗口，「取消」上别写它
            hotkeys={EDITOR_HOTKEYS}
          />
        </footer>
      </div>
      {picking && !paused && doc && (
        <CollagePicker
          excludeId={doc.screenshotId}
          busy={busy}
          onClose={() => { if (!exporting.current) setPicking(false); }}
          onConfirm={(ids) => void finish('collage', ids)}
        />
      )}
    </div>
  );
}
