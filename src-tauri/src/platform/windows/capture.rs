//! 抓屏：截图开始那一下用 WGC（xcap，Apache-2.0；见 `capture_accurate`），其余（长截图一帧帧抓、
//! 按钮底下那一小块）用 GDI 从屏幕 DC 拷（见 `grab`）。录屏用 xcap 的 WGC 帧池。
//!
//! xcap 的 `x/y/width/height` 取自 `DEVMODEW`，是**物理像素**，正是我们要的坐标系。
//! 这些访问器每次都会走一遍 `EnumDisplaySettingsW`，所以只枚举一次就组装好 `MonitorInfo`。
//! 工作区（排除任务栏）xcap 不提供，用 `GetMonitorInfoW` 补。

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
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, SRCCOPY,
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
/// 长截图也走这里，不用 WGC（截图开始那一下由设置决定，见 `capture_all`）：
/// WGC 要一个 D3D 设备，xcap 把它放在进程级的静态变量里，第一次抓屏之后主进程就一直多占 80～170MB（显卡驱动的用户态内存），待机也不释放。
/// GDI 抓 4K 一屏 30ms 左右，比 WGC 慢十来毫秒。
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

/// 截图开始时抓全部屏幕。`accurate`：用 WGC（默认）；关掉用 GDI，省 80～170MB 内存。
///
/// 0.3.4 起全用 GDI，之后有用户反映：浏览器里开着设置弹窗时截图，偶尔弹窗"消失"了，截到的是它后面的
/// 页面。抓屏之前我们没有任何抢焦点的动作，弹窗不该自己关掉；怀疑是 GDI 从屏幕 DC 拷到了旧画面 ——
/// 浏览器用显卡直接往屏幕上送画面，绕开了 GDI 读的那一份。WGC 拿的是合成器给的画面，按理没有这个问题。
/// 这是推断，没有在 Windows 上复现证实过
pub fn capture_all(accurate: bool) -> AppResult<Vec<(MonitorInfo, RgbaImage)>> {
    let monitors = enumerate()?;
    let mut shots = Vec::with_capacity(monitors.len());
    for (monitor, info) in monitors {
        let image = if accurate {
            capture_accurate(&monitor).or_else(|err| {
                tracing::warn!("WGC 抓屏失败，改用 GDI：{err}");
                capture_one(&info)
            })?
        } else {
            capture_one(&info)?
        };
        shots.push((info, image));
    }
    Ok(shots)
}

/// WGC 抓一整块屏
fn capture_accurate(monitor: &Monitor) -> AppResult<RgbaImage> {
    let mut image = monitor.capture_image()?;
    // WGC 给的 alpha 没有语义（常年是 0），补成不透明：整屏直接复制 / 保存时不会变成透明图
    for px in image.as_mut().chunks_exact_mut(4) {
        px[3] = 255;
    }
    Ok(image)
}

pub fn capture_monitor(id: MonitorId) -> AppResult<RgbaImage> {
    let (_, info) = enumerate()?
        .into_iter()
        .find(|(_, info)| info.id == id)
        .ok_or_else(|| AppError::Capture(format!("显示器 {id} 已不存在")))?;
    capture_one(&info)
}

