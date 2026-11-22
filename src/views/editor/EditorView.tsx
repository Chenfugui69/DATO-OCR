// 图片编辑窗口（规格 03 §7）：长截图完成后、或从截图库打开一张图时用。
// 复用截图那套标注工具，工具条固定在窗口底部；图片可滚动查看。

import '@/views/annotate/annotate.css';
import '@/views/ocr/ocr.css';
import './editor.css';

import { getCurrentWindow } from '@tauri-apps/api/window';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { useElementSize } from '@/lib/hooks';
import { editor, redact as redactIpc } from '@/lib/ipc';
import { shotUrl } from '@/lib/platform';
import { useSettings } from '@/lib/settings';
import { DEFAULT_GROUPS, MID_ACTIONS, TAIL_ACTIONS, type EditorAction, type EditorDoc } from '@/lib/types';
import { Spinner } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';
import { cancelRedact, runRedact, useRedactBusy } from '@/views/annotate/autoRedact';
import { AnnotationEngine, toolOf } from '@/views/annotate/engine';
import { BRUSH_RANGE, defaultToolOptions, PEN_RANGE, watermarkOf, type Tool, type ToolOptions } from '@/views/annotate/model';
import { saveTemplate } from '@/views/annotate/templates';
import { bitmapSource } from '@/views/annotate/pixels';
import { canPick, handleCursor, SelectionOverlay, toolCursor } from '@/views/annotate/SelectionOverlay';
import { TextEditor, useEngineVersion } from '@/views/annotate/TextEditor';
import { GroupBar, SubToolbar, TOOL_KEYS, Toolbar, useToolAnchor, type ActionId } from '@/views/annotate/Toolbar';

const engine = new AnnotationEngine();
const PAD = 24;
const TOO_LONG_TO_PASTE = 8000;

/** 只在截图时有用的按钮（编辑一张已有的图没有长截图、录制、识别选区） */
const CAPTURE_ONLY = ['longshot', 'record', 'qr', 'table', 'formula'];

