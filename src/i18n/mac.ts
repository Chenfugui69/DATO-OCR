// macOS 上和 Windows 不一样的文案：系统叫法、默认热键、按键名，还有只有 macOS 才需要说的（系统权限、液态玻璃）。
// 只列有差别的，其余沿用。五种语言列的键要一样，漏了的那种语言在 Mac 上看到的就是 Windows 的说法。

type Overrides = { [key: string]: string | Overrides };

export const macZhCN: Overrides = {
  sync: {
    lan: {
      note: '第一次打开时 macOS 会询问是否允许 DATO OCR 查找本地网络上的设备（开着系统防火墙的还会问是否接受传入连接），都要允许，其他设备才连得进来。',
    },
    options: {
      autoWriteDesc: '其他设备刚复制的内容，在本机按 ⌘V 就能粘贴；关掉的话只进历史记录',
    },
  },
  ocr: {
    rerunSystem: '用系统自带识字重试',
  },
  pin: {
    clickThroughHint: '鼠标会穿过这张贴图。要关掉，点菜单栏里变蓝的图标，选「关闭鼠标穿透」',
    throughBadge: '鼠标穿透中 · 点变蓝的图标关闭',
  },
  clip: {
    pasteFilesIndividuallyDesc: '多选后按回车，或从主窗口拖出去时，按勾选顺序逐个发送。适合只接收第一张图片的应用。从剪贴板面板拖出去是一次全部交给对方，不归这个开关管。',
  },
  settings: {
    general: {
      closeToTray: '关闭窗口时留在菜单栏',
    },
    capture: {
      detectLevelDesc: '鼠标停在哪里预选框就框住什么。窗口 = 只框整个窗口；元素 = 再细到窗口里的表格、面板、单元格、按钮、标题（滚轮切换外层 / 内层），要「辅助功能」权限',
      snapDesc: '拖动选区边缘靠近窗口边界时自动吸附，按住 ⌥ 临时关闭',
      gifFpsDesc: 'GIF、APNG 动图的帧率（截图后点工具条上的「录制」，⌘G）。帧率越高越流畅，文件也越大；录屏幕操作 10 帧就很顺。最长录 60 秒',
    },
    longshot: {
      autoScrollDesc: '进入长截图后自动往下滚，到底自动停下（按 Enter 完成）；按空格、任意键或自己滚一下滚轮就停。关着时也能在提示条上点「自动滚动」临时开一次。需要「辅助功能」权限',
    },
    ocr: {
      system: '系统自带识字',
      rapidMissing: 'macOS 版默认用系统自带的识字引擎（Vision），也可以在下面下载 PaddleOCR。两个都在本机识别，内容不会上传。',
      latexUnsupported: '要 Apple 芯片、macOS 14 或更高',
    },
    translate: {
      enterKey: '输入密钥（加密保存，主密钥放在钥匙串里）',
    },
    speech: {
      note: '翻译面板里原文、译文旁边的小喇叭用这些设置；再点一下（变成方块时）停止。可以在 系统设置 → 辅助功能 → 朗读内容 里下载更自然的声音',
    },
    popup: {
      blurDesc: '面板后面的内容模糊着透出来，macOS 26 起是液态玻璃',
    },
    ai: {
      note: '提问内容（包括选中的文字、截图）会发给你配置的 AI 服务。密钥加密保存在本机，主密钥放在钥匙串里。',
    },
    network: {
      note: '翻译和 AI 对话会联网。系统代理会读取 macOS 的代理设置，Clash 等软件开启「系统代理」后自动生效。',
    },
    clipboard: {
      blurDesc: '面板后面的内容模糊着透出来，macOS 26 起是液态玻璃',
    },
    appearance: {
      transparencyOff: '系统开着「减少透明度」，毛玻璃效果自动停用。',
      powerSaver: '低电量模式下毛玻璃效果自动停用。',
      appIconDesc: '程序坞里的图标会跟着换；退出软件后和在访达里显示的是默认图标',
    },
    about: {
      privacy: '剪贴板历史、截图和识字记录以明文保存在本机数据目录中，不做加密、不上传；翻译密钥加密保存，主密钥放在钥匙串里。',
    },
    record: {
      microphoneDesc: '第一次打开时系统会问你要不要允许',
      cameraDesc: '圆形画面叠在视频角落，像照镜子一样左右翻转；第一次打开时系统会问你要不要允许',
      deniedDesc: '没有权限：到 系统设置 → 隐私与安全性 里允许 DATO OCR 后再打开',
      denied: '没有{{name}}权限，到 系统设置 → 隐私与安全性 里允许 DATO OCR 后再打开',
    },
    hotkeys: {
      note: '点一下再按新组合就能改，⌫ 清除，Esc 取消。和别的软件用了同一个键不会报错，两边会一起响应。',
    },
  },
};

