//! Antigravity：用这台电脑上装好、登录好的 Antigravity CLI（`agy`）回答，花的是用户自己 Antigravity 账号的额度。
//!
//! 走的是 Google 公开支持的接法：启动官方的 `agy acp`，用 ACP（Agent Client Protocol，标准输入输出上
//! 一行一个 JSON-RPC 消息）和它说话。登录、额度、模型全由 `agy` 自己管。
//! **不碰它的登录凭据**：不读令牌、不读钥匙串、不直接请求 Google 的接口 —— 那是条款明确不允许的。
//! 官方说明：<https://antigravity.google/docs/faq/>、<https://antigravity.google/docs/ide/extensions/acp>
//!
//! `agy` 是个会动手的编程助手，这里只要它说话：
//! - 声明自己不提供读写文件、终端；它来要权限一律拒绝
//! - 工作目录是数据目录里一个空文件夹，看不到用户的项目
//! - 每次提问起一个进程、开一个新会话，答完（或者点了停止）连同它的子进程一起结束

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use super::{Params, Piece, Prepared, NOTICE_NO_THINKING};
use crate::error::{AppError, AppResult};
use crate::platform;
use crate::state::state;

/// 不指定模型，用 Antigravity 里当前选的那个
pub const DEFAULT_MODEL: &str = "default";
/// 握手、开会话最多等多久（第一次启动要检查更新、连服务器，会慢一些）
const SETUP_TIMEOUT: Duration = Duration::from_secs(45);
/// 回答时多久收不到任何消息算断了
const IDLE_TIMEOUT: Duration = Duration::from_secs(180);
/// 一行最长多少字节
const MAX_LINE: u64 = 8 << 20;
/// 只说话、不动手
const CHAT_ONLY: &str = "You are answering inside a desktop chat window. Reply directly with text. Do not use tools, do not read or write files, do not run commands, and do not ask for permissions.";

// ───────────────────────── 找 agy ─────────────────────────

/// 找装好的 `agy`：先看 PATH，再看官方安装脚本和 Homebrew 放的位置
/// （从访达启动的程序拿不到终端里的 PATH，所以不能只靠它）
fn find() -> Option<PathBuf> {
    let name = if cfg!(windows) { "agy.exe" } else { "agy" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("agy").join("bin"));
        }
    } else {
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join(".local/bin"));
        }
        dirs.push("/opt/homebrew/bin".into());
        dirs.push("/usr/local/bin".into());
    }
    dirs.into_iter()
        // PATH 里的相对目录不算：会跟着当前目录变
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn not_installed() -> AppError {
    AppError::msg("没有找到 Antigravity CLI（agy）：请先安装并登录，安装方法在 设置 → AI 对话 里")
}

fn not_logged_in() -> AppError {
    AppError::msg("Antigravity 还没有登录：请在终端里运行 agy login，登录后再试")
}

/// 装好了没有、什么版本、登录了没有（设置页显示）
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub installed: bool,
    pub version: Option<String>,
    pub logged_in: bool,
}

pub async fn status(app: &AppHandle) -> Status {
    let Some(exe) = find() else {
        return Status { installed: false, version: None, logged_in: false };
    };
    let version = run(app, &exe, &["--version"])
        .await
        .filter(|o| o.status.success())
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            let line = text.lines().next()?.trim();
            (!line.is_empty()).then(|| line.chars().take(60).collect())
        });
    let logged_in = run(app, &exe, &["login", "--status"])
        .await
        .is_some_and(|o| o.status.success());
    Status { installed: true, version, logged_in }
}

async fn run(app: &AppHandle, exe: &Path, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = command(app, exe).ok()?;
    cmd.args(args).stdin(Stdio::null());
    tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .ok()?
        .ok()
}

