//! 录视频（MP4）：系统的 AVAssetWriter，H.264 交给 VideoToolbox 硬件编码，不用带 FFmpeg。
//!
//! 帧只在画面变了的时候送进来（可变帧率），每帧带自己的时间（从开始录起的毫秒数）；最后一帧
//! 一直持续到 `finish` 给的结束时间。整个写入器只在一个线程（编码线程）上用。
//!
//! 声音：系统声音、麦克风各是一条 AAC 音轨，样本在各自的队列上直接写进文件（时间戳是主机时钟，
//! 和画面的时间对齐：`start` 时告诉写入器"第 0 毫秒"是主机时钟的哪一刻）。两条音轨大多数播放器
//! 只放第一条，所以录完要是有两条（又没开"独立音轨"），`export` 再导出一遍混成一条（剪辑时顺带完成）。
//! 没剪没变速、只是混音的话画面原样拷过去，不重新编码。
//!
//! 写到一半断了（盘满、断电），整个文件都打不开：目录最后才写。系统有个 `movieFragmentInterval` 能边写边留断点，
//! **别开**：编码器会打乱帧的先后（B 帧），帧又隔得不匀时它在断点上报 -16341，整段就录不下去了。
//! 实测 66 段录像坏了 41 段，间隔晃个几十毫秒都会碰上。盘快满了由 `gif_record` 提前停下。
//!
//! 画面编码（H.264 / H.265、码率）按设置里的画质来，导出时也用同一套：`video_settings`。

use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use image::RgbaImage;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderAudioMixOutput, AVAssetReaderOutput, AVAssetReaderStatus,
    AVAssetReaderTrackOutput, AVAssetTrack, AVAssetWriter, AVAssetWriterInput,
    AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus, AVAudioTimePitchAlgorithmSpectral,
    AVError, AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo, AVMutableComposition, AVURLAsset,
    AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264, AVVideoCodecTypeHEVC,
    AVVideoColorPrimariesKey, AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPropertiesKey,
    AVVideoCompressionPropertiesKey, AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey,
    AVVideoMaxKeyFrameIntervalDurationKey, AVVideoProfileLevelH264HighAutoLevel,
    AVVideoProfileLevelKey, AVVideoTransferFunctionKey, AVVideoTransferFunction_ITU_R_709_2,
    AVVideoWidthKey, AVVideoYCbCrMatrixKey, AVVideoYCbCrMatrix_ITU_R_709_2,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    kCMTimeInvalid, CMFormatDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime, CMTimeRange,
};
use objc2_core_video::{
    kCVPixelFormatType_32BGRA, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress,
    CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};
use parking_lot::Mutex;

use super::media::{self, CaptureSource, SampleSink, SystemAudio};
use crate::error::{AppError, AppResult};
use crate::platform::types::{VideoEdit, VideoEncoding, VideoOptions};

/// 编码器暂时收不下（`isReadyForMoreMediaData` 为假）时最多等多久
const READY_WAIT: Duration = Duration::from_secs(2);
/// 'aac '
const AAC: u32 = 0x6161_6320;
/// 'lpcm'
const LPCM: u32 = 0x6c70_636d;
/// '420v'：解码出来直接是编码器要的格式，省一次转换
const YUV420V: u32 = 0x3432_3076;
/// 导出时编码器多久没收下一个样本就算卡死
const STALL: Duration = Duration::from_secs(20);
/// 导出的成片最短多少纳秒：文件里的时间一格是 1/600 秒，不到一格的会被当成 0，最后一帧的长短又变回系统猜的
const MIN_EXPORT_NS: i64 = 2_000_000;
/// 最后一帧离结尾超过这么远（纳秒）就补一张，见 `tail_frame`
const TAIL_GAP_NS: i64 = 100_000_000;

/// 一条音轨。样本在声音的队列上写，结束时在编码线程上收尾，所以包一层锁
struct AudioTrack {
    input: Mutex<Option<Retained<AVAssetWriterInput>>>,
    /// 第一段声音的时间戳和主机时钟差多少（纳秒），只记日志，看时钟对不对得上
    logged: Mutex<bool>,
    /// 写进去过声音。一段都没写过的音轨（麦克风没开成）系统写完时会扔掉，不能算进文件的音轨数
    wrote: AtomicBool,
    name: &'static str,
}

/// 声音那边要看的状态：会话从主机时钟的哪一刻开始（开始之前的声音丢掉）
struct AudioShared {
    start_ns: AtomicI64,
    tracks: Vec<AudioTrack>,
}

// SAFETY: AVAssetWriterInput 只在锁里用（同一时刻只有一个线程碰它）；AVAssetWriter 允许
// 不同的输入在不同的线程上追加样本
unsafe impl Send for AudioShared {}
unsafe impl Sync for AudioShared {}

impl AudioShared {
    fn append(&self, i: usize, buffer: &CMSampleBuffer) {
        let start = self.start_ns.load(Ordering::Acquire);
        if start == i64::MAX {
            return;
        }
        let Some(track) = self.tracks.get(i) else {
            return;
        };
        // SAFETY: 回调期间缓冲区有效，只读时间戳
        let pts = media::to_ns(unsafe { buffer.presentation_time_stamp() });
        {
            let mut logged = track.logged.lock();
            if !*logged {
                *logged = true;
                tracing::debug!(
                    track = track.name,
                    lag_ms = (media::host_now_ns() - pts) / 1_000_000,
                    "第一段声音"
                );
            }
        }
        if pts < start {
            return;
        }
        let guard = track.input.lock();
        let Some(input) = guard.as_ref() else { return };
        // SAFETY: 输入还没结束（结束时会先把它从锁里拿走）；样本是系统给的有效音频
        unsafe {
            if !input.isReadyForMoreMediaData() {
                return;
            }
            if input.appendSampleBuffer(buffer) {
                track.wrote.store(true, Ordering::Release);
            } else {
                tracing::debug!(track = track.name, "写声音失败");
            }
        }
    }
}

pub struct VideoWriter {
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    width: u32,
    height: u32,
    last_ms: Option<u64>,
    /// 最后写进去的那一帧，结尾可能要再放一次（`tail_frame`）
    last_frame: Option<CFRetained<CVPixelBuffer>>,
    /// 第 0 毫秒对应的主机时钟（纳秒）；`start` 之前是 None
    origin_ns: Option<i64>,
    audio: Arc<AudioShared>,
    system: Option<SystemAudio>,
    mic: Option<CaptureSource>,
    /// 没开成的声音（没权限之类），录完提示用户
    warnings: Vec<String>,
}

fn av_err(what: &str, err: Option<Retained<objc2_foundation::NSError>>) -> AppError {
    match err {
        Some(e) if AVError(e.code()) == AVError::DiskFull => AppError::no_space(),
        Some(e) => AppError::msg(format!("{what}：{}", e.localizedDescription())),
        None => AppError::msg(what.to_string()),
    }
}

fn number(v: u32) -> Retained<NSNumber> {
    NSNumber::new_u32(v)
}