export const macEnUS: Overrides = {
  sync: {
    lan: {
      note: 'The first time, macOS asks whether DATO OCR may find devices on your local network (and, with the firewall on, whether to accept incoming connections). Allow both so other devices can connect.',
    },
    options: {
      autoWriteDesc: 'Paste with ⌘V right after copying on another device. Off = history only',
    },
  },
  ocr: {
    rerunSystem: 'Retry with the built-in OCR',
  },
  pin: {
    clickThroughHint: 'The mouse now goes straight through this pin. To turn it off, click the blue icon in the menu bar and choose “Turn Off Click-Through”.',
    throughBadge: 'Click-through on · click the blue icon to turn off',
  },
  clip: {
    pasteFilesIndividuallyDesc: 'When you press Return, or drag a selection out of the main window, send each item in selection order. Use this for apps that only take the first image. Dragging out of the clipboard panel always hands over everything at once.',
  },
  settings: {
    general: {
      closeToTray: 'Keep running in the menu bar when closed',
    },
    capture: {
      detectLevelDesc: 'Frames what is under the cursor. Window = whole windows only; Element = also tables, panels, cells, buttons and headings inside windows (scroll to go outer / inner), and needs Accessibility permission',
      snapDesc: 'Selection edges snap to window borders. Hold ⌥ to disable',
      gifFpsDesc: 'Frame rate for GIF and APNG ("Record" on the capture toolbar, ⌘G). Higher is smoother but bigger; 10 fps is smooth enough for screen actions. Up to 60 seconds',
    },
    longshot: {
      autoScrollDesc: 'Scroll down automatically once scrolling capture starts and stop at the bottom (press Enter to finish). Press Space or any key, or scroll the wheel yourself, to stop. When this is off you can still turn it on for one capture with "Auto-scroll" on the hint bar. Needs Accessibility permission',
    },
    ocr: {
      system: 'Built-in OCR',
      rapidMissing: 'The macOS version uses the built-in text recognition (Vision) by default. You can also download PaddleOCR below. Both run on this Mac and nothing is uploaded.',
      latexUnsupported: 'Needs Apple silicon and macOS 14 or later',
    },
    translate: {
      enterKey: 'Enter API key (encrypted with a key kept in your Keychain)',
    },
    speech: {
      note: 'Used by the speaker buttons next to the original and translations; click again (the square) to stop. You can download more natural voices in System Settings → Accessibility → Spoken Content',
    },
    popup: {
      blurDesc: 'Blur what is behind the panel (Liquid Glass on macOS 26 and later)',
    },
    ai: {
      note: 'What you ask (including selected text and screenshots) is sent to the AI service you configure. API keys are encrypted with a key kept in your Keychain.',
    },
    network: {
      note: 'Translation and AI chat use the network. System proxy follows the macOS proxy settings, such as those set by Clash.',
    },
    clipboard: {
      blurDesc: 'Blur what is behind the panel (Liquid Glass on macOS 26 and later)',
    },
    appearance: {
      transparencyOff: '"Reduce transparency" is on in System Settings, so translucency is disabled.',
      powerSaver: 'Translucency is disabled in Low Power Mode.',
      appIconDesc: 'Changes the icon in the Dock. After you quit, and in Finder, the default icon is shown',
    },
    about: {
      privacy: 'Clipboard history, screenshots and recognition results are stored unencrypted in the local data folder and never uploaded. Translation API keys are encrypted with a key kept in your Keychain.',
    },
    record: {
      microphoneDesc: 'The system asks for permission the first time',
      cameraDesc: 'A round, mirrored camera view in a corner of the video; the system asks for permission the first time',
      deniedDesc: 'No permission: allow DATO OCR in System Settings → Privacy & Security, then turn it on',
      denied: 'No {{name}} permission. Allow DATO OCR in System Settings → Privacy & Security, then turn it on',
    },
    hotkeys: {
      note: 'Click a shortcut and press a new combination. ⌫ clears, Esc cancels. If another app uses the same shortcut there is no warning, and both apps respond.',
    },
  },
};