/// 启动 `agy` 的公共部分：空的工作目录、跟着设置走的代理、不弹控制台窗口
fn command(app: &AppHandle, exe: &Path) -> AppResult<tokio::process::Command> {
    let dir = workdir(app);
    std::fs::create_dir_all(&dir)?;
    let mut cmd = platform::hidden_command(exe);
    cmd.current_dir(&dir);
    // 它只认环境变量里的代理，而从访达 / 资源管理器启动的程序没有这些变量
    if let Some(proxy) = crate::net::proxy_for(app, "https://antigravity.google") {
        for key in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
            cmd.env(key, &proxy);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 自成一组，结束时连它起的子进程一起收
        cmd.process_group(0);
    }
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true);
    Ok(cmd)
}

fn workdir(app: &AppHandle) -> PathBuf {
    state(app).paths.root().join("engines").join("antigravity")
}

/// 答完、出错、被停止（整个任务被丢掉）时结束进程和它的子进程
struct Process {
    child: tokio::process::Child,
    #[cfg(windows)]
    _tree: Option<platform::ProcessTree>,
}

impl Process {
    fn new(child: tokio::process::Child) -> Self {
        Self {
            #[cfg(windows)]
            _tree: child.raw_handle().and_then(platform::ProcessTree::attach),
            child,
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id().and_then(|p| i32::try_from(p).ok()).filter(|p| *p > 1) {
            extern "C" {
                fn killpg(group: i32, signal: i32) -> i32;
            }
            const SIGKILL: i32 = 9;
            // SAFETY: 只是发信号；进程是我们起的、还没回收（`id()` 有值），组号就是它的进程号
            unsafe {
                killpg(pid, SIGKILL);
            }
        }
        let _ = self.child.start_kill();
    }
}

// ───────────────────────── ACP ─────────────────────────

/// 一条 ACP 连接：发一个请求，等它的回应；中间来的通知交给调用方，它反过来问的当场答掉
struct Conn<R, W> {
    reader: BufReader<R>,
    writer: W,
    next: u64,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Conn<R, W> {
    fn new(reader: R, writer: W) -> Self {
        Self { reader: BufReader::new(reader), writer, next: 0 }
    }

    async fn send(&mut self, message: &Value) -> AppResult<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.writer.write_all(&line).await?;
        self.writer.flush().await?;
        Ok(())
    }

    /// 下一条消息。不是 JSON 的行（夹着打的日志）跳过
    async fn read(&mut self) -> AppResult<Value> {
        loop {
            let mut line = Vec::new();
            let n = (&mut self.reader).take(MAX_LINE).read_until(b'\n', &mut line).await?;
            if n == 0 {
                return Err(AppError::msg("Antigravity 意外退出了，请重试"));
            }
            if n as u64 == MAX_LINE && !line.ends_with(b"\n") {
                return Err(AppError::msg("服务返回的数据格式不对（一行太长）"));
            }
            if let Ok(value @ Value::Object(_)) = serde_json::from_slice(&line) {
                return Ok(value);
            }
        }
    }

    async fn call(
        &mut self,
        method: &str,
        params: Value,
        idle: Duration,
        mut on_update: impl FnMut(&Value),
    ) -> AppResult<Value> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        loop {
            let message = tokio::time::timeout(idle, self.read())
                .await
                .map_err(|_| AppError::msg("Antigravity 很久没有回应，已停止等待"))??;
            match message["method"].as_str() {
                Some(name) if message.get("id").is_some() => {
                    let reply = answer(name, &message);
                    self.send(&reply).await?;
                }
                Some("session/update") => on_update(&message["params"]["update"]),
                Some(_) => {}
                None if message["id"] == json!(id) => {
                    if let Some(error) = message.get("error").filter(|e| !e.is_null()) {
                        return Err(rpc_error(error));
                    }
                    return Ok(message["result"].clone());
                }
                None => {}
            }
        }
    }
}

