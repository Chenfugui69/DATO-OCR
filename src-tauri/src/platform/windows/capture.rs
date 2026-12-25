//! 抓屏：截图开始那一下按"精确抓屏"设置用 WGC（见 `capture_wgc`）或 GDI，其余（长截图逐张抓的退路、
//! 按钮底下那一小块）用 GDI 从屏幕 DC 拷（见 `grab`）。录屏、长截图的连续抓屏用 WGC 会话（见 `ScreenRecorder`）。
//! WGC 的代码都是自己写的、共用一台按需建的显卡设备（见 `gpu`）；xcap（Apache-2.0）只用来枚举显示器，
//! 它的抓屏 / 录制（进程级静态 D3D 设备，建不出来直接 panic）一概不调。
//!
//! xcap 的 `x/y/width/height` 取自 `DEVMODEW`，是**物理像素**，正是我们要的坐标系。
//! 这些访问器每次都会走一遍 `EnumDisplaySettingsW`，所以只枚举一次就组装好 `MonitorInfo`。
//! 工作区（排除任务栏）xcap 不提供，用 `GetMonitorInfoW` 补。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use image::RgbaImage;
use windows::core::{IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
    GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTONULL, SRCCOPY,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowDisplayAffinity, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    WINDOW_DISPLAY_AFFINITY,
};
use xcap::Monitor;

use super::util::hwnd;
use crate::error::{AppError, AppResult};
use crate::platform::{MonitorId, MonitorInfo, PhysicalRect, WindowHandle};

/// 屏幕上这一块现在的画面（划词按钮的玻璃珠透过去看到的那块）。
///
/// 只有几十个像素见方，用 GDI 直接从屏幕 DC 拷这一块，不到 1ms；WGC 只能整屏抓，4K 一次 60ms 太重。
/// `below`：上一颗按钮还摆在这儿的话，先把它排除出抓屏（WDA_EXCLUDEFROMCAPTURE 对 GDI 拷屏也生效），
/// 拷完恢复原来的设置，免得旧珠子连同投影被拍进新珠子里。
pub fn patch(rect: PhysicalRect, below: Option<WindowHandle>) -> Option<RgbaImage> {
    if rect.width == 0 || rect.height == 0 {
        return None;
    }
    let restore = below.and_then(|w| {
        let h = hwnd(w.0);
        let mut old = 0u32;
        // SAFETY: h 是本进程的按钮窗口；只读、改它的显示亲和性。
        unsafe {
            GetWindowDisplayAffinity(h, &mut old).ok()?;
            if old == WDA_EXCLUDEFROMCAPTURE.0 {
                return None;
            }
            SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE).ok()?;
        }
        // 亲和性在 DWM 合成下一帧才生效
        std::thread::sleep(std::time::Duration::from_millis(20));
        Some((h, WINDOW_DISPLAY_AFFINITY(old)))
    });
    let image = grab(rect);
    if let Some((h, old)) = restore {
        // SAFETY: 同上。
        let _ = unsafe { SetWindowDisplayAffinity(h, old) };
    }
    match image {
        Ok(image) => Some(image),
        Err(err) => {
            tracing::debug!(?rect, "抓按钮底下的画面失败：{err}");
            None
        }
    }
}