export const macZhTW: Overrides = {
  sync: {
    lan: {
      note: '第一次開啟時 macOS 會詢問是否允許 DATO OCR 尋找區域網路上的裝置（開著系統防火牆的還會問是否接受傳入連線），都要允許，其他裝置才連得進來。',
    },
    options: {
      autoWriteDesc: '其他裝置剛複製的內容，在本機按 ⌘V 就能貼上；關閉的話只進記錄',
    },
  },
  ocr: {
    rerunSystem: '用系統內建辨識重試',
  },
  pin: {
    clickThroughHint: '滑鼠會穿過這張釘圖。要關掉，點選單列裡變藍的圖示，選「關閉滑鼠穿透」',
    throughBadge: '滑鼠穿透中 · 點變藍的圖示關閉',
  },
  clip: {
    pasteFilesIndividuallyDesc: '多選後按 Return，或從主視窗拖出去時，依勾選順序逐一傳送。適合只接收第一張圖片的應用程式。從剪貼簿面板拖出去是一次全部交給對方，不歸這個開關管。',
  },
  settings: {
    general: {
      closeToTray: '關閉視窗時留在選單列',
    },
    capture: {
      detectLevelDesc: '滑鼠停在哪裡預選框就框住什麼。視窗 = 只框整個視窗；元素 = 再細到視窗裡的表格、面板、儲存格、按鈕、標題（滾輪切換外層 / 內層），需要「輔助使用」權限',
      snapDesc: '拖曳選取範圍邊緣靠近視窗邊界時自動吸附，按住 ⌥ 暫時關閉',
      gifFpsDesc: 'GIF、APNG 動圖的影格率（截圖後點工具列上的「錄製」，⌘G）。影格率越高越流暢，檔案也越大；錄螢幕操作 10 格就很順。最長錄 60 秒',
    },
    longshot: {
      autoScrollDesc: '進入長截圖後自動往下捲，到底自動停下（按 Enter 完成）；按空白鍵、任意鍵或自己捲一下滾輪就停。關著時也能在提示列上點「自動捲動」臨時開一次。需要「輔助使用」權限',
    },
    ocr: {
      system: '系統內建辨識',
      rapidMissing: 'macOS 版預設用系統內建的辨識引擎（Vision），也可以在下面下載 PaddleOCR。兩個都在本機辨識，內容不會上傳。',
      latexUnsupported: '需要 Apple 晶片、macOS 14 或以上',
    },
    translate: {
      enterKey: '輸入金鑰（加密儲存，主金鑰放在鑰匙圈裡）',
    },
    speech: {
      note: '翻譯面板裡原文、譯文旁邊的小喇叭用這些設定；再點一下（變成方塊時）停止。可以在 系統設定 → 輔助使用 → 朗讀內容 裡下載更自然的聲音',
    },
    popup: {
      blurDesc: '面板後面的內容模糊地透出來，macOS 26 起是液態玻璃',
    },
    ai: {
      note: '提問內容（包括選取的文字、截圖）會傳送給你設定的 AI 服務。金鑰加密儲存在本機，主金鑰放在鑰匙圈裡。',
    },
    network: {
      note: '翻譯和 AI 對話會連網。系統 Proxy 會讀取 macOS 的 Proxy 設定，Clash 等軟體開啟「系統代理」後自動生效。',
    },
    clipboard: {
      blurDesc: '面板後面的內容模糊地透出來，macOS 26 起是液態玻璃',
    },
    appearance: {
      transparencyOff: '系統開著「減少透明度」，毛玻璃效果自動停用。',
      powerSaver: '低耗電模式下毛玻璃效果自動停用。',
      appIconDesc: 'Dock 裡的圖示會跟著換；結束軟體後和在 Finder 裡顯示的是預設圖示',
    },
    about: {
      privacy: '剪貼簿記錄、截圖和辨識記錄以明文儲存在本機資料目錄中，不加密、不上傳；翻譯金鑰加密儲存，主金鑰放在鑰匙圈裡。',
    },
    record: {
      microphoneDesc: '第一次開啟時系統會問你要不要允許',
      cameraDesc: '圓形畫面疊在影片角落，像照鏡子一樣左右翻轉；第一次開啟時系統會問你要不要允許',
      deniedDesc: '沒有權限：到 系統設定 → 隱私權與安全性 裡允許 DATO OCR 後再開啟',
      denied: '沒有{{name}}權限，到 系統設定 → 隱私權與安全性 裡允許 DATO OCR 後再開啟',
    },
    hotkeys: {
      note: '點一下再按新組合就能改，⌫ 清除，Esc 取消。和別的軟體用了同一個鍵不會報錯，兩邊會一起回應。',
    },
  },
};