export default function EditorView() {
  const { t } = useTranslation();
  const cfg = useSettings()?.capture;
  const groups = cfg?.toolbarGroups ?? DEFAULT_GROUPS;
  // 这些只在截图时有用（编辑一张已有的图没有长截图、录制、识别选区）；组里全是这些的组也就不显示了
  // 没设置上传接口：上传按钮也不放出来
  const editorHidden = [...(cfg?.toolbarHidden ?? []), ...CAPTURE_ONLY, ...(cfg?.upload?.endpoint?.trim() ? [] : ['upload'])];
  const redacting = useRedactBusy();
  useEngineVersion(engine);
  const [doc, setDoc] = useState<EditorDoc | null>(null);
  const [tool, setTool] = useState<Tool | null>(null);
  /** 开着二级条的按钮组 */
  const [openGroup, setOpenGroup] = useState<string | null>(null);
  const [options, setOptions] = useState<ToolOptions>(defaultToolOptions);
  // 水印跟着选项走，画在标注层上一起导出
  useEffect(() => {
    engine.setWatermark(watermarkOf(options.watermark, engine.scale));
  }, [options.watermark]);
  const [ready, setReady] = useState(false);
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState(false);
  const [box, setBox] = useState({ width: 800, height: 600 });
  /** 悬停时的指针；'tool' = 当前工具自己的指针 */
  const [hoverCursor, setHoverCursor] = useState('tool');
  const [view, setView] = useState({ left: 0, top: 0, width: 0, height: 0 });
  const scroller = useRef<HTMLDivElement>(null);
  const committed = useRef<HTMLCanvasElement>(null);
  const drafting = useRef<HTMLCanvasElement>(null);

  /** 当前这张图解码出来的位图：换图、关窗时要 close()，不然整张图（长图几百兆）一直占着内存 */
  const bitmapRef = useRef<ImageBitmap | null>(null);
  /** 每换一次图加一：图还没解码完又换了 / 关了，迟到的位图直接丢掉 */
  const generation = useRef(0);

  /** 放掉当前的位图：先从引擎上摘下来（关掉的位图再画会抛错），再 close */
  const dropBitmap = useCallback(() => {
    engine.setBackdrop({ pixels: null, bitmap: null });
    bitmapRef.current?.close();
    bitmapRef.current = null;
  }, []);

  const adopt = useCallback(
    (d: EditorDoc | null) => {
      const gen = ++generation.current;
      // 换图了：上一张还在识字的自动打码结果不要了
      cancelRedact(true);
      engine.reset();
      dropBitmap();
      setDoc(d);
      setReady(false);
      setShown(false);
      setTool(null);
      if (!d) return;
      engine.setClip({ x: 0, y: 0, width: d.width, height: d.height });
      fetch(shotUrl(d.imageId))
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
        .catch(notify.error);
    },
    [dropBitmap],
  );

  useEffect(() => {
    editor.current().then(adopt).catch(notify.error);
  }, [adopt]);
  useEvent('editor-open', adopt);

  // 关窗只是隐藏（后端 editor::close 把图从图库里删了、窗口留着下次用），页面里的位图和两块画布却还在。
  // 后端关窗时不通知页面，这里看页面变成不可见、且窗口确实是被藏起来了（不是最小化、不是被别的窗口挡住）
  // 才释放；下次打开会随 editor-open 重新加载
  useEffect(() => {
    const onVisibility = () => {
      if (document.visibilityState !== 'hidden') return;
      const gen = generation.current;
      const win = getCurrentWindow();
      void Promise.all([win.isVisible(), win.isMinimized()])
        .then(([visible, minimized]) => {
          // 查的这一会儿又打开了新图 / 又显示出来了：不动
          if (visible || minimized || gen !== generation.current || document.visibilityState !== 'hidden') return;
          adopt(null);
          for (const c of [committed.current, drafting.current]) {
            if (!c) continue;
            c.width = 0;
            c.height = 0;
          }
        })
        .catch(() => undefined);
    };
    document.addEventListener('visibilitychange', onVisibility);
    return () => document.removeEventListener('visibilitychange', onVisibility);
  }, [adopt]);
  useEffect(() => dropBitmap, [dropBitmap]);

  // 默认按物理像素 1:1 显示（150% 屏上就是截图时看到的样子），宽了再缩小
  const dpr = window.devicePixelRatio;
  const ds = doc ? Math.max(dpr, doc.width / Math.max(200, box.width - PAD * 2)) : dpr;
  engine.scale = dpr;
  const stageW = doc ? doc.width / ds : 0;
  const stageH = doc ? doc.height / ds : 0;

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setBox({ width: el.clientWidth, height: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  /** 画布只覆盖可见区域：滚动时移动画布并重画（超长图整张建画布太费显存）。 */
  const syncView = useCallback(() => {
    const el = scroller.current;
    if (!el || !doc) return;
    const offsetX = Math.max(PAD, (el.clientWidth - stageW) / 2);
    const left = Math.max(0, el.scrollLeft - offsetX);
    const top = Math.max(0, el.scrollTop - PAD);
    const width = Math.min(stageW - left, el.clientWidth);
    const height = Math.min(stageH - top, el.clientHeight);
    setView({
      left,
      top,
      width: Math.max(1, width),
      height: Math.max(1, height),
    });
  }, [doc, stageW, stageH]);

  useEffect(() => syncView(), [syncView, box]);

  useLayoutEffect(() => {
    const c1 = committed.current;
    const c2 = drafting.current;
    if (!c1 || !c2) return;
    const pw = Math.ceil(view.width * ds);
    const ph = Math.ceil(view.height * ds);
    for (const c of [c1, c2]) {
      if (c.width !== pw) c.width = pw;
      if (c.height !== ph) c.height = ph;
    }
    engine.attach(c1, c2);
    engine.setOrigin({ x: Math.floor(view.left * ds), y: Math.floor(view.top * ds) });
  }, [view, ds]);

  // 选中了已有标注：二级工具条显示它的样式，改了直接作用到它身上
  const picked = engine.selectedAnnotation;
  const pickedTool = picked ? toolOf(picked) : null;
  // 二级工具条在主工具条上方居中；往对应的工具按钮那边挪，但不超出主工具条的两头
  const barRef = useRef<HTMLDivElement>(null);
  const subRef = useRef<HTMLDivElement>(null);
  const barSize = useElementSize(barRef, { width: 600, height: 44 });
  const subSize = useElementSize(subRef, { width: 300, height: 40 }, [!!(pickedTool ?? tool)]);
  const anchor = useToolAnchor(barRef, pickedTool ?? tool);
  const room = Math.max(0, (barSize.width - subSize.width) / 2);
  const subShift = anchor == null ? 0 : Math.max(-room, Math.min(room, anchor - barSize.width / 2));
  // 窗口比工具条窄：整个底栏等比缩小塞进去（两头不被裁掉）。缩放以底边为原点，
  // 再用负的上外边距把空出来的那截还给画布
  const dockRef = useRef<HTMLElement>(null);
  const dockSize = useElementSize(dockRef, { width: 800, height: 60 });
  const DOCK_PAD = 24;
  const dockScale = Math.min(1, (dockSize.width - DOCK_PAD) / Math.max(1, barSize.width, subSize.width));

  const toPx = (e: { clientX: number; clientY: number }, stage: HTMLElement) => {
    const r = stage.getBoundingClientRect();
    return { x: Math.round((e.clientX - r.left) * ds), y: Math.round((e.clientY - r.top) * ds) };
  };

  const finish = useCallback(
    async (action: EditorAction) => {
      if (!doc || busy) return false;
      if (engine.text) engine.commitText();
      setBusy(true);
      try {
        const layer = await engine.exportLayer();
        await editor.finish({ docId: doc.id, action, annotationAt: layer?.at ?? null }, layer?.png ?? new Uint8Array());
        return true;
      } catch (err) {
        notify.error(err);
        return false;
      } finally {
        setBusy(false);
      }
    },
    [doc, busy],
  );

  /** ✓ / Enter：复制后关窗。超过 8000px 的长图很多程序粘贴不了，改为保存（规格 03 §7）。 */
  const done = useCallback(async () => {
    if (doc && doc.height > TOO_LONG_TO_PASTE) {
      notify.info(t('editor.tooLongSave'));
      void finish('save');
    } else if (await finish('copy')) {
      void getCurrentWindow().close();
    }
  }, [doc, finish, t]);

  /** 自动打码：认原图里的字（不含已画的标注），手机号、邮箱这些原地盖上矩形马赛克；再点一下取消 */
  const autoRedact = () => {
    if (!doc) return;
    const gen = generation.current;
    void runRedact({
      engine,
      fetch: () => redactIpc.editorBlocks(doc.id),
      kinds: cfg?.redactKinds,
      clip: { x: 0, y: 0, width: doc.width, height: doc.height },
      scale: engine.scale,
      mosaic: options.mosaic,
      blurReady: () => ready,
      stillValid: () => gen === generation.current,
    });
  };

  const onAction = (id: ActionId) => {
    if (id === 'cancel') void getCurrentWindow().close();
    else if (id === 'done') void done();
    else if (id === 'redact') autoRedact();
    else if (id !== 'longshot' && id !== 'record' && id !== 'undo' && id !== 'qr' && id !== 'table' && id !== 'formula') void finish(id);
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (engine.text) return;
      // 水印文字之类的输入框里打字：不当快捷键
      if ((e.target as Element | null)?.closest?.('input, textarea')) return;
      if (e.key === 'Escape' && engine.waitingSecondClick) return void (e.preventDefault(), engine.cancelDraft());
      const ctrl = e.ctrlKey || e.metaKey;
      const k = e.key.toLowerCase();
      if ((e.key === 'Delete' || e.key === 'Backspace') && engine.selected) return void (e.preventDefault(), engine.deleteSelected());
      if (e.key === 'Escape' && engine.selected) return void (e.preventDefault(), engine.select(null));
      if (ctrl && k === 'z') return void (e.preventDefault(), engine.undo());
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
        const next = (Object.keys(TOOL_KEYS) as Tool[]).find((x) => TOOL_KEYS[x] === e.key.toUpperCase());
        if (next) {
          engine.select(null);
          setTool((cur) => (cur === next ? null : next));
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [finish, done]);

  return (
    <div className="ed-root">
      <TitleBar title={doc ? `${t('editor.title')}  ·  ${doc.width} × ${doc.height}` : t('editor.title')} />
      <div className="ed-main">
        {doc && !shown && (
          <div className="ed-loading">
            <Spinner size={20} />
          </div>
        )}
        <div ref={scroller} className="ed-scroll" onScroll={syncView}>
          {doc && (
            <div
              className="ed-stage-wrap"
              style={{ width: Math.max(stageW + PAD * 2, box.width), minHeight: stageH + PAD * 2 }}
            >
              <div
                className="ed-stage"
                data-loading={!shown || undefined}
                style={{ width: stageW, height: stageH, cursor: hoverCursor === 'tool' ? toolCursor(tool, options) : hoverCursor }}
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
                  if (!tool) return;
                  if (tool === 'text') engine.startText(p, options);
                  else if (tool !== 'mosaic' || ready) engine.begin(tool, p, options);
                }}
                onPointerMove={(e) => {
                  const p = toPx(e, e.currentTarget);
                  if (engine.drawing) return engine.update(p, e.shiftKey);
                  if (engine.transforming) return engine.updateTransform(p, e.shiftKey);
                  const ah = engine.hitHandle(p, 7 * ds);
                  const next = ah ? handleCursor(ah) : canPick(tool, options) && engine.hit(p, 4 * ds) ? 'move' : 'tool';
                  if (next !== hoverCursor) setHoverCursor(next);
                }}
                onPointerUp={() => {
                  if (engine.drawing) engine.end();
                  if (engine.transforming) engine.endTransform();
                }}
                onDoubleClick={(e) => {
                  const hit = engine.hit(toPx(e, e.currentTarget), 4 * ds);
                  if (hit?.kind === 'text') engine.editText(hit.id);
                }}
                onWheel={(e) => {
                  // 画笔 / 手绘马赛克时滚轮调粗细（按住 Ctrl 才是原来的滚动缩放之类）
                  if (e.ctrlKey || (tool !== 'pen' && !(tool === 'mosaic' && options.mosaic.shape === 'brush'))) return;
                  const dir = e.deltaY < 0 ? 1 : -1;
                  const clamp = (v: number, [lo, hi]: [number, number]) => Math.max(lo, Math.min(hi, v));
                  setOptions((o) =>
                    tool === 'pen'
                      ? { ...o, pen: { ...o.pen, lineWidth: clamp(o.pen.lineWidth + dir, PEN_RANGE) } }
                      : { ...o, mosaic: { ...o.mosaic, brushSize: clamp(o.mosaic.brushSize + dir * 4, BRUSH_RANGE) } },
                  );
                }}
              >
                <img
                  src={shotUrl(doc.imageId)}
                  alt=""
                  draggable={false}
                  style={{ width: stageW, height: stageH }}
                  onLoad={() => setShown(true)}
                  onError={() => setShown(true)}
                />
                <canvas
                  ref={committed}
                  className="ed-canvas"
                  style={{ left: view.left, top: view.top, width: view.width, height: view.height }}
                />
                <canvas
                  ref={drafting}
                  className="ed-canvas"
                  style={{ left: view.left, top: view.top, width: view.width, height: view.height }}
                />
                <div className="ed-text-layer">
                  <SelectionOverlay engine={engine} displayScale={ds} />
                  <TextEditor engine={engine} displayScale={ds} />
                </div>
              </div>
            </div>
          )}
        </div>
      </div>
      <footer
        ref={dockRef}
        className={(cfg?.toolbarStyle ?? 'flat') === 'flat' ? 'ed-dock an-flat' : 'ed-dock'}
        style={
          dockScale < 1
            ? { transform: `scale(${dockScale})`, transformOrigin: 'center bottom', marginTop: -dockSize.height * (1 - dockScale) }
            : undefined
        }
      >
        {openGroup && groups.find((g) => g.id === openGroup) && (
          <GroupBar
            style={{ position: 'static' }}
            group={groups.find((g) => g.id === openGroup)!}
            tool={tool}
            hidden={editorHidden}
            disabledActions={{ redact: !ready && !redacting }}
            busyActions={redacting ? { redact: t('redact.busy') } : undefined}
            onTool={(next) => {
              if (engine.text) engine.commitText();
              engine.select(null);
              setTool(next);
            }}
            onAction={onAction}
            onClose={() => setOpenGroup(null)}
          />
        )}
        {!openGroup && (pickedTool ?? tool) && (
          <SubToolbar
            ref={subRef}
            style={{ transform: `translateX(${subShift}px)` }}
            className="ed-sub"
            tool={(pickedTool ?? tool)!}
            options={picked && pickedTool ? engine.optionsOf(picked, options) : options}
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
              if (picked && pickedTool) engine.applyOptions(o);
              setOptions(o);
            }}
          />
        )}
        <Toolbar
          ref={barRef}
          className={cfg?.toolbarStyle === 'frosted' ? 'an-toolbar--frosted' : undefined}
          tool={tool}
          onTool={(next) => {
            if (engine.text) engine.commitText();
            engine.select(null);
            setTool(next);
          }}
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
          disabledActions={{ done: busy, save: busy, upload: busy, redact: !ready && !redacting }}
          busyActions={redacting ? { redact: t('redact.busy') } : undefined}
        />
      </footer>
    </div>
  );
}