/// 从屏幕 DC 拷出一块（虚拟桌面坐标，物理像素），转成不透明 RGBA。
///
/// 截图开始那一下关了"精确抓屏"、或者 WGC 抓不到时走这里（见 `capture_all`）。
/// GDI 抓 4K 一屏 30ms 左右，比 WGC 慢十来毫秒，也不用显卡设备（WGC 的设备要多占 80～170MB 显卡驱动内存）。
fn grab(rect: PhysicalRect) -> windows::core::Result<RgbaImage> {
    let (w, h) = (rect.width as i32, rect.height as i32);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: 所有 GDI 对象都在本函数内创建并按相反顺序释放；DIB 是 32 位自上而下，
    // `bits` 指向 w*h*4 字节，在 DeleteObject 之前读完。
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let mut bits = std::ptr::null_mut();
        let dib = match CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(dib) if !bits.is_null() => dib,
            other => {
                let _ = DeleteDC(mem);
                ReleaseDC(None, screen);
                return Err(other.err().unwrap_or_else(windows::core::Error::empty));
            }
        };
        let old = SelectObject(mem, dib.into());
        // 直接拷进 DIB，少一次 GetDIBits 的整屏拷贝。CAPTUREBLT：分层窗口（半透明的浮窗、菜单）也拷进来
        let copied = BitBlt(mem, 0, 0, w, h, Some(screen), rect.x, rect.y, SRCCOPY | CAPTUREBLT);
        let _ = GdiFlush();
        let image = copied.map(|()| {
            let src = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize);
            // BGRA → RGBA，alpha 没有语义，补成不透明
            let mut buf = vec![0u8; src.len()];
            crate::imaging::swap_rb_opaque(src, &mut buf);
            buf
        });
        SelectObject(mem, old);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        RgbaImage::from_raw(rect.width, rect.height, image?).ok_or_else(windows::core::Error::empty)
    }
}

pub fn list_monitors() -> AppResult<Vec<MonitorInfo>> {
    Ok(enumerate()?.into_iter().map(|(_, info)| info).collect())
}

/// 截图开始时抓全部屏幕。`accurate`：用 WGC（默认）；关掉用 GDI。
///
/// 0.3.4 起全用 GDI，之后有用户反映：浏览器里开着设置弹窗时截图，偶尔弹窗"消失"了，截到的是它后面的
/// 页面。抓屏之前我们没有任何抢焦点的动作，弹窗不该自己关掉；怀疑是 GDI 从屏幕 DC 拷到了旧画面 ——
/// 浏览器用显卡直接往屏幕上送画面，绕开了 GDI 读的那一份。WGC 拿的是合成器给的画面，按理没有这个问题。
/// 这是推断，没有在 Windows 上复现证实过。
///
/// WGC 用自己的代码抓（见 `capture_wgc`），不用 xcap 的 `capture_image`：xcap 把 D3D 设备放在进程级
/// 静态变量里，建不出来时直接 `expect` —— 正式版 panic 即退出，GDI 退路接不住；建出来了又一直不释放。
/// 这里任何一步失败、等不到画面都返回错误，退回 GDI；一块屏失败了剩下的也直接用 GDI，不再挨个等。
pub fn capture_all(accurate: bool) -> AppResult<Vec<(MonitorInfo, RgbaImage)>> {
    let monitors = enumerate()?;
    let mut shots = Vec::with_capacity(monitors.len());
    let started = std::time::Instant::now();
    let mut wgc_ok = accurate;
    for (_, info) in monitors {
        let mut image = None;
        if wgc_ok {
            // 每块屏最多等 WGC_FIRST_FRAME，几块屏加起来不超过 WGC_TOTAL
            let deadline = (std::time::Instant::now() + WGC_FIRST_FRAME).min(started + WGC_TOTAL);
            match capture_wgc(&info, deadline) {
                Ok(img) => image = Some(img),
                Err(err) => {
                    tracing::warn!("WGC 抓屏失败，改用 GDI：{err}");
                    wgc_ok = false;
                }
            }
        }
        let image = match image {
            Some(img) => img,
            None => capture_one(&info)?,
        };
        shots.push((info, image));
    }
    Ok(shots)
}

/// WGC 抓一块屏时，等第一帧画面最多等多久（平时几十毫秒就来；等不到就退 GDI，别让用户干等遮罩）
const WGC_FIRST_FRAME: std::time::Duration = std::time::Duration::from_millis(500);
/// 几块屏加起来最多等多久
const WGC_TOTAL: std::time::Duration = std::time::Duration::from_millis(800);

pub fn capture_monitor(id: MonitorId) -> AppResult<RgbaImage> {
    let (_, info) = enumerate()?
        .into_iter()
        .find(|(_, info)| info.id == id)
        .ok_or_else(|| AppError::Capture(format!("显示器 {id} 已不存在")))?;
    capture_one(&info)
}