/// 它反过来问的：要权限一律拒绝（有"拒绝这一次"就选它，回答还能接着写下去），别的说不支持
fn answer(method: &str, request: &Value) -> Value {
    let id = &request["id"];
    if method != "session/request_permission" {
        return json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32601, "message": "Method not found" },
        });
    }
    let options = request["params"]["options"].as_array();
    let reject = ["reject_once", "reject_always"].iter().find_map(|kind| {
        options?.iter().find(|o| o["kind"] == *kind)?["optionId"].as_str()
    });
    let outcome = match reject {
        Some(option) => json!({ "outcome": "selected", "optionId": option }),
        None => json!({ "outcome": "cancelled" }),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } })
}

fn rpc_error(error: &Value) -> AppError {
    // -32000 是 ACP 约定的"要先登录"
    if error["code"] == json!(-32000) {
        return not_logged_in();
    }
    let message = error["message"].as_str().unwrap_or("?");
    let detail = error["data"]["message"]
        .as_str()
        .or_else(|| error["data"]["details"].as_str())
        .or_else(|| error["data"].as_str())
        .filter(|d| *d != message)
        .map(|d| format!("（{}）", d.chars().take(200).collect::<String>()))
        .unwrap_or_default();
    AppError::msg(format!("Antigravity 返回错误：{message}{detail}"))
}

/// 会话里能调的一项（模型、思考深度）：配置项的 id 和可选的值
#[derive(Debug, PartialEq)]
struct Choice {
    config: String,
    values: Vec<String>,
}

/// 从开会话的回应里找某一类配置项。可选值可能直接列着，也可能分了组
fn choice(session: &Value, category: &str) -> Option<Choice> {
    let option = session["configOptions"]
        .as_array()?
        .iter()
        .find(|o| o["category"] == category || o["id"] == category)?;
    let mut values = Vec::new();
    for item in option["options"].as_array()? {
        match item["options"].as_array() {
            Some(group) => values.extend(group.iter().filter_map(|i| i["value"].as_str())),
            None => values.extend(item["value"].as_str()),
        }
    }
    Some(Choice {
        config: option["id"].as_str()?.to_string(),
        values: values.into_iter().map(String::from).collect(),
    })
}

/// 我们的思考深度对应它的哪一档（各模型给的档位不一样，没有就往下找最接近的）
fn effort_value<'a>(choice: &'a Choice, effort: &str) -> Option<&'a str> {
    let wanted: &[&str] = match effort {
        "low" => &["low", "minimal"],
        "medium" => &["medium"],
        "max" => &["max", "xhigh", "high"],
        _ => &["high"],
    };
    wanted.iter().find_map(|w| {
        choice
            .values
            .iter()
            .find(|v| v.eq_ignore_ascii_case(w))
            .map(String::as_str)
    })
}

struct Session {
    id: String,
    info: Value,
    images: bool,
}

async fn open<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    conn: &mut Conn<R, W>,
    cwd: &Path,
) -> AppResult<Session> {
    let hello = conn
        .call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
                "clientInfo": {
                    "name": "dato-ocr",
                    "title": "DATO OCR",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            }),
            SETUP_TIMEOUT,
            |_| {},
        )
        .await?;
    let images = hello["agentCapabilities"]["promptCapabilities"]["image"] == json!(true);
    let info = conn
        .call(
            "session/new",
            json!({ "cwd": cwd, "mcpServers": [] }),
            SETUP_TIMEOUT,
            |_| {},
        )
        .await?;
    let id = info["sessionId"]
        .as_str()
        .ok_or_else(|| AppError::msg("Antigravity 没有开出会话，请更新 agy 后再试"))?
        .to_string();
    Ok(Session { id, info, images })
}