pub fn warm_up(accurate: bool) {
    let started = std::time::Instant::now();
    // 第一次抓要多花些时间：WGC 要建 D3D 设备，GDI 要等 DWM 准备回读。都是进程级的，抓一块屏就够；
    // 抓完的图随即释放
    let result = enumerate().and_then(|monitors| {
        let (monitor, info) = monitors
            .first()
            .ok_or_else(|| AppError::Capture("没有显示器".into()))?;
        if accurate {
            capture_accurate(monitor).map(|img| img.width())
        } else {
            capture_one(info).map(|img| img.width())
        }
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

/// 连续录屏（GIF / 视频、长截图用）：自己开一个 WGC 抓屏会话，画面有变化系统才给新帧。
///
/// 以前用 xcap 的录制：系统每来一帧，它都把**整块屏**从显卡拷回内存（每帧现建一张整屏大小的中转贴图、
/// 拷两三遍、逐像素换颜色顺序），4K 屏一帧 33MB，屏幕一动就是满帧率地拷，录屏时整机发卡。
/// 现在：新帧来了只记下来（不拷），到要用的那一拍才把**录制区域那一块**拷回来，中转贴图一直复用，
/// 一次拷完顺手换颜色顺序、补不透明。帧率按设置（每秒十几到几十次），区域多大拷多大。
/// drop 时停止。
pub struct ScreenRecorder {
    region: PhysicalRect,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// 帧池现在的大小（屏幕分辨率变了要跟着重建）
    pool_size: std::cell::Cell<SizeInt32>,
    winrt_device: IDirect3DDevice,
    arrived: std::sync::Arc<Arrived>,
    /// 最近用过的一帧（`latest` 取走的）：挪录制区域时直接从它拷出新位置，不用等画面变化
    last: Option<Direct3D11CaptureFrame>,
    /// 拷区域用的中转贴图（区域大小变了才重建）
    staging: std::cell::RefCell<Option<(ID3D11Texture2D, u32, u32)>>,
}

/// 系统给的新帧：只留最新的一帧（旧的马上还给帧池），录制线程到点来取
#[derive(Default)]
struct Arrived {
    frame: parking_lot::Mutex<Option<Direct3D11CaptureFrame>>,
    wake: parking_lot::Condvar,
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
        let probe = POINT {
            x: info.bounds.x + info.bounds.width as i32 / 2,
            y: info.bounds.y + info.bounds.height as i32 / 2,
        };
        // SAFETY: 纯查询
        let hmon = unsafe { MonitorFromPoint(probe, MONITOR_DEFAULTTONEAREST) };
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
        let dxgi: IDXGIDevice = device.cast()?;
        // SAFETY: dxgi 是刚建的设备
        let winrt_device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: hmon 是系统给的显示器句柄
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(hmon)? };
        let pool_size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_BUFFERS,
            pool_size,
        )?;
        let arrived = std::sync::Arc::new(Arrived::default());
        let sink = std::sync::Arc::downgrade(&arrived);
        pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |pool, _| {
                let (Some(pool), Some(arrived)) = (pool.as_ref(), sink.upgrade()) else {
                    return Ok(());
                };
                // 只记下来，不拷：拷贝留到录制线程真要用的那一拍
                if let Ok(frame) = pool.TryGetNextFrame() {
                    if let Some(old) = arrived.frame.lock().replace(frame) {
                        let _ = old.Close();
                    }
                    arrived.wake.notify_all();
                }
                Ok(())
            },
        ))?;
        let session = pool.CreateCaptureSession(&item)?;
        // 这几样老系统上没有，设不上不要紧（黄框、鼠标由我们自己画）
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(false);
        session.StartCapture()?;
        Ok(Self {
            region,
            device,
            context,
            pool,
            session,
            pool_size: std::cell::Cell::new(pool_size),
            winrt_device,
            arrived,
            last: None,
            staging: std::cell::RefCell::new(None),
        })
    }

    /// 取一帧新画面（只有 `region` 那一块，不透明 RGBA）。画面没变化时等到超时返回 None。
    pub fn next(&self, timeout: std::time::Duration) -> Option<RgbaImage> {
        let frame = self.wait_frame(std::time::Instant::now() + timeout)?;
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

    /// 等系统给一帧新画面（最多等到 `deadline`）
    fn wait_frame(&self, deadline: std::time::Instant) -> Option<Direct3D11CaptureFrame> {
        let mut slot = self.arrived.frame.lock();
        loop {
            if let Some(frame) = slot.take() {
                return Some(frame);
            }
            if self.arrived.wake.wait_until(&mut slot, deadline).timed_out() {
                return slot.take();
            }
        }
    }

    /// 把一帧里录制区域那一块拷回内存：BGRA → RGBA，alpha 补成 255（WGC 给的 alpha 没有语义）。
    fn copy_region(&self, frame: &Direct3D11CaptureFrame) -> Option<RgbaImage> {
        match self.try_copy_region(frame) {
            Ok(image) => image,
            Err(err) => {
                tracing::debug!("录屏拷帧失败：{err}");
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
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        // SAFETY: Surface 背后就是一张 D3D11 贴图
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: 查询贴图描述
        unsafe { texture.GetDesc(&mut desc) };
        let bounds = PhysicalRect::new(0, 0, desc.Width, desc.Height);
        let Some(r) = self.region.intersect(&bounds) else {
            return Ok(None);
        };
        let (w, h) = (r.width, r.height);
        let staging = self.staging_for(w, h, desc.Format)?;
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
            self.context.CopySubresourceRegion(
                &staging,
                0,
                0,
                0,
                0,
                &texture,
                0,
                Some(&src_box),
            );
            self.context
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
            self.context.Unmap(&staging, 0);
        }
        Ok(RgbaImage::from_raw(w, h, out))
    }

    /// 区域大小的中转贴图（大小不变就一直用同一张）
    fn staging_for(
        &self,
        w: u32,
        h: u32,
        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    ) -> windows::core::Result<ID3D11Texture2D> {
        let mut slot = self.staging.borrow_mut();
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
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut tex))? };
        let tex = tex.ok_or_else(windows::core::Error::empty)?;
        *slot = Some((tex.clone(), w, h));
        Ok(tex)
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