fn audio_input(channels: u32, realtime: bool) -> Option<Retained<AVAssetWriterInput>> {
    // SAFETY: AVFoundation 导出的常量
    let audio = unsafe { AVMediaTypeAudio }?;
    let settings = NSDictionary::<NSString, AnyObject>::from_slices(
        &[
            &*NSString::from_str("AVFormatIDKey"),
            &*NSString::from_str("AVSampleRateKey"),
            &*NSString::from_str("AVNumberOfChannelsKey"),
            &*NSString::from_str("AVEncoderBitRateKey"),
        ],
        &[
            number(AAC).as_ref(),
            NSNumber::new_f64(48_000.0).as_ref(),
            number(channels).as_ref(),
            number(if channels > 1 { 160_000 } else { 96_000 }).as_ref(),
        ],
    );
    // SAFETY: 设置字典的键值都是 AVFoundation 认的
    unsafe {
        let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            audio,
            Some(&settings),
        );
        input.setExpectsMediaDataInRealTime(realtime);
        Some(input)
    }
}

/// 声音解码成什么：48k 立体声 16 位
fn pcm_settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    NSDictionary::<NSString, AnyObject>::from_slices(
        &[
            &*NSString::from_str("AVFormatIDKey"),
            &*NSString::from_str("AVSampleRateKey"),
            &*NSString::from_str("AVNumberOfChannelsKey"),
            &*NSString::from_str("AVLinearPCMBitDepthKey"),
            &*NSString::from_str("AVLinearPCMIsFloatKey"),
            &*NSString::from_str("AVLinearPCMIsBigEndianKey"),
            &*NSString::from_str("AVLinearPCMIsNonInterleaved"),
        ],
        &[
            number(LPCM).as_ref(),
            NSNumber::new_f64(48_000.0).as_ref(),
            number(2).as_ref(),
            number(16).as_ref(),
            NSNumber::new_bool(false).as_ref(),
            NSNumber::new_bool(false).as_ref(),
            NSNumber::new_bool(false).as_ref(),
        ],
    )
}

/// 画面的编码设置：H.264（High）或 H.265，码率按画质算，关键帧最多隔 5 秒
fn video_settings(
    width: u32,
    height: u32,
    enc: VideoEncoding,
) -> AppResult<Retained<NSDictionary<NSString, AnyObject>>> {
    let bitrate = enc.bitrate(width, height);
    // SAFETY: 都是 AVFoundation 导出的键和值，进程里一直有效
    unsafe {
        let (
            Some(codec_key),
            Some(width_key),
            Some(height_key),
            Some(props_key),
            Some(bitrate_key),
            Some(fps_key),
            Some(keyframe_key),
            Some(h264),
            Some(hevc),
        ) = (
            AVVideoCodecKey,
            AVVideoWidthKey,
            AVVideoHeightKey,
            AVVideoCompressionPropertiesKey,
            AVVideoAverageBitRateKey,
            AVVideoExpectedSourceFrameRateKey,
            AVVideoMaxKeyFrameIntervalDurationKey,
            AVVideoCodecTypeH264,
            AVVideoCodecTypeHEVC,
        )
        else {
            return Err(AppError::msg("系统不支持 H.264 编码"));
        };
        let rate = number(bitrate);
        let fps = number(enc.fps.max(1));
        let keyframe = NSNumber::new_f64(5.0);
        let mut keys: Vec<&NSString> = vec![bitrate_key, fps_key, keyframe_key];
        let mut values: Vec<&AnyObject> = vec![rate.as_ref(), fps.as_ref(), keyframe.as_ref()];
        if !enc.hevc {
            if let (Some(profile_key), Some(high)) =
                (AVVideoProfileLevelKey, AVVideoProfileLevelH264HighAutoLevel)
            {
                keys.push(profile_key);
                values.push(high.as_ref());
            }
        }
        let props = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
        let codec: &NSString = if enc.hevc { hevc } else { h264 };
        let w = number(width);
        let h = number(height);
        let mut keys: Vec<&NSString> = vec![codec_key, width_key, height_key, props_key];
        let mut values: Vec<&AnyObject> =
            vec![codec.as_ref(), w.as_ref(), h.as_ref(), props.as_ref()];
        // 编码器一律按高清的标准（BT.709）换算颜色，得在文件里写明：不写的话播放的一方只能按尺寸猜，
        // 小画面（704×576 以内）会当成标清，颜色就偏了
        let color = color_709();
        if let (Some(key), Some(color)) = (AVVideoColorPropertiesKey, &color) {
            keys.push(key);
            values.push(color.as_ref());
        }
        Ok(NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values))
    }
}

/// 高清的色彩标准（BT.709）：原色、亮度曲线、换算矩阵三项都要写
fn color_709() -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
    // SAFETY: 都是 AVFoundation 导出的键和值，进程里一直有效
    unsafe {
        Some(NSDictionary::<NSString, AnyObject>::from_slices(
            &[AVVideoColorPrimariesKey?, AVVideoTransferFunctionKey?, AVVideoYCbCrMatrixKey?],
            &[
                AVVideoColorPrimaries_ITU_R_709_2?.as_ref(),
                AVVideoTransferFunction_ITU_R_709_2?.as_ref(),
                AVVideoYCbCrMatrix_ITU_R_709_2?.as_ref(),
            ],
        ))
    }
}

/// 光告诉系统到哪结束不够：最后一帧在文件里只有上一帧的间隔那么长。没有音轨时系统另记一笔撑到结尾（有的播放器
/// 不认），有音轨时干脆不管，声音又先停了的话整个文件就短一截。所以在它和结尾之间再放一张一样的，放在哪由这里算：
/// 过了中点，按间隔猜出来的长度就够到结尾，多出来的系统会截掉。离结尾很近的不用补
fn tail_frame(last_ns: i64, end_ns: i64) -> Option<i64> {
    let gap = end_ns - last_ns;
    (gap > TAIL_GAP_NS).then_some(last_ns + gap / 5 * 3)
}

/// 同一帧画面，换个时间
fn at_time(sample: &CMSampleBuffer, at: CMTime) -> Option<CFRetained<CMSampleBuffer>> {
    // SAFETY: 时间信息只有一条，复制时读完；输出是本地变量，成功时得到自己持有的引用
    unsafe {
        let timing = CMSampleTimingInfo {
            duration: kCMTimeInvalid,
            presentationTimeStamp: at,
            decodeTimeStamp: kCMTimeInvalid,
        };
        let mut out = std::ptr::null_mut();
        CMSampleBuffer::create_copy_with_new_timing(
            None,
            sample,
            1,
            &timing,
            NonNull::from(&mut out),
        );
        NonNull::new(out).map(|p| CFRetained::from_raw(p))
    }
}

