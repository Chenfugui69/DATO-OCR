//! RapidOCR-json 子进程（规格 04 §2）。可选的 PaddleOCR-json 引擎是同一个作者、同一套协议，也走这里。
//!
//! 协议：启动后打印若干行，最后一行 `OCR init completed.`；之后每行输入一个 JSON
//! 任务，每行输出一个 JSON 结果。`code` 100 成功、101 无文字（**不是错误**）、其他失败。
//!
//! 读 stdout 放在独立线程转发到 channel，这样单次识别可以加超时（卡死就杀进程重启）。
//! 写 stdin 也放在独立线程：非 ASCII 路径时请求是整图 base64，远大于管道缓冲，引擎卡住不读时
//! 写会一直堵着、超时管不到。子进程句柄另外共享一份（`EngineKiller`），持引擎锁的线程卡着时，
//! 退出 / 删除引擎也能在锁外直接杀进程（杀掉后管道断开，堵着的读写马上返回）。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use image::RgbaImage;
use parking_lot::Mutex;
use serde::Deserialize;

use super::reflow::OcrBlock;
use crate::error::{AppError, AppResult};
use crate::{imaging, platform};

const INIT_TIMEOUT: Duration = Duration::from_secs(15);
pub const RECOGNIZE_TIMEOUT: Duration = Duration::from_secs(20);
/// 长边超过这个就先缩小再交给引擎：引擎自己还会缩到 2048（--maxSideLen / -limit_side_len），
/// 先缩到它的两倍对结果几乎没影响，长截图却能少编码 / 少传好几倍的数据
const PRE_SHRINK_SIDE: u32 = 4096;

pub struct RapidEngine {
    child: Arc<Mutex<Child>>,
    /// 交给写线程的请求（一行，不含换行）；写线程在引擎死掉 / 本结构销毁时退出
    requests: Sender<Vec<u8>>,
    lines: Receiver<String>,
}

/// 子进程句柄的共享一份：不用拿引擎锁就能杀进程。锁只在 kill / try_wait 的一瞬间持有
#[derive(Clone)]
pub struct EngineKiller(Arc<Mutex<Child>>);

