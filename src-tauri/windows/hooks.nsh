; 安装包钩子（Tauri NSIS 模板在对应位置 !insertmacro）。
;
; 品牌从 DATO COR 改名为 DATO OCR（2026-10）。安装包按产品名记安装位置、卸载信息和开始菜单快捷方式，
; 名字一改，从 0.3.0 升级上来会在旁边再装一份，开始菜单里出现两个。装完新版后把旧的 DATO COR
; 静默卸掉：只删程序文件、快捷方式、卸载信息和它的开机自启项，不删用户数据（数据目录由新版自己搬）。

; Tauri 负责替换 MainBinaryName、开始菜单和桌面快捷方式。Run 项不在这套迁移里。
; 手动安装时用户可能选择先卸载，必须在卸载页之前记下原命令。静默更新则在 PREINSTALL 读。
!define MUI_CUSTOMFUNCTION_GUIINIT DatoRememberStartup
!define DATO_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
Var DatoPreviousDir
Var DatoPreviousRun
Var DatoRunBeforeInstall
Var DatoNextRun

; 只替换当前安装目录的程序名，完整保留原参数。旧插件会写不带引号的命令。
Function DatoMapStartup
  StrCpy $DatoNextRun ""
  StrCpy $R0 "$DatoPreviousDir\chenocr.exe"
  StrCpy $R1 $DatoPreviousRun 1
  ${If} $R1 == '"'
    StrCpy $R0 '"$R0"'
  ${EndIf}
  StrLen $R1 $R0
  StrCpy $R2 $DatoPreviousRun $R1
  StrCmp $R2 $R0 0 done
  StrCpy $R2 $DatoPreviousRun 1 $R1
  ${If} $R2 == ""
  ${OrIf} $R2 == " "
  ${OrIf} $R2 == "$\t"
    StrCpy $R2 $DatoPreviousRun "" $R1
    StrCpy $DatoNextRun '"$INSTDIR\DATO OCR.exe"$R2'
  ${EndIf}
  done:
FunctionEnd

Function DatoRememberStartup
  ReadRegStr $R0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DATO OCR" "MainBinaryName"
  ${If} $R0 == "chenocr.exe"
    ReadRegStr $DatoPreviousDir HKCU "Software\datocor\DATO OCR" ""
    ReadRegStr $DatoPreviousRun HKCU "${DATO_RUN_KEY}" "DATO OCR"
  ${EndIf}
  ClearErrors
FunctionEnd

; /P /UPDATE /R 启动安装器后旧进程会自行退出。等它退出后再替换文件。
; Tauri 默认按文件名强制结束进程，避免误关同名的开发版、绿色版。
!macro DatoWaitForExit binary
  StrCpy $R1 50
  ${Do}
    nsis_tauri_utils::FindProcessCurrentUser "${binary}"
    Pop $R0
    ${IfThen} $R0 != 0 ${|} ${ExitDo} ${|}
    IntOp $R1 $R1 - 1
    ${If} $R1 == 0
      nsis_tauri_utils::StrReplace "$(appRunning)" "{{product_name}}" "${PRODUCTNAME}"
      Pop $R2
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$R2" /SD IDCANCEL IDRETRY +2
      Abort "$R2"
      StrCpy $R1 50
    ${EndIf}
    Sleep 100
  ${Loop}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ${If} $DatoPreviousDir == ""
    Call DatoRememberStartup
  ${EndIf}
  ${If} $DatoPreviousDir == $INSTDIR
  ${AndIf} ${FileExists} "$INSTDIR\chenocr.exe"
    !insertmacro DatoWaitForExit "chenocr.exe"
  ${EndIf}
  !insertmacro DatoWaitForExit "${MAINBINARYNAME}.exe"
  ; 仅恢复旧版卸载器清掉的条目，不能覆盖用户或另一安装刚改过的命令。
  ${If} $DatoPreviousDir != ""
  ${AndIf} $DatoPreviousRun != ""
    ReadRegStr $R0 HKCU "${DATO_RUN_KEY}" "${PRODUCTNAME}"
    StrCpy $DatoRunBeforeInstall $R0
    ReadRegStr $R1 HKCU "${UNINSTKEY}" "MainBinaryName"
    ReadRegStr $R2 HKCU "${MANUPRODUCTKEY}" ""
    ${If} $R0 == $DatoPreviousRun
    ${AndIf} $DatoPreviousDir == $INSTDIR
      Call DatoMapStartup
    ${ElseIf} $R0 == ""
    ${AndIf} $R1 == ""
    ${AndIf} $R2 == $DatoPreviousDir
    ${AndIfNot} ${FileExists} "$DatoPreviousDir\chenocr.exe"
      Call DatoMapStartup
    ${EndIf}
  ${EndIf}
  ClearErrors
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro DatoWaitForExit "${MAINBINARYNAME}.exe"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $DatoNextRun != ""
    ; 沿用同一个值名，不写 StartupApproved，保留任务管理器里的禁用状态。
    ReadRegStr $R0 HKCU "${DATO_RUN_KEY}" "${PRODUCTNAME}"
    ${If} $R0 == $DatoRunBeforeInstall
      WriteRegStr HKCU "${DATO_RUN_KEY}" "${PRODUCTNAME}" "$DatoNextRun"
    ${EndIf}
  ${EndIf}
  ClearErrors
  ReadRegStr $R0 SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\DATO COR" "InstallLocation"
  ${If} $R0 != ""
    ; 注册表里的路径带着引号
    StrCpy $R1 $R0 1
    ${If} $R1 == '"'
      StrCpy $R0 $R0 "" 1
      StrCpy $R0 $R0 -1
    ${EndIf}
    ${If} $R0 != $INSTDIR
    ${AndIf} ${FileExists} "$R0\uninstall.exe"
      ; _?= 让卸载程序就地运行（不复制到临时目录），这样 ExecWait 能等它跑完
      ExecWait '"$R0\uninstall.exe" /S _?=$R0'
      Delete "$R0\uninstall.exe"
      RMDir "$R0"
    ${EndIf}
  ${EndIf}
!macroend