impl VideoWriter {
    /// `width`、`height` 必须是偶数（H.264 的要求，调用方负责裁）。
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        options: VideoOptions,
    ) -> AppResult<Self> {
        let mut writer = Self::open(path, width, height, fps, options)?;
        writer.listen();
        Ok(writer)
    }

    /// 建好文件、画面和要录的几条音轨，声音源还没开
    fn open(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        options: VideoOptions,
    ) -> AppResult<Self> {
        if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
            return Err(AppError::msg("视频尺寸必须是正的偶数"));
        }
        // 文件已存在的话 AVAssetWriter 直接失败
        let _ = std::fs::remove_file(path);
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: 这些常量是 AVFoundation 导出的字符串，进程里一直有效
        let (file_type, media_type) = unsafe { (AVFileTypeMPEG4, AVMediaTypeVideo) };
        let (Some(file_type), Some(media_type)) = (file_type, media_type) else {
            return Err(AppError::msg("系统不支持写 MP4"));
        };
        // SAFETY: url、文件类型都有效
        let writer = unsafe { AVAssetWriter::assetWriterWithURL_fileType_error(&url, file_type) }
            .map_err(|e| av_err("创建视频文件失败", Some(e)))?;

        let settings = video_settings(
            width,
            height,
            VideoEncoding {
                fps,
                ..options.encoding
            },
        )?;
        // SAFETY: 设置字典的键值都是 AVFoundation 认的类型
        let input = unsafe {
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                media_type,
                Some(&settings),
            )
        };
        // SAFETY: 普通的属性设置和对象创建
        let adaptor = unsafe {
            input.setExpectsMediaDataInRealTime(true);
            AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(&input, None)
        };
        // SAFETY: 还没开始写，可以加输入
        unsafe { writer.addInput(&input) };

        // 声音：先把音轨加上（开始写之后就不能加了），再开声音源（`listen`）
        let mut tracks = Vec::new();
        for (on, name, channels) in [
            (options.system_audio, "system", 2),
            (options.microphone, "mic", 1),
        ] {
            if !on {
                continue;
            }
            let Some(track) = audio_input(channels, true) else {
                continue;
            };
            // SAFETY: 还没开始写
            if unsafe { writer.canAddInput(&track) } {
                unsafe { writer.addInput(&track) };
                tracks.push(AudioTrack {
                    input: Mutex::new(Some(track)),
                    logged: Mutex::new(false),
                    wrote: AtomicBool::new(false),
                    name,
                });
            }
        }
        let audio = Arc::new(AudioShared {
            start_ns: AtomicI64::new(i64::MAX),
            tracks,
        });
        // SAFETY: 输入都加好了
        if !unsafe { writer.startWriting() } {
            return Err(av_err("开始写视频失败", unsafe { writer.error() }));
        }

        Ok(Self {
            writer,
            input,
            adaptor,
            width,
            height,
            last_ms: None,
            last_frame: None,
            origin_ns: None,
            audio,
            system: None,
            mic: None,
            warnings: Vec::new(),
        })
    }

    /// 开声音源，每条音轨一个。没开成的（没权限之类）记下原因，画面照录
    fn listen(&mut self) {
        for (i, track) in self.audio.tracks.iter().enumerate() {
            let shared = self.audio.clone();
            let sink: SampleSink =
                Arc::new(move |buffer: &CMSampleBuffer| shared.append(i, buffer));
            let started = match track.name {
                "system" => SystemAudio::start(sink).map(|s| self.system = Some(s)),
                _ => CaptureSource::microphone(sink).map(|s| self.mic = Some(s)),
            };
            if let Err(err) = started {
                tracing::warn!("录视频的声音没开成：{err}");
                self.warnings.push(err.to_string());
            }
        }
    }

    /// 开始计时：`origin` 是第 0 毫秒（录制线程开始数时间的那一刻）。之前到的声音丢掉
    pub fn start(&mut self, origin: Instant) {
        if self.origin_ns.is_some() {
            return;
        }
        let ns = media::instant_to_host_ns(origin);
        // SAFETY: 已经开始写了，会话只开一次
        unsafe { self.writer.startSessionAtSourceTime(media::ns_time(ns)) };
        self.origin_ns = Some(ns);
        self.audio.start_ns.store(ns, Ordering::Release);
    }

    /// 没开成的声音（给用户看的原因）
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// 写一帧。`frame` 至少 `width × height`（多出来的右边、下边裁掉）；时间不比上一帧晚的丢掉。
    /// 返回写进去了没有：编码器收不下时丢掉这一帧，不算出错
    pub fn push(&mut self, frame: &RgbaImage, ms: u64) -> AppResult<bool> {
        if self.last_ms.is_some_and(|last| ms <= last) {
            return Ok(false);
        }
        if frame.width() < self.width || frame.height() < self.height {
            return Err(AppError::msg("视频帧尺寸不对"));
        }
        // 录制线程没给起点（不会发生）：就拿第一帧当起点
        if self.origin_ns.is_none() {
            self.start(Instant::now() - Duration::from_millis(ms));
        }
        let origin = self.origin_ns.unwrap_or_default();
        let started = Instant::now();
        // SAFETY: 只读状态
        while !unsafe { self.input.isReadyForMoreMediaData() } {
            if started.elapsed() > READY_WAIT {
                // 编码器卡住了：丢这一帧，别把录制拖死
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let buffer = self.pixel_buffer(frame)?;
        let at = media::ns_time(origin + ms as i64 * 1_000_000);
        // SAFETY: buffer 是刚建好、填好的 BGRA 像素缓冲；时间是递增的
        let ok = unsafe {
            self.adaptor
                .appendPixelBuffer_withPresentationTime(&buffer, at)
        };
        if !ok {
            return Err(av_err("写视频帧失败", unsafe { self.writer.error() }));
        }
        self.last_ms = Some(ms);
        self.last_frame = Some(buffer);
        Ok(true)
    }

    /// RGBA → BGRA，放进一个新的 CVPixelBuffer
    fn pixel_buffer(&self, frame: &RgbaImage) -> AppResult<CFRetained<CVPixelBuffer>> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        // SAFETY: 输出指针指向本地变量；成功时得到一个 +1 引用计数的缓冲
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                w,
                h,
                kCVPixelFormatType_32BGRA,
                None,
                NonNull::from(&mut out),
            )
        };
        let Some(raw) = NonNull::new(out).filter(|_| status == 0) else {
            return Err(AppError::msg(format!("创建视频帧缓冲失败（{status}）")));
        };
        // SAFETY: CVPixelBufferCreate 返回的是自己持有的引用
        let buffer = unsafe { CFRetained::from_raw(raw) };
        // SAFETY: 锁住再写，写完解锁；每行按缓冲自己的行宽走
        unsafe {
            CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            let base = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRow(&buffer);
            if !base.is_null() {
                let src = frame.as_raw();
                let src_stride = frame.width() as usize * 4;
                for y in 0..h {
                    let row = std::slice::from_raw_parts_mut(base.add(y * stride), w * 4);
                    let from = &src[y * src_stride..y * src_stride + w * 4];
                    crate::imaging::swap_rb_opaque(from, row);
                }
            }
            CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
        }
        Ok(buffer)
    }

    /// 先停声音源，再把音轨从锁里拿出来收尾（之后再来的样本直接丢掉）
    fn close_audio(&mut self) {
        if let Some(s) = self.system.take() {
            s.stop();
        }
        if let Some(m) = self.mic.take() {
            m.stop();
        }
        for track in &self.audio.tracks {
            if let Some(input) = track.input.lock().take() {
                // SAFETY: 这条音轨不会再写了
                unsafe { input.markAsFinished() };
            }
        }
    }

    /// 写完：最后一帧持续到 `end_ms`，等文件落盘。一帧都没有的话报错（文件删掉）。
    /// 返回文件里真有声音的音轨有几条。
    pub fn finish(mut self, end_ms: u64) -> AppResult<usize> {
        self.close_audio();
        let (Some(last), Some(origin)) = (self.last_ms, self.origin_ns) else {
            // SAFETY: 放弃写入
            unsafe { self.writer.cancelWriting() };
            return Err(AppError::msg("没有录到画面"));
        };
        let (tx, rx) = mpsc::channel::<()>();
        let done = RcBlock::new(move || {
            let _ = tx.send(());
        });
        let end = origin + end_ms.max(last + 1) as i64 * 1_000_000;
        if let Some(at) = tail_frame(origin + last as i64 * 1_000_000, end) {
            // SAFETY: 时间在最后一帧和结尾之间；没写进去也不要紧，只是短一点
            unsafe {
                let ready = self.input.isReadyForMoreMediaData();
                if let Some(frame) = self.last_frame.as_ref().filter(|_| ready) {
                    self.adaptor
                        .appendPixelBuffer_withPresentationTime(frame, media::ns_time(at));
                }
            }
        }
        // SAFETY: 结束时间不早于最后一帧；回调在别的线程上调，只发个信号
        unsafe {
            self.input.markAsFinished();
            self.writer.endSessionAtSourceTime(media::ns_time(end));
            self.writer.finishWritingWithCompletionHandler(&done);
        }
        if rx.recv_timeout(Duration::from_secs(30)).is_err() {
            return Err(AppError::msg("写视频文件超时"));
        }
        // SAFETY: 只读状态
        match unsafe { self.writer.status() } {
            AVAssetWriterStatus::Completed => Ok(self
                .audio
                .tracks
                .iter()
                .filter(|t| t.wrote.load(Ordering::Acquire))
                .count()),
            _ => Err(av_err("写视频文件失败", unsafe {
                self.writer.error()
            })),
        }
    }
}