impl EngineKiller {
    pub fn kill(&self) {
        let mut child = self.0.lock();
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[derive(Deserialize)]
struct RawResult {
    code: i32,
    data: serde_json::Value,
}

impl RapidEngine {
    /// 启动并等到初始化完成（测试用；正式流程用 `launch` + `wait_ready`，中间把 `killer` 登记出去）
    #[cfg(test)]
    pub fn spawn_paddle(dir: &Path) -> AppResult<Self> {
        let mut engine = Self::launch_paddle(dir)?;
        engine.wait_ready()?;
        Ok(engine)
    }

    /// 拉起 RapidOCR-json 进程（还没等初始化完成，要再调 `wait_ready`）
    pub fn launch(dir: &Path) -> AppResult<Self> {
        // 模型目录用相对路径（工作目录设为引擎目录）：绝对路径里有中文或长路径前缀时引擎读不到
        Self::launch_with(
            dir,
            "RapidOCR-json.exe",
            &[
                "--models=models",
                "--det=ch_PP-OCRv4_det_infer.onnx",
                "--cls=ch_ppocr_mobile_v2.0_cls_infer.onnx",
                "--rec=rec_ch_PP-OCRv4_infer.onnx",
                "--keys=dict_chinese.txt",
                "--ensureAscii=1",
                "--doAngle=1",
                "--mostAngle=1",
                // 默认 1024 会把 4K 截图里的小字缩没；2048 是速度和精度的折中
                "--maxSideLen=2048",
            ],
        )
    }

    /// PaddleOCR-json（下载的高精度引擎）：参数风格不同，协议一样。
    pub fn launch_paddle(dir: &Path) -> AppResult<Self> {
        Self::launch_with(
            dir,
            super::paddle::EXE,
            &[
                "-config_path=models/config_chinese.txt",
                "-cls=1",
                "-use_angle_cls=1",
                "-limit_side_len=2048",
                "-ensure_ascii=1",
            ],
        )
    }

    fn launch_with(dir: &Path, exe: &str, args: &[&str]) -> AppResult<Self> {
        let exe = dir.join(exe);
        let mut child = platform::hidden_command(&exe)
            .current_dir(dir)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| AppError::msg(format!("启动识字引擎失败：{e}")))?;
        platform::tie_to_current_process(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let (Some(mut stdin), Some(stdout)) = (stdin, stdout) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AppError::msg("识字引擎没有 stdin / stdout"));
        };
        let child = Arc::new(Mutex::new(child));
        let (req_tx, req_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let spawned = std::thread::Builder::new()
            .name("rapidocr-stdin".into())
            .spawn(move || {
                for req in req_rx {
                    let ok = stdin
                        .write_all(&req)
                        .and_then(|()| stdin.write_all(b"\n"))
                        .and_then(|()| stdin.flush());
                    if ok.is_err() {
                        break;
                    }
                }
            });
        if let Err(err) = spawned {
            EngineKiller(child).kill();
            return Err(err.into());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("rapidocr-stdout".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        if let Err(err) = spawned {
            EngineKiller(child).kill();
            return Err(err.into());
        }
        Ok(Self {
            child,
            requests: req_tx,
            lines: rx,
        })
    }

    /// 锁外杀进程用的句柄
    pub fn killer(&self) -> EngineKiller {
        EngineKiller(self.child.clone())
    }

    /// 等引擎打印 `init completed`（最多 INIT_TIMEOUT）
    pub fn wait_ready(&mut self) -> AppResult<()> {
        let engine = self;
        let deadline = std::time::Instant::now() + INIT_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match engine.lines.recv_timeout(left) {
                Ok(line) if line.contains("init completed") => break,
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => {
                    engine.kill();
                    return Err(AppError::msg("识字引擎初始化超时"));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    engine.kill();
                    return Err(AppError::msg(
                        "识字引擎启动后立即退出（模型文件缺失或损坏）",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.lock().try_wait(), Ok(None))
    }

    pub fn kill(&mut self) {
        self.killer().kill();
    }

    pub fn recognize(&mut self, image: &RgbaImage, temp: &Path) -> AppResult<Vec<OcrBlock>> {
        // 长图先缩小（见 PRE_SHRINK_SIDE），结果坐标再放回原图尺寸
        let long = image.width().max(image.height());
        let shrunk;
        let (input, factor) = if long > PRE_SHRINK_SIDE {
            let f = f64::from(PRE_SHRINK_SIDE) / f64::from(long);
            let w = ((f64::from(image.width()) * f).round() as u32).max(1);
            let h = ((f64::from(image.height()) * f).round() as u32).max(1);
            shrunk = image::imageops::resize(image, w, h, image::imageops::FilterType::Triangle);
            let back = (f64::from(image.width()) / f64::from(w), f64::from(image.height()) / f64::from(h));
            (&shrunk, Some(back))
        } else {
            (image, None)
        };
        let result = self.exchange(input, temp);
        if result.is_err() {
            // 超时 / 出错：调用方也会杀掉重启。先杀再删临时图（Windows 上引擎开着文件时删不掉）
            self.kill();
        }
        let _ = std::fs::remove_file(temp);
        let mut blocks = result?;
        if let Some((fx, fy)) = factor {
            for b in &mut blocks {
                for p in &mut b.quad {
                    p[0] *= fx;
                    p[1] *= fy;
                }
            }
        }
        Ok(blocks)
    }

    fn exchange(&mut self, image: &RgbaImage, temp: &Path) -> AppResult<Vec<OcrBlock>> {
        let request = request_json(image, temp)?;
        // 交给写线程：写堵住（引擎不读）也不会卡在这里，下面的超时照样生效
        self.requests
            .send(request.into_bytes())
            .map_err(|_| AppError::msg("识字引擎已退出"))?;
        // 结果是一行 JSON；引擎偶尔夹着打几行日志，跳过
        let deadline = std::time::Instant::now() + RECOGNIZE_TIMEOUT;
        let line = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.trim_start().starts_with('{') => break line,
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => return Err(AppError::msg("识字超时")),
                Err(RecvTimeoutError::Disconnected) => return Err(AppError::msg("识字引擎已退出")),
            }
        };
        let raw: RawResult = serde_json::from_str(&line)?;
        match raw.code {
            100 => Ok(serde_json::from_value(raw.data)?),
            101 => Ok(Vec::new()),
            _ => Err(AppError::msg(format!(
                "识字引擎报错：{}",
                raw.data.as_str().unwrap_or("未知错误")
            ))),
        }
    }
}

impl Drop for RapidEngine {
    fn drop(&mut self) {
        self.kill();
    }
}

/// 路径全是 ASCII 时写 BMP 临时文件传路径（最快）；否则传 base64 PNG ——
/// 引擎内部用 OpenCV 读文件，Windows 上非 ASCII 路径会读不到。
fn request_json(image: &RgbaImage, temp: &Path) -> AppResult<String> {
    let path_str = temp.to_string_lossy();
    if path_str.is_ascii() {
        std::fs::write(temp, imaging::encode_bmp24(image))?;
        return Ok(serde_json::json!({ "image_path": path_str }).to_string());
    }
    let png = imaging::encode_png(image)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(png);
    Ok(serde_json::json!({ "image_base64": b64 }).to_string())
}

/// 引擎目录：打包资源里的 `ocr/`。开发时也会被 tauri-build 拷到 target 目录。
pub fn engine_dir(paths: &crate::paths::AppPaths) -> Option<PathBuf> {
    paths
        .resource("ocr")
        .filter(|d| d.join("RapidOCR-json.exe").exists())
}
