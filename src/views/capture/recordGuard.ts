// 录制里几处和时机有关的判断，单独放出来好测。

/** 界面刚换完这么久之内的鼠标点击不算 */
export const SWITCH_GUARD_MS = 500;

/**
 * 录制工具条上的开始 / 停止在同一个位置，点一下就换成另一个。双击的第二下会落在刚换出来的那个按钮上：
 * 双击停止马上又录一段，双击开始还没出画面就停了。所以界面刚换完的一小会儿不理鼠标点击。
 *
 * 只管鼠标：按钮有焦点时按回车、空格也会触发 click（`detail` 是 0），那是用户有意按的。回车开始、热键、
 * 托盘都不经过按钮，不受影响。不能靠 `detail > 1` 认双击：两下落在不同的元素上，连击次数会重新数
 */
export function ignoreClick(detail: number, now: number, switchedAt: number): boolean {
  return detail > 0 && now - switchedAt < SWITCH_GUARD_MS;
}

/**
 * 按了右键该做什么。`mode` 是设置里选的（默认什么都不做）：
 * - 正在录制、长截图（`live`）：不管选了什么都不理。遮罩只有工具条、把手这几块收得到鼠标，在上面误点一下右键
 *   就退出的话，录了半天的东西没了；取消选区的话工具条跟着消失，录制停不下来。放下画图工具在按下时已经处理了
 * - 录制准备：录制框没有"取消选区、退回框选"这一步，两种都是关掉录制框
 * - 多选框拼图：先退出拼图（能撤销），再按才照设置来。已经框了好几块，误点一下就全没了太可惜
 */
export function rightClickAction(
  mode: 'none' | 'exit' | 'cancelSelection',
  at: { live: boolean; recordPrep: boolean; selected: boolean; collage: boolean },
): 'nothing' | 'closeRecord' | 'leaveCollage' | 'clearSelection' | 'exit' {
  if (at.live || mode === 'none') return 'nothing';
  if (at.recordPrep) return 'closeRecord';
  if (at.collage) return 'leaveCollage';
  return mode === 'cancelSelection' && at.selected ? 'clearSelection' : 'exit';
}

/**
 * 后端转来开始 / 停止录制的快捷键（只在录制准备时转；停止由后端直接做）：
 * - 不在录制准备：不理，也不回（见 CaptureView 的 `onForwardedStart`）
 * - 正在倒数：取消倒数，录制框留着，和按钮一样
 * - 已经开始了、画面还没换过来：回一声，别的不做
 */
export function recordKey(at: { recordPrep: boolean; recordGo: boolean; countdown: number | null }): 'nothing' | 'cancelCountdown' | 'starting' | 'start' {
  if (!at.recordPrep) return 'nothing';
  if (at.countdown != null) return 'cancelCountdown';
  return at.recordGo ? 'starting' : 'start';
}

/** 录制栏上的值先在页面显示，Rust 开录时才从设置取。等写完再开录，倒数期间的改动也要算。 */
export class RecordWrites {
  private readonly pending = new Set<Promise<unknown>>();
  private failures = 0;

  track(write: Promise<unknown>) {
    this.pending.add(write);
    void write.then(
      () => this.pending.delete(write),
      () => {
        this.pending.delete(write);
        this.failures++;
      },
    );
  }

  /** 记下按下开始时的状态。期间写失败就中止这次开始，下一次可正常重试。 */
  beforeStart() {
    const failures = this.failures;
    return async () => {
      while (this.pending.size) await Promise.allSettled(this.pending);
      return failures === this.failures;
    };
  }
}

/**
 * 点了开始，摄像头这次录不录，告诉后端的和录制栏上显示的一致：
 * - 检测过没有画面（按钮显示成没开）：设置里开着也不录
 * - 刚点了打开、还在检测：要录。设置要等检测完才存，等它的话整段都没有摄像头；后端自己会等设备、没画面时提示
 * - 其余按设置。设置刚改完时后端手上的可能还是旧的，所以也明说
 */
export function cameraForRecord(state: 'idle' | 'checking' | 'ready' | 'off', asked: boolean, on: boolean | undefined): boolean | undefined {
  if (state === 'off') return false;
  if (state === 'checking' && asked) return true;
  return on;
}