impl Drop for VideoWriter {
    fn drop(&mut self) {
        self.close_audio();
    }
}

/// 剪辑 / 混音：从 `src` 取 `[start, end)` 一段、按倍速，重新编码到 `dst`。
///
/// 要的是整段、1 倍速，只把几条音轨混成一条时，画面原样拷过去：一小时的录像重新编码要十分钟、画质还白损失
/// 一次，原样拷一分多钟（声音总得重新压）。万一没拷成，再照平常那样重新编码。
///
/// 不用 AVAssetExportSession：它的预设只有"最高质量"这类，码率很高，剪一刀文件反而比原来大好几倍。
/// 这里自己读（AVAssetReader，读组合好的那一段，变速由组合完成）、自己写（AVAssetWriter，
/// 画面编码和录制时一样按 `encoding`）。`mix` 时几条音轨混成一条，否则每条各自保留；
/// 变速时声音保持原来的音调。
pub fn export(
    src: &Path,
    dst: &Path,
    edit: VideoEdit,
    encoding: VideoEncoding,
    mix: bool,
) -> AppResult<()> {
    if mix {
        match export_with(src, dst, edit, encoding, mix, true) {
            Ok(Exported::Done) => return Ok(()),
            Ok(Exported::NeedsEncoding) => {}
            // 重新编码也要这么大的地方，再写一遍只是又把盘塞满一次
            Err(err) if err.is_no_space() => return Err(err),
            Err(err) => tracing::warn!("画面没能原样拷过去，改成重新编码：{err}"),
        }
    }
    export_with(src, dst, edit, encoding, mix, false).map(|_| ())
}

/// `export_with` 做到了哪一步
enum Exported {
    Done,
    /// 剪过、变过速，画面不能原样拷。什么都还没写
    NeedsEncoding,
}