/// 抓屏预热：GDI 第一次整屏拷要多十几毫秒（DWM 那边准备回读），抓一块屏就够，图随即释放。
///
/// 开着"精确抓屏"也不在这里建 WGC 的显卡设备：设备空闲几分钟就会释放（见 `gpu`），开机、插拔屏时
/// 预先建好，多半等不到用户截图就又放掉了，只是白占一阵内存。第一次精确抓屏多花的建设备时间
/// （几十毫秒）由那一次承担，之后几分钟里连着截都是热的。
pub fn warm_up(_accurate: bool) {
    let started = std::time::Instant::now();
    let result = enumerate().and_then(|monitors| {
        let (_, info) = monitors
            .first()
            .ok_or_else(|| AppError::Capture("没有显示器".into()))?;
        capture_one(info).map(|img| img.width())
    });
    match result {
        Ok(_) => tracing::debug!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "抓屏预热完成"
        ),
        Err(err) => tracing::warn!("抓屏预热失败，首次截图会慢一些：{err}"),
    }
}

/// 主屏排第一，其余按 x 再按 y。前端的显示顺序依赖这个稳定次序。
fn enumerate() -> AppResult<Vec<(Monitor, MonitorInfo)>> {
    let mut monitors = Vec::new();
    for monitor in Monitor::all()? {
        match describe(&monitor) {
            Ok(info) => monitors.push((monitor, info)),
            // 枚举过程中被拔掉的外接屏之类，跳过而不是整体失败
            Err(err) => tracing::warn!("跳过一块无法读取的显示器：{err}"),
        }
    }
    if monitors.is_empty() {
        return Err(AppError::Capture("没有可用的显示器".into()));
    }
    monitors.sort_by(|(_, a), (_, b)| {
        b.is_primary
            .cmp(&a.is_primary)
            .then(a.bounds.x.cmp(&b.bounds.x))
            .then(a.bounds.y.cmp(&b.bounds.y))
    });
    Ok(monitors)
}

// ───────────────────────── WGC：显卡设备 ─────────────────────────

/// WGC 要的 D3D11 设备。截图和录屏、长截图、贴图的画面（`pin_surface`）共用一台：用到才建，没人拿着、[`GPU_IDLE`] 没用过就释放。
///
/// 权衡：常驻一台的话第一次截图最快，但显卡驱动的用户态内存一直多占 80～170MB（xcap 以前就是这样，
/// 待机也不释放）；每次截图现建一台又让每次按热键都多等建设备的几十毫秒。按需建、空闲释放：连着截图时
/// 都是热的，放着不用几分钟后内存就还回去，只有隔了很久的第一次截图慢一点。
///
/// 截图线程、录屏线程、WGC 的回调线程会同时用它，建好就打开多线程保护
/// （`ID3D11Multithread::SetMultithreadProtected`），立即上下文的调用由 D3D 自己排队。
/// 设备丢了（驱动更新、睡眠唤醒、切换显卡）下次取的时候发现，丢掉重建。
pub(super) struct Gpu {
    pub(super) device: ID3D11Device,
    pub(super) context: ID3D11DeviceContext,
}

/// (设备, 上次取用的时间)
static GPU: parking_lot::Mutex<Option<(Arc<Gpu>, std::time::Instant)>> =
    parking_lot::Mutex::new(None);
static GPU_REAPER: AtomicBool = AtomicBool::new(false);
const GPU_IDLE: std::time::Duration = std::time::Duration::from_secs(5 * 60);

pub(super) fn gpu() -> windows::core::Result<Arc<Gpu>> {
    let made = {
        let mut slot = GPU.lock();
        if let Some((gpu, used)) = slot.as_mut() {
            // SAFETY: 只查询设备状态
            if unsafe { gpu.device.GetDeviceRemovedReason() }.is_ok() {
                *used = std::time::Instant::now();
                return Ok(gpu.clone());
            }
            tracing::warn!("抓屏用的显卡设备丢了（驱动更新、睡眠唤醒之类），重建");
            *slot = None;
        }
        let gpu = Arc::new(create_gpu()?);
        *slot = Some((gpu.clone(), std::time::Instant::now()));
        gpu
    };
    start_gpu_reaper();
    Ok(made)
}

