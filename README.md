<p align="center">
  <img src="docs/readme/hero.png" alt="DATO OCR —— 截图、识字、翻译、剪贴板，一个小工具，一气呵成" width="100%">
</p>

<p align="center">
  <b>简体中文</b> · <a href="README.en.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/Chenfugui69/DATO-OCR/releases/latest"><b>下载最新版</b></a>
  &nbsp;·&nbsp; Windows 10 / 11 &nbsp;·&nbsp; macOS 13+（Apple 芯片）&nbsp;·&nbsp; 免费
</p>

看到一段想留下的内容，通常要走四步：截下来、把字认出来、翻译一下、再贴到别处。
DATO OCR 把这四步做成了一个工具：按一个键开始，结果直接在剪贴板里。

> **0.3.6 新增**：两步验证和验证码提示、拼图、自动打码、批量识字、长截图自动滚动、上传到自己的图床、翻译术语表、剪贴板常用片段；界面整体换新，软件图标有八款可选。[看完整的更新说明](https://github.com/Chenfugui69/DATO-OCR/releases/tag/v0.3.6)

---

## 截图：框选、标注，一步到位

<p align="center">
  <img src="docs/readme/capture.gif" alt="框选一块区域，画框、画箭头" width="880">
</p>

- **框一下就能用**：自动识别窗口边界，拖边缘会吸附；框完直接复制、保存，或者钉在屏幕上当贴图。
- **标注**：矩形、椭圆、箭头、画笔、荧光笔、序号、马赛克、文字、测量、水印，还有聚光灯和放大镜。画完还能拖动、改大小，常用的组合可以存成模板。
- **自动打码**：选「马赛克」，再点「自动打码」，头像、昵称、手机号、邮箱、身份证号、银行卡号、密钥这些一次盖住。分低、中、高三档，每档盖什么自己勾；样式有模糊、柔和、方格、纯色四种。全程在本机识别。发给别人之前请再看一眼有没有漏掉的，特别要紧的内容建议用「纯色」。
- **瞬间截屏**：按下就抓整个桌面，一碰就消失的菜单和弹窗也截得到。
- **长截图**：滚动页面，自动拼接成一张长图。也可以让它自己往下滚：点提示条上的「自动滚动」，或者在「设置 → 长截图」里打开，滚到底会自动停下。
- **拼图**：同一次截图里连着框好几块（点工具条上的「拼图」或按 B，也可以单击一个窗口加进来），点「完成」后可以拖动排版，再拼成一张。框和框之间空出来的地方可以是透明，也可以填一种颜色，四周还能留边。编辑图片时按 B，还能从截图库里再选最多 9 张拼进来。
- **识别表格和公式**：表格直接盖回原来的位置，样子和原图几乎一样，可以直接框选、改字、复制，也能导出 Excel；公式原位显示、能改 LaTeX。选区里有几张表、或者表和公式混在一起，也会分开认。公式可以下载本地模型，不用 AI，一秒内认完。
- **录屏**：MP4、GIF、APNG 都能录，可以带系统声音、麦克风和摄像头，显示鼠标点击和按下的键。想先掐头去尾、改播放速度再保存，在「设置 → 录制」里打开「录完先剪辑」。
- **二维码和取色**：截图时顺手识别二维码 / 条码；取色时按 P，把颜色贴在桌面上随时复制。
- **原位翻译**：截图后一键翻译，译文直接写在图片原来的位置；中英混排各翻各的，本来就是目标语言的部分不动。译文和原文都能直接选字复制，可以指定用哪个翻译服务。
- **截图库**：每次截图自动留一份，按天排好。可以多选、按住 Shift 连选，一起复制或删除；双击打开继续标注，按住 Ctrl（Mac 上是 ⌘）滚动滚轮能放大缩小。
- **上传到自己的图床**：支持兰空图床、SM.MS、Chevereto，也可以自己填接口。传完链接自动复制好；只有你点了「上传」才会传。
- **工具条随你排**：按钮顺序在设置里拖动调整，还可以换成磨砂玻璃样式。

<p align="center">
  <img src="docs/readme/library.png" alt="截图库：每次截图自动留一份，按天排好" width="880">
</p>

## 识字和翻译：选中就有结果

<p align="center">
  <img src="docs/readme/translate.png" alt="划词翻译面板：多个翻译源同时显示" width="456">
</p>

- **截图识字**：框选后直接出文字，识别完自动复制。完全离线，图片不会上传。竖排字、艺术字认不准时，可以在「设置 → 文字识别」里下载 PaddleOCR 引擎，同样在本机识别（Mac 要 macOS 14 或更高）。
- **批量识字**：在「识字记录」里一次选好几张图片或 PDF（直接拖进去也行），排队识别，结果可以导出成 txt 或 md。
- **划词翻译**：选中文字，按快捷键或点一下悬浮按钮，几个翻译源的结果同时列出来。
- **输入翻译**：按 `Alt+Q`（Mac 上是 `⌥4`），屏幕中间弹出一条输入框，边打字边出译文，还能朗读。
- **内置免费翻译源**：有道、必应、谷歌，开箱即用；腾讯的服务已停用、多半连不上，默认关着。某个服务被限流或超时，接下来几分钟自动先用别的。
- **更多翻译服务**：DeepL、百度、彩云小译、小牛、微软 Azure、腾讯云、火山，填上自己的密钥就能用；还可以自己添加 AI 模型、DeepLX 或任意网络接口。拖动就能排顺序。
- **术语表和翻译记录**：人名、产品名、行话可以固定译法，对所有翻译源都生效；翻过的内容存在本机，能搜索、能收藏。
- **直接问 AI**：翻译面板底下就是输入框，带着选中的文字、识字结果或截图提问，也可以拖进、粘贴图片。回答边生成边显示；聊过的对话自动存在本机，能搜索，也能接着聊。
- **接自己的 AI 服务**：在「设置 → AI」点「添加服务」，选一家（OpenAI、Anthropic、DeepSeek、通义千问、Kimi、智谱、硅基流动、OpenRouter、本机的 Ollama 等，或者任意兼容接口），粘上密钥，检测一下，勾上要用的模型就好。没用过的话，里面有免费开通的教程。

## 剪贴板：复制过的都找得回来

<p align="center">
  <img src="docs/readme/clipboard.png" alt="剪贴板面板：验证码、文字、图片、颜色、代码、链接卡片，每种类型一个颜色" width="100%">
</p>

- **一眼分清**：每张卡片标着类型和来源应用，颜色、代码、链接、图片各有各的样子；图片可以打开大图预览。能搜索，也能按类型、来源应用、分组、日期筛选。
- **选中即粘贴**：按快捷键呼出，方向键选中、回车就贴到刚才的窗口里，也可以把卡片直接拖过去。
- **一次粘贴好几条**：按住 Ctrl（Mac 上是 ⌘）加数字键 1 到 9 多选，再一次全部粘贴，顺序就是你选的顺序。有的软件一次只收一张图，可以改成逐张粘贴。
- **常用片段**：地址、常用回复、代码可以存成片段，长期保留，不会被自动清理。
- **分组和智能推荐**：常用的内容分组收好；点一下水珠，按你正在做的事推荐接下来要粘贴的几条。
- **验证码自动复制**：连上邮箱（QQ、163、Gmail、iCloud、Proton，或自己填服务器），新邮件里的验证码自动进剪贴板；Mac 上 iPhone 转发来的短信验证码也一样，开着多端同步时其他电脑也能收到。
- **多端同步**：同一个 Wi-Fi 下扫码就能连，电脑上复制、手机上粘贴；也能用坚果云等网盘同步。
- **给 AI 工具用**：在设置里打开 MCP，Claude、Cursor 这类 AI 工具就能搜你的剪贴板和识字记录，也能帮你往剪贴板里加内容、整理分组（可以关掉，只让它查）。
- **只存在本机**：历史记录不上传，可以设置自动清理、应用黑名单，也可以随时暂停记录。从密码管理器复制的密码会自动遮住，过一会儿自动删除。

## 两步验证：截个图就能加

<p align="center">
  <img src="docs/readme/totp.png" alt="两步验证页：账号列表，验证码平时盖着，点眼睛才显示" width="880">
</p>

- **扫码添加**：在网站上打开两步验证，出现二维码时截个图，把鼠标移到码上的小钥匙，点「添加到 DATO OCR」；在「两步验证」页点「扫屏幕上的二维码」也行。谷歌验证器导出的二维码能一次加好几个，也可以手动输入密钥。
- **点一下就复制**：验证码平时盖着，点一行直接复制，点眼睛才显示。复制的验证码不进剪贴板历史，30 秒后自动清掉。
- **密钥只在这台电脑上**：加密保存，不上传、不同步，也不给 AI 工具看。截图里框到了两步验证的二维码，这张图不会存进截图库和剪贴板历史；要上传或发给 AI 时会先问你。
- **记得备份**：密钥用这台电脑的系统加密，换了电脑、重装了系统就打不开。在「两步验证」页或「设置 → 验证码」里点「导出备份」，设一个密码，存成一个文件；到新电脑上点「从备份恢复」，选这个文件、输密码就行，已经有的不会被改动。密码忘了，谁也打不开这个文件。手机上最好也留一份。

## 验证码不用抄：输入框旁边点一下就填

- **光标进到验证码输入框，旁边就出现一个小条**：两步验证的、短信和邮件里刚收到的都在这里，点一下就填进去。鼠标停在输入框上、没点进去也会出来。一格填一个数字的那种也行。不会替你按回车。
- **先盖着**：验证码显示成星号，点眼睛才看得见，十秒后再盖上。
- **网站对不上就不给**：小条上写着现在是哪个网站。两步验证只在你存过的网站上推荐；网址长得像、其实不是的，会提醒你「没存过」，要用得自己选、自己确认。
- **只在这台电脑上看**：为了认出验证码输入框，会看你正在用的输入框的名称和所在网页的网址，看完就丢，不记录、不上传；框里的内容只看是不是空的。没有两步验证、也没有刚收到的验证码时，这个功能根本不运行。
- **怎么关**：「设置 → 验证码」里关掉「在输入框旁边提示验证码」，收到的验证码照旧进剪贴板。只想在某个网站不出现，关掉两次小条后点提示里的「不再提示」。macOS 上要先给「辅助功能」权限；管理员身份运行的 Windows 程序填不进去，会改成复制好让你粘贴。

## 一切都可以调

<table>
  <tr>
    <td width="50%" valign="top"><a href="docs/readme/settings-hotkeys.png"><img src="docs/readme/settings-hotkeys.png" alt="快捷键：每一个快捷键都能改"></a><br><b>快捷键</b><br>每一个快捷键都能改</td>
    <td width="50%" valign="top"><a href="docs/readme/settings-toolbar.png"><img src="docs/readme/settings-toolbar.png" alt="选区框和工具条：选区框样式、按钮顺序、工具条样式"></a><br><b>选区框和工具条</b><br>选区框样式、按钮顺序、工具条样式</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><a href="docs/readme/settings-sources.png"><img src="docs/readme/settings-sources.png" alt="翻译源：拖动排顺序，开哪个关哪个自己定"></a><br><b>翻译源</b><br>拖动排顺序，开哪个关哪个自己定</td>
    <td width="50%" valign="top"><a href="docs/readme/settings.png"><img src="docs/readme/settings.png" alt="外观：主题、毛玻璃、八款软件图标"></a><br><b>外观</b><br>主题、毛玻璃、八款软件图标</td>
  </tr>
</table>

选区框的颜色和粗细、工具条按钮的顺序、面板样式、毛玻璃、每一个快捷键、录制的清晰度和帧率、翻译源的顺序，都在设置里；软件图标有八款配色，默认是「墨黑」，在「设置 → 外观」里选，点了马上换；调划词面板的外观时，旁边就有真实大小的预览。
设置可以导出成一个文件，换电脑时再导入（不含密钥和同步密码）；还可以给历史记录设一个占用空间的上限。
界面有简体中文、繁體中文、English、日本語、한국어，默认跟随系统语言。

---

## 快捷键

| 功能 | Windows | macOS |
|---|---|---|
| 截图 | `F1` | `⌥1` |
| 长截图 | `F2` | `⌥2` |
| 截图识字 | `F3` | `⌥3` |
| 瞬间截屏 | `Shift+F1` | `⌥⇧1` |
| 开始 / 停止录制（出现录制框之后） | `Ctrl+Alt+R` | `⌥5` |
| 剪贴板面板 | `Alt+V` | `⌥V` |
| 划词翻译 | `Ctrl+Alt+T` | `⌃⌥T` |
| 输入翻译 | `Alt+Q` | `⌥4` |
| 截图后：翻译 / 录 GIF / 贴图 / 保存 | `Ctrl+T` / `G` / `P` / `S` | `⌘T` / `G` / `P` / `S` |
| 截图后：拼图（再按一下退出） | `B` | `B` |

「截图后」的几个键是固定的，其余都可以在「设置 → 快捷键」里改。

## 下载和安装

到 [发行版页面](https://github.com/Chenfugui69/DATO-OCR/releases/latest) 下载。

**Windows**，两种任选：

- 安装版：下载 `DATO-OCR_<版本>_x64-setup.exe`，双击安装。
- 绿色版：下载 `DATO-OCR_<版本>_x64-portable.zip`，解压后打开 `DATO OCR.exe`，不用安装，设置和历史都在旁边的 `data` 文件夹里。

**macOS（Apple 芯片）**：下载 `.dmg`，把 DATO OCR 拖进"应用程序"。

- 首次打开会被系统拦下：到「系统设置 → 隐私与安全性」点「仍要打开」。
- 截图需要「屏幕录制」权限，划词翻译、选中即粘贴、长截图自动滚动和在输入框旁边填验证码需要「辅助功能」权限，读 iPhone 转发来的短信验证码需要「完全磁盘访问权限」。应用的「设置 → 通用」里有「系统权限」一栏，可以直接跳过去授权，给完重启应用。

**以后的更新**：有新版本时，主窗口左侧栏会出现一行「有新版本可用」。

- 点一下在后台下载，断网了会接着下；下载完变成「重启更新」，再点一下就换成新版本并重新打开，设置、历史和 Mac 上的系统授权都还在。
- 正在录屏、长截图时不会重启；编辑窗口还开着，会先告诉你什么会丢。
- 更新了什么写在「设置 → 更新和关于」里。那里还能打开「自动更新」：有新版本就先在后台下载好，但不会自己重启，什么时候换由你点。
- 更早的 Mac 版（0.3.2 及以前，以及 10 月 16 日之前下载的 0.3.3）还不会自己换，要手动下载一次新版。

## 隐私

- 识字在本机完成：Windows 用随包的离线引擎，macOS 用系统自带的识别；另外下载的 PaddleOCR 也在本机运行。自动打码同样在本机识别。
- 截图、识字记录、剪贴板历史只存在本机，不上传。打开多端同步，内容才会传到你自己连上的设备或网盘；点了「上传」，图片才会传到你自己设置的图床。
- 翻译和 AI 对话会联网，内容发给你选的那个服务。密钥、邮箱授权码和两步验证的密钥都加密保存在本机。
- 识别表格默认在本机完成；识别公式下载了本地模型也在本机完成，没下载时才交给你设置的 AI。
- 智能推荐默认在本机计算；只有在「设置 → 剪贴板 → 智能推荐」里打开「用 AI 模型」，才会把当前窗口认出的文字和最近剪贴板的摘要发给「设置 → AI」里设置的服务商。
- MCP 服务只在本机监听，要带令牌才能访问，默认关闭。
- 想彻底断网，在「设置 → 通用」里打开「完全离线模式」：翻译、AI、同步、上传、检查更新都会停下，本地识字照常。

---

# 给开发者

Tauri v2 + React + TypeScript + Rust。Windows 是主平台；macOS 版已移植，部分功能还没有真人逐项验证。

## 开发

### 环境要求

- Node 20+（自带 corepack，不需要全局装 pnpm；版本锁在 `package.json` 的 `packageManager`）
- Rust 1.93+（Windows 上用 MSVC 工具链）
- Windows 10 2004+（`WDA_EXCLUDEFROMCAPTURE` 和 WGC 抓屏都要求这个版本）
- 或 macOS 13+，装了 Xcode 或命令行工具。**项目别放在 exFAT / FAT 的盘上编译**，至少编译产物不能
  （原因和绕法见交接文档 9.4）

### 第一次拉下代码

```bash
corepack pnpm install
corepack pnpm fetch-ocr      # 下载识字引擎 RapidOCR-json 到 src-tauri/resources/ocr/（约 32MB，不入库）
```

`fetch-ocr` 会校验每个文件的 SHA-256；GitHub 慢的话用环境变量 `CHENOCR_OCR_URL` 指向镜像。
**Windows 上要先跑它**：没有 `src-tauri/resources/ocr/` 这个目录，`cargo check`、`cargo test`、`tauri dev`、`tauri build` 都会失败。
macOS 不用跑 `fetch-ocr`：识字用系统自带的 Vision，包里不带引擎。

### 日常

```bash
corepack pnpm tauri dev      # 开发（Vite 1420 端口 + 调试版 Rust）
corepack pnpm tauri build    # Windows 出 NSIS 安装包：src-tauri/target/release/bundle/nsis/
corepack pnpm build:mac      # macOS 出 .app：…/release/bundle/macos/DATO OCR.app
                             # 比直接 tauri build 多一步本机签名：不然每打一次包，系统授权就要重给一遍（交接文档 9.4）
```

### 发版（检查更新用）

```bash
node scripts/release.mjs     # 打包 → 用更新私钥签名 → 生成 update/latest.json（国外）和 latest-cn.json（国内）
                             # 在哪台电脑上跑就发哪个平台：Windows 出 .exe，Mac 出 .app.tar.gz（自动更新用）和 .dmg；
                             # 同一个版本两台电脑各跑一次，清单会合并
```

发版前把三处版本号（`package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`）改成新版本，
写好 `update/notes/<版本>.json`（给不懂技术的用户看的更新简介）。签名私钥在 `~/.tauri/dato-cor-updater.key`，
**丢了就没法再发能自动更新的版本**，务必备份；它不在仓库里。脚本跑完照着提示：先把安装包传到 GitHub 和 Gitee
的发行版（标签 `v<版本>`），再提交推送 `update/` 下的两份清单。详见 [`update/README.md`](update/README.md)。

### 测试与检查

```bash
corepack pnpm test                                        # 前端：选区几何与坐标换算
corepack pnpm lint                                        # ESLint（类型感知）
cargo test  --manifest-path src-tauri/Cargo.toml          # Rust：拼接算法、分词、排版还原、设置迁移……
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets
```

抓屏、识字引擎这类要真机的测试默认跳过，手动跑：

```bash
cargo test --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture
```

### 调试开关

- `CHENOCR_ALLOW_SELF_CAPTURE=1`：让 DATO OCR 自己的窗口（遮罩、面板、气泡、贴图）能被截图工具拍到。
  正常情况下它们都设了 `WDA_EXCLUDEFROMCAPTURE`，外部截图只能拍到一片空白，自动化测试时要开这个。
- `CHENOCR_TEST_NO_CLIPBOARD=1`：录 GIF 后不把文件放进剪贴板（自动化测试时用）。
- `CHENOCR_TEST_DATA_DIR=目录`：数据（设置、数据库、图片）放到这个目录下，不碰真正的历史。
- `CHENOCR_TEST_SYNC_LOOPBACK=1`：局域网同步服务只绑 127.0.0.1（不触发防火墙询问）、不做 mDNS 广播、加入申请自动同意。
  只绑回环时只有本机程序连得上，所以自动同意不会放外人进来。
- `CHENOCR_TEST_UPDATE_URL=http://127.0.0.1:端口/latest.json`：检查更新只查这个地址（允许 http），启动 3 秒后就查。
  调试版再加 `CHENOCR_TEST_UPDATE_PUBKEY`（`tauri signer generate` 生成的 .pub 内容）就能用测试钥匙签的包。
- `CHENOCR_TEST_UPDATE_NO_INSTALL=1`：下载、验签、点「重启更新」都照走，但不换文件、不退出；开发版也能走界面。
- 日志在 `%APPDATA%\DATO OCR\logs\`（macOS：`~/Library/Application Support/DATO OCR/logs/`），开发模式同时打到终端。前端未捕获的错误也会转进日志。
- `chenocr --action=capture`（Windows 上主程序叫 `DATO OCR.exe`；还有 `instant` / `longshot` / `ocr` / `clipboard` / `translate` / `ai` / `record` / `cancel`）：
  让已经在跑的实例直接执行一个功能，等同按热键。脚本和自动化测试用。
- 调试版另有 `--eval=窗口标签:脚本.js`（在页面里执行脚本）和 `CHENOCR_FAKE_MONITOR`（假装多一块屏），
  macOS 上量遮罩流畅度用 `scripts/test/mac-overlay-bench.sh`，见交接文档 9.5。

## 代码结构

```
src/                          前端（React 18 + TypeScript）
  views/<窗口>/               每个窗口一个目录；所有窗口共用 index.html，按窗口 label 选视图
  views/annotate/             标注引擎（截图遮罩和编辑窗口共用）
  ui/                         基础控件（基于 Radix 原语，样式自绘）
  lib/ipc.ts                  所有 Rust 命令的类型化封装
src-tauri/src/                后端（Rust）
  platform/                   唯一允许出现平台相关代码的地方（windows/ 和 macos/ 两套实现）
  capture/ longshot/ ocr/ translate/ clipboard/ …   各功能模块，与规格文档一一对应
  storage/                    SQLite（截图库、识字记录、剪贴板、加密的密钥）
scripts/fetch-ocr.mjs         下载识字引擎
scripts/test/                 真机测试用的 PowerShell 小工具（模拟键鼠、截屏、测试目标窗口），见交接文档第 7 节
```

数据都在 `%APPDATA%\DATO OCR\`（macOS：`~/Library/Application Support/DATO OCR/`）：`chenocr.db`、`screenshots/`、`clipboard/`、`ocr/`、`logs/`、`settings.json`。

## 核心决策速查

| 项 | 结论 |
|---|---|
| 技术框架 | Tauri v2 + React + TypeScript |
| 截图交互 | 自动识别窗口边界，框选、标注、复制一步到位 |
| 界面风格 | 简洁统一的自绘界面，外框用系统原生材质（Windows 的 Mica / 亚克力，macOS 的毛玻璃） |
| 文字识别 | Windows：RapidOCR-json 离线（随包约 32MB），失败时退回系统 OCR；macOS：系统自带的 Vision；两边都可以另外下载 PaddleOCR |
| 翻译 | 内置免费源（有道、必应、谷歌；腾讯的已停用，默认关）+ 可自填 DeepL、百度、Azure 等官方接口和 OpenAI 兼容接口的密钥；用户排序，第一个是默认源；可走系统 / 自定义代理 |
| 长截图 | 默认手动滚动，可开自动滚动；自动拼接 |
| 剪贴板 | 默认全量记录，本地存储，底部横向卡片面板 |
| AI 对话 | OpenAI 兼容 / Anthropic 接口，用户自填地址和密钥；也可以用本机登录好的 Antigravity CLI；密钥加密保存（Windows DPAPI；macOS 钥匙串里的主密钥） |
| 依赖许可 | 只用与 GPL-3.0 兼容的协议（MIT / Apache-2.0 / BSD / MPL-2.0 / GPL-3.0），不引入 AGPL |
| 开源协议 | GPL-3.0，免费 |

## 许可证

DATO OCR 以 [GNU 通用公共许可证第 3 版（GPL-3.0）](LICENSE) 发布：可以自由使用、修改、再分发，但分发修改后的版本时也必须以 GPL-3.0 公开源代码。