/// `copy`：只试画面原样拷那条路
// 同步读轨道的老接口（新接口是异步回调），这里本来就在后台线程上等结果，用老的简单
#[allow(deprecated)]
fn export_with(
    src: &Path,
    dst: &Path,
    edit: VideoEdit,
    encoding: VideoEncoding,
    mix: bool,
    copy: bool,
) -> AppResult<Exported> {
    let _ = std::fs::remove_file(dst);
    let src_url = NSURL::fileURLWithPath(&NSString::from_str(&src.to_string_lossy()));
    let dst_url = NSURL::fileURLWithPath(&NSString::from_str(&dst.to_string_lossy()));
    // SAFETY: AVFoundation 导出的常量
    let (Some(video_type), Some(audio_type), Some(file_type)) = (
        unsafe { AVMediaTypeVideo },
        unsafe { AVMediaTypeAudio },
        unsafe { AVFileTypeMPEG4 },
    ) else {
        return Err(AppError::msg("系统不支持导出视频"));
    };
    // SAFETY: 组合、读写器都在这个线程上建和用，参数是刚建好的对象；样本缓冲只在这一轮里用
    unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&src_url, None);
        let total = media::to_ns(asset.duration()).max(0);
        let start = (edit.start_ms as i64 * 1_000_000).clamp(0, total);
        let end = (edit.end_ms as i64 * 1_000_000).clamp(start, total);
        // record_edit 已校验最小剪辑长度。整段不足 100ms 的录制也能变速或混音，
        // 这里只拒绝按实际素材时长截取后为空的范围。
        if end <= start {
            return Err(AppError::msg("剪出来的片段太短了"));
        }
        let length = end - start;
        let speed = edit.speed.clamp(0.25, 4.0);
        let stretch = (speed - 1.0).abs() > 0.001;
        // 录了多久按毫秒记、文件里按 1/600 秒记，两头对不齐，差几毫秒也是整段
        if copy && (stretch || start > 0 || total - end > 5_000_000) {
            return Ok(Exported::NeedsEncoding);
        }
        let comp = AVMutableComposition::composition();
        for media_type in [video_type, audio_type] {
            for track in asset.tracksWithMediaType(media_type).iter() {
                // 这条轨道和要的那一段重叠的部分（声音可能比画面晚开始一点）
                let range = track.timeRange();
                let t0 = media::to_ns(range.start).max(start);
                let t1 = (media::to_ns(range.start) + media::to_ns(range.duration)).min(end);
                if t1 <= t0 {
                    continue;
                }
                let Some(dest) = comp.addMutableTrackWithMediaType_preferredTrackID(media_type, 0)
                else {
                    continue;
                };
                let piece = CMTimeRange {
                    start: media::ns_time(t0),
                    duration: media::ns_time(t1 - t0),
                };
                if let Err(err) = dest.insertTimeRange_ofTrack_atTime_error(
                    piece,
                    &track,
                    media::ns_time(t0 - start),
                ) {
                    return Err(AppError::msg(format!(
                        "剪辑视频失败：{}",
                        err.localizedDescription()
                    )));
                }
            }
        }
        if stretch {
            comp.scaleTimeRange_toDuration(
                CMTimeRange {
                    start: media::ns_time(0),
                    duration: media::ns_time(length),
                },
                media::ns_time((length as f64 / speed) as i64),
            );
        }

        // ── 读：画面解码成 420v（原样拷的不解码），声音解码成 48k 立体声 PCM（几条混成一条，或各自一路） ──
        let reader = AVAssetReader::assetReaderWithAsset_error(&comp)
            .map_err(|e| av_err("读取视频失败", Some(e)))?;
        let videos = comp.tracksWithMediaType(video_type);
        let Some(vtrack) = videos.iter().next() else {
            return Err(AppError::msg("视频里没有画面"));
        };
        let size = vtrack.naturalSize();
        let (w, h) = (
            ((size.width.round() as u32) & !1).max(2),
            ((size.height.round() as u32) & !1).max(2),
        );
        let pixel = NSDictionary::<NSString, AnyObject>::from_slices(
            &[&*NSString::from_str("PixelFormatType")],
            &[number(YUV420V).as_ref()],
        );
        let vout = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
            &vtrack,
            (!copy).then_some(&*pixel),
        );
        vout.setAlwaysCopiesSampleData(false);
        reader.addOutput(&vout);

        let pcm = pcm_settings();
        let audios = comp.tracksWithMediaType(audio_type);
        let audio_tracks: Vec<Retained<AVAssetTrack>> = audios
            .iter()
            .map(|t| Retained::into_super(Retained::into_super(t)))
            .collect();
        let groups: Vec<Vec<&AVAssetTrack>> = if audio_tracks.is_empty() {
            Vec::new()
        } else if mix {
            vec![audio_tracks.iter().map(|t| &**t).collect()]
        } else {
            audio_tracks.iter().map(|t| vec![&**t]).collect()
        };
        let mut aouts = Vec::new();
        for group in groups {
            let out =
                AVAssetReaderAudioMixOutput::assetReaderAudioMixOutputWithAudioTracks_audioSettings(
                    &NSArray::from_slice(&group),
                    Some(&pcm),
                );
            out.setAlwaysCopiesSampleData(false);
            if let Some(spectral) = AVAudioTimePitchAlgorithmSpectral {
                out.setAudioTimePitchAlgorithm(spectral);
            }
            if reader.canAddOutput(&out) {
                reader.addOutput(&out);
                aouts.push(Retained::into_super(out));
            }
        }

        // ── 写：画面按 encoding 编码，声音 AAC ──
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&dst_url, file_type)
            .map_err(|e| av_err("创建视频文件失败", Some(e)))?;
        let vin = if copy {
            // 原样写进 MP4 得先告诉它里面是什么编码
            let format = vtrack
                .formatDescriptions()
                .firstObject()
                .ok_or_else(|| AppError::msg("视频里没有画面"))?;
            // CoreFoundation 的对象，不能按 Objective-C 的类型转；视频轨道给的一定是 CMFormatDescription
            let format = &*Retained::as_ptr(&format).cast::<CMFormatDescription>();
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                video_type,
                None,
                Some(format),
            )
        } else {
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                video_type,
                Some(&*video_settings(w, h, encoding)?),
            )
        };
        vin.setExpectsMediaDataInRealTime(false);
        vin.setTransform(vtrack.preferredTransform());
        writer.addInput(&vin);
        let mut pairs: Vec<(
            Retained<AVAssetReaderOutput>,
            Retained<AVAssetWriterInput>,
            bool,
        )> = vec![(Retained::into_super(vout), vin, false)];
        for out in aouts {
            let Some(ain) = audio_input(2, false) else {
                continue;
            };
            if writer.canAddInput(&ain) {
                writer.addInput(&ain);
                pairs.push((out, ain, false));
            }
        }
        if !writer.startWriting() {
            return Err(av_err("开始写视频失败", writer.error()));
        }
        if !reader.startReading() {
            writer.cancelWriting();
            return Err(av_err("读取视频失败", reader.error()));
        }
        writer.startSessionAtSourceTime(media::ns_time(0));

        let out_ns = ((length as f64 / speed) as i64).max(MIN_EXPORT_NS);
        // 画面的最后一帧，结尾可能要再放一次（`tail_frame`）。原样拷的样本自己带着时长，不用补
        let mut last_picture = None;
        // 一个线程轮流喂：哪路编码器收得下就往哪路塞（写入器要画面、声音交错着来，只喂一路会卡住）
        let mut last_progress = Instant::now();
        loop {
            let mut progressed = false;
            let mut pending = false;
            // 第 0 路是画面
            for (i, (out, input, done)) in pairs.iter_mut().enumerate() {
                if *done {
                    continue;
                }
                pending = true;
                while input.isReadyForMoreMediaData() {
                    match out.copyNextSampleBuffer() {
                        Some(buffer) => {
                            if !input.appendSampleBuffer(&buffer) {
                                reader.cancelReading();
                                return Err(av_err("导出视频失败", writer.error()));
                            }
                            if i == 0 && !copy {
                                last_picture = Some(buffer);
                            }
                        }
                        None => {
                            // 画面那一路读完了
                            if let Some(last) = last_picture.take_if(|_| i == 0) {
                                let at = media::to_ns(last.presentation_time_stamp());
                                let again = tail_frame(at, out_ns)
                                    .and_then(|at| at_time(&last, media::ns_time(at)));
                                if let Some(again) = again {
                                    input.appendSampleBuffer(&again);
                                }
                            }
                            input.markAsFinished();
                            *done = true;
                        }
                    }
                    progressed = true;
                    if *done {
                        break;
                    }
                }
            }
            if !pending {
                break;
            }
            if reader.status() == AVAssetReaderStatus::Failed {
                writer.cancelWriting();
                return Err(av_err("读取视频失败", reader.error()));
            }
            if writer.status() == AVAssetWriterStatus::Failed {
                reader.cancelReading();
                return Err(av_err("导出视频失败", writer.error()));
            }
            if progressed {
                last_progress = Instant::now();
            } else if last_progress.elapsed() > STALL {
                reader.cancelReading();
                writer.cancelWriting();
                return Err(AppError::msg("导出视频卡住了"));
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        // 说清楚到哪结束：不说的话最后一帧多长由系统猜（按上一帧的间隔，只有一帧就是 1/15 秒），
        // 末尾画面一直没变的片段会短一大截
        writer.endSessionAtSourceTime(media::ns_time(out_ns));
        let (tx, rx) = mpsc::channel::<()>();
        let done = RcBlock::new(move || {
            let _ = tx.send(());
        });
        writer.finishWritingWithCompletionHandler(&done);
        if rx.recv_timeout(Duration::from_secs(60)).is_err() {
            return Err(AppError::msg("写视频文件超时"));
        }
        match writer.status() {
            AVAssetWriterStatus::Completed => Ok(Exported::Done),
            _ => Err(av_err("导出视频失败", writer.error())),
        }
    }
}

/// 测试用：把写好的文件读回来核对。画面取正中间那个像素，声音看多长、从哪儿开始响
#[cfg(test)]
pub struct Probe {
    /// 整个文件多长（毫秒）
    pub ms: f64,
    pub size: (u32, u32),
    /// 每帧什么时候出（毫秒）、正中间的颜色（RGB）
    pub frames: Vec<(f64, [u8; 3])>,
    /// 每条音轨：（多长，从哪儿开始响），毫秒
    pub audio: Vec<(f64, f64)>,
}