/// 整段对话拼成一次提问：每次都是新会话，之前聊的要一起带上
fn prompt(system: &str, messages: &[Prepared]) -> Vec<Value> {
    let text = |t: String| json!({ "type": "text", "text": t });
    let mut head = CHAT_ONLY.to_string();
    if !system.trim().is_empty() {
        head.push_str("\n\n");
        head.push_str(system.trim());
    }
    let mut blocks = vec![text(head)];
    let many = messages.len() > 1;
    if many {
        blocks.push(text(
            "The conversation so far follows. Reply only to the last user message.".into(),
        ));
    }
    for m in messages {
        for image in &m.images {
            blocks.push(json!({ "type": "image", "mimeType": "image/png", "data": image }));
        }
        blocks.push(text(match (many, m.role.as_str()) {
            (false, _) => m.text.clone(),
            (true, "assistant") => format!("[Assistant]\n{}", m.text),
            (true, _) => format!("[User]\n{}", m.text),
        }));
    }
    blocks
}

async fn talk<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    conn: &mut Conn<R, W>,
    cwd: &Path,
    params: &Params,
    messages: &[Prepared],
    mut on_piece: impl FnMut(Piece),
) -> AppResult<()> {
    let session = open(conn, cwd).await?;
    if !session.images && messages.iter().any(|m| !m.images.is_empty()) {
        return Err(AppError::msg(
            "这个版本的 Antigravity CLI 不能看图，请先更新 agy，或换一个能看图的模型",
        ));
    }
    if params.model != DEFAULT_MODEL {
        let ok = match choice(&session.info, "model") {
            Some(c) if c.values.contains(&params.model) => {
                set_option(conn, &session.id, &c.config, &params.model).await.is_ok()
            }
            _ => false,
        };
        if !ok {
            return Err(AppError::msg(format!(
                "Antigravity 里没有 {} 这个模型了，请在设置里重新检测模型",
                params.model
            )));
        }
    }
    if let Some(effort) = params.effort {
        let set = match choice(&session.info, "thought_level") {
            Some(c) => match effort_value(&c, effort) {
                Some(v) => set_option(conn, &session.id, &c.config, v).await.is_ok(),
                None => false,
            },
            None => false,
        };
        if !set {
            on_piece(Piece::Notice(NOTICE_NO_THINKING));
        }
    }
    let mut answered = false;
    let result = conn
        .call(
            "session/prompt",
            json!({ "sessionId": session.id, "prompt": prompt(&params.system, messages) }),
            IDLE_TIMEOUT,
            |update| {
                let Some(text) = update["content"]["text"].as_str().filter(|t| !t.is_empty()) else {
                    return;
                };
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => {
                        answered = true;
                        on_piece(Piece::Text(text));
                    }
                    Some("agent_thought_chunk") => on_piece(Piece::Reasoning(text)),
                    _ => {}
                }
            },
        )
        .await?;
    match result["stopReason"].as_str() {
        Some("refusal") => Err(AppError::msg("Antigravity 拒绝回答这个问题")),
        _ if !answered => Err(AppError::msg("Antigravity 没有给出回答，请重试或换个模型")),
        _ => Ok(()),
    }
}

async fn set_option<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    conn: &mut Conn<R, W>,
    session: &str,
    config: &str,
    value: &str,
) -> AppResult<()> {
    conn.call(
        "session/set_config_option",
        json!({ "sessionId": session, "configId": config, "value": value }),
        SETUP_TIMEOUT,
        |_| {},
    )
    .await
    .map(drop)
}

// ───────────────────────── 对外 ─────────────────────────

type Pipes = Conn<tokio::process::ChildStdout, tokio::process::ChildStdin>;

