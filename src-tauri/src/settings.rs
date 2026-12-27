//! 配置文件 `settings.json`（规格 07 §8）。
//!
//! - 人类可读，用户可手改；**不含任何密钥**（密钥在数据库 `secrets` 表，DPAPI 加密）
//! - 文件不存在或解析失败 → 用默认值并重写，不崩溃
//! - 缺字段用默认值补；未知字段原样保留（`extra`），向前兼容
//! - 写入走"临时文件 → fsync → 原子重命名"，防止断电写坏

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::error::AppResult;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub version: u32,
    pub general: GeneralSettings,
    pub appearance: AppearanceSettings,
    pub hotkeys: HotkeySettings,
    pub capture: CaptureSettings,
    pub longshot: LongshotSettings,
    pub ocr: OcrSettings,
    pub translate: TranslateSettings,
    pub clipboard: ClipboardSettings,
    pub sync: SyncSettings,
    pub update: UpdateSettings,
    pub network: NetworkSettings,
    pub ai: AiSettings,
    pub mcp: McpSettings,
    pub record: RecordSettings,
    #[serde(deserialize_with = "read_codes")]
    pub codes: CodeSettings,
    /// 老设置文件里没有这一节时不用 `Default`（那是给全新安装的，带存储上限），见 `StorageSettings::upgraded`
    #[serde(default = "StorageSettings::upgraded")]
    pub storage: StorageSettings,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 存储：定时自动清理（见 `cleanup`）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageSettings {
    /// 自动清理多少天以前的：0 = 不自动清理 | 7 | 15 | 30 | 90
    pub auto_clean_days: u32,
    /// 自动清理哪几类：clipboard | screenshots | ocr | logs
    pub auto_clean_targets: Vec<String>,
    /// 存储总量上限（GB）：0 = 不限。超过时定时清理从最旧的删起，删到上限的九成以下（见 `cleanup`）。
    /// 全新安装默认 10；已有的设置文件里没有这个字段（老版本升级上来）按 0：
    /// 不能一升级就替用户把攒了很久的截图、剪贴板删掉。所以字段级 default 是 0（u32 的默认），
    /// 和 `StorageSettings::default()` 里的 10 故意不一样
    #[serde(default)]
    pub max_total_gb: u32,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            auto_clean_days: 0,
            auto_clean_targets: vec!["clipboard".into(), "ocr".into(), "logs".into()],
            max_total_gb: 10,
            extra: Map::new(),
        }
    }
}

impl StorageSettings {
    /// 已有设置文件、但里面整个没有 `storage` 这一节（更老的版本）：同样不限总量
    pub fn upgraded() -> Self {
        Self {
            max_total_gb: 0,
            ..Self::default()
        }
    }
}

/// 录制视频（MP4）和 GIF。GIF 的帧率、录不录鼠标还在 `capture` 里（老设置），设置页一起放在"录制"下面。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordSettings {
    /// 视频分辨率上限：original = 按屏幕的物理像素（最长边最多 3840）| 1080p | 720p（装进 1920×1080 / 1280×720）
    pub resolution: String,
    /// 视频画质 10–100：决定码率，越低文件越小（见 `platform::VideoEncoding::bitrate`）
    pub quality: u32,
    /// 视频编码器：h264（哪里都能放）| hevc（H.265，文件小三四成，老设备放不了）
    pub codec: String,
    /// 系统声音和麦克风各存一条音轨（后期好分开调）。关着时录完混成一条（大多数播放器只放第一条）
    pub separate_audio_tracks: bool,
    /// GIF 分辨率上限：original（最长边最多 1600）| 1080p | 720p | 480p
    pub gif_resolution: String,
    /// GIF 循环播放（关掉 = 放一遍停在最后一帧）
    pub gif_loop: bool,
    /// 视频帧率：15 / 24 / 30 / 60
    pub fps: u32,
    /// 录系统声音（电脑里正在放的声音）
    pub system_audio: bool,
    /// 录麦克风
    pub microphone: bool,
    /// 摄像头画面叠在角落里（圆形）
    pub camera: bool,
    /// 摄像头画面放在哪个角：top-left | top-right | bottom-left | bottom-right
    pub camera_position: String,
    /// 摄像头画面的直径占录制区域短边的比例：small | medium | large
    pub camera_size: String,
    /// 视频最长录多少秒
    pub max_seconds: u32,
    /// 录完先打开剪辑窗口（掐头去尾、改速度），再保存。GIF 和视频都管
    pub edit_before_save: bool,
    /// 录成什么：mp4 | gif | apng（截图工具条点「录制」后，录制栏最左边选）
    pub format: String,
    /// 鼠标轨迹的颜色 #rrggbb；空 = 不画轨迹
    pub trail_color: String,
    /// 点击时那一圈涟漪的颜色 #rrggbb；空 = 不画
    pub click_color: String,
    /// 指针底下垫一个高亮圆
    pub mouse_highlight: bool,
    /// 按着鼠标键时在指针旁标出是哪个键
    pub mouse_buttons: bool,
    /// 滚动时在指针旁画上下箭头
    pub mouse_scroll: bool,
    /// 录制时把按下的键显示在画面下面的角落
    pub keystrokes: bool,
    /// 动图（GIF / APNG）底下画进度条或播放时间：off | bar | time
    pub progress: String,
    /// 点开始后倒数几秒再录（0 = 马上录）
    pub countdown: u32,
    /// 摄像头画面左上角在选区里的位置（占选区宽高的比例）；None = 选区左下角
    pub camera_at: Option<[f64; 2]>,
    /// 摄像头画面的形状：circle | square | rounded
    pub camera_shape: String,
    /// 摄像头画面的大小（逻辑像素，正方形的边长 / 圆的直径）
    pub camera_px: u32,
    /// 效果的细节（鼠标轨迹多长、按键显示多大、高亮多大……）
    pub effects: RecordEffects,
    /// 录制时工具条自动藏起来，鼠标移到它那儿再出来
    pub auto_hide_toolbar: bool,
    /// 导出完成后提示一下
    pub notify_done: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 录制效果的细节（截图工具条「录制」→ 录制栏的「效果设置」）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordEffects {
    /// 鼠标轨迹留多久（毫秒）
    pub trail_ms: u32,
    /// 按键显示的高度（逻辑像素）
    pub keyboard_px: u32,
    /// 按键显示的底色 / 字色（#rrggbb 或 #rrggbbaa）
    pub keyboard_bg: String,
    pub keyboard_fg: String,
    /// 指针高亮圆的半径（逻辑像素）和颜色（#rrggbbaa）
    pub highlight_radius: u32,
    pub highlight_color: String,
    /// 进度条 / 播放时间的颜色
    pub progress_color: String,
}

impl Default for RecordEffects {
    fn default() -> Self {
        Self {
            trail_ms: 500,
            keyboard_px: 44,
            keyboard_bg: "#000000cc".into(),
            keyboard_fg: "#ffffff".into(),
            highlight_radius: 40,
            highlight_color: "#ffff0080".into(),
            progress_color: "#0b5cff".into(),
        }
    }
}

/// `#rrggbb` / `#rrggbbaa` → RGBA；写错了用 `fallback`
pub fn parse_color(s: &str, fallback: [u8; 4]) -> [u8; 4] {
    let h = s.trim().trim_start_matches('#');
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => match (byte(0), byte(2), byte(4)) {
            (Some(r), Some(g), Some(b)) => [r, g, b, 255],
            _ => fallback,
        },
        8 => match (byte(0), byte(2), byte(4), byte(6)) {
            (Some(r), Some(g), Some(b), Some(a)) => [r, g, b, a],
            _ => fallback,
        },
        _ => fallback,
    }
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self {
            resolution: "1080p".into(),
            quality: crate::platform::VideoEncoding::default().quality,
            codec: "h264".into(),
            separate_audio_tracks: false,
            gif_resolution: "720p".into(),
            gif_loop: true,
            fps: 30,
            system_audio: false,
            microphone: false,
            camera: false,
            camera_position: "bottom-right".into(),
            camera_size: "medium".into(),
            max_seconds: Self::MAX_VIDEO_SECONDS,
            edit_before_save: false,
            format: "mp4".into(),
            trail_color: String::new(),
            click_color: "#ff3b30".into(),
            mouse_highlight: false,
            mouse_buttons: false,
            mouse_scroll: false,
            keystrokes: false,
            progress: "off".into(),
            countdown: 0,
            camera_at: None,
            camera_shape: "circle".into(),
            camera_px: 150,
            effects: RecordEffects::default(),
            auto_hide_toolbar: false,
            notify_done: true,
            extra: Map::new(),
        }
    }
}

impl RecordSettings {
    pub const MAX_VIDEO_SECONDS: u32 = 60 * 60;

    fn sanitize(&mut self) {
        if !matches!(self.resolution.as_str(), "original" | "1080p" | "720p") {
            self.resolution = "1080p".into();
        }
        self.quality = self.quality.clamp(10, 100);
        if !matches!(self.codec.as_str(), "h264" | "hevc") {
            self.codec = "h264".into();
        }
        if !matches!(
            self.gif_resolution.as_str(),
            "original" | "1080p" | "720p" | "480p"
        ) {
            self.gif_resolution = "720p".into();
        }
        if !matches!(self.fps, 15 | 24 | 30 | 60) {
            self.fps = 30;
        }
        if !matches!(
            self.camera_position.as_str(),
            "top-left" | "top-right" | "bottom-left" | "bottom-right"
        ) {
            self.camera_position = "bottom-right".into();
        }
        if !matches!(self.camera_size.as_str(), "small" | "medium" | "large") {
            self.camera_size = "medium".into();
        }
        self.max_seconds = self.max_seconds.clamp(10, Self::MAX_VIDEO_SECONDS);
        if !matches!(self.format.as_str(), "mp4" | "gif" | "apng") {
            self.format = "mp4".into();
        }
        if !matches!(self.progress.as_str(), "off" | "bar" | "time") {
            self.progress = "off".into();
        }
        if !matches!(self.camera_shape.as_str(), "circle" | "square" | "rounded") {
            self.camera_shape = "circle".into();
        }
        self.countdown = self.countdown.min(10);
        self.camera_px = self.camera_px.clamp(60, 480);
        self.camera_at = self
            .camera_at
            .map(|[x, y]| [x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]);
        let e = &mut self.effects;
        e.trail_ms = e.trail_ms.clamp(100, 3000);
        e.keyboard_px = e.keyboard_px.clamp(20, 120);
        e.highlight_radius = e.highlight_radius.clamp(10, 120);
    }
}

/// 给 AI 工具用的 MCP 服务（Claude、Cursor 之类接上后能搜剪贴板、整理分组、查识字记录）。只在本机。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct McpSettings {
    pub enabled: bool,
    pub port: u16,
    /// 允许 AI 往剪贴板里加内容、建分组、把内容放进分组（关掉就只能查）
    pub allow_write: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 47390,
            allow_write: true,
            extra: Map::new(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            general: Default::default(),
            appearance: Default::default(),
            hotkeys: Default::default(),
            capture: Default::default(),
            longshot: Default::default(),
            ocr: Default::default(),
            translate: Default::default(),
            clipboard: Default::default(),
            sync: Default::default(),
            update: Default::default(),
            network: Default::default(),
            ai: Default::default(),
            mcp: Default::default(),
            record: Default::default(),
            codes: Default::default(),
            storage: Default::default(),
            extra: Map::new(),
        }
    }
}

