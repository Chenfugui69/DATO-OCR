# pwsh -File scripts/test/nsis-upgrade-name.ps1
# 使用 Tauri 本地的 NSIS 编译器，仅运行启动项迁移逻辑。注册表和文件状态均由内存变量模拟。
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$compiler = Join-Path $env:USERPROFILE 'AppData/Local/tauri/NSIS/makensis.exe'
if (!(Test-Path -LiteralPath $compiler)) { $compiler = (Get-Command makensis.exe).Source }
$out = Join-Path $root ('src-tauri/target/ui-check/nsis-name-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($out)
$hooks = Get-Content -LiteralPath "$root/src-tauri/windows/hooks.nsh" -Raw -Encoding utf8

function Get-StartupFragment([string]$begin, [string]$end) {
    $match = [regex]::Match($hooks, "(?ms)^$begin.*?(?=^$end)")
    if (!$match.Success) { throw "找不到 $begin，请检查安装脚本" }
    $match.Value
}

# 只提取需要测的代码，不包含退出进程、安装、卸载等逻辑。
$fragments = @(
    Get-StartupFragment 'Var DatoPreviousDir' '!macro DatoWaitForExit'
    Get-StartupFragment '!macro NSIS_HOOK_PREINSTALL' '!macroend'
    Get-StartupFragment '!macro NSIS_HOOK_POSTINSTALL' '  ReadRegStr \$R0 SHCTX'
)
$mock = foreach ($line in ($fragments -split '\r?\n')) {
    $s = $line.Trim()
    switch -Regex ($s) {
        '^(;|$|!insertmacro DatoWaitForExit )' { continue }
        '^!macro NSIS_HOOK_(PRE|POST)INSTALL$' {
            if ($Matches[1] -eq 'POST') { 'FunctionEnd' }
            'Function ' + $Matches[1]; continue
        }
        '^ReadRegStr (\$\w+) HKCU "(?:.+\\Uninstall\\DATO OCR|\$\{UNINSTKEY\})" "MainBinaryName"$' {
            'StrCpy ' + $Matches[1] + ' $mainName'; continue
        }
        '^ReadRegStr (\$\w+) HKCU "(?:Software\\datocor\\DATO OCR|\$\{MANUPRODUCTKEY\})" ""$' {
            'StrCpy ' + $Matches[1] + ' $oldDir'; continue
        }
        '^ReadRegStr (\$\w+) HKCU "\$\{DATO_RUN_KEY\}" "(?:DATO OCR|\$\{PRODUCTNAME\})"$' {
            'StrCpy ' + $Matches[1] + ' $run'; continue
        }
        '^WriteRegStr HKCU "\$\{DATO_RUN_KEY\}" "\$\{PRODUCTNAME\}" "\$DatoNextRun"$' {
            'StrCpy $run $DatoNextRun'; continue
        }
        '^\$\{AndIf\} \$\{FileExists\} "\$INSTDIR\\chenocr.exe"$' { '${AndIf} $hasOldExe == 1'; continue }
        '^\$\{AndIfNot\} \$\{FileExists\} "\$DatoPreviousDir\\chenocr.exe"$' { '${AndIf} $hasOldExe == 0'; continue }
        '^(Var Dato|Function Dato|FunctionEnd$|Call Dato|Str(Cpy|Len|Cmp) |ClearErrors$|done:$|\$\{(If|AndIf|OrIf|ElseIf|EndIf)\})' {
            $s; continue
        }
        default { throw "未模拟的 NSIS 指令，停止测试: $s" }
    }
}

$header = @'
Unicode true
SilentInstall silent
RequestExecutionLevel user
OutFile "check.exe"
!include LogicLib.nsh
Var run
Var oldDir
Var mainName
Var hasOldExe
'@
$tests = @'
FunctionEnd
Function ResetCase
    StrCpy $oldDir "C:\中文 路径\DATO OCR"
    StrCpy $INSTDIR $oldDir
    StrCpy $mainName "chenocr.exe"
    StrCpy $hasOldExe 1
    StrCpy $run "$oldDir\chenocr.exe --autostart"
    StrCpy $DatoPreviousDir ""
    StrCpy $DatoPreviousRun ""
    StrCpy $DatoRunBeforeInstall ""
    StrCpy $DatoNextRun ""
FunctionEnd
!macro Check id expected
    StrCmpS $run '${expected}' +3
    SetErrorLevel ${id}
    Quit
!macroend
!macro Update id original expected
    Call ResetCase
    StrCpy $run '${original}'
    Call PRE
    Call POST
    !insertmacro Check ${id} '${expected}'
!macroend
Section
    ; /UPDATE 覆盖安装，参数必须逐字保留，空值、相似路径及其他程序保持原样。
    !insertmacro Update 1 '$oldDir\chenocr.exe --autostart' '"$INSTDIR\DATO OCR.exe" --autostart'
    !insertmacro Update 2 '"$oldDir\chenocr.exe"  --hidden "保 留"' '"$INSTDIR\DATO OCR.exe"  --hidden "保 留"'
    !insertmacro Update 3 '$oldDir\CHENOCR.EXE$\t--hidden' '"$INSTDIR\DATO OCR.exe"$\t--hidden'
    !insertmacro Update 4 '"$oldDir\chenocr.exe"' '"$INSTDIR\DATO OCR.exe"'
    !insertmacro Update 5 '$oldDir\chenocr.exe' '"$INSTDIR\DATO OCR.exe"'
    !insertmacro Update 6 '' ''
    !insertmacro Update 7 'D:\其他\chenocr.exe' 'D:\其他\chenocr.exe'
    !insertmacro Update 8 '$oldDir\chenocr.exe.bak' '$oldDir\chenocr.exe.bak'
    !insertmacro Update 9 '"$oldDir\chenocr.exe"--x' '"$oldDir\chenocr.exe"--x'
    !insertmacro Update 10 '"$oldDir\chenocr.exe' '"$oldDir\chenocr.exe'
    !insertmacro Update 11 '"$oldDir\DATO OCR.exe" --hidden' '"$oldDir\DATO OCR.exe" --hidden'
    ; 手动安装，先卸载再换到新位置。
    Call ResetCase
    Call DatoRememberStartup
    StrCpy $run ""
    StrCpy $mainName ""
    StrCpy $hasOldExe 0
    StrCpy $INSTDIR "D:\新位置\DATO OCR"
    Call PRE
    Call POST
    !insertmacro Check 12 '"D:\新位置\DATO OCR\DATO OCR.exe" --autostart'
    ; 旧程序仍在，不替用户重新启用已关闭的启动项。
    Call ResetCase
    Call DatoRememberStartup
    StrCpy $run ""
    StrCpy $mainName ""
    Call PRE
    Call POST
    !insertmacro Check 13 ''
    ; 安装期间已修改或删除的启动命令不可覆盖。
    Call ResetCase
    Call PRE
    StrCpy $run "其他命令"
    Call POST
    !insertmacro Check 14 '其他命令'
    Call ResetCase
    Call PRE
    StrCpy $run ""
    Call POST
    !insertmacro Check 15 ''
    Call ResetCase
    Call DatoRememberStartup
    StrCpy $run "别的目录"
    Call PRE
    Call POST
    !insertmacro Check 16 '别的目录'
    Call ResetCase
    StrCpy $mainName "DATO OCR.exe"
    Call PRE
    Call POST
    !insertmacro Check 17 '$oldDir\chenocr.exe --autostart'
    Call ResetCase
    StrCpy $INSTDIR "D:\其他"
    Call PRE
    Call POST
    !insertmacro Check 18 '$oldDir\chenocr.exe --autostart'
    SetErrorLevel 0
SectionEnd
'@
$source = @($header) + $mock + @($tests)
Set-Content -LiteralPath "$out/check.nsi" -Value $source -Encoding utf8BOM
& $compiler /V2 "$out/check.nsi"
if ($LASTEXITCODE -ne 0) { throw "NSIS 编译失败，见 $out/check.nsi" }
$process = Start-Process -FilePath "$out/check.exe" -WorkingDirectory $out -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "启动项迁移用例 $($process.ExitCode) 失败，见 $out/check.nsi" }
'18 NSIS startup migration cases passed.'