#[cfg(test)]
#[allow(deprecated)]
pub fn probe(path: &Path) -> Probe {
    use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};

    let ms_of = |t: CMTime| media::to_ns(t) as f64 / 1e6;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: 只读文件；样本缓冲只在这一轮里用，像素缓冲锁住再读
    unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let read = |track: &AVAssetTrack, settings: &NSDictionary<NSString, AnyObject>| {
            let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
            let out = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                track,
                Some(settings),
            );
            reader.addOutput(&out);
            assert!(reader.startReading());
            let mut samples = Vec::new();
            while let Some(s) = out.copyNextSampleBuffer() {
                samples.push(s);
            }
            assert_eq!(reader.status(), AVAssetReaderStatus::Completed);
            samples
        };
        let videos = asset.tracksWithMediaType(AVMediaTypeVideo.unwrap());
        assert_eq!(videos.count(), 1);
        let bgra = NSDictionary::<NSString, AnyObject>::from_slices(
            &[&*NSString::from_str("PixelFormatType")],
            &[number(kCVPixelFormatType_32BGRA).as_ref()],
        );
        let mut size = (0, 0);
        let mut frames = Vec::new();
        for sample in read(&videos.objectAtIndex(0), &bgra) {
            let Some(image) = sample.image_buffer() else { continue };
            CVPixelBufferLockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly);
            let (w, h) = (CVPixelBufferGetWidth(&image), CVPixelBufferGetHeight(&image));
            let at = h / 2 * CVPixelBufferGetBytesPerRow(&image) + w / 2 * 4;
            let p = CVPixelBufferGetBaseAddress(&image).cast::<u8>().add(at);
            frames.push((ms_of(sample.presentation_time_stamp()), [*p.add(2), *p.add(1), *p]));
            CVPixelBufferUnlockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly);
            size = (w as u32, h as u32);
        }
        let pcm = pcm_settings();
        let audio = asset.tracksWithMediaType(AVMediaTypeAudio.unwrap());
        let audio = audio
            .iter()
            .map(|track| {
                let (mut total, mut loud) = (0usize, None);
                for sample in read(&track, &pcm) {
                    let Some(block) = sample.data_buffer() else { continue };
                    let mut bytes = vec![0u8; block.data_length()];
                    if let Some(to) = NonNull::new(bytes.as_mut_ptr().cast()) {
                        block.copy_data_bytes(0, bytes.len(), to);
                    }
                    // 48k 立体声 16 位，一帧 4 个字节；只看左声道
                    for frame in bytes.chunks_exact(4) {
                        if loud.is_none() && i16::from_le_bytes([frame[0], frame[1]]).abs() > 1500 {
                            loud = Some(total);
                        }
                        total += 1;
                    }
                }
                let ms = |n: usize| n as f64 / 48.0;
                (ms(total), loud.map_or(f64::NAN, ms))
            })
            .collect();
        Probe { ms: ms_of(asset.duration()), size, frames, audio }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn out_dir() -> PathBuf {
        PathBuf::from(std::env::var("CHENOCR_SMOKE_OUT").unwrap())
    }

    fn encoding(hevc: bool) -> VideoEncoding {
        VideoEncoding { hevc, ..VideoEncoding::default() }
    }

    /// 只建音轨、不开声音源：声音由测试自己造（真的开了要屏幕录制、麦克风权限）
    fn writer(path: &Path, (w, h): (u32, u32), tracks: usize, hevc: bool) -> VideoWriter {
        let options = VideoOptions {
            system_audio: tracks > 0,
            microphone: tracks > 1,
            encoding: encoding(hevc),
        };
        VideoWriter::open(path, w, h, 30, options).unwrap()
    }

    fn plain(size: (u32, u32), color: [u8; 3]) -> RgbaImage {
        RgbaImage::from_pixel(size.0, size.1, image::Rgba([color[0], color[1], color[2], 255]))
    }

    /// 一段正弦波，格式和真的声音源一样：系统声音双声道、麦克风单声道，48k 浮点。`at`：主机时钟（纳秒）
    fn tone(at: i64, ms: i64, channels: u32, hz: f32) -> CFRetained<CMSampleBuffer> {
        use objc2_core_media::{
            kCMBlockBufferAssureMemoryNowFlag, CMAudioFormatDescriptionCreate,
            CMAudioSampleBufferCreateReadyWithPacketDescriptions, CMBlockBuffer,
        };
        /// CoreAudio 的 AudioStreamBasicDescription
        #[repr(C)]
        struct Format {
            rate: f64,
            id: u32,
            flags: u32,
            bytes_per_packet: u32,
            frames_per_packet: u32,
            bytes_per_frame: u32,
            channels: u32,
            bits: u32,
            reserved: u32,
        }
        let n = (ms * 48) as usize;
        let data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = (i as f32 / 48_000.0 * hz * std::f32::consts::TAU).sin() * 0.3;
                std::iter::repeat_n(v, channels as usize)
            })
            .collect();
        let bytes = data.len() * 4;
        let mut format = Format {
            rate: 48_000.0,
            id: LPCM,
            // 浮点、紧凑
            flags: 1 | 8,
            bytes_per_packet: 4 * channels,
            frames_per_packet: 1,
            bytes_per_frame: 4 * channels,
            channels,
            bits: 32,
            reserved: 0,
        };
        // SAFETY: 输出都是本地变量，成功时得到 +1 引用计数的对象；数据拷进块里
        unsafe {
            let mut desc = std::ptr::null();
            let status = CMAudioFormatDescriptionCreate(
                None,
                NonNull::from(&mut format).cast(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                None,
                NonNull::from(&mut desc),
            );
            assert_eq!(status, 0);
            let desc = CFRetained::from_raw(NonNull::new(desc.cast_mut()).unwrap());
            let mut block = std::ptr::null_mut();
            let status = CMBlockBuffer::create_with_memory_block(
                None,
                std::ptr::null_mut(),
                bytes,
                None,
                std::ptr::null(),
                0,
                bytes,
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            );
            assert_eq!(status, 0);
            let block = CFRetained::from_raw(NonNull::new(block).unwrap());
            let from = NonNull::new(data.as_ptr().cast_mut().cast()).unwrap();
            assert_eq!(CMBlockBuffer::replace_data_bytes(from, &block, 0, bytes), 0);
            let mut sample = std::ptr::null_mut();
            let status = CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                None,
                &block,
                &desc,
                n as isize,
                media::ns_time(at),
                std::ptr::null(),
                NonNull::from(&mut sample),
            );
            assert_eq!(status, 0);
            CFRetained::from_raw(NonNull::new(sample).unwrap())
        }
    }

    /// 录一段：每 33 毫秒一帧，颜色跟着走；`tracks[i]` 是第 i 条音轨从第几毫秒响到第几毫秒
    fn record(path: &Path, ms: u64, tracks: &[(i64, i64)], hevc: bool) -> usize {
        let size = (320, 240);
        let mut w = writer(path, size, tracks.len(), hevc);
        w.start(Instant::now());
        let origin = w.origin_ns.unwrap();
        for i in 0..ms / 33 {
            let at = i * 33;
            assert!(w.push(&plain(size, shade(at)), at).unwrap());
            for (k, &(from, to)) in tracks.iter().enumerate() {
                let at = at as i64;
                if at >= from && at < to {
                    let (channels, hz) = if k == 0 { (2, 440.0) } else { (1, 990.0) };
                    let tone = tone(origin + at * 1_000_000, 33, channels, hz);
                    // 真录的时候声音是按实时来的，这里一口气灌：等它收得下再给
                    let wait = Instant::now();
                    while !ready(&w, k) && wait.elapsed() < READY_WAIT {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    w.audio.append(k, &tone);
                }
            }
        }
        w.finish(ms).unwrap()
    }

    fn ready(w: &VideoWriter, track: usize) -> bool {
        let input = w.audio.tracks[track].input.lock();
        // SAFETY: 只读状态
        input.as_ref().is_some_and(|i| unsafe { i.isReadyForMoreMediaData() })
    }

    fn shade(ms: u64) -> [u8; 3] {
        [(40 + ms / 33 * 7 % 200) as u8, 90, 200]
    }

    #[track_caller]
    fn near(got: f64, want: f64, within: f64) {
        assert!((got - want).abs() <= within, "得到 {got}，应为 {want} ± {within}");
    }

    /// 编码会让颜色差一点；黑的、别的帧的颜色过不去
    #[track_caller]
    fn looks(got: [u8; 3], want: [u8; 3]) {
        assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 30), "得到 {got:?}，应为 {want:?}");
    }

    /// 极短的录像整段变速：时长、帧数、尺寸、第一帧都要对。画面全是合成的，不抓屏、不录声音。
    /// `CHENOCR_SMOKE_OUT=某个目录 cargo test --lib -- --ignored smoke_video_short`
    #[test]
    #[ignore = "需要 macOS 的 AVFoundation 编码器和 CHENOCR_SMOKE_OUT 临时目录"]
    fn smoke_video_short_silent_export() {
        let dir = out_dir();
        let (raw, cut) = (dir.join("short-raw.mp4"), dir.join("short-cut.mp4"));
        let (first, second) = ([64, 0, 128], [192, 0, 128]);
        // （帧在第几毫秒，一共多长，倍速，H.265，选区多大）。选区是奇数时最后一行一列裁掉
        for (frames, end, speed, hevc, size) in [
            (&[0u64, 33][..], 66u64, 0.5, false, (320u32, 240u32)),
            (&[0, 33], 66, 1.0, true, (321, 241)),
            (&[0, 40], 200, 4.0, false, (320, 240)),
            // 只有一帧：没人说到哪结束的话，系统固定给它 1/15 秒
            (&[0], 300, 0.5, false, (320, 240)),
            (&[0], 300, 1.0, true, (17, 33)),
            (&[0], 300, 4.0, false, (320, 240)),
            // 画面先动后停，最后一帧一直放到结尾
            (&[0, 33], 3000, 4.0, false, (320, 240)),
        ] {
            let case = format!("{frames:?} / {end}ms ×{speed} hevc={hevc} {size:?}");
            println!("{case}");
            let even = (size.0 & !1, size.1 & !1);
            let mut w = writer(&raw, even, 0, hevc);
            w.start(Instant::now());
            for (&ms, color) in frames.iter().zip([first, second]) {
                assert!(w.push(&plain(size, color), ms).unwrap());
            }
            assert_eq!(w.finish(end).unwrap(), 0);
            let got = probe(&raw);
            near(got.ms, end as f64, 2.0);
            // 结尾停住不动的，补过一张
            let held = |gap: f64| usize::from(gap > 100.0);
            let gap = (end - frames.last().unwrap()) as f64;
            assert_eq!((got.size, got.frames.len()), (even, frames.len() + held(gap)));
            let frames = got.frames.len();

            let edit = VideoEdit { start_ms: 0, end_ms: end, speed };
            export(&raw, &cut, edit, encoding(hevc), false).unwrap();
            let got = probe(&cut);
            near(got.ms, end as f64 / speed, 4.0);
            assert_eq!(got.size, even);
            assert!((frames..=frames + 1).contains(&got.frames.len()));
            assert_eq!(got.frames[0].0, 0.0);
            looks(got.frames[0].1, first);
        }
    }

    /// 盘写满要认得出来：导出靠它知道不用再重新编码一遍（真写满时系统报的就是这个错）
    #[test]
    fn a_full_disk_is_told_apart() {
        use objc2_av_foundation::AVFoundationErrorDomain;
        use objc2_foundation::NSError;
        let err = |code| {
            // SAFETY: 域名是 AVFoundation 导出的常量，附加信息可以没有
            let e = unsafe {
                NSError::errorWithDomain_code_userInfo(AVFoundationErrorDomain.unwrap(), code, None)
            };
            av_err("导出视频失败", Some(e))
        };
        assert!(err(AVError::DiskFull.0).is_no_space());
        assert!(!err(AVError::Unknown.0).is_no_space());
        assert!(!av_err("导出视频失败", None).is_no_space());
    }

    /// 录一小块区域，颜色不能走样：文件里没写色彩标准的话，播放的一方把小画面当成标清来还原，绿的录出来
    /// 是 [53, 228, 46]。录的、重新编码的、原样拷的都要对
    #[test]
    #[ignore = "要用系统的视频编码器和 CHENOCR_SMOKE_OUT 临时目录"]
    fn smoke_video_small_sizes_keep_their_colors() {
        let dir = out_dir();
        let (raw, cut) = (dir.join("color-raw.mp4"), dir.join("color-cut.mp4"));
        for size in [(64, 64), (320, 240), (640, 480), (1280, 720)] {
            for hevc in [false, true] {
                for color in [[40, 200, 40], [200, 40, 40], [40, 40, 200], [11, 92, 255], [128, 128, 128]] {
                    let mut w = writer(&raw, size, 0, hevc);
                    w.start(Instant::now());
                    for ms in [0, 33, 66] {
                        assert!(w.push(&plain(size, color), ms).unwrap());
                    }
                    w.finish(100).unwrap();
                    let mut got = vec![probe(&raw).frames[0].1];
                    for speed in [1.0, 2.0] {
                        let edit = VideoEdit { start_ms: 0, end_ms: 100, speed };
                        export(&raw, &cut, edit, encoding(hevc), true).unwrap();
                        got.push(probe(&cut).frames[0].1);
                    }
                    println!("{size:?} hevc={hevc} {color:?} 录的、原样拷的、重新编码的：{got:?}");
                    let close = |c: &[u8; 3]| c.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 4);
                    assert!(got.iter().all(close), "{size:?} hevc={hevc} {color:?} 变成了 {got:?}");
                }
            }
        }
    }

    /// 从画面一直没变的地方剪一段：长短按选的来，第一帧就是那时屏幕上的画面。声音先停了也一样
    #[test]
    #[ignore = "要用系统的视频编码器和 CHENOCR_SMOKE_OUT 临时目录"]
    fn smoke_video_trim_inside_a_still_picture() {
        let dir = out_dir();
        let (raw, cut) = (dir.join("still-raw.mp4"), dir.join("still-cut.mp4"));
        let size = (320, 240);
        for tracks in [0, 2] {
            let mut w = writer(&raw, size, tracks, false);
            w.start(Instant::now());
            let origin = w.origin_ns.unwrap();
            for (ms, color) in [(0, [200, 40, 40]), (5000, [40, 200, 40]), (5033, [40, 40, 200])] {
                assert!(w.push(&plain(size, color), ms).unwrap());
            }
            for k in 0..tracks {
                w.audio.append(k, &tone(origin, 2000, 2 - k as u32, 440.0));
            }
            assert_eq!(w.finish(30_000).unwrap(), tracks);
            near(probe(&raw).ms, 30_000.0, 2.0);
            for (start_ms, end_ms, speed, color) in [
                (1000, 4000, 1.0, [200, 40, 40]),
                (21_000, 29_000, 4.0, [40, 40, 200]),
                (4000, 5010, 0.5, [200, 40, 40]),
                // 两条音轨时画面走原样拷的路
                (0, 30_000, 1.0, [200, 40, 40]),
            ] {
                let edit = VideoEdit { start_ms, end_ms, speed };
                export(&raw, &cut, edit, encoding(false), true).unwrap();
                let got = probe(&cut);
                println!("{tracks} 条音轨 {start_ms}..{end_ms} ×{speed}：{} 毫秒，{:?}", got.ms, got.frames);
                near(got.ms, (end_ms - start_ms) as f64 / speed, 4.0);
                looks(got.frames[0].1, color);
                assert_eq!(got.frames[0].0, 0.0);
            }
        }
    }

    /// 系统声音和麦克风混成一条，画面原样拷：帧数、每帧的时间和颜色都和原片一样，声音不走位
    #[test]
    #[ignore = "要用系统的视频编码器和 CHENOCR_SMOKE_OUT 临时目录"]
    fn smoke_video_mix_copies_the_picture() {
        let dir = out_dir();
        for hevc in [false, true] {
            let (raw, cut) = (dir.join("two-raw.mp4"), dir.join("two-mixed.mp4"));
            assert_eq!(record(&raw, 3000, &[(1000, 3000), (2000, 3000)], hevc), 2);
            let before = probe(&raw);
            near(before.ms, 3000.0, 35.0);
            assert_eq!(before.audio.len(), 2);
            let edit = VideoEdit { start_ms: 0, end_ms: 3000, speed: 1.0 };
            let done = export_with(&raw, &cut, edit, encoding(hevc), true, true).unwrap();
            assert!(matches!(done, Exported::Done), "没走原样拷的路");
            let after = probe(&cut);
            near(after.ms, before.ms, 2.0);
            assert_eq!(after.size, before.size);
            assert_eq!(after.frames, before.frames);
            assert_eq!(after.audio.len(), 1);
            near(after.audio[0].1, 1000.0, 40.0);

            // 剪过、变过速的不能原样拷，照常重新编码
            for (start_ms, end_ms, speed) in [(0, 1500, 1.0), (500, 3000, 1.0), (0, 3000, 2.0)] {
                let edit = VideoEdit { start_ms, end_ms, speed };
                let done = export_with(&raw, &cut, edit, encoding(hevc), true, true).unwrap();
                assert!(matches!(done, Exported::NeedsEncoding));
                export(&raw, &cut, edit, encoding(hevc), true).unwrap();
                let got = probe(&cut);
                near(got.ms, (end_ms - start_ms) as f64 / speed, 35.0);
                assert_eq!(got.audio.len(), 1);
                looks(got.frames[0].1, shade(start_ms / 33 * 33));
            }
        }
    }

    /// 开了两种声音，有一路一直没来（麦克风没开成）：只算真有声音的，不为它白白重新编码一遍
    #[test]
    #[ignore = "要用系统的视频编码器和 CHENOCR_SMOKE_OUT 临时目录"]
    fn smoke_video_silent_tracks_do_not_count() {
        let raw = out_dir().join("one-raw.mp4");
        for (tracks, want) in [(&[(0, 1000), (0, 0)][..], 1), (&[(0, 0), (0, 0)], 0)] {
            assert_eq!(record(&raw, 1000, tracks, false), want);
            let got = probe(&raw);
            assert_eq!((got.audio.len(), got.frames.len()), (want, 30));
        }
    }

    /// 帧隔得忽长忽短、录上一分多钟：一帧不少，也不能写到一半报错（别开 `movieFragmentInterval`，见文件开头）
    #[test]
    #[ignore = "要用系统的视频编码器和 CHENOCR_SMOKE_OUT 临时目录"]
    fn smoke_video_uneven_frames() {
        let raw = out_dir().join("uneven-raw.mp4");
        let size = (320, 240);
        let mut seed = 7u64;
        for longest in [80, 150, 300, 700, 2000] {
            let mut w = writer(&raw, size, 0, false);
            w.start(Instant::now());
            let (mut at, mut frames) = (0, 0);
            while at < 65_000 {
                assert!(w.push(&plain(size, shade(at)), at).unwrap());
                frames += 1;
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                at += 16 + (seed >> 33) % longest;
            }
            w.finish(at + 30).unwrap();
            let got = probe(&raw);
            near(got.ms, (at + 30) as f64, 2.0);
            assert!((frames..=frames + 1).contains(&got.frames.len()));
        }
    }

    /// 真录一段（2 秒画面 + 系统声音），再剪 0.5s..1.5s、2 倍速导出。要屏幕录制权限：
    /// `CHENOCR_SMOKE_OUT=/某个目录 cargo test --lib -- --ignored smoke_video_audio_export --nocapture`
    #[test]
    #[ignore]
    fn smoke_video_audio_export() {
        let dir = std::path::PathBuf::from(std::env::var("CHENOCR_SMOKE_OUT").unwrap());
        let (raw, cut) = (dir.join("raw.mp4"), dir.join("cut.mp4"));
        let mut w = VideoWriter::create(
            &raw,
            320,
            240,
            30,
            VideoOptions {
                system_audio: true,
                microphone: false,
                encoding: VideoEncoding::default(),
            },
        )
        .unwrap();
        println!("warnings: {:?}", w.warnings());
        let origin = Instant::now();
        w.start(origin);
        for i in 0..60u64 {
            let shade = (i * 4) as u8;
            let frame = RgbaImage::from_pixel(320, 240, image::Rgba([shade, 0, 255 - shade, 255]));
            let target = origin + Duration::from_millis(i * 33);
            if let Some(wait) = target.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            w.push(&frame, origin.elapsed().as_millis() as u64).unwrap();
        }
        let tracks = w.finish(2000).unwrap();
        println!("audio tracks: {tracks}");
        export(
            &raw,
            &cut,
            VideoEdit {
                start_ms: 500,
                end_ms: 1500,
                speed: 2.0,
            },
            VideoEncoding::default(),
            true,
        )
        .unwrap();
        // H.265、音轨不混
        let hevc = dir.join("cut-hevc.mp4");
        export(
            &raw,
            &hevc,
            VideoEdit {
                start_ms: 0,
                end_ms: 2000,
                speed: 1.0,
            },
            VideoEncoding {
                hevc: true,
                ..VideoEncoding::default()
            },
            false,
        )
        .unwrap();
        println!("ok: {} {} {}", raw.display(), cut.display(), hevc.display());
    }
}