export const macJaJP: Overrides = {
  sync: {
    lan: {
      note: '初めて有効にしたとき、DATO OCR がローカルネットワーク上のデバイスを検索してよいか macOS が確認します（ファイアウォールがオンの場合は、外部からの接続を許可するかも確認します）。どちらも許可しないと、他のデバイスから接続できません。',
    },
    options: {
      autoWriteDesc: '他のデバイスでコピーした内容を、このデバイスで ⌘V するだけで貼り付けられます。オフにすると履歴に入るだけです',
    },
  },
  ocr: {
    rerunSystem: 'システム標準の文字認識で再試行',
  },
  pin: {
    clickThroughHint: 'クリックがこの画像を通り抜けます。オフにするには、メニューバーの青いアイコンをクリックして「Turn Off Click-Through」を選んでください',
    throughBadge: 'クリック透過中 · 青いアイコンから解除',
  },
  clip: {
    pasteFilesIndividuallyDesc: '複数選択して return キーを押すか、メインウィンドウからドラッグすると、選択順に 1 つずつ貼り付けます。最初の画像しか受け取れないアプリに適しています。クリップボードパネルからのドラッグは、常にまとめて渡します。',
  },
  settings: {
    general: {
      closeToTray: 'ウィンドウを閉じてもメニューバーに残す',
    },
    capture: {
      detectLevelDesc: 'マウスを止めた場所のものを候補として囲みます。ウィンドウ = ウィンドウ全体だけ。要素 = ウィンドウ内の表・パネル・セル・ボタン・見出しまで（ホイールで外側 / 内側を切り替え）。要素には「アクセシビリティ」権限が必要です',
      snapDesc: '選択範囲の端をウィンドウの境界に近づけると自動で吸着します。⌥ を押している間は一時的にオフ',
      gifFpsDesc: 'GIF・APNG のフレームレート（キャプチャ後にツールバーの「録画」、⌘G）。高いほど滑らかでファイルも大きくなります。画面操作の録画なら 10 で十分滑らかです。最長 60 秒',
    },
    longshot: {
      autoScrollDesc: 'スクロールキャプチャを始めると自動で下へスクロールし、最後まで来たら止まります（Enter で完了）。スペースや任意のキーを押すか、自分でホイールを回すと止まります。オフのときもヒントバーの「自動スクロール」で 1 回だけ使えます。「アクセシビリティ」権限が必要です',
    },
    ocr: {
      system: 'システム標準の文字認識',
      rapidMissing: 'macOS 版は既定でシステム標準の文字認識（Vision）を使います。下で PaddleOCR をダウンロードすることもできます。どちらもこの Mac 上で認識し、内容はアップロードされません。',
      latexUnsupported: 'Apple シリコンと macOS 14 以降が必要です',
    },
    translate: {
      enterKey: 'キーを入力（暗号化して保存、マスターキーはキーチェーンに保管）',
    },
    speech: {
      note: '翻訳パネルの原文・訳文の横にあるスピーカーはこの設定を使います。もう一度押す（四角になっているとき）と停止します。システム設定 → アクセシビリティ → 読み上げコンテンツ でより自然な声をダウンロードできます',
    },
    popup: {
      blurDesc: 'パネルの背後の内容がぼけて透けて見えます（macOS 26 以降はリキッドグラス）',
    },
    ai: {
      note: '質問の内容（選んだ文字やキャプチャを含む）は、設定した AI サービスに送信されます。キーは暗号化してこの Mac に保存し、マスターキーはキーチェーンに保管します。',
    },
    network: {
      note: '翻訳と AI チャットはネットワークを使います。システムのプロキシは macOS のプロキシ設定を読み取ります。Clash などで「システムプロキシ」を有効にすると自動で反映されます。',
    },
    clipboard: {
      blurDesc: 'パネルの背後の内容がぼけて透けて見えます（macOS 26 以降はリキッドグラス）',
    },
    appearance: {
      transparencyOff: 'システムの「透明度を下げる」がオンのため、すりガラス効果は自動で無効になっています。',
      powerSaver: '低電力モードではすりガラス効果を自動で無効にします。',
      appIconDesc: 'Dock のアイコンが変わります。アプリを終了した後と Finder では既定のアイコンが表示されます',
    },
    about: {
      privacy: 'クリップボード履歴、キャプチャ、文字認識の履歴はこの Mac のデータフォルダに平文で保存され、暗号化もアップロードもしません。翻訳のキーは暗号化して保存し、マスターキーはキーチェーンに保管します。',
    },
    record: {
      microphoneDesc: '初めて有効にするとき、システムが許可を求めます',
      cameraDesc: '円形の映像を動画の隅に重ね、鏡のように左右反転します。初めて有効にするとき、システムが許可を求めます',
      deniedDesc: '権限がありません：システム設定 → プライバシーとセキュリティ で DATO OCR を許可してから有効にしてください',
      denied: '{{name}}の権限がありません。システム設定 → プライバシーとセキュリティ で DATO OCR を許可してから有効にしてください',
    },
    hotkeys: {
      note: 'ショートカットの欄をクリックして新しい組み合わせを押すと変更できます。⌫ で消去、Esc でキャンセル。ほかのアプリと同じキーにしても警告は出ず、押すと両方が反応します。',
    },
  },
};