/// 验证码：光标在验证码输入框里时，旁边弹出的小条（收到的短信 / 邮件验证码、两步验证）。
/// 「自动复制短信验证码」「打码显示」「到时自动删」那几项还在 `clipboard` 里（老位置，只是设置页挪了地方）。
/// 两步验证的密钥、名称在数据库里，不在这里
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CodeSettings {
    /// 总开关：在输入框旁边提示验证码。关了照旧进剪贴板，只是不弹小条
    pub hint_enabled: bool,
    /// 提示短信里的验证码（iPhone 转发到这台 Mac 的、手机发来的、别的电脑同步来的短信）
    pub hint_sms: bool,
    /// 提示邮件里的验证码（自己连着邮箱读到的、别的电脑同步来的邮件）
    pub hint_mail: bool,
    /// 提示两步验证的验证码
    pub hint_totp: bool,
    /// 小条上先用星号盖住，点眼睛才显示
    pub hint_mask: bool,
    /// 鼠标停在输入框上（没点进去）也提示
    pub hint_hover: bool,
    /// 不提示的网站 / 程序，都是小写；新加的在最后
    pub blocked_sites: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for CodeSettings {
    fn default() -> Self {
        Self {
            hint_enabled: true,
            hint_sms: hint_sms_by_default(crate::platform::os_major()),
            hint_mail: true,
            hint_totp: true,
            hint_mask: true,
            hint_hover: true,
            blocked_sites: Vec::new(),
            extra: Map::new(),
        }
    }
}

/// 短信验证码默认提不提示。macOS 26 起系统自己会在各个程序的输入框旁边弹，两个一起弹就重了，默认让给系统；
/// 更早的 macOS 和 Windows 上默认开。`os_major` 见 [`crate::platform::os_major`]：不是 macOS 给 0，
/// 用旧 SDK 编出来的在 macOS 26 上问到的是 16
fn hint_sms_by_default(os_major: isize) -> bool {
    os_major < 16
}

/// 读「验证码」这一节。短信和邮件以前合用一个开关 `hintReceived`：它是什么，拆开的两个就都是什么；
/// 文件里已经有新开关的听新开关的。要在读的时候换，不能等到 `sanitized`：那时没写的已经补成默认值，
/// 分不出是不是用户自己选的。换完就删掉，之后存的配置里不再有它
fn read_codes<'de, D: Deserializer<'de>>(from: D) -> Result<CodeSettings, D::Error> {
    let mut map = Map::<String, Value>::deserialize(from)?;
    if let Some(Value::Bool(old)) = map.remove("hintReceived") {
        for key in ["hintSms", "hintMail"] {
            map.entry(key).or_insert(Value::Bool(old));
        }
    }
    serde_json::from_value(Value::Object(map)).map_err(serde::de::Error::custom)
}

/// 「不提示的网站」最多记多少个
const MAX_BLOCKED_SITES: usize = 200;

impl CodeSettings {
    fn sanitize(&mut self) {
        let mut sites: Vec<String> = Vec::new();
        for site in self.blocked_sites.drain(..) {
            let site = site.trim().to_lowercase();
            if !site.is_empty() && !sites.contains(&site) {
                sites.push(site);
            }
        }
        // 超了丢最早加的：丢最新的话，用户刚点的「这个网站不再提示」等于没点
        let excess = sites.len().saturating_sub(MAX_BLOCKED_SITES);
        sites.drain(..excess);
        self.blocked_sites = sites;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NetworkSettings {
    /// system = 跟随系统代理（含 HTTP_PROXY 等环境变量）| none = 直连 | custom = 用下面的地址
    pub proxy_mode: String,
    /// http://127.0.0.1:7890 或 socks5://127.0.0.1:7891；不写协议按 http
    pub proxy_url: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            proxy_mode: "system".into(),
            proxy_url: String::new(),
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneralSettings {
    pub language: String,
    pub auto_start: bool,
    pub close_to_tray: bool,
    /// 完全离线：禁用翻译等所有联网功能
    pub offline_mode: bool,
    /// 看过（或跳过了）首次启动引导。全新安装是 false；升级上来的老用户在 `Settings::load` 里直接置 true
    pub onboarded: bool,
    /// 普通鼠标滚轮的平滑滚动（只有 macOS 用：系统的网页视图对滚轮没有任何平滑，Windows 上浏览器自带）。
    /// 触控板、已经装了平滑滚动软件的鼠标不受影响
    pub smooth_scroll: bool,
    /// 平滑滚动的速度（百分比，50–200）
    pub scroll_speed: u32,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            language: "system".into(),
            auto_start: false,
            close_to_tray: true,
            offline_mode: false,
            onboarded: false,
            smooth_scroll: true,
            scroll_speed: 100,
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AppearanceSettings {
    /// system | light | dark
    pub theme: String,
    /// auto | on | off
    pub glass_effect: String,
    /// 软件图标的配色，见 `APP_ICONS`
    pub app_icon: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 软件图标的几款配色。default = 跟着安装包里的默认图标走（以后换了默认款也跟着换），其余是指定某一款
pub const APP_ICONS: [&str; 9] = [
    "default", "blue", "black", "white", "classic", "orange", "pink", "gray", "wine",
];

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            glass_effect: "auto".into(),
            app_icon: "default".into(),
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HotkeySettings {
    pub capture: String,
    pub longshot: String,
    pub ocr: String,
    pub clipboard: String,
    pub translate: String,
    /// 瞬间截屏：按下即抓整个桌面（带鼠标指针）
    pub instant: String,
    /// 打开 AI 对话窗口（默认不设）
    pub ai: String,
    /// 把剪贴板里的图贴到屏幕上（默认不设）
    pub pin_clipboard: String,
    /// 输入翻译：弹出翻译面板，自己打字翻（默认不设）
    pub input_translate: String,
    /// 顺序粘贴：粘贴队列里的下一条（面板里多选后点"顺序粘贴"排的队，默认不设）
    pub paste_next: String,
    /// 开始 / 停止录制。只在录制框在屏幕上时占用，平时不注册（见 `hotkeys::register_all`）
    pub record: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for HotkeySettings {
    fn default() -> Self {
        // 每个平台一套（Windows：F1 / F2 / F3；macOS：⌥1 / ⌥2 / ⌥3）
        let keys = crate::platform::default_hotkeys();
        Self {
            capture: keys.capture.into(),
            longshot: keys.longshot.into(),
            ocr: keys.ocr.into(),
            clipboard: keys.clipboard.into(),
            translate: keys.translate.into(),
            instant: keys.instant.into(),
            ai: String::new(),
            pin_clipboard: String::new(),
            input_translate: keys.input_translate.into(),
            paste_next: String::new(),
            record: keys.record.into(),
            extra: Map::new(),
        }
    }
}

const DEFAULT_FILE_NAME: &str = "DATO OCR_{yyyy}{MM}{dd}_{HH}{mm}{ss}";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CaptureSettings {
    /// 普通截图的屏幕压暗（0 = 不压暗）
    pub mask_opacity: f64,
    /// 截图识字（F3）的屏幕压暗，默认不压暗：要看清字
    pub ocr_mask_opacity: f64,
    /// 截图识字：框好就直接出识字结果，不用再按 Enter
    pub ocr_instant: bool,
    /// 瞬间截屏之后：select = 照常框选 | copy = 直接复制整屏 | save = 直接保存整屏
    pub instant_action: String,
    /// 瞬间截屏把鼠标指针也画进去
    pub instant_cursor: bool,
    /// Windows：截图开始那一下用 WGC 抓（画面一定是当下的；截图后几分钟内多占 80～170MB 内存，闲置释放）；关掉用 GDI。macOS 上没用
    pub accurate_grab: bool,
    /// GIF 录制的帧率（默认 10：GIF 帧率高了文件涨得快，屏幕操作 10 帧足够顺）
    pub gif_fps: u32,
    /// GIF 录制把鼠标指针也录进去
    pub gif_cursor: bool,
    /// 普通截图的选区框样式
    pub frame: FrameStyle,
    /// 截图识字（F3）的选区框样式，默认白色圆角
    pub ocr_frame: FrameStyle,
    pub show_magnifier: bool,
    /// hex | rgb | hsl
    pub color_format: String,
    pub detect_windows: bool,
    pub detect_child_windows: bool,
    /// 窗口里的元素框到多细：block = 只框大块（表格、面板、工具栏）| element = 连单元格、按钮都框
    pub element_level: String,
    /// 截图时自动找出画面里的二维码 / 条码，码中间放个小图标，鼠标移上去看内容
    pub auto_scan_codes: bool,
    /// 识别出的表格 / 公式盖在原处之后，原图怎么看：side = 直接摆在选区左边（放不下就右边）| toggle = 上方小条上点按钮切换
    pub inplace_original: String,
    /// 录屏（录制准备）时选区框的拖柄，和截图的分开设：bar | halfBar（默认，不挡要录的画面）| dot
    pub record_handles: String,
    pub snap_threshold: u32,
    /// none（默认，右键什么都不做）| exit | cancelSelection
    pub right_click: String,
    /// 截图工具条三组按钮各自从左到右的顺序（设置里拖动图标调整）：绘制工具
    pub toolbar_tools: Vec<String>,
    /// 识字、翻译、问 AI、长截图、GIF 那一组
    pub toolbar_actions: Vec<String>,
    /// 最右边那一组
    pub toolbar_order: Vec<String>,
    /// 工具条上隐藏的按钮（设置里点图标切换；完成、取消不能藏）
    pub toolbar_hidden: Vec<String>,
    /// 按钮组：几个按钮合成工具条上的一个，点一下弹出二级工具条。组在上面的顺序里写作 `group:组名`，
    /// 组里的按钮不再单独出现在顺序里。旧版没有这个字段，先留空，迁移时再按原先的顺序补。
    #[serde(default)]
    pub toolbar_groups: Vec<ToolbarGroup>,
    /// 截图工具条的样子：glass = 半透明 | frosted = 磨砂玻璃 | flat = 扁平（默认）
    pub toolbar_style: String,
    /// copy | copyAndSave
    pub finish_action: String,
    pub save_to_library: bool,
    /// None = 图片\DATO OCR
    pub save_directory: Option<String>,
    pub file_name_template: String,
    /// png | jpg
    pub image_format: String,
    pub jpg_quality: u8,
    /// 截图和编辑器的默认打码档位。工具条可为当前图片临时换档。
    pub redact_level: String,
    pub redact_profiles: RedactProfiles,
    /// 旧版只有一套类别，读入后并到中档。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redact_kinds: Option<Vec<String>>,
    /// 多选框拼图：框和框之间空出来的地方怎么填
    pub collage: CollageSettings,
    /// 截图上传（自定义 HTTP 图床）；令牌不在这里，在密钥表里（见 upload.rs）
    pub upload: crate::upload::UploadSettings,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 多选框拼图（同一次截图里连着框好几块，完成时拼成一张）。只有一个框时这几项都不起作用
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CollageSettings {
    /// 框和框之间空出来的地方：transparent = 透明 | color = 用下面的底色
    pub fill: String,
    /// 底色 #RRGGBB
    pub color: String,
    /// 四周多留一圈（逻辑像素，0–64），颜色和空处一样
    pub padding: u32,
}

impl Default for CollageSettings {
    fn default() -> Self {
        Self {
            fill: "transparent".into(),
            color: "#FFFFFF".into(),
            padding: 0,
        }
    }
}

impl CollageSettings {
    /// 截图时拼图条上的当前值跟着完成请求一起传过来，用之前也要过一遍，所以是 pub
    pub fn sanitize(&mut self) {
        if !matches!(self.fill.as_str(), "transparent" | "color") {
            self.fill = "transparent".into();
        }
        let hex = self.color.strip_prefix('#').unwrap_or("");
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            self.color = "#FFFFFF".into();
        }
        self.padding = self.padding.min(64);
    }

    /// 空处填的颜色。透明 = 白色、alpha 0：不认透明的程序（和 JPG）看到的是白底，不是黑的
    pub fn rgba(&self) -> [u8; 4] {
        const CLEAR: [u8; 4] = [255, 255, 255, 0];
        if self.fill != "color" {
            return CLEAR;
        }
        match u32::from_str_radix(self.color.trim_start_matches('#'), 16) {
            Ok(rgb) => [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255],
            Err(_) => [255; 4],
        }
    }
}

/// 自动打码认识的几类敏感内容（和前端 redact.ts 的 REDACT_KINDS 一致）
pub const REDACT_KINDS: [&str; 11] = [
    "avatar", "nickname", "preview", "phone", "email", "idCard", "bankCard", "ipv4", "secret", "url", "message",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RedactProfiles {
    pub low: Vec<String>,
    pub medium: Vec<String>,
    pub high: Vec<String>,
}

impl Default for RedactProfiles {
    fn default() -> Self {
        Self {
            low: owned(&["avatar", "nickname", "preview"]),
            medium: owned(&["avatar", "nickname", "preview", "phone", "email", "idCard", "bankCard", "ipv4", "secret"]),
            high: owned(&REDACT_KINDS),
        }
    }
}

impl RedactProfiles {
    fn sanitize(&mut self, legacy: Option<Vec<String>>, chat_was_optional: bool) {
        if let Some(mut kinds) = legacy {
            // 旧版默认会整段遮住聊天。默认中档保留正文，高档仍能遮住整段。
            // 用户曾明确取消聊天、只勾部分字段或全关的，继续尊重原选择。
            let old = ["phone", "email", "idCard", "bankCard", "ipv4", "secret"];
            let has_chat = kinds.iter().any(|k| k == "chat");
            let was_default = old.iter().all(|key| kinds.iter().any(|k| k == key))
                && (has_chat || !chat_was_optional);
            if !was_default {
                if has_chat {
                    kinds.extend(owned(&["avatar", "nickname", "preview", "message"]));
                }
                self.medium = kinds;
            }
        }
        for profile in [&mut self.low, &mut self.medium, &mut self.high] {
            let mut seen = Vec::new();
            profile.retain(|kind| {
                if !REDACT_KINDS.contains(&kind.as_str()) || seen.contains(kind) {
                    return false;
                }
                seen.push(kind.clone());
                true
            });
        }
    }
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            mask_opacity: 0.4,
            ocr_mask_opacity: 0.2,
            ocr_instant: true,
            instant_action: "select".into(),
            instant_cursor: true,
            accurate_grab: true,
            gif_fps: 10,
            gif_cursor: true,
            frame: FrameStyle::default(),
            ocr_frame: FrameStyle {
                color: "#FFFFFF".into(),
                width: 3.0,
                style: "corners".into(),
                radius: 24,
                ..FrameStyle::default()
            },
            show_magnifier: true,
            color_format: "hex".into(),
            detect_windows: true,
            detect_child_windows: true,
            element_level: "element".into(),
            auto_scan_codes: true,
            inplace_original: "side".into(),
            record_handles: "halfBar".into(),
            snap_threshold: 8,
            right_click: "none".into(),
            toolbar_tools: owned(&DEFAULT_TOOLS),
            toolbar_actions: owned(&DEFAULT_ACTIONS),
            toolbar_groups: default_groups(),
            toolbar_order: owned(&TOOLBAR_ORDER),
            toolbar_hidden: Vec::new(),
            toolbar_style: "flat".into(),
            finish_action: "copy".into(),
            save_to_library: true,
            save_directory: None,
            file_name_template: DEFAULT_FILE_NAME.into(),
            image_format: "png".into(),
            jpg_quality: 92,
            redact_level: "medium".into(),
            redact_profiles: RedactProfiles::default(),
            redact_kinds: None,
            collage: CollageSettings::default(),
            upload: crate::upload::UploadSettings::default(),
            extra: Map::new(),
        }
    }
}

/// 所有绘制工具。校验和补全用户顺序用完整列表，不能用收起的默认布局。
pub const TOOLBAR_TOOLS: [&str; 12] = [
    "rect",
    "ellipse",
    "arrow",
    "pen",
    "highlight",
    "counter",
    "mosaic",
    "text",
    "measure",
    "watermark",
    "template",
    "eraser",
];
/// 自动打码（redact）以前也在这一组，现在在「马赛克」的二级菜单里（见 `migrate_redact_into_mosaic`）。
/// collage：多选框拼图，老用户的工具条上由 `fix_order` 插到「录制」前面
pub const TOOLBAR_ACTIONS: [&str; 9] = [
    "ocr",
    "translate",
    "qr",
    "table",
    "formula",
    "ai",
    "longshot",
    "collage",
    "record",
];
/// upload：上传到图床并复制链接（没设置上传接口时工具条上不显示）
pub const TOOLBAR_ORDER: [&str; 6] = ["undo", "save", "upload", "pin", "cancel", "done"];
/// 新装和「恢复默认顺序」的第一排，与前端 DEFAULT_TOOLS 一致。
const DEFAULT_TOOLS: [&str; 8] = [
    "rect", "ellipse", "arrow", "pen", "group:markers", "mosaic", "text", "eraser",
];
/// 新装时中间那一组的顺序（二维码、表格、公式在「识别」组里）。和前端 types.ts 的 MID_ACTIONS 一致，要改一起改：
/// 不一致的话设置页的「恢复默认顺序」会一直显示成改过
const DEFAULT_ACTIONS: [&str; 7] = [
    "ocr",
    "translate",
    "group:recognize",
    "ai",
    "longshot",
    "collage",
    "record",
];
/// 顺序里按钮组的写法：`group:组名`
pub const GROUP_PREFIX: &str = "group:";

/// 工具条上的一个按钮组
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolbarGroup {
    pub id: String,
    /// 用户起的名字；空 = 按组名用内置的叫法（recognize → 识别）
    pub name: String,
    pub items: Vec<String>,
}

fn recognize_group() -> ToolbarGroup {
    ToolbarGroup {
        id: "recognize".into(),
        name: String::new(),
        items: owned(&["qr", "table", "formula"]),
    }
}

fn default_groups() -> Vec<ToolbarGroup> {
    vec![
        recognize_group(),
        ToolbarGroup {
            id: "markers".into(),
            name: String::new(),
            items: owned(&["highlight", "counter", "measure", "watermark", "template"]),
        },
    ]
}

/// 按钮组理顺：组名不重复、组里只放绘制工具或中间那组的按钮（同一类）、一个按钮只在一个组里，
/// 空组去掉。然后两组顺序里：组里的按钮拿掉，组按 `group:组名` 出现，缺的补上。
fn fix_toolbar(c: &mut CaptureSettings) {
    let mut taken: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    c.toolbar_groups.retain_mut(|g| {
        g.id = g.id.trim().to_string();
        if g.id.is_empty() || g.id.contains(':') || ids.contains(&g.id) {
            return false;
        }
        let tools = g
            .items
            .first()
            .is_some_and(|i| TOOLBAR_TOOLS.contains(&i.as_str()));
        let category: &[&str] = if tools {
            &TOOLBAR_TOOLS
        } else {
            &TOOLBAR_ACTIONS
        };
        g.items.retain(|i| {
            let ok = category.contains(&i.as_str()) && !taken.contains(i);
            if ok {
                taken.push(i.clone());
            }
            ok
        });
        if g.items.is_empty() {
            return false;
        }
        ids.push(g.id.clone());
        true
    });
    // 完整的顺序：按内置顺序走，碰到组里的按钮就换成那个组（组排在它第一个按钮原来的位置）
    let canonical = |all: &[&str]| {
        let mut out: Vec<String> = Vec::new();
        for id in all {
            let item = match c
                .toolbar_groups
                .iter()
                .find(|g| g.items.iter().any(|i| i == id))
            {
                Some(g) => format!("{GROUP_PREFIX}{}", g.id),
                None => (*id).to_string(),
            };
            if !out.contains(&item) {
                out.push(item);
            }
        }
        out
    };
    let tools = canonical(&TOOLBAR_TOOLS);
    let actions = canonical(&TOOLBAR_ACTIONS);
    let tool_refs: Vec<&str> = tools.iter().map(String::as_str).collect();
    let action_refs: Vec<&str> = actions.iter().map(String::as_str).collect();
    fix_order(&mut c.toolbar_tools, &tool_refs);
    fix_order(&mut c.toolbar_actions, &action_refs);
    fix_order(&mut c.toolbar_order, &TOOLBAR_ORDER);
    c.toolbar_hidden.retain(|id| {
        (tools.contains(id)
            || actions.contains(id)
            || taken.contains(id)
            || TOOLBAR_ORDER.contains(&id.as_str()))
            && id != "done"
            && id != "cancel"
    });
    c.toolbar_hidden.dedup();
}

/// 一次性：二维码、表格、公式合成「识别」组，放在原来二维码的位置
fn migrate_recognize_group(c: &mut CaptureSettings) {
    if c.extra
        .insert("toolbarGroupsV1".into(), Value::Bool(true))
        .is_some()
        || !c.toolbar_groups.is_empty()
    {
        return;
    }
    let items = ["qr", "table", "formula"];
    let pos = c
        .toolbar_actions
        .iter()
        .position(|i| items.contains(&i.as_str()))
        .unwrap_or(c.toolbar_actions.len());
    c.toolbar_actions.retain(|i| !items.contains(&i.as_str()));
    c.toolbar_actions.insert(
        pos.min(c.toolbar_actions.len()),
        format!("{GROUP_PREFIX}recognize"),
    );
    // 没有保存过绘制工具顺序的配置，会收到带有 group:markers 的新默认顺序。
    // 已有的旧顺序只迁移识别组，不能把用户排好的绘制工具收起来。
    c.toolbar_groups = if c.toolbar_tools == DEFAULT_TOOLS {
        default_groups()
    } else {
        vec![recognize_group()]
    };
}

/// 老版本工具条上「录制 GIF」「录制视频」是两个按钮，现在合成一个「录制」（格式在录制栏里选）：
/// 顺序里、按钮组里第一个出现的换成「录制」，另一个去掉；两个都藏起来了才藏「录制」
fn migrate_record_action(c: &mut CaptureSettings) {
    let old = |id: &String| id == "gif" || id == "video";
    let mut placed = false;
    let mut swap = |list: &mut Vec<String>| {
        let mut out = Vec::with_capacity(list.len());
        for id in list.drain(..) {
            if old(&id) {
                if !placed {
                    placed = true;
                    out.push("record".into());
                }
            } else {
                out.push(id);
            }
        }
        *list = out;
    };
    swap(&mut c.toolbar_actions);
    swap(&mut c.toolbar_order);
    for g in &mut c.toolbar_groups {
        swap(&mut g.items);
    }
    let both_hidden = ["gif", "video"]
        .iter()
        .all(|id| c.toolbar_hidden.iter().any(|h| h == id));
    c.toolbar_hidden.retain(|h| !old(h));
    if both_hidden && !c.toolbar_hidden.iter().any(|h| h == "record") {
        c.toolbar_hidden.push("record".into());
    }
}

/// 一次性：「自动打码」不再是单独的按钮，并进「马赛克」的二级菜单。以前藏了马赛克、但自动打码还露着的，
/// 把马赛克放出来，不然这个功能就找不到了。顺序里、按钮组里、藏起来的名单里剩下的 redact 由 `fix_toolbar` 清掉。
/// 工具条上从来没有过自动打码的（线上的 0.3.5 就没有），藏着的马赛克照旧藏着
fn migrate_redact_into_mosaic(c: &mut CaptureSettings) {
    if c.extra
        .insert("redactInMosaicV1".into(), Value::Bool(true))
        .is_some()
    {
        return;
    }
    let had_redact = c
        .toolbar_actions
        .iter()
        .chain(c.toolbar_groups.iter().flat_map(|g| &g.items))
        .any(|id| id == "redact");
    if had_redact && !c.toolbar_hidden.iter().any(|h| h == "redact") {
        c.toolbar_hidden.retain(|h| h != "mosaic");
    }
}

fn owned(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| (*s).into()).collect()
}

/// 顺序里每个按钮正好出现一次：不认识的、重复的去掉，缺的（新版本加的按钮）插到默认顺序里排在它
/// 后面、用户这边也有的那个按钮前面，后面没有就放最后。用户自己排过的顺序保留，不因为加了新按钮就整个恢复默认。
fn fix_order(order: &mut Vec<String>, all: &[&str]) {
    let mut kept: Vec<String> = Vec::with_capacity(all.len());
    for id in order.iter() {
        if all.contains(&id.as_str()) && !kept.contains(id) {
            kept.push(id.clone());
        }
    }
    for (i, id) in all.iter().enumerate().rev() {
        if kept.iter().any(|k| k == id) {
            continue;
        }
        let before = all[i + 1..]
            .iter()
            .find_map(|next| kept.iter().position(|k| k == next));
        kept.insert(before.unwrap_or(kept.len()), (*id).to_string());
    }
    *order = kept;
}

/// 截图选区框的样式。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct FrameStyle {
    /// `accent` = 跟随系统主题色，否则为 #RRGGBB
    pub color: String,
    /// 线宽（逻辑像素）
    pub width: f64,
    /// solid | dashed | dotted | corners（只画四个角）
    pub style: String,
    /// 圆角（逻辑像素）。只影响框的样子，截下来的图仍是矩形
    pub radius: u32,
    /// 四条边中间的拖柄：bar = 小圆条 | halfBar = 半圆条（只露出框外的那一半，不挡选区里的内容）
    /// | dot = 小圆点（四个角一直是圆点，半圆条时也只露出框外的部分）
    pub handles: String,
}

impl Default for FrameStyle {
    fn default() -> Self {
        Self {
            color: "accent".into(),
            width: 3.0,
            style: "solid".into(),
            radius: 0,
            handles: "bar".into(),
        }
    }
}

impl FrameStyle {
    fn sanitize(&mut self) {
        self.width = self.width.clamp(1.0, 6.0);
        self.radius = self.radius.min(32);
        if !matches!(
            self.style.as_str(),
            "solid" | "dashed" | "dotted" | "corners"
        ) {
            self.style = "solid".into();
        }
        if !matches!(self.handles.as_str(), "bar" | "halfBar" | "dot") {
            self.handles = "bar".into();
        }
        let hex = self.color.strip_prefix('#').unwrap_or("");
        let valid_hex = hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit());
        if self.color != "accent" && !valid_hex {
            self.color = "accent".into();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LongshotSettings {
    pub scroll_debounce_ms: u64,
    pub max_height: u32,
    pub detect_fixed_header: bool,
    /// 进入长截图后自动往下滚（默认关：有的页面不接受模拟滚轮，手动滚最稳）。
    /// 关着时提示条上的按钮仍可临时开一次
    pub auto_scroll: bool,
    /// 自动滚动的速度：slow | medium | fast
    pub auto_scroll_speed: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for LongshotSettings {
    fn default() -> Self {
        Self {
            scroll_debounce_ms: 160,
            max_height: 32_000,
            detect_fixed_header: true,
            auto_scroll: false,
            auto_scroll_speed: "medium".into(),
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OcrSettings {
    /// rapid | paddle | system
    pub engine: String,
    /// 0 = 永不回收
    pub idle_timeout_minutes: u32,
    pub keep_line_breaks: bool,
    /// 识别完自动把文字复制到剪贴板
    pub auto_copy: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for OcrSettings {
    fn default() -> Self {
        Self {
            engine: "rapid".into(),
            idle_timeout_minutes: 5,
            keep_line_breaks: false,
            auto_copy: true,
            extra: Map::new(),
        }
    }
}

/// AI 对话（OpenAI 兼容接口 / Anthropic 接口）。密钥不在这里，在数据库 secrets 表（DPAPI 加密）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AiSettings {
    pub providers: Vec<AiProvider>,
    /// 默认模型，格式 `服务商id/模型名`；空 = 第一个可用的
    pub default_model: String,
    /// 识别表格 / 公式（AI 看图）用的模型，格式同上；空 = 跟默认模型一样。看图认表格、公式不需要大模型，
    /// 单独选个快的，几秒就认完（大模型经中转常要十几二十秒）
    pub vision_model: String,
    pub system_prompt: String,
    pub temperature: f64,
    /// 0 = 用服务商的默认值
    pub max_tokens: u32,
    /// 思考深度：auto = 不指定（模型自己的默认）| low | medium | high | max
    pub thinking: String,
    /// 快捷提问。`{text}` 换成上下文文字（选中的字 / 识字结果）
    pub quick_prompts: Vec<QuickPrompt>,
    pub panel: AiPanelStyle,
    /// 对话自动存进历史（独立窗口里能翻、能接着聊）。关掉只是不再存，已经存的不删
    pub save_history: bool,
    /// 历史对话留多少天（按最后聊的时间算），0 = 一直留着。定时清理里按它删
    pub history_days: u32,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AiProvider {
    pub id: String,
    pub name: String,
    /// openai = OpenAI 兼容（OpenAI / DeepSeek / 通义 / Kimi / 智谱 / Ollama …）| anthropic |
    /// antigravity = 本机的 Antigravity CLI（不用填地址和密钥）
    pub kind: String,
    pub base_url: String,
    /// 用户从"检测模型"结果里挑出来要用的模型
    pub models: Vec<String>,
    pub enabled: bool,
}

impl Default for AiProvider {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: "openai".into(),
            base_url: String::new(),
            models: Vec::new(),
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct QuickPrompt {
    pub id: String,
    pub label: String,
    pub prompt: String,
}

/// 对话面板外观。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AiPanelStyle {
    pub font_size: u32,
    /// 划词面板侧边模式的大小（逻辑像素）；独立窗口还没被用户拖过大小时也用它
    pub width: u32,
    pub height: u32,
    /// 独立窗口被用户拖成多大（逻辑像素），下次按它开。0 = 还没记过。
    /// 单独存：划词面板侧边模式会改写上面的 width / height，共用的话窗口大小会被它带跑
    pub window_width: u32,
    pub window_height: u32,
    /// bubble = 聊天气泡 | plain = 文档式（不加气泡，适合长回答）
    pub layout: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AiPanelStyle {
    fn default() -> Self {
        Self {
            font_size: 14,
            width: 520,
            height: 620,
            window_width: 0,
            window_height: 0,
            layout: "bubble".into(),
            extra: Map::new(),
        }
    }
}

/// 系统提示词和快捷提问的默认内容。它们存在设置里、用户可以改；没改过的会跟着界面语言换
/// （见 `AiSettings::follow_language`）。
fn ai_defaults(english: bool) -> (String, Vec<QuickPrompt>) {
    let prompt = |id: &str, label: &str, prompt: &str| QuickPrompt {
        id: id.into(),
        label: label.into(),
        prompt: prompt.into(),
    };
    if english {
        (
            "You are the assistant inside DATO OCR. Answer concisely and accurately, in English by default; if the user's content is in another language or they ask for one, follow that.".into(),
            vec![
                prompt("explain", "Explain", "Explain the following:\n\n{text}"),
                prompt("summary", "Summarize", "Summarize the key points of the following in a few sentences:\n\n{text}"),
                prompt("translate", "Translate", "Translate the following into English (if it is already in English, translate it into Chinese). Give only the translation:\n\n{text}"),
                prompt("polish", "Polish", "Polish the following text. Keep its meaning and language, and make it read more naturally:\n\n{text}"),
                prompt("reply", "Reply for me", "Someone sent me this message. Write a suitable reply for me:\n\n{text}"),
            ],
        )
    } else {
        (
            "你是 DATO OCR 里的助手。回答简洁、准确，默认用简体中文；用户给的内容是什么语言、要求用什么语言，就照做。".into(),
            vec![
                prompt("explain", "解释", "解释下面这段内容：\n\n{text}"),
                prompt("summary", "总结", "用几句话总结下面这段内容的要点：\n\n{text}"),
                prompt("translate", "翻译", "把下面这段内容翻译成中文（如果已经是中文就翻译成英文），只给译文：\n\n{text}"),
                prompt("polish", "润色", "润色下面这段文字，保持原意和语言，让它更通顺自然：\n\n{text}"),
                prompt("reply", "帮我回复", "这是别人发给我的消息，帮我写一条得体的回复：\n\n{text}"),
            ],
        )
    }
}

/// 没选预设时新建的服务商叫什么（和前端 settings.ai.customProvider 一致）
fn custom_provider_name(english: bool) -> &'static str {
    if english {
        "Custom service"
    } else {
        "自定义服务"
    }
}

impl Default for AiSettings {
    fn default() -> Self {
        let (system_prompt, quick_prompts) = ai_defaults(crate::i18n::english());
        Self {
            providers: Vec::new(),
            default_model: String::new(),
            vision_model: String::new(),
            system_prompt,
            temperature: 0.7,
            max_tokens: 0,
            thinking: "auto".into(),
            quick_prompts,
            panel: Default::default(),
            save_history: true,
            history_days: 90,
            extra: Map::new(),
        }
    }
}

impl AiSettings {
    /// 界面语言变了：还是另一种语言的默认内容的（用户没改过），换成这种语言的默认内容。
    /// 不然英文界面下系统提示词还写着"默认用简体中文"，AI 就一直回中文。用户改过的一个字都不动。
    pub fn follow_language(&mut self, english: bool) {
        let (other_system, other_prompts) = ai_defaults(!english);
        let (system, prompts) = ai_defaults(english);
        if self.system_prompt == other_system {
            self.system_prompt = system;
        }
        for (theirs, ours) in other_prompts.iter().zip(&prompts) {
            if let Some(p) = self.quick_prompts.iter_mut().find(|p| p.id == theirs.id) {
                if p.label == theirs.label {
                    p.label = ours.label.clone();
                }
                if p.prompt == theirs.prompt {
                    p.prompt = ours.prompt.clone();
                }
            }
        }
        for provider in &mut self.providers {
            if provider.name == custom_provider_name(!english) {
                provider.name = custom_provider_name(english).into();
            }
        }
    }
}

/// AI 思考深度的几档，从浅到深。
pub const THINKING_LEVELS: [&str; 5] = ["auto", "low", "medium", "high", "max"];

/// 全部翻译源 id。内置免费源在前，自填密钥的在后。
pub const TRANSLATE_PROVIDERS: [&str; 12] = [
    "bing",
    "transmart",
    "youdao",
    "google",
    "deepl",
    "openai",
    "baidu",
    "caiyun",
    "niutrans",
    "azure",
    "tencentcloud",
    "volcengine",
];

/// 用户自己添加的翻译（内置里没有的）。密钥不在这里，加密存在密钥表里。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomTranslator {
    /// `custom-` 开头的唯一标识，在 `providers` 的顺序表里用的也是它
    pub id: String,
    pub name: String,
    /// ai = OpenAI 兼容的模型接口 | deeplx = DeepLX 这类自建接口 | http = 自己描述的任意 HTTP 接口
    pub kind: String,
    /// ai：接口地址（到 /v1 为止）；deeplx、http：完整的请求地址
    pub url: String,
    /// ai：模型名
    pub model: String,
    /// ai：自己的翻译提示词（`{to}` `{from}` 换成语言名），空 = 用内置的
    pub prompt: String,
    /// http：请求头，一行一个 `名字: 值`
    pub headers: String,
    /// http：请求体模板（`{text}` `{from}` `{to}` `{key}`），空 = 发 GET
    pub body: String,
    /// http：译文在返回的 JSON 里的路径（`data.translations.0.text`），空 = 整个返回内容就是译文
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    pub id: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TranslateSettings {
    /// auto = 中文 ↔ 英文自动；否则为目标语言代码
    pub target_language: String,
    /// 全部翻译源及顺序。排在最前面的可用源就是默认源，失败时依次往后降级
    pub providers: Vec<ProviderEntry>,
    /// 翻译面板同时显示所有已启用源的结果；关掉只显示默认源
    pub show_all_providers: bool,
    /// 截图原位翻译用哪个翻译源：auto = 按上面的顺序；指定的源失败时照样按顺序降级
    pub region_provider: String,
    /// 截图原位翻译后在选区旁边并排显示原图对照（默认开；用户在翻译条上关掉后记住）
    pub region_compare: bool,
    pub custom_base_url: String,
    pub custom_model: String,
    /// 用户自己添加的翻译
    pub custom: Vec<CustomTranslator>,
    pub selection: SelectionTranslateSettings,
    /// 划词翻译面板的外观
    pub popup: PopupStyle,
    /// 朗读（翻译面板上的小喇叭）
    pub speech: SpeechSettings,
    /// 保存翻译记录（划词翻译、输入翻译看到的结果；截图原位翻译不存）
    pub save_history: bool,
    /// 翻译记录保留多少天，0 = 永久；收藏的不清
    pub history_days: u32,
    /// 翻译时套用术语表（术语本身存在数据库里，不在设置文件）
    pub glossary_enabled: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 朗读：语速、音调、每种语言用哪个声音
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SpeechSettings {
    /// 语速倍数：1 = 正常，0.5 ~ 2
    pub rate: f64,
    /// 音调倍数：1 = 正常，0.5 ~ 2
    pub pitch: f64,
    /// 语言代码（zh、en、ja……）→ 声音的标识；没设的语言用系统默认的声音
    pub voices: std::collections::BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for SpeechSettings {
    fn default() -> Self {
        Self {
            rate: 1.0,
            pitch: 1.0,
            voices: Default::default(),
            extra: Map::new(),
        }
    }
}

/// 划词翻译面板外观。尺寸是逻辑像素；用户拖拽改了大小会写回这里。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PopupStyle {
    /// 宽、高都是面板本身的，不含窗口四周留给阴影的边（见 `translate::frame`）
    pub width: u32,
    /// 最高多高，译文短时会矮一些；0 = 自动（按译文大概几行、有几个翻译源）
    pub height: u32,
    pub font_size: u32,
    pub opacity: f64,
    pub radius: u32,
    /// 面板顶部显示原文
    pub show_source: bool,
    /// 问 AI 时对话区怎么出来：drawer = 从面板底部往上弹出的抽屉 | side = 在右侧展开
    pub ai_layout: String,
    /// 抽屉里的对话最高多高（逻辑像素）：平时跟着内容走，长到这么高以后在里面滚
    pub drawer_height: u32,
    /// 毛玻璃：窗口背后的内容模糊透出来（系统材质，圆角由系统决定）
    pub blur: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for PopupStyle {
    fn default() -> Self {
        Self {
            width: 380,
            height: 0,
            font_size: 15,
            // 毛玻璃默认开着：色调要淡，背后的模糊才透得出来
            opacity: 0.45,
            radius: 24,
            show_source: false,
            ai_layout: "drawer".into(),
            drawer_height: 380,
            blur: true,
            extra: Map::new(),
        }
    }
}

impl Default for TranslateSettings {
    fn default() -> Self {
        Self {
            target_language: "auto".into(),
            // 腾讯交互翻译网页近期无法连接，新安装默认关。旧设置中手动启用的记录仍保留。
            providers: ["youdao", "bing", "google", "transmart", "deepl", "openai"]
                .iter()
                .map(|id| ProviderEntry {
                    id: (*id).into(),
                    enabled: !matches!(*id, "transmart" | "deepl" | "openai"),
                })
                .collect(),
            show_all_providers: true,
            region_provider: "auto".into(),
            region_compare: true,
            custom_base_url: "https://api.openai.com/v1".into(),
            custom_model: "gpt-4o-mini".into(),
            custom: Vec::new(),
            selection: Default::default(),
            popup: Default::default(),
            speech: Default::default(),
            save_history: true,
            history_days: 90,
            glossary_enabled: true,
            extra: Map::new(),
        }
    }
}

/// 邮箱验证码：用 IMAP 连邮箱，新邮件里认出验证码就自动复制（Windows、macOS 都一样）。
/// 密码（各家叫"授权码""应用专用密码"）不在这里，加密存在密钥表里，也不参与多端同步：每台设备各连各的。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MailCodeSettings {
    pub enabled: bool,
    /// qq | 163 | gmail | icloud | proton | custom。预设的几家服务器地址是定死的（`otp::mail::endpoint`）
    pub provider: String,
    /// 邮箱地址，也是登录名
    pub address: String,
    /// 服务器地址，只有 custom 用
    pub host: String,
    /// 端口：custom 和 proton（Proton Mail Bridge 的本机端口可以改）用，0 = 默认
    pub port: u16,
    /// tls | starttls，只有 custom 用
    pub security: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for MailCodeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "qq".into(),
            address: String::new(),
            host: String::new(),
            port: 0,
            security: "tls".into(),
            extra: Map::new(),
        }
    }
}

/// 划词翻译（规格 04 §8.2 的扩展）。快捷键 Ctrl+Alt+T 始终可用。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SelectionTranslateSettings {
    /// 选中文字后在选区旁边显示一个小翻译按钮
    pub show_button: bool,
    /// bottomRight | topRight | bottomLeft | topLeft
    pub button_position: String,
    /// 按钮摆在哪儿：cursor = 松开鼠标的地方 | text = 选中那段字的角上（问不到文字范围时照旧跟鼠标）
    pub button_follow: String,
    /// 划词按钮的样子：liquid = 液态玻璃（通透）| frosted = 磨砂玻璃（更实，密集文字上更好认）|
    /// solid = 纯色（没有玻璃效果，弹出最快、最省资源）| custom = 自定义（液态玻璃的各项自己调，见 `glass`）
    pub button_style: String,
    /// 自定义玻璃的各项（样式选"自定义"时用）
    pub glass: GlassTuning,
    /// 纯色圆点的配色（样式选"纯色"时用）
    pub solid: SolidDot,
    /// 小圆点样式的颜色和白边（样式选"小圆点"时用）
    pub plain_dot: PlainDot,
    /// 选中的是系统语言的文字（中文系统里选中文，简繁都算）时不弹按钮
    pub skip_system_language: bool,
    /// 选中这些语言的文字时不弹按钮（语言代码：zh、en、ja……）
    pub skip_languages: Vec<String>,
    /// 划词按钮圆点的直径（逻辑像素）
    pub button_size: u32,
    /// none | alt | ctrl：按住它选文字，松开鼠标直接弹翻译面板
    pub modifier: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for SelectionTranslateSettings {
    fn default() -> Self {
        Self {
            show_button: true,
            button_position: "bottomRight".into(),
            button_follow: "cursor".into(),
            button_style: "liquid".into(),
            glass: GlassTuning::default(),
            solid: SolidDot::default(),
            plain_dot: PlainDot::default(),
            skip_system_language: false,
            skip_languages: Vec::new(),
            button_size: 28,
            modifier: "none".into(),
            extra: Map::new(),
        }
    }
}

/// 划词按钮的自定义玻璃：都是 0 ~ 100 的滑块，默认值就是"液态玻璃"的样子（页面 `liquidLens.ts` 换算成折射参数）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct GlassTuning {
    /// 色差：边缘彩边有多明显（0 = 没有彩边）
    pub dispersion: u32,
    /// 模糊：透过玻璃看到的画面糊多少（0 = 清楚）
    pub blur: u32,
    /// 折射：边缘把画面压弯得多厉害
    pub refraction: u32,
    /// 放大：中间放大多少
    pub magnify: u32,
    /// 图标底下那团雾：越浓图标越清楚，玻璃越不通透
    pub veil: u32,
    /// 玻璃上那层淡色的浓淡
    pub tint: u32,
    /// 高光的强弱
    pub highlight: u32,
}

impl Default for GlassTuning {
    fn default() -> Self {
        Self {
            dispersion: 35,
            blur: 0,
            refraction: 48,
            magnify: 20,
            veil: 88,
            tint: 10,
            highlight: 70,
        }
    }
}

impl GlassTuning {
    fn sanitize(&mut self) {
        for v in [
            &mut self.dispersion,
            &mut self.blur,
            &mut self.refraction,
            &mut self.magnify,
            &mut self.veil,
            &mut self.tint,
            &mut self.highlight,
        ] {
            *v = (*v).min(100);
        }
    }
}

/// 纯色划词圆点的配色。颜色是 #RRGGBB，空 = 跟着深浅色主题（浅色白底、深色深灰底，图标是强调色）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SolidDot {
    /// 圆点的底色
    pub background: String,
    /// 圆点里图标的颜色
    pub icon: String,
    /// 边框颜色
    pub border: String,
    /// 边框粗细（逻辑像素，0 ~ 4；0 = 没有边框）
    pub border_width: f64,
    /// 阴影浓淡（0 ~ 100；0 = 没有阴影）
    pub shadow: u32,
}

impl Default for SolidDot {
    fn default() -> Self {
        Self {
            background: String::new(),
            icon: String::new(),
            border: String::new(),
            border_width: 0.5,
            shadow: 50,
        }
    }
}

impl SolidDot {
    fn sanitize(&mut self) {
        for c in [&mut self.background, &mut self.icon, &mut self.border] {
            let ok = c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit());
            if !ok {
                c.clear();
            }
        }
        self.border_width = if self.border_width.is_finite() { self.border_width.clamp(0.0, 4.0) } else { 0.5 };
        self.shadow = self.shadow.min(100);
    }
}

/// 小圆点的几档大小（逻辑像素）
pub const PLAIN_DOT_SIZES: [u32; 4] = [8, 10, 12, 14];

/// "小圆点"样式：一颗实心的小点，没有图标。颜色是 #RRGGBB，空 = 强调色
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PlainDot {
    pub color: String,
    /// 外面一圈白边（压在深色、彩色内容上也认得出）
    pub border: bool,
    /// 点的直径（逻辑像素）：8 / 10 / 12 / 14 四档
    pub size: u32,
}

impl Default for PlainDot {
    fn default() -> Self {
        Self {
            color: String::new(),
            border: true,
            size: 10,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipboardSettings {
    pub enabled: bool,
    /// bottom | vertical
    pub panel_style: String,
    /// 面板带玻璃（macOS 26 起是液态玻璃；关掉是不透明的纯色底，给配置低的电脑用）
    pub panel_blur: bool,
    /// 底部样式贴边：直角、紧贴屏幕底部（不贴边是四周留空的悬浮圆角卡片）
    pub panel_docked: bool,
    /// 底部样式贴着屏幕最底下、盖在程序坞上面（macOS；关掉是停在程序坞上方）
    pub panel_over_dock: bool,
    /// 面板弹出 / 收起的动画
    pub panel_animation: bool,
    /// 按住 Shift 的悬浮预览多大：small | medium | large
    pub peek_size: String,
    /// 卡片条滚轮的手感：smooth = 带惯性、跟手的新手感 | classic = 原来那种
    pub scroll_feel: String,
    /// 面板里点一下就粘贴（默认要双击，单击只是选中）
    pub single_click_paste: bool,
    /// 多选粘贴或拖放时逐个发送文件，兼容一次只接收一个附件的程序。
    pub paste_files_individually: bool,
    pub max_text_mb: u32,
    pub max_image_mb: u32,
    /// 应用标了"不要记录"的内容（密码管理器复制的密码）怎么办：
    /// record = 照常记 | protect = 记下但打码、不同步、不给 MCP / AI、不进搜索、到时自动删（默认）| skip = 不记。
    /// 以前是布尔的 `respectPrivacyFlag`：true 换成 skip，false / 没有换成 protect（见 `sanitized`）
    pub privacy_mode: String,
    /// 隐藏内容在历史里留多久（分钟），0 = 不自动删。置顶、收藏的不删
    pub privacy_expire_mins: u32,
    pub use_blacklist: bool,
    /// 黑名单：可执行文件名（小写），如 `keepass.exe`
    pub blacklist: Vec<String>,
    /// 0 = 永久保留
    pub retention_days: u32,
    /// 0 = 不限条数
    pub retention_max_items: u32,
    /// 读「信息」里 iPhone 转发来的短信，认出验证码自动复制（macOS，要完全磁盘访问权限）
    pub sms_codes: bool,
    /// 剪贴板里的验证码打码显示（鼠标放到眼睛图标上才显示）
    pub otp_mask: bool,
    /// 验证码在剪贴板历史里留多久（秒），0 = 不删。置顶、收藏的不删
    pub otp_expire_secs: u32,
    /// 连邮箱读新邮件里的验证码（见 `otp::mail`）
    pub mail_codes: MailCodeSettings,
    /// 智能推荐交给 AI 模型挑（会把当前窗口认出的文字和最近剪贴板的摘要发给设置里的 AI 服务商）。
    /// 关掉 = 只在本机按词打分
    pub smart_ai: bool,
    /// 智能推荐用哪个模型（"服务商 id/模型"），空 = 跟「AI 对话」的默认模型。挑个快的小模型推荐会快很多
    pub smart_model: String,
    /// 智能推荐水珠的颜色：warm | ocean | pearl | mint | violet（面板光晕跟着它），默认海蓝
    pub orb_color: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 多端同步（规格 09）。账号密码、同步密码不在这里（在数据库 `secrets` 表）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncSettings {
    /// 本机在其他设备上显示的名字；空 = 计算机名
    pub device_name: String,
    /// 局域网同步：本机开一个服务，其他设备输入本机的设备码、本机同意后加入
    pub lan_enabled: bool,
    pub lan_port: u16,
    /// 允许手机浏览器 / 快捷指令连接（不用装 App）
    pub web_enabled: bool,
    /// WebDAV 网盘同步（坚果云，或者用 Alist 等挂成 WebDAV 的 115 之类）
    pub webdav_enabled: bool,
    pub webdav_url: String,
    pub webdav_user: String,
    /// 网盘上放同步数据的文件夹
    pub webdav_folder: String,
    /// 多久查一次网盘（秒）。坚果云免费账号半小时限 600 次请求，别太勤
    pub webdav_interval: u32,
    /// 图片也同步
    pub send_images: bool,
    /// 单张图片上限（MB），超过的不同步
    pub max_image_mb: u32,
    /// 收到其他设备刚复制的内容，直接放进本机剪贴板（Ctrl+V 就能粘）
    pub auto_write: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 检查更新。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateSettings {
    /// 自动检查更新（启动后一次，之后每 6 小时）
    pub auto_check: bool,
    /// 发现新版本后在后台静默下载好（默认关：后台流量由用户自己决定）。只下载，绝不自动重启
    pub auto_download: bool,
    /// cn = 国内（Gitee）| global = 国外（GitHub）；连不上会自动试另一个
    pub channel: String,
    /// 用户点了"不显示更新提示"的版本：这个版本不再提示，有更新的再提示
    pub skipped_version: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            channel: "cn".into(),
            skipped_version: String::new(),
            extra: Map::new(),
        }
    }
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            device_name: String::new(),
            lan_enabled: false,
            lan_port: 47380,
            web_enabled: true,
            webdav_enabled: false,
            webdav_url: "https://dav.jianguoyun.com/dav/".into(),
            webdav_user: String::new(),
            webdav_folder: "DATO-OCR".into(),
            webdav_interval: 15,
            send_images: true,
            max_image_mb: 10,
            auto_write: true,
            extra: Map::new(),
        }
    }
}

impl Default for ClipboardSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            panel_style: "bottom".into(),
            // macOS 默认带玻璃；Windows 照旧默认不带
            panel_blur: cfg!(target_os = "macos"),
            panel_docked: false,
            panel_over_dock: false,
            panel_animation: true,
            peek_size: "medium".into(),
            scroll_feel: "smooth".into(),
            single_click_paste: false,
            paste_files_individually: false,
            max_text_mb: 5,
            max_image_mb: 30,
            privacy_mode: "protect".into(),
            privacy_expire_mins: 10,
            use_blacklist: false,
            blacklist: Vec::new(),
            retention_days: 0,
            retention_max_items: 0,
            sms_codes: false,
            otp_mask: true,
            otp_expire_secs: 60,
            mail_codes: MailCodeSettings::default(),
            smart_ai: false,
            smart_model: String::new(),
            orb_color: "ocean".into(),
            extra: Map::new(),
        }
    }
}

/// `Settings::load` 在日志初始化之前跑，那时打的 tracing 警告没人收。
/// 先记在这里，日志起来后由 lib.rs 用 [`take_load_warnings`] 取出补记。
static LOAD_WARNINGS: parking_lot::Mutex<Vec<String>> = parking_lot::Mutex::new(Vec::new());

/// 取出读配置时攒下的警告（取一次就清空）。
pub fn take_load_warnings() -> Vec<String> {
    std::mem::take(&mut *LOAD_WARNINGS.lock())
}

fn load_warn(msg: String) {
    tracing::warn!("{msg}");
    LOAD_WARNINGS.lock().push(msg);
}

/// 读出设置文件的原文，文件不存在是 `Ok(None)`。
/// Windows 上杀毒软件、网盘可能正占着它，读不了就等一会儿再试
fn read_text(path: &Path) -> std::io::Result<Option<String>> {
    let mut tries = 0;
    let bytes = loop {
        match std::fs::read(path) {
            Ok(bytes) => break bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) if tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(err) => return Err(err),
        }
    };
    // 坏了个别字节也接着读，只影响那一个值；记事本另存过的，开头会多一个看不见的 BOM
    let text = String::from_utf8_lossy(&bytes);
    Ok(Some(text.trim_start_matches('\u{feff}').to_string()))
}

/// 马上要被重写的坏文件先留一份，返回写进日志的说明。带时间戳：连着坏两次时不覆盖第一次的
/// （那份往往才是用户的原配置，第二次坏的可能只是被重写成默认值后又改坏的）
fn keep_broken(path: &Path) -> String {
    let backup = path.with_extension(format!(
        "json.broken.{}",
        chrono::Local::now().format("%Y%m%d%H%M%S")
    ));
    // 没有读的权限就复制不了，整个挪过去
    let kept = std::fs::copy(path, &backup)
        .map(|_| ())
        .or_else(|_| std::fs::rename(path, &backup));
    match kept {
        Ok(()) => format!("，原文件备份为 {}", backup.display()),
        Err(e) => format!("，备份原文件失败：{e}"),
    }
}

/// 文件是好的 JSON，只是个别值认不得（手改错了、别的版本写的类型不一样）：去掉那几个值、用默认的，别的照旧。
/// 整份作废的话，一个写错的数字就会把快捷键、AI 服务、翻译源全清掉。连着返回去掉了哪几处
fn salvage(text: &str) -> Option<(Settings, Vec<String>)> {
    let mut value: Value = serde_json::from_str(text).ok().filter(Value::is_object)?;
    let mut dropped = Vec::new();
    let reads = |v: Value| serde_json::from_value::<Settings>(v).is_ok();
    drop_unreadable(&mut value, "", &reads, &mut dropped);
    serde_json::from_value(value).ok().map(|settings| (settings, dropped))
}

/// `reads`：`value` 这个位置上换成别的值，整份还认不认得
fn drop_unreadable(
    value: &mut Value,
    at: &str,
    reads: &dyn Fn(Value) -> bool,
    dropped: &mut Vec<String>,
) {
    let mut keep = |name: &str, child: &mut Value, wrap: &dyn Fn(Value) -> Value| {
        if reads(wrap(child.clone())) {
            return true;
        }
        let at = if at.is_empty() { name.to_string() } else { format!("{at}.{name}") };
        drop_unreadable(child, &at, &|v| reads(wrap(v)), dropped);
        let fixed = reads(wrap(child.clone()));
        if !fixed {
            dropped.push(at);
        }
        fixed
    };
    match value {
        Value::Object(map) => map.retain(|key, child| {
            keep(key, child, &|v| Value::Object(Map::from_iter([(key.clone(), v)])))
        }),
        Value::Array(list) => {
            let mut index = 0;
            list.retain_mut(|child| {
                index += 1;
                keep(&index.to_string(), child, &|v| Value::Array(vec![v]))
            });
        }
        _ => {}
    }
}

impl Settings {
    /// 读配置。任何失败都退回默认值并尽量重写文件，绝不让应用起不来。
    pub fn load(path: &Path) -> Self {
        let existed = path.exists();
        let text = read_text(path).unwrap_or_else(|err| {
            load_warn(format!("settings.json 读不了，使用默认值：{err}{}", keep_broken(path)));
            None
        });
        // 首次启动引导只给全新安装看：这次启动前设置文件就在、里面却还没有 onboarded 这一项
        // （引导做出来之前的版本写的，或者文件坏了读不出来），说明是升级上来的老用户，不再打扰。
        // 文件不存在才是全新安装，用默认的 false
        let existing_user = existed
            && text
                .as_deref()
                .and_then(|t| serde_json::from_str::<Value>(t).ok())
                .and_then(|v| v.pointer("/general/onboarded").cloned())
                .is_none();
        let parsed = text.and_then(|text| {
            let err = match serde_json::from_str::<Settings>(&text) {
                Ok(settings) => return Some(settings),
                Err(err) => err,
            };
            let kept = keep_broken(path);
            if let Some((settings, dropped)) = salvage(&text) {
                let dropped = dropped.join("、");
                load_warn(format!("settings.json 里这几处认不得，改用默认值：{dropped}{kept}"));
                return Some(settings);
            }
            load_warn(format!("settings.json 解析失败，使用默认值：{err}{kept}"));
            None
        });
        // 文件在、却读不出 / 解析不了（老用户的配置坏了）：退回默认值时别顺手打开存储上限，
        // 不然一次配置损坏就可能让定时清理删掉一大批老数据
        let broken_file = parsed.is_none() && existed;
        let mut settings = parsed.unwrap_or_default().sanitized();
        if broken_file {
            settings.storage.max_total_gb = 0;
        }
        if existing_user {
            settings.general.onboarded = true;
        }
        if let Err(err) = settings.save(path) {
            load_warn(format!("写入 settings.json 失败：{err}"));
        }
        settings
    }

    pub fn save(&self, path: &Path) -> AppResult<()> {
        let text = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// 把越界值拉回合法范围（用户手改配置时可能写出任何东西）。
    pub fn sanitized(mut self) -> Self {
        self.record.sanitize();
        self.codes.sanitize();
        self.general.scroll_speed = self.general.scroll_speed.clamp(50, 200);
        // 升级和导入旧设置时，换成沿用原资源号的图标。
        if self.appearance.app_icon == "yellow" {
            self.appearance.app_icon = "classic".into();
        } else if self.appearance.app_icon == "purple" {
            self.appearance.app_icon = "gray".into();
        } else if !APP_ICONS.contains(&self.appearance.app_icon.as_str()) {
            self.appearance.app_icon = "default".into();
        }
        // 手改出极大的天数时，自动清理里 `现在 - 天数` 会越界；十年足够当"很久以前"
        self.storage.auto_clean_days = self.storage.auto_clean_days.min(3650);
        self.translate.history_days = self.translate.history_days.min(3650);
        // 换算成字节时不能溢出；100 TB 足够当"不会碰到"
        self.storage.max_total_gb = self.storage.max_total_gb.min(100_000);
        // AI 对话历史的保留天数同理（清理时 `现在 - 天数` 不能越界）
        self.ai.history_days = self.ai.history_days.min(3650);
        let sp = &mut self.translate.speech;
        sp.rate = if sp.rate.is_finite() {
            sp.rate.clamp(0.5, 2.0)
        } else {
            1.0
        };
        sp.pitch = if sp.pitch.is_finite() {
            sp.pitch.clamp(0.5, 2.0)
        } else {
            1.0
        };
        // 输入翻译以前没有默认快捷键：没设过的给上默认的（只给一次，之后用户清掉了就不再补）
        let hk = &mut self.hotkeys;
        // （开发版一度给的是 Ctrl+Alt+Space，常被输入法占着注册不上，也换掉）
        hk.extra.remove("inputTranslateDefault");
        if hk.extra.insert("inputTranslateDefaultV2".into(), Value::Bool(true)).is_none()
            && (hk.input_translate.is_empty() || hk.input_translate == "Ctrl+Alt+Space")
        {
            hk.input_translate = crate::platform::default_hotkeys().input_translate.into();
        }
        yield_record_key(hk);
        let c = &mut self.capture;
        // 品牌改名：还是旧默认值的跟着换成新名字，用户自己改过的不动
        if matches!(
            c.file_name_template.as_str(),
            "CHENOCR_{yyyy}{MM}{dd}_{HH}{mm}{ss}" | "DATO COR_{yyyy}{MM}{dd}_{HH}{mm}{ss}"
        ) {
            c.file_name_template = DEFAULT_FILE_NAME.into();
        }
        c.mask_opacity = c.mask_opacity.clamp(0.0, 0.9);
        c.gif_fps = c.gif_fps.clamp(5, 30);
        c.ocr_mask_opacity = c.ocr_mask_opacity.clamp(0.0, 0.9);
        if !matches!(c.instant_action.as_str(), "select" | "copy" | "save") {
            c.instant_action = "select".into();
        }
        if !matches!(c.record_handles.as_str(), "bar" | "halfBar" | "dot") {
            c.record_handles = "halfBar".into();
        }
        if !matches!(c.inplace_original.as_str(), "side" | "toggle") {
            c.inplace_original = "side".into();
        }
        // "区块"档去掉了（只是把小框丢掉，剩下的常是看不见的包装层，反而框错）：以前选了区块的按元素算
        if c.element_level != "element" {
            c.element_level = "element".into();
        }
        if !matches!(c.right_click.as_str(), "none" | "exit" | "cancelSelection") {
            c.right_click = "none".into();
        }
        // 识字框改成"四角"样式之前存下来的设置：还是以前那个白色实线圆角框的，换成新样式（只换一次，
        // 之后用户自己改回实线就不再动）
        if c.extra
            .insert("ocrFrameCorners".into(), Value::Bool(true))
            .is_none()
            && c.ocr_frame.style == "solid"
            && c.ocr_frame.radius == 12
            && c.ocr_frame.color.eq_ignore_ascii_case("#FFFFFF")
        {
            c.ocr_frame.style = "corners".into();
            c.ocr_frame.radius = 24;
        }
        c.frame.sanitize();
        c.ocr_frame.sanitize();
        migrate_recognize_group(c);
        migrate_record_action(c);
        migrate_redact_into_mosaic(c);
        fix_toolbar(c);
        if !matches!(c.toolbar_style.as_str(), "glass" | "frosted" | "flat") {
            c.toolbar_style = "flat".into();
        }
        c.snap_threshold = c.snap_threshold.min(32);
        c.jpg_quality = c.jpg_quality.clamp(40, 100);
        if !matches!(c.redact_level.as_str(), "low" | "medium" | "high") {
            c.redact_level = "medium".into();
        }
        let chat_was_optional = c.extra.remove("redactChatV1").is_some();
        c.redact_profiles.sanitize(c.redact_kinds.take(), chat_was_optional);
        // 摘要从聊天正文中拆出。只迁移一次，保留全关、仅头像、仅敏感字段等选择。
        if c.extra.insert("redactPreviewV1".into(), Value::Bool(true)).is_none() {
            let profiles = &mut c.redact_profiles;
            for kinds in [&mut profiles.low, &mut profiles.medium, &mut profiles.high] {
                if kinds.iter().any(|k| k == "preview") {
                    continue;
                }
                if let Some(i) = kinds.iter().position(|k| k == "nickname") {
                    kinds.insert(i + 1, "preview".into());
                } else if let Some(i) = kinds.iter().position(|k| k == "message") {
                    kinds.insert(i, "preview".into());
                }
            }
        }
        c.collage.sanitize();
        c.upload.sanitize();
        if !matches!(c.color_format.as_str(), "hex" | "rgb" | "hsl") {
            c.color_format = "hex".into();
        }
        let l = &mut self.longshot;
        l.scroll_debounce_ms = l.scroll_debounce_ms.clamp(80, 600);
        l.max_height = l.max_height.clamp(2_000, 32_000);
        if !matches!(l.auto_scroll_speed.as_str(), "slow" | "medium" | "fast") {
            l.auto_scroll_speed = "medium".into();
        }
        migrate_translate_providers(&mut self.translate);
        let sel = &mut self.translate.selection;
        if !matches!(
            sel.button_position.as_str(),
            "bottomRight" | "topRight" | "bottomLeft" | "topLeft"
        ) {
            sel.button_position = "bottomRight".into();
        }
        if !matches!(sel.button_follow.as_str(), "cursor" | "text") {
            sel.button_follow = "cursor".into();
        }
        sel.glass.sanitize();
        sel.solid.sanitize();
        {
            let c = &mut sel.plain_dot.color;
            let ok = c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit());
            if !ok {
                c.clear();
            }
            let size = &mut sel.plain_dot.size;
            *size = PLAIN_DOT_SIZES
                .into_iter()
                .min_by_key(|s| s.abs_diff(*size))
                .unwrap_or(10);
        }
        if !matches!(
            sel.button_style.as_str(),
            "liquid" | "frosted" | "solid" | "dot" | "custom"
        ) {
            sel.button_style = "liquid".into();
        }
        sel.button_size = sel.button_size.clamp(20, 48);
        let mail = &mut self.clipboard.mail_codes;
        if !matches!(
            mail.provider.as_str(),
            "qq" | "163" | "gmail" | "icloud" | "proton" | "custom"
        ) {
            mail.provider = "qq".into();
        }
        if !matches!(mail.security.as_str(), "tls" | "starttls") {
            mail.security = "tls".into();
        }
        mail.address = mail.address.trim().to_string();
        mail.host = mail.host.trim().to_string();
        if !matches!(sel.modifier.as_str(), "none" | "alt" | "ctrl") {
            sel.modifier = "none".into();
        }
        let pop = &mut self.translate.popup;
        pop.width = pop.width.clamp(320, 1000);
        if pop.height != 0 {
            pop.height = pop.height.clamp(200, 1200);
        }
        pop.font_size = pop.font_size.clamp(12, 22);
        pop.opacity = pop.opacity.clamp(0.3, 1.0);
        pop.radius = pop.radius.min(24);
        if !matches!(pop.ai_layout.as_str(), "drawer" | "side") {
            pop.ai_layout = "drawer".into();
        }
        pop.drawer_height = pop.drawer_height.clamp(200, 1000);
        let ai = &mut self.ai;
        for old in ["你是 CHENOCR 里的助手。", "你是 DATO COR 里的助手。"] {
            if let Some(rest) = ai.system_prompt.strip_prefix(old) {
                ai.system_prompt = format!("你是 DATO OCR 里的助手。{rest}");
            }
        }
        ai.temperature = ai.temperature.clamp(0.0, 2.0);
        ai.max_tokens = ai.max_tokens.min(200_000);
        if !THINKING_LEVELS.contains(&ai.thinking.as_str()) {
            ai.thinking = "auto".into();
        }
        ai.providers.retain(|p| !p.id.trim().is_empty());
        for p in &mut ai.providers {
            if !matches!(p.kind.as_str(), "openai" | "anthropic" | "antigravity") {
                p.kind = "openai".into();
            }
            p.base_url = p.base_url.trim().trim_end_matches('/').to_string();
            p.models.retain(|m| !m.trim().is_empty());
            p.models.dedup();
        }
        let panel = &mut ai.panel;
        panel.font_size = panel.font_size.clamp(11, 22);
        panel.width = panel.width.clamp(360, 1400);
        panel.height = panel.height.clamp(360, 1400);
        // 0 是"还没记过"，不能夹成最小值，不然一升级窗口就缩成最小
        if panel.window_width != 0 {
            panel.window_width = panel.window_width.clamp(380, 2400);
        }
        if panel.window_height != 0 {
            panel.window_height = panel.window_height.clamp(420, 2000);
        }
        if !matches!(panel.layout.as_str(), "bubble" | "plain") {
            panel.layout = "bubble".into();
        }
        let net = &mut self.network;
        if !matches!(net.proxy_mode.as_str(), "system" | "none" | "custom") {
            net.proxy_mode = "system".into();
        }
        net.proxy_url = net.proxy_url.trim().to_string();
        let cb = &mut self.clipboard;
        cb.max_text_mb = cb.max_text_mb.clamp(1, 50);
        cb.max_image_mb = cb.max_image_mb.clamp(1, 200);
        for item in &mut cb.blacklist {
            *item = item.trim().to_lowercase();
        }
        cb.blacklist.retain(|s| !s.is_empty());
        // 旧版的开关 `respectPrivacyFlag`（字段去掉后落在 extra 里）：开着的换成"不记"，
        // 关着的 / 没设过的就用新的默认"隐藏保护"。换完就删掉，之后存的配置里不再有它
        if cb.extra.remove("respectPrivacyFlag") == Some(Value::Bool(true)) {
            cb.privacy_mode = "skip".into();
        }
        if !matches!(cb.privacy_mode.as_str(), "record" | "protect" | "skip") {
            cb.privacy_mode = "protect".into();
        }
        // 最多一周：再长就和"不删"没区别了，手改出极大的数时算截止时间也不会越界
        cb.privacy_expire_mins = cb.privacy_expire_mins.min(7 * 24 * 60);
        let sy = &mut self.sync;
        sy.device_name = sy.device_name.trim().chars().take(40).collect();
        if sy.lan_port < 1024 {
            sy.lan_port = 47380;
        }
        sy.webdav_url = sy.webdav_url.trim().to_string();
        sy.webdav_user = sy.webdav_user.trim().to_string();
        sy.webdav_folder = sy
            .webdav_folder
            .trim()
            .trim_matches(['/', '\\'])
            .to_string();
        if sy.webdav_folder.is_empty() {
            sy.webdav_folder = "DATO-OCR".into();
        }
        sy.webdav_interval = sy.webdav_interval.clamp(5, 300);
        sy.max_image_mb = sy.max_image_mb.clamp(1, 50);
        if !matches!(self.update.channel.as_str(), "cn" | "global") {
            self.update.channel = "cn".into();
        }
        self
    }
}

/// 一次性：「开始 / 停止录制」是后来加的键，默认的那个老用户可能早就给了别的功能。撞上了就先空着：
/// 本来也注册不上，留着的话设置里标一个用户没设过的红字，每次录制还弹一句「用不了」。之后怎么设都听用户的
fn yield_record_key(hk: &mut HotkeySettings) {
    if hk.extra.insert("recordKeyV1".into(), Value::Bool(true)).is_some()
        || hk.record != crate::platform::default_hotkeys().record
    {
        return;
    }
    let taken = [
        &hk.capture,
        &hk.longshot,
        &hk.ocr,
        &hk.clipboard,
        &hk.translate,
        &hk.instant,
        &hk.ai,
        &hk.pin_clipboard,
        &hk.input_translate,
        &hk.paste_next,
    ]
    .into_iter()
    .any(|key| crate::hotkeys::same(key, &hk.record));
    if taken {
        hk.record.clear();
    }
}

/// 旧版用 `freeProviders`（启用的免费源）+ `customKind`（一个自填源）两个字段，
/// 新版合并成一个带顺序和开关的 `providers` 列表。顺手补齐缺的源、去掉不认识的。
fn migrate_translate_providers(tr: &mut TranslateSettings) {
    let old_free = tr.extra.remove("freeProviders");
    let old_custom = tr.extra.remove("customKind");
    tr.extra.remove("provider");
    if old_free.is_some() || old_custom.is_some() {
        let mut list = Vec::new();
        if let Some(custom) = old_custom.as_ref().and_then(Value::as_str) {
            if matches!(custom, "deepl" | "openai") {
                // 旧版里自填源总是优先
                list.push(ProviderEntry {
                    id: custom.into(),
                    enabled: true,
                });
            }
        }
        let free: Vec<String> = old_free
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        for id in free {
            // 早期默认源 microsoft（Edge 翻译接口）已下线，换成必应网页版
            let id = if id == "microsoft" { "bing".into() } else { id };
            list.push(ProviderEntry { id, enabled: true });
        }
        tr.providers = list;
    }
    // 自己添加的：标识、类型不对的丢掉，名字空的补一个
    let mut custom_ids: Vec<String> = Vec::new();
    tr.custom.retain_mut(|c| {
        c.id = c.id.trim().to_string();
        let ok = c.id.starts_with("custom-")
            && !custom_ids.contains(&c.id)
            && matches!(c.kind.as_str(), "ai" | "deeplx" | "http");
        if ok {
            if c.name.trim().is_empty() {
                c.name = c.kind.to_uppercase();
            }
            custom_ids.push(c.id.clone());
        }
        ok
    });
    let mut seen: Vec<String> = Vec::new();
    tr.providers.retain(|p| {
        let known = TRANSLATE_PROVIDERS.contains(&p.id.as_str()) || custom_ids.contains(&p.id);
        let keep = known && !seen.contains(&p.id);
        seen.push(p.id.clone());
        keep
    });
    // 刚添加的自定义翻译：排到最后，直接打开
    for id in &custom_ids {
        if !tr.providers.iter().any(|p| &p.id == id) {
            tr.providers.push(ProviderEntry {
                id: id.clone(),
                enabled: true,
            });
        }
    }
    for id in TRANSLATE_PROVIDERS {
        if tr.providers.iter().any(|p| p.id == id) {
            continue;
        }
        if id == "youdao" {
            // 后来加的免费源：老用户也直接打开，排在腾讯翻译后面（没有就排最后）
            let at = tr
                .providers
                .iter()
                .position(|p| p.id == "transmart")
                .map_or(tr.providers.len(), |i| i + 1);
            tr.providers.insert(
                at,
                ProviderEntry {
                    id: id.into(),
                    enabled: true,
                },
            );
            continue;
        }
        tr.providers.push(ProviderEntry {
            id: id.into(),
            enabled: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fix_order_keeps_custom_order_and_adds_new_buttons() {
        // 老版本只有 6 个工具、用户把文字挪到了最前面；新版本加了荧光笔、序号、橡皮擦
        let mut order: Vec<String> = [
            "text", "rect", "ellipse", "arrow", "pen", "mosaic", "bogus", "rect",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        fix_order(&mut order, &TOOLBAR_TOOLS);
        assert_eq!(
            order,
            [
                "text",
                "rect",
                "ellipse",
                "arrow",
                "pen",
                "highlight",
                "counter",
                "mosaic",
                "measure",
                "watermark",
                "template",
                "eraser"
            ]
        );
    }

    #[test]
    fn compact_tools_are_only_the_initial_layout() {
        let mut c = CaptureSettings::default();
        fix_toolbar(&mut c);
        assert_eq!(c.toolbar_tools, DEFAULT_TOOLS);
        assert_eq!(c.toolbar_groups, default_groups());
        c.toolbar_groups.retain(|group| group.id != "markers");
        c.toolbar_tools = owned(&TOOLBAR_TOOLS);
        c.toolbar_tools.swap(0, 4);
        c.toolbar_hidden = owned(&["template", "undo"]);
        let manual = c.toolbar_tools.clone();
        for _ in 0..2 {
            fix_toolbar(&mut c);
            assert_eq!(c.toolbar_tools, manual);
            assert_eq!(c.toolbar_hidden, ["template", "undo"]);
            assert_eq!(c.toolbar_groups, [recognize_group()]);
        }
    }

    #[test]
    fn settings_from_before_groups_keep_their_drawing_order() {
        let load = |text| serde_json::from_str::<Settings>(text).unwrap().sanitized().capture;
        let legacy = load(r#"{"capture":{"toolbarTools":["highlight","text","rect","ellipse","arrow","pen","counter","mosaic","measure","watermark","template","eraser"],"toolbarHidden":["counter"]}}"#);
        assert_eq!(&legacy.toolbar_tools[..3], ["highlight", "text", "rect"]);
        assert_eq!(legacy.toolbar_hidden, ["counter"]);
        assert_eq!(legacy.toolbar_groups, [recognize_group()]);
        let empty = load(r#"{"capture":{}}"#);
        assert_eq!(empty.toolbar_tools, DEFAULT_TOOLS);
        assert_eq!(empty.toolbar_groups, default_groups());
        assert_eq!(empty.toolbar_actions, DEFAULT_ACTIONS);
    }

    #[test]
    fn old_toolbar_gets_a_recognize_group_where_qr_was() {
        let mut c = CaptureSettings {
            toolbar_actions: owned(&["ocr", "qr", "translate", "table", "formula", "ai"]),
            toolbar_groups: Vec::new(),
            ..Default::default()
        };
        c.extra.clear();
        migrate_recognize_group(&mut c);
        fix_toolbar(&mut c);
        assert_eq!(
            c.toolbar_actions,
            [
                "ocr",
                "group:recognize",
                "translate",
                "ai",
                "longshot",
                "collage",
                "record"
            ]
        );
        assert_eq!(c.toolbar_groups[0].items, ["qr", "table", "formula"]);
        // 只迁移一次：用户之后把组解散了就不再建
        c.toolbar_groups.clear();
        migrate_recognize_group(&mut c);
        fix_toolbar(&mut c);
        assert!(c.toolbar_actions.contains(&"qr".to_string()));
        assert!(!c
            .toolbar_actions
            .iter()
            .any(|i| i.starts_with(GROUP_PREFIX)));
    }

    #[test]
    fn redact_defaults_and_old_preferences_are_kept_separate() {
        let load = |text| serde_json::from_str::<Settings>(text).unwrap().sanitized().capture;
        let fresh = load("{}");
        assert_eq!(fresh.redact_level, "medium");
        assert_eq!(fresh.redact_profiles.low, ["avatar", "nickname", "preview"]);
        assert!(fresh.redact_profiles.medium.contains(&"preview".into()));
        assert!(fresh.redact_profiles.medium.contains(&"secret".into()));
        assert!(!fresh.redact_profiles.medium.contains(&"message".into()));
        assert_eq!(fresh.redact_profiles.high, REDACT_KINDS);
        let old = load(r#"{"capture":{"redactKinds":["phone","email","idCard","bankCard","ipv4","secret","chat"]}}"#);
        assert_eq!(old.redact_profiles, fresh.redact_profiles);
        let custom = load(r#"{"capture":{"redactKinds":["secret","secret","unknown"]}}"#);
        assert_eq!(custom.redact_profiles.medium, ["secret"]);
        assert!(serde_json::to_value(&custom).unwrap().get("redactKinds").is_none());
        let off = load(r#"{"capture":{"redactKinds":[]}}"#);
        assert!(off.redact_profiles.medium.is_empty());
        let chat = load(r#"{"capture":{"redactKinds":["chat"]}}"#);
        assert_eq!(chat.redact_profiles.medium, ["avatar", "nickname", "preview", "message"]);
        let without_chat = load(r#"{"capture":{"redactChatV1":true,"redactKinds":["phone","email","idCard","bankCard","ipv4","secret"]}}"#);
        assert!(!without_chat.redact_profiles.medium.contains(&"avatar".into()));
    }

    #[test]
    fn sidebar_previews_migrate_once_and_can_be_turned_off() {
        let raw = r#"{"capture":{"redactProfiles":{"low":["avatar"],"medium":["avatar","nickname","email"],"high":["message"]}}}"#;
        let mut saved = serde_json::from_str::<Settings>(raw).unwrap().sanitized();
        let profiles = &mut saved.capture.redact_profiles;
        assert_eq!(profiles.low, ["avatar"]);
        assert_eq!(profiles.medium, ["avatar", "nickname", "preview", "email"]);
        assert_eq!(profiles.high, ["preview", "message"]);
        profiles.medium.retain(|k| k != "preview");
        let restored = serde_json::from_value::<Settings>(serde_json::to_value(&saved).unwrap()).unwrap().sanitized();
        assert_eq!(restored.capture.redact_profiles, saved.capture.redact_profiles);
    }

    #[test]
    fn redact_levels_round_trip_independently() {
        let raw = r#"{"capture":{"redactLevel":"low","redactProfiles":{"low":["secret"],"medium":[],"high":["url","x","url"]}}}"#;
        let saved = serde_json::from_str::<Settings>(raw).unwrap().sanitized();
        let json = serde_json::to_string(&saved).unwrap();
        let restored = serde_json::from_str::<Settings>(&json).unwrap().sanitized();
        assert_eq!(restored.capture.redact_level, "low");
        assert_eq!(restored.capture.redact_profiles, saved.capture.redact_profiles);
        assert_eq!(restored.capture.redact_profiles.low, ["secret"]);
        assert_eq!(restored.capture.redact_profiles.high, ["url"]);
        assert!(restored.capture.redact_profiles.medium.is_empty());
    }

    #[test]
    fn auto_redact_button_moves_into_mosaic() {
        let old = |hidden: &[&str]| CaptureSettings {
            toolbar_actions: owned(&["ocr", "redact", "group:recognize", "group:mine", "ai"]),
            toolbar_hidden: owned(hidden),
            extra: Map::new(),
            ..Default::default()
        };
        // 藏着马赛克、自动打码还露着：马赛克放出来，不然自动打码就没地方点了
        let mut c = old(&["mosaic", "pin"]);
        migrate_redact_into_mosaic(&mut c);
        fix_toolbar(&mut c);
        assert_eq!(c.toolbar_hidden, ["pin"]);
        assert!(!c.toolbar_actions.iter().any(|i| i == "redact"));
        // 只做一次：之后用户又把马赛克藏起来，就听用户的
        c.toolbar_hidden.push("mosaic".into());
        migrate_redact_into_mosaic(&mut c);
        assert_eq!(c.toolbar_hidden, ["pin", "mosaic"]);

        // 两个都藏了：本来就不用，照旧藏着
        let mut c = old(&["mosaic", "redact"]);
        migrate_redact_into_mosaic(&mut c);
        fix_toolbar(&mut c);
        assert_eq!(c.toolbar_hidden, ["mosaic"]);

        // 在自建的按钮组里：从组里拿掉；组里只有它的，组也没了
        let mut c = old(&[]);
        c.toolbar_groups.push(ToolbarGroup {
            id: "mine".into(),
            name: "我的".into(),
            items: owned(&["redact"]),
        });
        c.toolbar_groups[0].items.push("redact".into());
        migrate_redact_into_mosaic(&mut c);
        fix_toolbar(&mut c);
        assert_eq!(c.toolbar_groups, default_groups());
        assert_eq!(c.toolbar_groups[0].items, ["qr", "table", "formula"]);
        assert_eq!(
            c.toolbar_actions,
            ["ocr", "translate", "group:recognize", "ai", "longshot", "collage", "record"]
        );
    }

    /// 老用户的工具条：拼图插到「录制」前面，自己排过的顺序、藏起来的按钮都不动；录制收进了按钮组也有地方放
    #[test]
    fn collage_button_joins_old_toolbars() {
        let mut c = CaptureSettings {
            toolbar_actions: owned(&["record", "ai", "group:recognize", "ocr", "longshot", "translate"]),
            toolbar_hidden: owned(&["longshot"]),
            ..Default::default()
        };
        fix_toolbar(&mut c);
        assert_eq!(
            c.toolbar_actions,
            ["collage", "record", "ai", "group:recognize", "ocr", "longshot", "translate"]
        );
        assert_eq!(c.toolbar_hidden, ["longshot"]);
        // 之后藏起来、收进组里都行，不会又冒出来一个
        c.toolbar_hidden.push("collage".into());
        c.toolbar_actions.retain(|i| i != "record" && i != "collage");
        c.toolbar_groups.push(ToolbarGroup {
            id: "mine".into(),
            name: "我的".into(),
            items: owned(&["record", "collage"]),
        });
        fix_toolbar(&mut c);
        assert_eq!(c.toolbar_hidden, ["longshot", "collage"]);
        assert!(!c.toolbar_actions.iter().any(|i| i == "collage"));
        let group = c.toolbar_groups.iter().find(|g| g.id == "mine").unwrap();
        assert_eq!(group.items, ["record", "collage"]);
    }

    #[test]
    fn collage_fill_color() {
        let mut c = CollageSettings::default();
        // 透明的地方底下是白的：不认透明的程序看到的是白底
        assert_eq!(c.rgba(), [255, 255, 255, 0]);
        c.color = "#f1F1f3".into();
        assert_eq!(c.rgba()[3], 0);
        c.fill = "color".into();
        assert_eq!(c.rgba(), [0xF1, 0xF1, 0xF3, 255]);
    }

    #[test]
    fn gif_and_video_buttons_become_one_record_button() {
        let mut c = CaptureSettings {
            toolbar_actions: owned(&["ocr", "video", "ai", "gif"]),
            toolbar_hidden: owned(&["gif"]),
            ..Default::default()
        };
        migrate_record_action(&mut c);
        assert_eq!(c.toolbar_actions, ["ocr", "record", "ai"]);
        // 只藏了一个：录制按钮照样显示
        assert!(c.toolbar_hidden.is_empty());
        let mut both = CaptureSettings {
            toolbar_actions: owned(&["gif", "video"]),
            toolbar_hidden: owned(&["gif", "video"]),
            ..Default::default()
        };
        migrate_record_action(&mut both);
        assert_eq!(both.toolbar_actions, ["record"]);
        assert_eq!(both.toolbar_hidden, ["record"]);
    }

    #[test]
    fn groups_keep_one_category_and_items_leave_the_order() {
        let mut c = CaptureSettings::default();
        c.toolbar_groups.push(ToolbarGroup {
            id: "shapes".into(),
            name: "形状".into(),
            items: owned(&["rect", "ellipse", "ocr", "rect"]),
        });
        fix_toolbar(&mut c);
        let shapes = c.toolbar_groups.iter().find(|g| g.id == "shapes").unwrap();
        assert_eq!(shapes.items, ["rect", "ellipse"]);
        assert!(!c.toolbar_tools.contains(&"rect".to_string()));
        assert!(c.toolbar_tools.contains(&"group:shapes".to_string()));
        assert!(c.toolbar_actions.contains(&"ocr".to_string()));
    }

    #[test]
    fn untouched_ai_defaults_follow_the_language() {
        let mut ai = AiSettings::default();
        ai.quick_prompts[1].prompt = "我自己写的总结提示词 {text}".into();
        ai.providers.push(AiProvider {
            name: "自定义服务".into(),
            ..Default::default()
        });
        ai.follow_language(true);
        assert!(ai.system_prompt.starts_with("You are the assistant"));
        assert_eq!(ai.quick_prompts[0].label, "Explain");
        assert_eq!(ai.quick_prompts[1].label, "Summarize");
        // 用户改过的不动
        assert_eq!(ai.quick_prompts[1].prompt, "我自己写的总结提示词 {text}");
        assert_eq!(ai.providers[0].name, "Custom service");
        ai.follow_language(false);
        assert!(ai.system_prompt.starts_with("你是 DATO OCR 里的助手"));
        assert_eq!(ai.quick_prompts[0].prompt, "解释下面这段内容：\n\n{text}");
        assert_eq!(ai.providers[0].name, "自定义服务");
    }

    #[test]
    fn storage_cap_is_off_for_upgraded_settings_files() {
        // 全新安装：默认 10 GB
        assert_eq!(Settings::default().storage.max_total_gb, 10);
        // 老文件里整个没有 storage 一节、或者有这一节但没有 maxTotalGb：都不限
        let s: Settings = serde_json::from_str(r#"{"general":{}}"#).unwrap();
        assert_eq!(s.storage.max_total_gb, 0);
        let s: Settings = serde_json::from_str(r#"{"storage":{"autoCleanDays":7}}"#).unwrap();
        assert_eq!(s.storage.max_total_gb, 0);
        assert_eq!(s.storage.auto_clean_days, 7);
        // 用户设过的照旧
        let s: Settings = serde_json::from_str(r#"{"storage":{"maxTotalGb":20}}"#).unwrap();
        assert_eq!(s.storage.max_total_gb, 20);
    }

    #[test]
    fn missing_fields_take_defaults_and_unknown_fields_survive() {
        let text = r#"{"capture":{"maskOpacity":0.3,"futureFlag":true},"newSection":{"a":1}}"#;
        let settings: Settings = serde_json::from_str(text).unwrap();
        assert_eq!(settings.capture.mask_opacity, 0.3);
        assert_eq!(settings.capture.snap_threshold, 8);
        assert_eq!(
            settings.hotkeys.capture,
            crate::platform::default_hotkeys().capture
        );
        assert_eq!(
            settings.capture.extra.get("futureFlag"),
            Some(&Value::Bool(true))
        );
        let back = serde_json::to_value(&settings).unwrap();
        assert_eq!(back["newSection"]["a"], 1);
        assert_eq!(back["capture"]["futureFlag"], true);
    }

    /// 在一个临时文件夹里放一份 settings.json，照启动时那样读一遍。返回读出来的、写回去的、留下几份备份
    fn load_from(bytes: &[u8]) -> (Settings, Value, usize) {
        let dir = std::env::temp_dir().join(format!("dato-settings-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, bytes).unwrap();
        let settings = Settings::load(&file);
        let saved = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let backups = std::fs::read_dir(&dir).unwrap().count() - 1;
        let _ = std::fs::remove_dir_all(&dir);
        (settings, saved, backups)
    }

    /// 旧文件里有、新的里不一样的那几项（对象往里找，别的整个比）
    fn changed(old: &Value, new: Option<&Value>, at: &str, out: &mut Vec<String>) {
        match (old, new) {
            (Value::Object(old), Some(Value::Object(new))) => {
                for (key, value) in old {
                    let at = if at.is_empty() { key.clone() } else { format!("{at}.{key}") };
                    changed(value, new.get(key), &at, out);
                }
            }
            (old, new) if Some(old) == new => {}
            _ => out.push(at.into()),
        }
    }

    /// 老用户手上的样子：线上的 0.3.5 和第一轮测试版各一份「能改的都改过」的设置，是那两版的代码自己写出来的。
    /// 升上来逐项对，除了列出来的这几处是故意换的，别的都得原样还在
    #[test]
    fn fully_customized_old_settings_survive_the_upgrade() {
        let old_files = [
            (
                include_str!("testdata/settings-0.3.5.json"),
                // 多了拼图、上传两个按钮；「尊重隐藏标记」换成了 privacyMode
                ["capture.toolbarActions", "capture.toolbarOrder", "clipboard.respectPrivacyFlag"],
            ),
            (
                include_str!("testdata/settings-round1.json"),
                // 旧版打码目标移到中档，自动打码并进马赛克，多了拼图
                ["capture.redactKinds", "capture.toolbarActions", "capture.toolbarHidden"],
            ),
        ];
        for (text, expected) in old_files {
            let old: Value = serde_json::from_str(text).unwrap();
            let (s, saved, backups) = load_from(text.as_bytes());
            assert_eq!(backups, 0);
            let mut out = Vec::new();
            changed(&old, Some(&saved), "", &mut out);
            out.sort();
            assert_eq!(out, expected.into_iter().filter(|e| !e.is_empty()).collect::<Vec<_>>());
            if let Some(kinds) = old.pointer("/capture/redactKinds") {
                assert_eq!(saved.pointer("/capture/redactProfiles/medium"), Some(kinds));
                assert_eq!(s.capture.redact_level, "medium");
                assert!(saved.pointer("/capture/redactKinds").is_none());
            }
            // 用户自己排的顺序不动，新按钮插进去
            assert_eq!(
                s.capture.toolbar_actions,
                ["collage", "record", "group:mine", "group:recognize", "translate"]
            );
            assert!(s.general.onboarded, "老用户不再看引导");
            assert_eq!(s.storage.max_total_gb, 0, "老用户的历史不自动删");
            assert!(!s.update.auto_download);
            // 再开一次什么都不变
            let again = load_from(serde_json::to_string(&saved).unwrap().as_bytes()).1;
            assert_eq!(again, saved);
        }
        let (s, ..) = load_from(old_files[0].0.as_bytes());
        // 藏起来的马赛克还藏着；要跳过密码管理器内容的还跳过
        assert!(s.capture.toolbar_hidden.iter().any(|h| h == "mosaic"));
        assert_eq!(s.clipboard.privacy_mode, "skip");
    }

    /// 个别值认不得：只有那几处回到默认，别的都还在，原文件留了一份
    #[test]
    fn one_unreadable_value_does_not_reset_the_rest() {
        let mut v: Value = serde_json::from_str(include_str!("testdata/settings-round1.json")).unwrap();
        v["appearance"]["theme"] = Value::Null;
        v["capture"]["gifFps"] = 12.5.into();
        v["capture"]["frame"]["radius"] = (-3).into();
        v["ai"]["providers"][1]["enabled"] = "yes".into();
        v["record"]["cameraAt"] = serde_json::json!([0.5, "x"]);
        v["sync"] = Value::Null;
        let (s, _, backups) = load_from(v.to_string().as_bytes());
        assert_eq!(backups, 1);
        let def = Settings::default();
        assert_eq!(s.appearance.theme, def.appearance.theme);
        assert_eq!(s.appearance.glass_effect, "off");
        assert_eq!(s.capture.gif_fps, def.capture.gif_fps);
        assert_eq!((s.capture.frame.radius, s.capture.frame.style.as_str()), (0, "dashed"));
        assert_eq!(s.ai.providers.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p1", "p2", "p3"]);
        assert_eq!(s.record.camera_at, None);
        assert_eq!(s.record.max_seconds, 900);
        assert_eq!(s.sync, def.sync);
        assert_eq!(s.hotkeys.capture, "Super+Shift+X");
        assert_eq!(s.translate.custom.len(), 1);
        assert!(s.general.onboarded);
        assert!(take_load_warnings().iter().any(|w| w.contains("capture.gifFps") && w.contains("ai.providers.2.enabled")));

        // 上限写错了按不限算，不能变成新装的 10 GB 去删老数据
        let (s, ..) = load_from(br#"{"storage":{"maxTotalGb":"5"},"general":{"onboarded":true}}"#);
        assert_eq!(s.storage.max_total_gb, 0);
    }

    /// 坏得再厉害，原文件也得留一份；老用户不会又看到引导
    #[test]
    fn broken_files_are_kept_before_they_are_replaced() {
        let text = include_str!("testdata/settings-round1.json");
        // 记事本另存过（开头多了 BOM）、坏了一个字节：照样读得出来
        let (s, _, backups) = load_from(format!("\u{feff}{text}").as_bytes());
        assert_eq!((s.appearance.theme.as_str(), backups), ("dark", 0));
        let mut bytes = text.as_bytes().to_vec();
        let at = text.find("自己写的").unwrap();
        bytes[at] = 0xff;
        let (s, _, backups) = load_from(&bytes);
        assert_eq!((s.appearance.theme.as_str(), backups), ("dark", 0));

        // 被截断、清成零、存成了 UTF-16、根本不是设置
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for bad in [&text.as_bytes()[..text.len() / 3 - 1], &[0; 300][..], &utf16, b"", b"[1,2]"] {
            let (s, _, backups) = load_from(bad);
            assert_eq!(backups, 1);
            assert_eq!(s.appearance, AppearanceSettings::default());
            assert!(s.general.onboarded);
            assert_eq!(s.storage.max_total_gb, 0);
        }
    }

    /// 没有读的权限：原文件挪到一边，不能被默认值盖掉
    #[cfg(unix)]
    #[test]
    fn a_file_we_cannot_read_is_moved_aside() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("dato-settings-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, r#"{"appearance":{"theme":"dark"}}"#).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        let s = Settings::load(&file);
        assert!(s.general.onboarded);
        let kept = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().contains(".json.broken."))
            .unwrap();
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(std::fs::read_to_string(&kept).unwrap().contains("dark"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 默认的录制键撞上老用户自己设的键：让给老的，只在第一次看
    #[test]
    fn default_record_key_yields_to_keys_the_user_already_set() {
        let default = crate::platform::default_hotkeys().record;
        let old = |key: &str| {
            let text = serde_json::json!({ "hotkeys": { "pinClipboard": key } }).to_string();
            serde_json::from_str::<Settings>(&text).unwrap().sanitized()
        };
        assert_eq!(old("F6").hotkeys.record, default);
        // 换个写法也认得出来
        for key in [default.to_string(), default.to_lowercase()] {
            let mut s = old(&key);
            assert_eq!(s.hotkeys.record, "", "{key}");
            assert_eq!(s.hotkeys.pin_clipboard, key);
            // 之后用户自己设成一样的：不再替他清，设置里会标红
            s.hotkeys.record = key.clone();
            assert_eq!(s.sanitized().hotkeys.record, key);
        }
    }

    /// 第二轮加的这批字段：老文件（各节都在、唯独没有新字段；或者整个没有 codes 一节）读出来是默认值，
    /// 原有的值一个不动
    #[test]
    fn second_round_fields_default_in_old_files() {
        let old = r#"{
            "general":{"language":"zh-CN","closeToTray":false},
            "appearance":{"theme":"dark","glassEffect":"off"},
            "hotkeys":{"capture":"F6","pasteNext":"Alt+N"},
            "capture":{"jpgQuality":80},
            "ai":{"panel":{"fontSize":16,"width":700,"height":800}},
            "update":{"autoCheck":true,"channel":"global"}
        }"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        let s = s.sanitized();
        assert!(!s.update.auto_download);
        assert_eq!(s.appearance.app_icon, "default");
        assert_eq!(s.hotkeys.record, crate::platform::default_hotkeys().record);
        assert_eq!(s.capture.collage, CollageSettings::default());
        assert_eq!(s.capture.collage.fill, "transparent");
        assert!(s.general.smooth_scroll);
        assert_eq!(s.general.scroll_speed, 100);
        // 0 = 还没记过，校正时不能被夹成最小值
        assert_eq!((s.ai.panel.window_width, s.ai.panel.window_height), (0, 0));
        assert_eq!(s.codes, CodeSettings::default());
        assert!(s.codes.hint_enabled && s.codes.hint_mail && s.codes.hint_totp && s.codes.hint_mask && s.codes.hint_hover);
        assert_eq!(s.codes.hint_sms, hint_sms_by_default(crate::platform::os_major()));
        // 原来的值照旧
        assert_eq!(s.hotkeys.capture, "F6");
        assert_eq!(s.hotkeys.paste_next, "Alt+N");
        assert_eq!(s.appearance.theme, "dark");
        assert_eq!((s.ai.panel.width, s.ai.panel.height), (700, 800));
        assert!(!s.general.close_to_tray);
    }

    /// 短信验证码：系统自己会弹的（macOS 26 起，旧 SDK 编出来的问到的是 16）默认关，别的都默认开
    #[test]
    fn text_codes_are_left_to_the_system_where_it_offers_them() {
        for (os_major, want) in [(0, true), (13, true), (15, true), (16, false), (26, false), (27, false)] {
            assert_eq!(hint_sms_by_default(os_major), want, "{os_major}");
        }
    }

    /// 「短信和邮件里的」拆成两个开关：老的是什么两个就都是什么，写了新的听新的，换完不留旧的
    #[test]
    fn the_old_received_switch_splits_in_two() {
        let default = CodeSettings::default();
        for (codes, sms, mail) in [
            (r#"{"hintReceived":true}"#, true, true),
            (r#"{"hintReceived":false}"#, false, false),
            (r#"{"hintMask":true}"#, default.hint_sms, default.hint_mail),
            // 用过新版、退回旧版又升上来：旧版会把 hintReceived 补回来，两样都有
            (r#"{"hintReceived":true,"hintSms":false,"hintMail":true}"#, false, true),
            (r#"{"hintReceived":false,"hintSms":true}"#, true, false),
            // 手改成了别的东西：当没写
            (r#"{"hintReceived":"yes"}"#, default.hint_sms, default.hint_mail),
        ] {
            let text = format!(r#"{{"appearance":{{"theme":"dark"}},"codes":{codes}}}"#);
            let (s, saved, backups) = load_from(text.as_bytes());
            assert_eq!((s.codes.hint_sms, s.codes.hint_mail, backups), (sms, mail, 0), "{codes}");
            assert!(s.codes.extra.is_empty() && saved.pointer("/codes/hintReceived").is_none(), "{codes}");
            assert_eq!(saved.pointer("/codes/hintSms"), Some(&Value::Bool(sms)), "{codes}");
            // 存盘再读，不会又变
            let (again, saved_again, _) = load_from(saved.to_string().as_bytes());
            assert_eq!((&again.codes, &saved_again), (&s.codes, &saved), "{codes}");
        }
        // 这一节里别的值写错了：只丢那一个，开关照样换过来
        let (s, _, backups) = load_from(br#"{"codes":{"hintReceived":false,"hintMask":"no"}}"#);
        assert!(!s.codes.hint_sms && !s.codes.hint_mail && s.codes.hint_mask);
        assert_eq!(backups, 1);
    }

    #[test]
    fn old_app_icons_migrate_to_their_replacements() {
        for (old, new) in [("yellow", "classic"), ("purple", "gray")] {
            let saved = serde_json::json!({"appearance":{"appIcon":old,"theme":"dark"}});
            let settings = serde_json::from_value::<Settings>(saved).unwrap().sanitized();
            assert_eq!(settings.appearance.app_icon, new);
            assert_eq!(settings.appearance.theme, "dark");
            assert_eq!(settings.sanitized().appearance.app_icon, new);
        }
    }

    /// 用户清掉的录制快捷键（空串）不能又被补上默认值
    #[test]
    fn cleared_record_hotkey_stays_empty() {
        let s: Settings = serde_json::from_str(r#"{"hotkeys":{"record":""}}"#).unwrap();
        assert_eq!(s.sanitized().hotkeys.record, "");
    }

    #[test]
    fn second_round_fields_are_corrected() {
        let bad = r##"{
            "general":{"scrollSpeed":9000},
            "appearance":{"appIcon":"没有这款"},
            "capture":{"collage":{"fill":"rainbow","color":"#12345","padding":999}},
            "ai":{"panel":{"windowWidth":50,"windowHeight":99999}},
            "codes":{"hintMask":false,"blockedSites":[" Example.COM ","example.com","","Bank.cn"],"futureFlag":1}
        }"##;
        let s: Settings = serde_json::from_str(bad).unwrap();
        let s = s.sanitized();
        assert_eq!(s.general.scroll_speed, 200);
        assert_eq!(s.appearance.app_icon, "default");
        assert_eq!(s.capture.collage, CollageSettings { padding: 64, ..Default::default() });
        assert_eq!((s.ai.panel.window_width, s.ai.panel.window_height), (380, 2000));
        assert_eq!(s.codes.blocked_sites, ["example.com", "bank.cn"]);
        // 这一节里只写了一部分：没写的用默认，写了的照旧，不认识的留着
        assert!(!s.codes.hint_mask && s.codes.hint_enabled);
        let back = serde_json::to_value(&s).unwrap();
        assert_eq!(back["codes"]["futureFlag"], 1);

        let mut slow = Settings::default();
        slow.general.scroll_speed = 0;
        assert_eq!(slow.sanitized().general.scroll_speed, 50);

        // 合法的值一个都不改
        let good = r##"{"appearance":{"appIcon":"wine"},"capture":{"collage":{"fill":"color","color":"#f1F1f3","padding":16}},
            "ai":{"panel":{"windowWidth":900,"windowHeight":700}}}"##;
        let s: Settings = serde_json::from_str(good).unwrap();
        let s = s.sanitized();
        assert_eq!(s.appearance.app_icon, "wine");
        assert_eq!(
            s.capture.collage,
            CollageSettings { fill: "color".into(), color: "#f1F1f3".into(), padding: 16 }
        );
        assert_eq!((s.ai.panel.window_width, s.ai.panel.window_height), (900, 700));
    }

    /// 「不提示的网站」超过上限时留最新的：刚点的那个不能被丢掉
    #[test]
    fn blocked_sites_keep_the_newest() {
        let mut s = Settings::default();
        s.codes.blocked_sites = (0..MAX_BLOCKED_SITES + 5).map(|i| format!("site{i}.com")).collect();
        let s = s.sanitized();
        assert_eq!(s.codes.blocked_sites.len(), MAX_BLOCKED_SITES);
        assert_eq!(s.codes.blocked_sites[0], "site5.com");
        assert_eq!(
            s.codes.blocked_sites.last().unwrap(),
            &format!("site{}.com", MAX_BLOCKED_SITES + 4)
        );
    }

    /// 默认快捷键都能被认出来，彼此不重复（重复的话后注册的那个用不了）
    #[test]
    fn default_hotkeys_are_valid_and_distinct() {
        let hk = HotkeySettings::default();
        let keys = [
            &hk.capture,
            &hk.longshot,
            &hk.ocr,
            &hk.clipboard,
            &hk.translate,
            &hk.instant,
            &hk.input_translate,
            &hk.record,
        ];
        for (i, key) in keys.iter().enumerate() {
            assert!(crate::hotkeys::validate(key).is_ok(), "{key}");
            assert!(!keys[..i].contains(key), "{key} 重复");
        }
    }

    #[test]
    fn video_defaults_preserve_existing_record_preferences() {
        for json in [r#"{}"#, r#"{"record":{}}"#] {
            let s = serde_json::from_str::<Settings>(json).unwrap().sanitized();
            assert_eq!((s.record.quality, s.record.max_seconds), (70, 3600));
        }
        for (quality, seconds) in [(50, 300), (95, 900)] {
            let s: Settings = serde_json::from_value(serde_json::json!({
                "record":{"quality":quality,"maxSeconds":seconds,"editBeforeSave":true}
            })).unwrap();
            let s = s.sanitized();
            assert_eq!((s.record.quality, s.record.max_seconds), (quality, seconds));
            assert!(s.record.edit_before_save);
        }
    }

    #[test]
    fn sanitize_clamps_values() {
        let mut s = Settings::default();
        s.capture.mask_opacity = 5.0;
        s.capture.color_format = "cmyk".into();
        s.clipboard.blacklist = vec![" KeePass.EXE ".into(), "".into()];
        let s = s.sanitized();
        assert_eq!(s.capture.mask_opacity, 0.9);
        assert_eq!(s.capture.color_format, "hex");
        assert_eq!(s.clipboard.blacklist, vec!["keepass.exe".to_string()]);
    }

    fn ids(s: &Settings) -> Vec<(&str, bool)> {
        s.translate
            .providers
            .iter()
            .map(|p| (p.id.as_str(), p.enabled))
            .collect()
    }

    #[test]
    fn transmart_is_opt_in_without_overwriting_existing_preferences() {
        let fresh = Settings::default().sanitized();
        assert!(ids(&fresh).contains(&("transmart", false)));
        let existing: Settings = serde_json::from_str(
            r#"{"translate":{"providers":[{"id":"transmart","enabled":true},{"id":"bing","enabled":false},{"id":"youdao","enabled":true}]}}"#,
        ).unwrap();
        let existing = existing.sanitized();
        assert_eq!(&ids(&existing)[..3], &[("transmart", true), ("bing", false), ("youdao", true)]);
    }

    #[test]
    fn old_translate_fields_migrate_to_ordered_list() {
        let text = r#"{"translate":{"freeProviders":["microsoft","google"],"customKind":"deepl"}}"#;
        let s: Settings = serde_json::from_str(text).unwrap();
        let s = s.sanitized();
        assert_eq!(
            ids(&s),
            vec![
                ("deepl", true),
                ("bing", true),
                ("google", true),
                ("transmart", false),
                ("youdao", true),
                ("openai", false),
                // 后来加的要自己填密钥的源：补在最后，默认关着
                ("baidu", false),
                ("caiyun", false),
                ("niutrans", false),
                ("azure", false),
                ("tencentcloud", false),
                ("volcengine", false)
            ]
        );
        assert!(!s.translate.extra.contains_key("freeProviders"));
        assert!(!s.translate.extra.contains_key("customKind"));
    }

    /// 自己添加的翻译：进顺序表（排最后、打开）；标识、类型不对的丢掉；删掉之后顺序表里的也跟着没
    #[test]
    fn custom_translators_join_the_order() {
        let text = r#"{"translate":{"custom":[
            {"id":"custom-a1","name":"我的模型","kind":"ai","url":"http://localhost:11434/v1","model":"qwen"},
            {"id":"bad","name":"x","kind":"ai"},
            {"id":"custom-b2","name":"","kind":"deeplx","url":"https://x/translate"},
            {"id":"custom-c3","name":"y","kind":"ftp"}
        ],"providers":[{"id":"custom-gone","enabled":true},{"id":"google","enabled":true}]}}"#;
        let s: Settings = serde_json::from_str(text).unwrap();
        let s = s.sanitized();
        let custom: Vec<&str> = s.translate.custom.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(custom, vec!["custom-a1", "custom-b2"]);
        assert_eq!(s.translate.custom[1].name, "DEEPLX");
        let all = ids(&s);
        assert_eq!(all[0], ("google", true));
        assert!(!all.iter().any(|(id, _)| *id == "custom-gone"));
        assert!(all.contains(&("custom-a1", true)) && all.contains(&("custom-b2", true)));
    }

    #[test]
    fn brand_rename_updates_untouched_defaults_only() {
        let old = r#"{"capture":{"fileNameTemplate":"CHENOCR_{yyyy}{MM}{dd}_{HH}{mm}{ss}"},"ai":{"systemPrompt":"你是 CHENOCR 里的助手。别的话"}}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        let s = s.sanitized();
        assert_eq!(s.capture.file_name_template, DEFAULT_FILE_NAME);
        assert_eq!(s.ai.system_prompt, "你是 DATO OCR 里的助手。别的话");
        let custom = r#"{"capture":{"fileNameTemplate":"CHENOCR-{yyyy}"}}"#;
        let s: Settings = serde_json::from_str(custom).unwrap();
        assert_eq!(s.sanitized().capture.file_name_template, "CHENOCR-{yyyy}");

        // 第二次改名：DATO COR 时期的默认值也跟着换
        let cor = r#"{"capture":{"fileNameTemplate":"DATO COR_{yyyy}{MM}{dd}_{HH}{mm}{ss}"},"ai":{"systemPrompt":"你是 DATO COR 里的助手。回答简洁"}}"#;
        let s: Settings = serde_json::from_str(cor).unwrap();
        let s = s.sanitized();
        assert_eq!(
            s.capture.file_name_template,
            "DATO OCR_{yyyy}{MM}{dd}_{HH}{mm}{ss}"
        );
        assert_eq!(s.ai.system_prompt, "你是 DATO OCR 里的助手。回答简洁");
    }

    #[test]
    fn provider_list_is_completed_and_deduplicated() {
        let text = r#"{"translate":{"providers":[{"id":"google","enabled":true},{"id":"google","enabled":false},{"id":"nope","enabled":true}]}}"#;
        let s: Settings = serde_json::from_str(text).unwrap();
        let s = s.sanitized();
        assert_eq!(ids(&s)[0], ("google", true));
        assert_eq!(s.translate.providers.len(), TRANSLATE_PROVIDERS.len());
    }
}
