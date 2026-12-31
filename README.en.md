<p align="center">
  <img src="docs/readme/hero-en.png" alt="DATO OCR — capture, read, translate, paste: one small tool, one smooth move" width="100%">
</p>

<p align="center">
  <a href="README.md">简体中文</a> · <b>English</b>
</p>

<p align="center">
  <a href="https://github.com/Chenfugui69/DATO-OCR/releases/latest"><b>Download the latest release</b></a>
  &nbsp;·&nbsp; Windows 10 / 11 &nbsp;·&nbsp; macOS 13+ (Apple silicon) &nbsp;·&nbsp; Free
</p>

Keeping something you see on screen usually takes four steps: capture it, turn it into text, translate it, paste it somewhere.
DATO OCR makes those four steps one tool: press a key to start, and the result is already on your clipboard.

> **New in 0.3.6**: two-factor codes and code hints, collages, auto redact, batch text recognition, self-scrolling captures, uploads to your own image host, a translation glossary and clipboard snippets, plus a refreshed look and eight app icons to choose from. [Read the full release notes](https://github.com/Chenfugui69/DATO-OCR/releases/tag/v0.3.6)

---

## Capture: select, annotate, done

<p align="center">
  <img src="docs/readme/capture-en.gif" alt="Select an area, then draw a box and an arrow" width="880">
</p>

- **Select and go**: windows are detected automatically and edges snap as you drag. Copy, save, or pin the result on screen.
- **Annotate**: rectangle, ellipse, arrow, pen, highlighter, numbered markers, mosaic, text, measure, watermark, plus spotlight and magnifier. Everything can be moved and resized afterwards, and favorite combinations can be saved as templates.
- **Auto redact**: pick the mosaic tool and click "Auto redact" to cover avatars, names, phone numbers, email addresses, Chinese ID card numbers, bank card numbers and keys. There are three levels, and you choose what each one hides. Pick from four styles: Blur, Soft, Pixels and Solid. Everything is detected on your computer. Check for anything missed before you share, and use Solid for anything truly sensitive.
- **Instant capture**: grabs the whole desktop the moment you press the key, including menus and popups that vanish on touch.
- **Scrolling capture**: scroll the page and it stitches one long image. It can also scroll by itself: click Auto-scroll on the hint bar, or turn it on in Settings → Scrolling Capture, and it stops at the bottom.
- **Collage**: select several areas in one capture (click Collage on the toolbar or press B; clicking a window adds it too), click Done, drag the pieces into place, and they are joined into one image. The gaps between them can be transparent or filled with a color, with an optional margin. While editing an image, press B to add up to nine more from the library.
- **Tables and formulas**: a recognized table is laid back over the original, looking almost the same, and you can select, edit and copy cells directly, or export to Excel; formulas appear in place with editable LaTeX. Several tables, or tables mixed with formulas, are recognized separately. Download the local formula model to read formulas in under a second without AI.
- **Screen recording**: record MP4, GIF or APNG with system audio, microphone and camera, showing mouse clicks and key presses. To cut the ends or change the speed before saving, turn on "Trim before saving" in Settings → Recording.
- **QR codes and colors**: scan QR codes and barcodes while capturing; press P while picking a color to pin it on the desktop.
- **Translate in place**: one key after capturing, and the translation appears right where the original text was. Mixed-language lines are translated separately, and text already in the target language is left alone. Both the translation and the original can be selected and copied, and you can choose which service to use.
- **Screenshot library**: every capture is kept, sorted by day. Select several, or a range with Shift, to copy or delete them together. Double-click one to keep annotating, and hold Ctrl (⌘ on Mac) while scrolling to zoom.
- **Upload to your own image host**: works with Lsky Pro, SM.MS and Chevereto, or any endpoint you fill in. The link is copied for you, and nothing is uploaded unless you click Upload.
- **Your toolbar, your way**: drag the buttons into the order you like in Settings, or switch the toolbar to frosted glass.

<p align="center">
  <img src="docs/readme/library-en.png" alt="Screenshot library: every capture kept, grouped by day" width="880">
</p>

## Recognize and translate: results as soon as you select

<p align="center">
  <img src="docs/readme/translate-en.png" alt="Selection translate popup with several services side by side" width="456">
</p>

- **Text recognition**: select an area and get the text, copied automatically. Fully offline; images are never uploaded. If vertical or decorative text comes out wrong, download the PaddleOCR engine in Settings → Text Recognition; it also runs on your computer (macOS 14 or later on Mac).
- **Batch recognition**: on the Text Recognition page, pick several images or PDFs at once (or drag them in), and export the results as txt or md.
- **Selection translate**: select text, press the shortcut or click the floating button, and several services answer side by side.
- **Type to translate**: press `Alt+Q` (`⌥4` on Mac) and an input bar opens in the middle of the screen. The translation appears as you type, and it can be read aloud.
- **Free services built in**: Youdao, Bing and Google work out of the box. Tencent's free service has been discontinued and will most likely fail, so it is off by default. If one is rate-limited or times out, the others go first for the next few minutes.
- **More services**: DeepL, Baidu, Caiyun, Niutrans, Microsoft Azure, Tencent Cloud and Volcengine with your own key — or add your own AI model, DeepLX, or any web API. Drag to reorder.
- **Glossary and history**: fix how names, products and jargon are translated, for every service. Past translations are kept on your computer, where you can search and favorite them.
- **Ask AI**: the input box sits under the translation. Ask about the selected text, the recognized text, or the screenshot, and drop or paste in images. Answers stream in as they are written. Chats are saved on your computer, so you can search them and pick up where you left off.
- **Bring your own AI service**: in Settings → AI, click "Add service", pick a provider (OpenAI, Anthropic, DeepSeek, Qwen, Kimi, Zhipu, SiliconFlow, OpenRouter, a local Ollama and more, or any compatible API), paste your key, test it and tick the models you want. New to this? There is a guide to getting one for free.

## Clipboard: everything you copied, still there

<p align="center">
  <img src="docs/readme/clipboard-en.png" alt="Clipboard panel: verification code, text, image, color, code and link cards, one color per type" width="100%">
</p>

- **Easy to tell apart**: every card shows its type and the app it came from; colors, code, links and images each get their own look, and images open in a full-size preview. Search, or filter by type, app, group and date.
- **Paste on select**: open it with a shortcut, pick with the arrow keys, press Enter, and it lands in the window you were using. You can also drag a card straight there.
- **Paste several at once**: hold Ctrl (⌘ on Mac) and press 1 to 9 to select cards, then paste them all in the order you picked. For apps that take only one image at a time, switch to pasting one by one.
- **Snippets**: save addresses, stock replies and code as snippets. They are kept for good and never cleaned up automatically.
- **Groups and smart suggestions**: keep things you reuse in groups. Tap the orb and it suggests what you are likely to paste next, based on what you are doing.
- **Verification codes, copied for you**: connect your mailbox (QQ, 163, Gmail, iCloud, Proton, or your own server) and codes in new emails go straight to the clipboard. On a Mac, SMS codes forwarded from your iPhone work the same way, and with sync on your other computers get them too.
- **Sync across devices**: scan a QR code on the same Wi-Fi to copy on the computer and paste on the phone, or sync through a WebDAV drive.
- **For AI tools**: turn on MCP in Settings and tools like Claude or Cursor can search your clipboard and recognition history, and add items or organize groups for you (you can make it read-only).
- **Stays on your machine**: history is never uploaded. Auto cleanup and an app blacklist are available, and you can pause recording at any time. Passwords copied from a password manager are masked and deleted after a while.

## Two-factor codes: add them with a screenshot

<p align="center">
  <img src="docs/readme/totp-en.png" alt="Two-Factor Codes page: an account list with codes hidden until you click the eye" width="880">
</p>

- **Scan to add**: turn on two-factor authentication on a website, take a screenshot when the QR code appears, hover the key icon on it and click "Add to DATO OCR". You can also click "Scan QR code on screen" on the Two-Factor Codes page. Codes exported from Google Authenticator add several accounts at once, and you can type in a secret by hand.
- **One click to copy**: codes stay hidden; click a row to copy its code, or the eye to show it. Copied codes never enter clipboard history and are cleared after 30 seconds.
- **Secrets stay on this computer**: they are stored encrypted, never uploaded, never synced, and never shown to AI tools. A screenshot that contains a two-factor QR code isn't saved to the library or clipboard history, and you are asked before it is uploaded or sent to AI.
- **Keep a backup**: secrets are encrypted by this computer's system, so they can't be unlocked on a new computer or after reinstalling. Click "Export backup" on the Two-Factor Codes page or in Settings → Verification Codes, set a password and save the file. On the new computer, click "Restore from backup", choose the file and enter the password; anything already there stays as it is. If you forget the password, nobody can open the file. Keeping a copy on your phone is a good idea too.

## No more copying codes: click once next to the field

- **Click into a code field and a small strip appears next to it**: two-factor codes and codes that just arrived by text or email are all there. Click once and the code is typed in. It also appears when the pointer rests on the field, and works with one-box-per-digit fields. Return is never pressed for you.
- **Covered at first**: the code shows as asterisks. Click the eye to see it; it is covered again after ten seconds.
- **No match, no code**: the strip always says which site you are on. Two-factor codes are only offered on sites you saved them for. On a look-alike address you are told nothing is saved, and using a code there takes an explicit choice and a confirmation.
- **Looked at only on this computer**: to recognize a code field, the app checks the name of the field you are in and the address of its page, then discards them. Nothing is recorded or uploaded, and of the field itself it only checks whether it is empty. With no two-factor codes and no freshly received code, the feature does not run at all.
- **Turning it off**: switch off "Offer codes next to the field" in Settings → Verification Codes; received codes still go to the clipboard. For a single site, close the strip twice and click "Stop showing". On macOS it needs the Accessibility permission. Windows programs running as administrator can't be typed into, so the code is copied for you to paste instead.

## Everything is adjustable

<table>
  <tr>
    <td width="50%" valign="top"><a href="docs/readme/settings-hotkeys-en.png"><img src="docs/readme/settings-hotkeys-en.png" alt="Shortcuts: change every shortcut"></a><br><b>Shortcuts</b><br>change every shortcut</td>
    <td width="50%" valign="top"><a href="docs/readme/settings-toolbar-en.png"><img src="docs/readme/settings-toolbar-en.png" alt="Selection frame and toolbar: frame style, button order, toolbar style"></a><br><b>Selection frame and toolbar</b><br>frame style, button order, toolbar style</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><a href="docs/readme/settings-sources-en.png"><img src="docs/readme/settings-sources-en.png" alt="Translation services: drag to reorder, turn each on or off"></a><br><b>Translation services</b><br>drag to reorder, turn each on or off</td>
    <td width="50%" valign="top"><a href="docs/readme/settings-en.png"><img src="docs/readme/settings-en.png" alt="Appearance: theme, translucency, eight app icons"></a><br><b>Appearance</b><br>theme, translucency, eight app icons</td>
  </tr>
</table>

Selection frame color and thickness, toolbar button order, panel style, frosted glass, every shortcut, recording resolution and frame rate, the order of translation services — all in Settings. The app icon comes in eight colors, with Ink as the default; pick one in Settings → Appearance and it changes right away. When you style the selection translate popup, a full-size preview sits right next to it.
Settings can be exported to a file and imported on another computer (keys and the sync password are not included), and you can cap how much space your history uses.
The interface is available in English, Simplified Chinese, Traditional Chinese, Japanese and Korean, and follows your system language by default.

---

## Shortcuts

| Action | Windows | macOS |
|---|---|---|
| Capture | `F1` | `⌥1` |
| Scrolling capture | `F2` | `⌥2` |
| Capture & recognize text | `F3` | `⌥3` |
| Instant capture | `Shift+F1` | `⌥⇧1` |
| Start / stop recording (while the recording frame is open) | `Ctrl+Alt+R` | `⌥5` |
| Clipboard panel | `Alt+V` | `⌥V` |
| Translate selection | `Ctrl+Alt+T` | `⌃⌥T` |
| Type to translate | `Alt+Q` | `⌥4` |
| After capturing: translate / record GIF / pin / save | `Ctrl+T` / `G` / `P` / `S` | `⌘T` / `G` / `P` / `S` |
| After capturing: collage (press again to leave) | `B` | `B` |

The "After capturing" keys are fixed; everything else can be changed in Settings → Shortcuts.

## Download and install

Get it from the [releases page](https://github.com/Chenfugui69/DATO-OCR/releases/latest).

**Windows**, whichever you prefer:

- Installer: download `DATO-OCR_<version>_x64-setup.exe` and run it.
- Portable: download `DATO-OCR_<version>_x64-portable.zip`, extract it and open `DATO OCR.exe`. Nothing is installed; settings and history stay in the `data` folder next to it.

**macOS (Apple silicon)**: download the `.dmg` and drag DATO OCR into Applications.

- The first launch is blocked by the system: go to System Settings → Privacy & Security and click "Open Anyway".
- Capturing needs the Screen Recording permission; selection translate, paste-on-select, self-scrolling captures and filling codes next to the field need Accessibility; reading SMS codes forwarded from your iPhone needs Full Disk Access. The Permissions section under Settings → General in the app takes you straight there. Restart the app after granting.

**Updating later**: when there is a new version, an "Update available" row appears in the main window's sidebar.

- Click it to download in the background; if the connection drops, it picks up where it left off. When it is ready the row turns into "Restart to update": click once more and DATO OCR reopens as the new version, with your settings, history and macOS permissions intact.
- It will not restart while you are recording or taking a scrolling capture, and if an editor is still open it tells you what would be lost first.
- What changed is listed in Settings → Updates & About. You can also turn on "Automatic updates" there: new versions are downloaded ahead of time, but the app never restarts on its own.
- Older Mac builds (0.3.2 and earlier, and 0.3.3 downloaded before October 16) can't update themselves yet, so download a new version manually once.

## Privacy

- Text recognition runs on your machine: the bundled offline engine on Windows, the system's own recognizer on macOS. The optional PaddleOCR engine and auto redact run locally too.
- Screenshots, recognition history and clipboard history are stored locally and never uploaded. Content reaches your own devices or cloud drive only if you turn on sync, and an image goes to the image host you set up only when you click Upload.
- Translation and AI chat go online and send the content to the service you chose. API keys, mailbox passwords and two-factor secrets are stored encrypted on your machine.
- Table recognition runs on your machine. Formula recognition does too once the local model is downloaded; otherwise it goes to the AI provider you set up.
- Smart suggestions are computed on your machine by default. Only if you turn on "Use an AI model" under Settings → Clipboard → Smart suggestions are the recognized window text and summaries of recent clips sent to the provider set in Settings → AI.
- The MCP server is off by default, listens only on your own machine, and requires a token.
- To cut the network entirely, turn on "Offline mode" in Settings → General: translation, AI, sync, uploads and update checks all stop, while text recognition keeps working.

---

## For developers

Tauri v2 + React + TypeScript + Rust. Windows is the primary platform; the macOS port is in place, with some features not yet verified by hand.
Build instructions, debug switches and the code map are in the [Chinese README](README.md#给开发者).

```bash
corepack pnpm install
corepack pnpm fetch-ocr      # Windows only: downloads the offline OCR engine
corepack pnpm tauri dev
```

## License

DATO OCR is released under the [GNU General Public License v3.0](LICENSE). You may use, modify and redistribute it, but any modified version you distribute must also be released under GPL-3.0 with its source code.