fn create_gpu() -> windows::core::Result<Gpu> {
    let mut device = None;
    let mut context = None;
    // SAFETY: 按文档建一个带 BGRA 支持的硬件设备，出参都给了
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device: ID3D11Device = device.ok_or_else(windows::core::Error::empty)?;
    let context: ID3D11DeviceContext = context.ok_or_else(windows::core::Error::empty)?;
    let multithread: ID3D11Multithread = context.cast()?;
    // SAFETY: 刚建的设备；返回的是之前的设置，不用
    let _ = unsafe { multithread.SetMultithreadProtected(true) };
    Ok(Gpu { device, context })
}

/// 空闲释放：每半分钟看一眼，没人拿着（只剩缓存这一份）且 [`GPU_IDLE`] 没用过就丢掉
fn start_gpu_reaper() {
    if GPU_REAPER.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("gpu-idle".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            let mut slot = GPU.lock();
            let idle = slot.as_ref().is_none_or(|(gpu, used)| {
                Arc::strong_count(gpu) == 1 && used.elapsed() >= GPU_IDLE
            });
            if idle {
                if slot.take().is_some() {
                    tracing::debug!("抓屏用的显卡设备空闲，释放");
                }
                // 拿着锁改：`gpu()` 建新设备后再来起线程，一定看得到这里放下的标记
                GPU_REAPER.store(false, Ordering::SeqCst);
                break;
            }
        });
    if spawned.is_err() {
        GPU_REAPER.store(false, Ordering::SeqCst);
    }
}

fn winrt_device(gpu: &Gpu) -> windows::core::Result<IDirect3DDevice> {
    let dxgi: IDXGIDevice = gpu.device.cast()?;
    // SAFETY: dxgi 来自有效的设备
    unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()
}

/// 这块屏的抓屏对象。按屏幕中心点找显示器句柄；找不到（屏刚被拔掉）就报错，不悄悄换成别的屏
fn capture_item(info: &MonitorInfo) -> windows::core::Result<GraphicsCaptureItem> {
    let probe = POINT {
        x: info.bounds.x + info.bounds.width as i32 / 2,
        y: info.bounds.y + info.bounds.height as i32 / 2,
    };
    // SAFETY: 纯查询
    let hmon = unsafe { MonitorFromPoint(probe, MONITOR_DEFAULTTONULL) };
    if hmon.is_invalid() {
        return Err(windows::core::Error::empty());
    }
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: hmon 是系统给的显示器句柄
    unsafe { interop.CreateForMonitor(hmon) }
}

/// 系统给的新帧：只留最新的一帧（旧的马上还给帧池），抓屏 / 录制线程到点来取
#[derive(Default)]
struct Arrived {
    frame: parking_lot::Mutex<Option<Direct3D11CaptureFrame>>,
    wake: parking_lot::Condvar,
    /// 抓不下去了：显示器拔掉（抓屏对象 Closed）、显卡设备丢了
    lost: AtomicBool,
}

impl Arrived {
    /// 等系统给一帧新画面（最多等到 `deadline`）
    fn wait(&self, deadline: std::time::Instant) -> Option<Direct3D11CaptureFrame> {
        let mut slot = self.frame.lock();
        loop {
            if let Some(frame) = slot.take() {
                return Some(frame);
            }
            if self.wake.wait_until(&mut slot, deadline).timed_out() {
                return slot.take();
            }
        }
    }
}