fn spawn(app: &AppHandle) -> AppResult<(Process, Pipes)> {
    let exe = find().ok_or_else(not_installed)?;
    let mut child = command(app, &exe)?
        .arg("acp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| AppError::msg(format!("启动 Antigravity CLI 失败：{e}")))?;
    let pipes = child.stdout.take().zip(child.stdin.take());
    let process = Process::new(child);
    let (stdout, stdin) = pipes.ok_or_else(|| AppError::msg("启动 Antigravity CLI 失败"))?;
    Ok((process, Conn::new(stdout, stdin)))
}

/// 能用的模型（"检测模型"按钮）。第一个是"跟 Antigravity 里选的一样"
pub async fn list_models(app: &AppHandle) -> AppResult<Vec<String>> {
    let (_process, mut conn) = spawn(app)?;
    let session = open(&mut conn, &workdir(app)).await?;
    let mut models = vec![DEFAULT_MODEL.to_string()];
    models.extend(choice(&session.info, "model").into_iter().flat_map(|c| c.values));
    Ok(models)
}

pub async fn stream(
    app: &AppHandle,
    params: &Params,
    messages: &[Prepared],
    on_piece: impl FnMut(Piece),
) -> AppResult<()> {
    let (_process, mut conn) = spawn(app)?;
    talk(&mut conn, &workdir(app), params, messages, on_piece).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(model: &str, effort: Option<&'static str>) -> Params {
        Params {
            model: model.into(),
            system: "用中文回答".into(),
            temperature: 0.7,
            max_tokens: 0,
            effort,
        }
    }

    fn message(role: &str, text: &str, images: &[&str]) -> Prepared {
        Prepared {
            role: role.into(),
            text: text.into(),
            images: images.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// 假的 `agy acp`：按 ACP 的样子回应，把收到的消息都记下来
    async fn agent(
        io: tokio::io::DuplexStream,
        image: bool,
        logged_in: bool,
    ) -> Vec<Value> {
        let (r, mut w) = tokio::io::split(io);
        let mut lines = BufReader::new(r).lines();
        let mut seen = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            let m: Value = serde_json::from_str(&line).unwrap();
            let id = m["id"].clone();
            let ok = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
            let mut out = Vec::new();
            match m["method"].as_str() {
                Some("initialize") => out.push(ok(json!({
                    "protocolVersion": 1,
                    "agentCapabilities": { "promptCapabilities": { "image": image } },
                }))),
                Some("session/new") if !logged_in => out.push(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32000, "message": "Authentication required" },
                })),
                Some("session/new") => out.push(ok(json!({
                    "sessionId": "s1",
                    "configOptions": [
                        { "id": "m", "category": "model", "type": "select", "currentValue": "gemini-a", "options": [
                            { "group": "g", "name": "Gemini", "options": [{ "value": "gemini-a", "name": "A" }] },
                            { "value": "claude-b", "name": "B" },
                        ] },
                        { "id": "t", "category": "thought_level", "type": "select", "currentValue": "low", "options": [
                            { "value": "low", "name": "Low" }, { "value": "High", "name": "High" },
                        ] },
                    ],
                }))),
                Some("session/set_config_option") => out.push(ok(json!({ "configOptions": [] }))),
                Some("session/prompt") => {
                    let update = |kind: &str, text: &str| json!({
                        "jsonrpc": "2.0", "method": "session/update",
                        "params": { "sessionId": "s1", "update": { "sessionUpdate": kind, "content": { "type": "text", "text": text } } },
                    });
                    out.push(update("agent_thought_chunk", "想一想"));
                    out.push(json!({
                        "jsonrpc": "2.0", "id": "p1", "method": "session/request_permission",
                        "params": { "options": [
                            { "optionId": "yes", "kind": "allow_once" },
                            { "optionId": "no", "kind": "reject_once" },
                        ] },
                    }));
                    out.push(json!({ "jsonrpc": "2.0", "id": "f1", "method": "fs/read_text_file", "params": {} }));
                    out.push(update("agent_message_chunk", "你"));
                    out.push(update("agent_message_chunk", "好"));
                    out.push(ok(json!({ "stopReason": "end_turn" })));
                }
                _ => {}
            }
            seen.push(m);
            // 夹一行日志：要被跳过
            // （对面拿到结果就走了，写不进去不算错）
            let _ = w.write_all(b"starting up...\n").await;
            for o in out {
                let _ = w.write_all(format!("{o}\n").as_bytes()).await;
            }
        }
        seen
    }

    async fn chat(
        image: bool,
        logged_in: bool,
        params: Params,
        messages: Vec<Prepared>,
    ) -> (AppResult<()>, String, String, Vec<Value>) {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let agent = tokio::spawn(agent(theirs, image, logged_in));
        let (r, w) = tokio::io::split(ours);
        let mut conn = Conn::new(r, w);
        let (mut text, mut other) = (String::new(), String::new());
        let result = talk(&mut conn, Path::new("/tmp"), &params, &messages, |p| match p {
            Piece::Text(t) => text.push_str(t),
            Piece::Reasoning(t) | Piece::Notice(t) => other.push_str(t),
        })
        .await;
        drop(conn);
        (result, text, other, agent.await.unwrap())
    }

    #[tokio::test]
    async fn answers_and_refuses_every_permission() {
        let history = vec![
            message("user", "第一问", &[]),
            message("assistant", "第一答", &[]),
            message("user", "第二问", &["QUJD"]),
        ];
        let (result, text, other, seen) =
            chat(true, true, params("claude-b", Some("max")), history).await;
        result.unwrap();
        assert_eq!((text.as_str(), other.as_str()), ("你好", "想一想"));
        let sent = |method: &str| -> Vec<&Value> { seen.iter().filter(|m| m["method"] == method).collect() };
        // 模型、思考深度都按会话给的配置项设了
        let set = sent("session/set_config_option");
        assert_eq!(set[0]["params"]["configId"], "m");
        assert_eq!(set[0]["params"]["value"], "claude-b");
        assert_eq!(set[1]["params"]["value"], "High");
        // 权限选的是"拒绝"，读文件说不支持
        let reply = |id: &str| seen.iter().find(|m| m["id"] == id).unwrap();
        assert_eq!(reply("p1")["result"]["outcome"]["optionId"], "no");
        assert_eq!(reply("f1")["error"]["code"], -32601);
        // 提问里带着系统提示、前面聊的和图
        let prompt = sent("session/prompt")[0]["params"]["prompt"].to_string();
        for part in ["用中文回答", "第一问", "第一答", "第二问", "QUJD", "image/png"] {
            assert!(prompt.contains(part), "{part}");
        }
        let caps = &sent("initialize")[0]["params"]["clientCapabilities"];
        assert_eq!(caps["terminal"], false);
        assert_eq!(caps["fs"]["writeTextFile"], false);
    }

    #[tokio::test]
    async fn explains_what_is_wrong() {
        let one = |images: &[&str]| vec![message("user", "在吗", images)];
        let (r, ..) = chat(true, false, params(DEFAULT_MODEL, None), one(&[])).await;
        assert!(r.unwrap_err().to_string().contains("agy login"));
        let (r, _, _, seen) = chat(false, true, params(DEFAULT_MODEL, None), one(&["QUJD"])).await;
        assert!(r.unwrap_err().to_string().contains("不能看图"));
        assert!(!seen.iter().any(|m| m["method"] == "session/prompt"));
        let (r, ..) = chat(true, true, params("gone", None), one(&[])).await;
        assert!(r.unwrap_err().to_string().contains("gone"));
        // 默认模型：不去改配置
        let (r, text, _, seen) = chat(true, true, params(DEFAULT_MODEL, None), one(&[])).await;
        r.unwrap();
        assert_eq!(text, "你好");
        assert!(!seen.iter().any(|m| m["method"] == "session/set_config_option"));
    }

    #[test]
    fn cancels_when_there_is_no_reject_option() {
        let reply = answer("session/request_permission", &json!({ "id": 3, "params": { "options": [{ "optionId": "a", "kind": "allow_once" }] } }));
        assert_eq!(reply["result"]["outcome"], json!({ "outcome": "cancelled" }));
        assert_eq!(reply["id"], 3);
    }
}