export const macKoKR: Overrides = {
  sync: {
    lan: {
      note: '처음 켤 때 macOS가 DATO OCR이 로컬 네트워크의 기기를 찾도록 허용할지 묻습니다(방화벽이 켜져 있으면 들어오는 연결을 허용할지도 묻습니다). 둘 다 허용해야 다른 기기가 연결할 수 있습니다.',
    },
    options: {
      autoWriteDesc: '다른 기기에서 방금 복사한 내용을 이 기기에서 ⌘V로 바로 붙여넣을 수 있습니다. 끄면 기록에만 들어갑니다',
    },
  },
  ocr: {
    rerunSystem: '시스템 기본 텍스트 인식으로 다시 시도',
  },
  pin: {
    clickThroughHint: '마우스가 이 이미지를 통과합니다. 끄려면 메뉴 막대의 파란색 아이콘을 클릭하고 「Turn Off Click-Through」를 선택하세요',
    throughBadge: '마우스 통과 중 · 파란색 아이콘에서 해제',
  },
  clip: {
    pasteFilesIndividuallyDesc: '여러 항목을 선택하고 Return을 누르거나 기본 창에서 끌어다 놓으면 선택 순서대로 하나씩 붙여넣습니다. 첫 이미지만 받는 앱에 적합합니다. 클립보드 패널에서 끌면 항상 한꺼번에 전달합니다.',
  },
  settings: {
    general: {
      closeToTray: '창을 닫아도 메뉴 막대에 유지',
    },
    capture: {
      detectLevelDesc: '마우스를 멈춘 곳의 대상을 미리 선택합니다. 창 = 창 전체만, 요소 = 창 안의 표·패널·셀·버튼·제목까지(휠로 바깥 / 안쪽 전환). 요소에는 「손쉬운 사용」 권한이 필요합니다',
      snapDesc: '선택 영역 가장자리를 창 경계 가까이 끌면 자동으로 붙습니다. ⌥를 누르고 있으면 잠시 꺼집니다',
      gifFpsDesc: 'GIF·APNG의 프레임 레이트(캡처한 뒤 도구 모음의 「녹화」, ⌘G). 높을수록 부드럽고 파일도 커집니다. 화면 조작 녹화는 10이면 충분히 부드럽습니다. 최대 60초',
    },
    longshot: {
      autoScrollDesc: '스크롤 캡처를 시작하면 자동으로 아래로 스크롤하고 끝에 닿으면 멈춥니다(Enter로 완료). 스페이스나 아무 키를 누르거나 직접 휠을 굴리면 멈춥니다. 꺼져 있어도 안내 바의 「자동 스크롤」로 한 번만 켤 수 있습니다. 「손쉬운 사용」 권한이 필요합니다',
    },
    ocr: {
      system: '시스템 기본 텍스트 인식',
      rapidMissing: 'macOS 버전은 기본으로 시스템 텍스트 인식(Vision)을 씁니다. 아래에서 PaddleOCR을 내려받을 수도 있습니다. 둘 다 이 Mac에서 인식하며 내용을 업로드하지 않습니다.',
      latexUnsupported: 'Apple 실리콘과 macOS 14 이상이 필요합니다',
    },
    translate: {
      enterKey: '키 입력(암호화해 저장, 마스터 키는 키체인에 보관)',
    },
    speech: {
      note: '번역 패널의 원문·번역문 옆 스피커가 이 설정을 씁니다. 한 번 더 누르면(사각형으로 바뀌었을 때) 멈춥니다. 시스템 설정 → 손쉬운 사용 → 읽기 및 말하기에서 더 자연스러운 음성을 내려받을 수 있습니다',
    },
    popup: {
      blurDesc: '패널 뒤의 내용이 흐리게 비쳐 보입니다(macOS 26부터는 리퀴드 글래스)',
    },
    ai: {
      note: '질문 내용(선택한 텍스트, 캡처 포함)은 설정한 AI 서비스로 보내집니다. 키는 암호화해 이 Mac에 저장하고, 마스터 키는 키체인에 보관합니다.',
    },
    network: {
      note: '번역과 AI 대화는 네트워크를 씁니다. 시스템 프록시는 macOS 프록시 설정을 읽으며, Clash 같은 프로그램에서 「시스템 프록시」를 켜면 자동으로 적용됩니다.',
    },
    clipboard: {
      blurDesc: '패널 뒤의 내용이 흐리게 비쳐 보입니다(macOS 26부터는 리퀴드 글래스)',
    },
    appearance: {
      transparencyOff: '시스템의 「투명도 줄이기」가 켜져 있어 반투명 유리 효과를 자동으로 껐습니다.',
      powerSaver: '저전력 모드에서는 반투명 유리 효과를 자동으로 끕니다.',
      appIconDesc: 'Dock의 아이콘이 바뀝니다. 앱을 종료한 뒤와 Finder에서는 기본 아이콘이 보입니다',
    },
    about: {
      privacy: '클립보드 기록, 캡처, 텍스트 인식 기록은 이 Mac의 데이터 폴더에 평문으로 저장되며 암호화하거나 업로드하지 않습니다. 번역 키는 암호화해 저장하고, 마스터 키는 키체인에 보관합니다.',
    },
    record: {
      microphoneDesc: '처음 켤 때 시스템이 허용할지 묻습니다',
      cameraDesc: '원형 화면을 동영상 모서리에 겹치며, 거울처럼 좌우가 뒤집힙니다. 처음 켤 때 시스템이 허용할지 묻습니다',
      deniedDesc: '권한이 없습니다: 시스템 설정 → 개인정보 보호 및 보안에서 DATO OCR을 허용한 뒤 다시 켜세요',
      denied: '{{name}} 권한이 없습니다. 시스템 설정 → 개인정보 보호 및 보안에서 DATO OCR을 허용한 뒤 다시 켜세요',
    },
    hotkeys: {
      note: '단축키 칸을 누른 뒤 새 조합을 누르면 바뀝니다. ⌫로 지우고 Esc로 취소합니다. 다른 앱과 같은 키로 설정해도 경고가 없으며, 누르면 두 앱이 함께 반응합니다.',
    },
  },
};