/// 开一个 WGC 抓屏会话：新帧来了只放进 `arrived`（不拷）
fn open_session(
    device: &IDirect3DDevice,
    item: &GraphicsCaptureItem,
    buffers: i32,
    size: SizeInt32,
    arrived: &Arc<Arrived>,
) -> windows::core::Result<(Direct3D11CaptureFramePool, GraphicsCaptureSession)> {
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        buffers,
        size,
    )?;
    let sink = Arc::downgrade(arrived);
    let opened = pool
        .FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |pool, _| {
                let (Some(pool), Some(arrived)) = (pool.as_ref(), sink.upgrade()) else {
                    return Ok(());
                };
                // 只记下来，不拷：拷贝留到真要用的那一拍
                if let Ok(frame) = pool.TryGetNextFrame() {
                    if let Some(old) = arrived.frame.lock().replace(frame) {
                        let _ = old.Close();
                    }
                    arrived.wake.notify_all();
                }
                Ok(())
            },
        ))
        .and_then(|_| pool.CreateCaptureSession(item));
    let session = match opened {
        Ok(session) => session,
        Err(err) => {
            let _ = pool.Close();
            return Err(err);
        }
    };
    // 这几样老系统上没有，设不上不要紧（黄框不要；鼠标指针截图不要，录屏由我们按设置自己画）
    let _ = session.SetIsBorderRequired(false);
    let _ = session.SetIsCursorCaptureEnabled(false);
    if let Err(err) = session.StartCapture() {
        let _ = session.Close();
        let _ = pool.Close();
        return Err(err);
    }
    Ok((pool, session))
}

