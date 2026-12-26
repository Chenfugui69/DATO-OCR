// 剪辑录制（设置 → 录制 → 录完先剪辑）：录完的 GIF / 视频先到这里，掐头去尾、改播放速度再保存。
//
// 预览：视频直接用 <video> 播临时文件；GIF 用录制时存下的缩略图（每 250ms 一张）按时间换。
// 时间轴：缩略图铺成一条，两头的把手拖动选段，点一下跳到那里；空格播放 / 暂停，I / O 把开头 / 结尾设在当前位置。
// 保存：后端导出（视频走系统的导出，声音保持音调；GIF 重新编码），导完自己关窗口、右下角提示。
// 直接关窗口 = 按原样保存；"不要了"才删掉。

import { convertFileSrc } from '@tauri-apps/api/core';
import { Pause, Play, Trash2 } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { record } from '@/lib/ipc';
import type { RecordEditInfo } from '@/lib/types';
import { Button, Segmented, Spinner } from '@/ui/controls';
import { confirmDialog, notify } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';

import { editTime as fmt, moveTrimHandle, type TrimRange } from './timeline';

import './record-edit.css';

const SPEEDS = ['0.5', '1', '1.5', '2', '4'] as const;

export default function RecordEditView() {
  const { t } = useTranslation();
  const [info, setInfo] = useState<RecordEditInfo | null>(null);
  const [range, setRange] = useState<TrimRange>([0, 0]);
  const [speed, setSpeed] = useState<(typeof SPEEDS)[number]>('1');
  const [at, setAt] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [saving, setSaving] = useState(false);
  const [useThumbs, setUseThumbs] = useState(false);
  const video = useRef<HTMLVideoElement>(null);
  const strip = useRef<HTMLDivElement>(null);
  const at0 = useRef(0);
  const request = useRef<symbol | null>(null);
  const endDrag = useRef<() => void>(() => {});

  const load = useCallback(() => {
    const ticket = Symbol();
    request.current = ticket;
    record
      .editInfo()
      .then((i) => {
        if (ticket !== request.current) return;
        endDrag.current();
        setInfo(i);
        setRange([0, i.durationMs]);
        at0.current = 0;
        setAt(0);
        setSpeed('1');
        setUseThumbs(false);
        setPlaying(false);
        setSaving(false);
      })
      .catch((err) => { if (ticket === request.current) notify.error(err); });
  }, []);
  useEffect(() => {
    load();
    return () => {
      request.current = null;
      endDrag.current();
    };
  }, [load]);
  useEvent('record-edit', load);

  const duration = info?.durationMs ?? 0;
  const [start, end] = range;
  const rate = Number(speed);

  // 播放：视频交给 <video>，GIF 自己按时间往前走；到选段末尾停下，回到开头
  useEffect(() => {
    if (!playing || !info) return;
    let raf = 0;
    let last = performance.now();
    let active = true;
    const v = video.current;
    if (info.format === 'mp4' && v) {
      v.playbackRate = rate;
      void v.play().catch(() => {
        if (active) setUseThumbs(true);
      });
    }
    const tick = (now: number) => {
      let next: number;
      if (info.format === 'mp4' && v) next = v.currentTime * 1000;
      else next = at0.current + (now - last) * rate;
      last = now;
      at0.current = next;
      if (next >= end || v?.ended) {
        setPlaying(false);
        seek(start);
        return;
      }
      setAt(next);
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => {
      active = false;
      cancelAnimationFrame(raf);
      v?.pause();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playing, info, rate, end, start, useThumbs]);

  const seek = (ms: number) => {
    const clamped = Math.min(Math.max(ms, 0), duration);
    at0.current = clamped;
    setAt(clamped);
    if (video.current) video.current.currentTime = clamped / 1000;
  };

  const togglePlay = () => {
    if (!playing && (at < start || at >= end - 30)) seek(start);
    setPlaying((p) => !p);
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!info || saving || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return;
      if (e.target instanceof Element && e.target.closest('input, textarea, [role="dialog"], [role="alertdialog"]')) return;
      if (e.key === ' ') {
        e.preventDefault();
        togglePlay();
      } else if (e.key.toLowerCase() === 'i') setRange(moveTrimHandle(range, 'in', at, duration));
      else if (e.key.toLowerCase() === 'o') setRange(moveTrimHandle(range, 'out', at, duration));
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  // 时间轴上按下：拖把手改选段，其他地方拖动 = 拖播放头
  const drag = (e: React.PointerEvent, what: 'in' | 'out' | 'head') => {
    const el = strip.current;
    if (!el || !duration || saving || e.button !== 0) return;
    endDrag.current();
    el.setPointerCapture(e.pointerId);
    e.preventDefault();
    e.stopPropagation();
    setPlaying(false);
    const box = el.getBoundingClientRect();
    // 把手宽 12px，抓在边缘和抓在中间都从原剪辑点算位移，长录像才不会一按就跳好几秒。
    const anchor = what === 'in' ? start : end;
    const msAt = (x: number) => what === 'head'
      ? ((x - box.left) / box.width) * duration
      : anchor + ((x - e.clientX) / box.width) * duration;
    const apply = (x: number) => {
      const ms = msAt(x);
      if (what === 'head') return seek(ms);
      const next = moveTrimHandle(range, what, ms, duration);
      setRange(next);
      seek(next[what === 'in' ? 0 : 1]);
    };
    apply(e.clientX);
    const move = (ev: PointerEvent) => {
      if (ev.pointerId === e.pointerId) apply(ev.clientX);
    };
    const up = () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('lostpointercapture', up);
      window.removeEventListener('blur', up);
      if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
      endDrag.current = () => {};
    };
    endDrag.current = up;
    el.addEventListener('pointermove', move);
    el.addEventListener('lostpointercapture', up);
    window.addEventListener('blur', up);
  };

  // GIF 预览：时间上不晚于播放头的最后一张缩略图
  const frame = useMemo(() => {
    if (!info?.thumbs.length) return null;
    let pick = info.thumbs[0]!;
    for (const th of info.thumbs) {
      if (th.ms > at) break;
      pick = th;
    }
    return pick;
  }, [info, at]);

  // 时间轴上铺的缩略图：平均取 12 张
  const tiles = useMemo(() => {
    if (!info?.thumbs.length) return [];
    const n = 12;
    return Array.from({ length: n }, (_, i) => {
      const target = (duration * (i + 0.5)) / n;
      let pick = info.thumbs[0]!;
      for (const th of info.thumbs) {
        if (th.ms > target) break;
        pick = th;
      }
      return pick.url;
    });
  }, [info, duration]);

  const save = () => {
    if (!info) return;
    setPlaying(false);
    setSaving(true);
    record.editSave(info.id, Math.round(start), Math.round(end), rate).catch((err) => {
      setSaving(false);
      notify.error(err);
    });
  };
  const discard = async () => {
    if (!info) return;
    const ok = await confirmDialog({ title: t('recordEdit.discardTitle'), body: t('recordEdit.discardBody'), confirmLabel: t('recordEdit.discard'), danger: true });
    if (ok) void record.editDiscard(info.id).catch(notify.error);
  };

  const pct = (ms: number) => `${duration ? (ms / duration) * 100 : 0}%`;
  const outLength = (end - start) / rate;

  return (
    <div className="re-root">
      <TitleBar title={info ? `${t('recordEdit.title')}  ·  ${info.width} × ${info.height}` : t('recordEdit.title')} />
      <div className="re-preview">
        {!info ? (
          <Spinner size={20} />
        ) : info.format === 'mp4' && !useThumbs ? (
          <video key={info.id} ref={video} src={convertFileSrc(info.path)} preload="metadata" playsInline onLoadedMetadata={() => seek(start)} onError={() => setUseThumbs(true)} />
        ) : (
          frame && <img src={frame.url} alt="" draggable={false} />
        )}
        {useThumbs && <span role="status" className="re-thumb-hint">{t('recordEdit.thumbnailPreview')}</span>}
        {saving && (
          <div className="re-saving">
            <Spinner size={18} />
            {t('recordEdit.exporting')}
          </div>
        )}
      </div>
      <div className="re-timeline">
        <div ref={strip} className="re-strip" onPointerDown={(e) => drag(e, 'head')}>
          <div className="re-tiles">
            {tiles.map((url, i) => (
              <img key={i} src={url} alt="" draggable={false} />
            ))}
          </div>
          <div className="re-dim" style={{ left: 0, width: pct(start) }} />
          <div className="re-dim" style={{ left: pct(end), right: 0 }} />
          <div className="re-sel" style={{ left: pct(start), width: `calc(${pct(end)} - ${pct(start)})` }}>
            <span className="re-handle re-handle--in" onPointerDown={(e) => drag(e, 'in')} title={t('recordEdit.inTip')} />
            <span className="re-handle re-handle--out" onPointerDown={(e) => drag(e, 'out')} title={t('recordEdit.outTip')} />
          </div>
          <div className="re-head" style={{ left: pct(at) }} />
        </div>
      </div>
      <div className="re-info cn-numeric">
        <span className="re-time">
          <b>{fmt(at)}</b> / {fmt(duration)}
        </span>
        <span>{t('recordEdit.span', { start: fmt(start), end: fmt(end), length: fmt(outLength) })}</span>
      </div>
      <div className="re-bar">
        <Button className="re-play" icon={playing ? Pause : Play} onClick={togglePlay} disabled={!info || saving}>
          {playing ? t('recordEdit.pause') : t('recordEdit.play')}
        </Button>
        <div className="re-speed">
          <span>{t('recordEdit.speed')}</span>
          <Segmented value={speed} options={SPEEDS.map((v) => ({ value: v, label: `${v}×` }))} onChange={setSpeed} />
        </div>
        <span className="re-spacer" />
        <Button variant="ghost" icon={Trash2} onClick={() => void discard()} disabled={!info || saving}>
          {t('recordEdit.discard')}
        </Button>
        <Button variant="primary" onClick={save} disabled={!info || saving}>
          {t('recordEdit.save')}
        </Button>
      </div>
    </div>
  );
}