/// 把一帧里 `region` 那一块拷回内存：BGRA → RGBA，alpha 补成 255（WGC 给的 alpha 没有语义）。
/// `staging`：中转贴图，大小不变就一直用同一张。区域和画面不相交返回 None
fn copy_frame(
    gpu: &Gpu,
    frame: &Direct3D11CaptureFrame,
    region: PhysicalRect,
    staging: &mut Option<(ID3D11Texture2D, u32, u32)>,
) -> windows::core::Result<Option<RgbaImage>> {
    let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
    // SAFETY: Surface 背后就是一张 D3D11 贴图
    let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: 查询贴图描述
    unsafe { texture.GetDesc(&mut desc) };
    let bounds = PhysicalRect::new(0, 0, desc.Width, desc.Height);
    let Some(r) = region.intersect(&bounds) else {
        return Ok(None);
    };
    let (w, h) = (r.width, r.height);
    let staging = staging_for(gpu, staging, w, h, desc.Format)?;
    let src_box = D3D11_BOX {
        left: r.x as u32,
        top: r.y as u32,
        front: 0,
        right: r.x as u32 + w,
        bottom: r.y as u32 + h,
        back: 1,
    };
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: 两张贴图都在本设备上、格式一致；box 在源贴图范围内；Map 完立刻 Unmap
    unsafe {
        gpu.context
            .CopySubresourceRegion(&staging, 0, 0, 0, 0, &texture, 0, Some(&src_box));
        gpu.context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
    }
    let row = w as usize * 4;
    let mut out = vec![0u8; row * h as usize];
    // SAFETY: Map 成功后 pData 指向 h 行、每行 RowPitch 字节的可读内存
    unsafe {
        let src = mapped.pData as *const u8;
        for y in 0..h as usize {
            let line = std::slice::from_raw_parts(src.add(y * mapped.RowPitch as usize), row);
            let dst = &mut out[y * row..(y + 1) * row];
            for (d, s) in dst.chunks_exact_mut(4).zip(line.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        gpu.context.Unmap(&staging, 0);
    }
    Ok(RgbaImage::from_raw(w, h, out))
}

/// 区域大小的中转贴图（大小不变就一直用同一张）
fn staging_for(
    gpu: &Gpu,
    slot: &mut Option<(ID3D11Texture2D, u32, u32)>,
    w: u32,
    h: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> windows::core::Result<ID3D11Texture2D> {
    if let Some((tex, sw, sh)) = slot.as_ref() {
        if *sw == w && *sh == h {
            return Ok(tex.clone());
        }
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    // SAFETY: 按描述建贴图
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    let tex = tex.ok_or_else(windows::core::Error::empty)?;
    *slot = Some((tex.clone(), w, h));
    Ok(tex)
}

/// WGC 抓一整块屏（截图开始那一下）。任何一步失败、`deadline` 前等不到画面都返回错误，调用方退回 GDI
fn capture_wgc(info: &MonitorInfo, deadline: std::time::Instant) -> AppResult<RgbaImage> {
    match grab_wgc(info, deadline) {
        Ok(Some(image)) => Ok(image),
        Ok(None) => Err(AppError::Capture("WGC 没给出画面".into())),
        Err(err) => Err(AppError::Capture(format!("WGC 抓屏出错：{err}"))),
    }
}

fn grab_wgc(
    info: &MonitorInfo,
    deadline: std::time::Instant,
) -> windows::core::Result<Option<RgbaImage>> {
    let gpu = gpu()?;
    let device = winrt_device(&gpu)?;
    let item = capture_item(info)?;
    let size = item.Size()?;
    // 和枚举到的屏幕大小对不上（刚改了分辨率之类）：不用它，GDI 按枚举到的大小抓
    if i64::from(size.Width) != i64::from(info.bounds.width)
        || i64::from(size.Height) != i64::from(info.bounds.height)
    {
        tracing::debug!(?size, bounds = ?info.bounds, "WGC 的屏幕大小和枚举的不一样");
        return Ok(None);
    }
    let arrived = Arc::new(Arrived::default());
    let (pool, session) = open_session(&device, &item, 1, size, &arrived)?;
    let frame = arrived.wait(deadline);
    let whole = PhysicalRect::new(0, 0, info.bounds.width, info.bounds.height);
    let image = match &frame {
        Some(frame) => copy_frame(&gpu, frame, whole, &mut None),
        None => Ok(None),
    };
    if let Some(frame) = frame {
        let _ = frame.Close();
    }
    let _ = session.Close();
    let _ = pool.Close();
    // 拷不出来时如果是设备丢了，下次 `gpu()` 会发现并重建
    image
}

// ───────────────────────── 连续录屏 ─────────────────────────

/// 连续录屏（GIF / 视频、长截图用）：自己开一个 WGC 抓屏会话，画面有变化系统才给新帧。
///
/// 以前用 xcap 的录制：系统每来一帧，它都把**整块屏**从显卡拷回内存（每帧现建一张整屏大小的中转贴图、
/// 拷两三遍、逐像素换颜色顺序），4K 屏一帧 33MB，屏幕一动就是满帧率地拷，录屏时整机发卡。
/// 现在：新帧来了只记下来（不拷），到要用的那一拍才把**录制区域那一块**拷回来，中转贴图一直复用，
/// 一次拷完顺手换颜色顺序、补不透明。帧率按设置（每秒十几到几十次），区域多大拷多大。
/// 显示器被拔掉、显卡设备丢了：[`ScreenRecorder::lost`] 变成 true，录制循环据此收尾。
/// drop 时停止。
pub struct ScreenRecorder {
    region: PhysicalRect,
    gpu: Arc<Gpu>,
    item: GraphicsCaptureItem,
    /// 抓屏对象 Closed 通知的登记号（drop 时摘掉）
    closed_token: Option<i64>,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// 帧池现在的大小（屏幕分辨率变了要跟着重建）
    pool_size: std::cell::Cell<SizeInt32>,
    winrt_device: IDirect3DDevice,
    arrived: Arc<Arrived>,
    /// 最近用过的一帧（`latest` 取走的）：挪录制区域时直接从它拷出新位置，不用等画面变化
    last: Option<Direct3D11CaptureFrame>,
    /// 拷区域用的中转贴图（区域大小变了才重建）
    staging: std::cell::RefCell<Option<(ID3D11Texture2D, u32, u32)>>,
}

/// 帧池几块缓冲：一块给 `Arrived` 存着的最新帧，一块给 `last`，剩下的给系统画下一帧
const POOL_BUFFERS: i32 = 3;

impl ScreenRecorder {
    /// `region`：这块屏里要录的那一块（屏内物理像素）。
    pub fn start(id: MonitorId, region: PhysicalRect) -> AppResult<Self> {
        let (_, info) = enumerate()?
            .into_iter()
            .find(|(_, info)| info.id == id)
            .ok_or_else(|| AppError::Capture(format!("显示器 {id} 已不存在")))?;
        Self::open(&info, region)
            .map_err(|err| AppError::Capture(format!("开始录屏失败：{err}")))
    }

    fn open(info: &MonitorInfo, region: PhysicalRect) -> windows::core::Result<Self> {
        let gpu = gpu()?;
        let winrt_device = winrt_device(&gpu)?;
        let item = capture_item(info)?;
        let pool_size = item.Size()?;
        let arrived = Arc::new(Arrived::default());
        // 显示器被拔掉：抓屏对象会 Closed，之后不再来帧
        let sink = Arc::downgrade(&arrived);
        let closed_token = item
            .Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(
                move |_, _| {
                    if let Some(arrived) = sink.upgrade() {
                        arrived.lost.store(true, Ordering::SeqCst);
                        arrived.wake.notify_all();
                    }
                    Ok(())
                },
            ))
            .ok();
        let (pool, session) = open_session(&winrt_device, &item, POOL_BUFFERS, pool_size, &arrived)?;
        Ok(Self {
            region,
            gpu,
            item,
            closed_token,
            pool,
            session,
            pool_size: std::cell::Cell::new(pool_size),
            winrt_device,
            arrived,
            last: None,
            staging: std::cell::RefCell::new(None),
        })
    }

    /// 抓不下去了（显示器拔掉、显卡设备丢了）：录制该收尾了
    pub fn lost(&self) -> bool {
        self.arrived.lost.load(Ordering::SeqCst)
    }

    /// 取一帧新画面（只有 `region` 那一块，不透明 RGBA）。画面没变化时等到超时返回 None。
    pub fn next(&self, timeout: std::time::Duration) -> Option<RgbaImage> {
        let frame = self.arrived.wait(std::time::Instant::now() + timeout)?;
        let image = self.copy_region(&frame);
        let _ = frame.Close();
        image
    }

    /// 等到 `deadline`，取这期间最新的一帧画面（录制一拍只要一帧）。这期间画面没变化返回 None。
    pub fn latest(&mut self, deadline: std::time::Instant) -> Option<RgbaImage> {
        // 到点才取：等的这段时间里系统来了几帧都只是换掉记下的那一帧，不拷
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if !left.is_zero() {
            std::thread::sleep(left);
        }
        let frame = self.arrived.frame.lock().take()?;
        let image = self.copy_region(&frame);
        if let Some(old) = self.last.replace(frame) {
            let _ = old.Close();
        }
        image
    }

    /// 录制区域换到这块屏的 `region`（录制会话不重建）。手上有上一帧的话直接从它拷出新位置返回，
    /// 画面不变时也能马上用上新区域。
    pub fn set_region(
        &mut self,
        _id: MonitorId,
        region: PhysicalRect,
    ) -> AppResult<Option<RgbaImage>> {
        self.region = region;
        Ok(self.last.as_ref().and_then(|frame| self.copy_region(frame)))
    }

    fn copy_region(&self, frame: &Direct3D11CaptureFrame) -> Option<RgbaImage> {
        match self.try_copy_region(frame) {
            Ok(image) => image,
            Err(err) => {
                // SAFETY: 只查询设备状态
                if unsafe { self.gpu.device.GetDeviceRemovedReason() }.is_err()
                    && !self.arrived.lost.swap(true, Ordering::SeqCst)
                {
                    tracing::warn!("录屏用的显卡设备丢了：{err}");
                } else {
                    tracing::debug!("录屏拷帧失败：{err}");
                }
                None
            }
        }
    }

    fn try_copy_region(
        &self,
        frame: &Direct3D11CaptureFrame,
    ) -> windows::core::Result<Option<RgbaImage>> {
        // 屏幕分辨率变了：帧池按新大小重建，这一帧先不用（大小对不上）
        let size = frame.ContentSize()?;
        let pool_size = self.pool_size.get();
        if size.Width != pool_size.Width || size.Height != pool_size.Height {
            self.pool.Recreate(
                &self.winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                POOL_BUFFERS,
                size,
            )?;
            self.pool_size.set(size);
            return Ok(None);
        }
        copy_frame(&self.gpu, frame, self.region, &mut self.staging.borrow_mut())
    }
}

impl Drop for ScreenRecorder {
    fn drop(&mut self) {
        if let Some(frame) = self.last.take() {
            let _ = frame.Close();
        }
        if let Some(frame) = self.arrived.frame.lock().take() {
            let _ = frame.Close();
        }
        if let Some(token) = self.closed_token.take() {
            let _ = self.item.RemoveClosed(token);
        }
        if let Err(err) = self.session.Close().and_then(|()| self.pool.Close()) {
            tracing::debug!("停止录屏失败：{err}");
        }
    }
}

/// 注意：WGC 给回来的 alpha 没有语义（常年是 0）。热路径上不逐像素修它 —— 底图层和
/// BMP 编码都忽略 alpha；真正要输出的裁剪结果由 `imaging::crop_opaque` 统一补成不透明。
fn capture_one(info: &MonitorInfo) -> AppResult<RgbaImage> {
    grab(info.bounds).map_err(|err| AppError::Capture(format!("抓屏失败：{err}")))
}

fn describe(monitor: &Monitor) -> AppResult<MonitorInfo> {
    let bounds = PhysicalRect::new(
        monitor.x()?,
        monitor.y()?,
        monitor.width()?,
        monitor.height()?,
    );
    Ok(MonitorInfo {
        id: MonitorId(u64::from(monitor.id()?)),
        name: monitor.name().unwrap_or_else(|_| "显示器".to_owned()),
        work_area: work_area(&bounds).unwrap_or(bounds),
        bounds,
        scale_factor: f64::from(monitor.scale_factor()?),
        is_primary: monitor.is_primary()?,
    })
}

fn work_area(bounds: &PhysicalRect) -> Option<PhysicalRect> {
    let probe = POINT {
        x: bounds.x + 1,
        y: bounds.y + 1,
    };
    // SAFETY: 纯查询，结构体按文档初始化了 cbSize。
    unsafe {
        let hmon = MonitorFromPoint(probe, MONITOR_DEFAULTTONULL);
        if hmon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut info).as_bool() {
            return None;
        }
        let r = info.rcWork;
        Some(PhysicalRect::new(
            r.left,
            r.top,
            (r.right - r.left).max(0) as u32,
            (r.bottom - r.top).max(0) as u32,
        ))
    }
}

#[cfg(test)]
mod tests {
    /// 真机烟雾测试：需要物理显示器，默认忽略。
    /// `cargo test -- --ignored --nocapture` 打印各屏几何、缩放与抓屏耗时。
    /// 把抓到的画面存成 PNG 人眼看：`CHENOCR_SMOKE_OUT=路径 cargo test -- --ignored smoke_save`
    #[test]
    #[ignore]
    fn smoke_save() {
        crate::platform::init_process();
        let out = std::env::var("CHENOCR_SMOKE_OUT").unwrap();
        let shots = super::capture_all(true).unwrap();
        let (_, img) = &shots[0];
        let small = image::imageops::thumbnail(img, img.width() / 4, img.height() / 4);
        small.save(&out).unwrap();
        println!("saved {out}");
    }


    #[test]
    #[ignore]
    fn smoke_capture_all() {
        crate::platform::init_process();
        for _ in 0..3 {
            let started = std::time::Instant::now();
            let shots = super::capture_all(true).unwrap();
            for (info, img) in &shots {
                println!(
                    "{} {:?} scale={} img={}x{} work={:?}",
                    info.name,
                    info.bounds,
                    info.scale_factor,
                    img.width(),
                    img.height(),
                    info.work_area
                );
            }
            println!("capture_all {}ms", started.elapsed().as_millis());
        }
    }
}
