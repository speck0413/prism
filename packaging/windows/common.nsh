; Shared by prism-user.nsi and prism-all.nsi.
; Defines expected from the caller: VERSION, STAGE (folder with the files), OUTFILE,
; and one of MODE_USER / MODE_ALL.
Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef STAGE
  !define STAGE "stage"
!endif

!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\prism"

Name "prism ${VERSION}"
OutFile "${OUTFILE}"
BrandingText "prism ${VERSION}"
SetCompressor /SOLID lzma

!define MUI_ICON "prism.ico"
!define MUI_UNICON "prism.ico"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_LICENSE "${STAGE}\LICENSE"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN
!searchparse /file "messages.md" "run_prism: " MUI_FINISHPAGE_RUN_TEXT
!define MUI_FINISHPAGE_RUN_FUNCTION RunPrism
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "0.0.0.0"
VIAddVersionKey "ProductName" "prism"
VIAddVersionKey "FileDescription" "prism setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright (c) speck0413"

!define PS '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File'
!define MANAGE '${PS} "$PLUGINSDIR\manage.ps1"'
!searchparse /file "messages.md" "install_failed: " INSTALL_FAILED
!searchparse /file "messages.md" "close_first: " CLOSE_FIRST
!searchparse /file "messages.md" "check_failed: " CHECK_FAILED
!searchparse /file "messages.md" "undo_failed: " UNDO_FAILED
!searchparse /file "messages.md" "other_users: " OTHER_USERS
!searchparse /file "messages.md" "uninstall_failed: " UNINSTALL_FAILED
!searchparse /file "messages.md" "keep_files: " KEEP_FILES
!searchparse /file "messages.md" "remove_data: " REMOVE_DATA
!searchparse /file "messages.md" "data_failed: " DATA_FAILED

!macro StopWith message code
  MessageBox MB_ICONSTOP|MB_OK "${message}" /SD IDOK
  SetErrorLevel ${code}
  Abort
!macroend

!searchparse /file "messages.md" "launch_failed: " LAUNCH_FAILED
Function RunPrism
  ClearErrors
  !ifdef MODE_ALL
    UserInfo::GetAccountType
    Pop $0
    StrCmp $0 "Admin" 0 direct
    ; Ask the interactive shell to launch the window as the desktop user.
    ExecShell "open" "$WINDIR\explorer.exe" '"$INSTDIR\prism-gui.exe"'
    Goto launched
    direct:
  !endif
  ExecShell "open" "$INSTDIR\prism-gui.exe"
  !ifdef MODE_ALL
    launched:
  !endif
  IfErrors 0 +2
    MessageBox MB_ICONEXCLAMATION|MB_OK "${LAUNCH_FAILED}"
FunctionEnd

Section "Install"
  !ifdef MODE_ALL
    UserInfo::GetAccountType
    Pop $0
    StrCmp $0 "Admin" elevated
    ${GetParameters} $0
    ${GetOptions} "$0" "/Machine" $1
    IfErrors 0 install_failed
    InitPluginsDir
    File /oname=$PLUGINSDIR\manage.ps1 "manage.ps1"
    nsExec::ExecToLog '${MANAGE} -Action elevate-install -Exe "$EXEPATH" -Dir "$INSTDIR"'
    Pop $0
    StrCmp $0 0 installed install_failed
    elevated:
  !endif
  ClearErrors
  SetOutPath "$INSTDIR"
  File "${STAGE}\prism.exe"
  File "${STAGE}\prism-gui.exe"
  File "${STAGE}\LICENSE"
  File "${STAGE}\path.ps1"
  ; The offline installers carry the default document models (packaging/models.sh); the normal
  ; ones download them in Settings > Document models when asked.
  !ifdef OFFLINE
    SetOutPath "$INSTDIR\models\ppocr"
    File "${STAGE}\models\ppocr\PP-OCRv6_det_small.onnx"
    File "${STAGE}\models\ppocr\PP-OCRv6_rec_small.onnx"
    SetOutPath "$INSTDIR\models\heron"
    File "${STAGE}\models\heron\model.safetensors"
    SetOutPath "$INSTDIR\models\tableformer\fast"
    File "${STAGE}\models\tableformer\fast\tableformer_fast.safetensors"
  !endif
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Start-menu shortcuts (current user or all users, set by SetShellVarContext in .onInit).
  CreateDirectory "$SMPROGRAMS\prism"
  CreateShortCut "$SMPROGRAMS\prism\prism.lnk" "$INSTDIR\prism-gui.exe" "" "$INSTDIR\prism-gui.exe" 0
  CreateShortCut "$SMPROGRAMS\prism\Uninstall prism.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0
  IfErrors install_failed

  ; Run the bundled helper from a private temporary directory.
  InitPluginsDir
  File /oname=$PLUGINSDIR\path.ps1 "${STAGE}\path.ps1"
  nsExec::ExecToLog '${PS} "$PLUGINSDIR\path.ps1" -Action add -Scope ${PATH_SCOPE} -Dir "$INSTDIR"'
  Pop $0

  ; Add/Remove Programs entry, including when PATH could not be changed.
  ClearErrors
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "DisplayName" "prism"
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\prism-gui.exe"
  WriteRegDWORD ${UNINST_ROOT} "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD ${UNINST_ROOT} "${UNINST_KEY}" "NoRepair" 1
  IfErrors install_failed
  StrCmp $0 0 0 install_failed
  Goto installed
  install_failed:
    !insertmacro StopWith "${INSTALL_FAILED}" 2
  installed:
SectionEnd

Function un.RequireClosed
  check:
    nsExec::ExecToLog '${MANAGE} -Action running'
    Pop $0
    StrCmp $0 0 done
    StrCmp $0 10 busy
    !insertmacro StopWith "${CHECK_FAILED}" 2
  busy:
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${CLOSE_FIRST}" /SD IDCANCEL IDRETRY check
    SetErrorLevel 10
    Abort
  done:
FunctionEnd

!macro RemoveFile path
  ClearErrors
  Delete "${path}"
  IfErrors failed
  IfFileExists "${path}" failed
!macroend

Section "Uninstall"
  ; Neither a moved copy nor _?= may direct removal to a different folder.
  ReadRegStr $0 ${UNINST_ROOT} "${UNINST_KEY}" "InstallLocation"
  StrCmp $0 "" failed
  StrCmp $0 $INSTDIR 0 failed
  ; Work from the temporary copy, with the scripts built into it. A partial
  ; removal can be retried even if the installed path.ps1 is already gone.
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "manage.ps1"
  File "${STAGE}\path.ps1"
  !ifdef MODE_ALL
    StrCpy $9 0
    ${GetParameters} $0
    ${GetOptions} "$0" "/Machine" $1
    IfErrors current_user
    UserInfo::GetAccountType
    Pop $0
    StrCmp $0 "Admin" 0 failed
    StrCpy $9 1
    Goto machine
    current_user:
  !endif
  Call un.RequireClosed
  IfFileExists "$INSTDIR\prism.exe" 0 check_marker
  nsExec::ExecToLog '"$INSTDIR\prism.exe" sandbox --undo --all-workspaces'
  Pop $0
  StrCmp $0 0 0 undo_failed
  check_marker:
    IfFileExists "$LOCALAPPDATA\prism\sandbox-labels.json" undo_failed

  !ifdef MODE_ALL
    UserInfo::GetAccountType
    Pop $0
    StrCmp $0 "Admin" machine
    nsExec::ExecToLog '${MANAGE} -Action elevate-remove -Exe "$EXEPATH" -Dir "$INSTDIR"'
    Pop $0
    StrCmp $0 11 other_users
    StrCmp $0 0 0 failed
    IfFileExists "$INSTDIR\prism.exe" failed
    IfFileExists "$INSTDIR\prism-gui.exe" failed
    Goto user_data
    machine:
      SetShellVarContext all
      nsExec::ExecToLog '${MANAGE} -Action profiles'
      Pop $0
      StrCmp $0 11 other_users
      StrCmp $0 0 0 failed
  !endif

  ; Stop if another instance started while we were restoring labels or
  ; waiting for UAC. Every locked file below must also fail the uninstall.
  nsExec::ExecToLog '${MANAGE} -Action running'
  Pop $0
  StrCmp $0 0 0 failed
  nsExec::ExecToLog '${PS} "$PLUGINSDIR\path.ps1" -Action remove -Scope ${PATH_SCOPE} -Dir "$INSTDIR"'
  Pop $0
  StrCmp $0 0 0 failed
  !insertmacro RemoveFile "$INSTDIR\prism-gui.exe"
  !insertmacro RemoveFile "$INSTDIR\LICENSE"
  !insertmacro RemoveFile "$INSTDIR\path.ps1"
  !insertmacro RemoveFile "$INSTDIR\prism.exe"
  !insertmacro RemoveFile "$SMPROGRAMS\prism\prism.lnk"
  !insertmacro RemoveFile "$SMPROGRAMS\prism\Uninstall prism.lnk"
  RMDir "$SMPROGRAMS\prism"
  ; The bundled models (offline installers), and the OCR models of releases before them.
  !insertmacro RemoveFile "$INSTDIR\models\ppocr\PP-OCRv6_det_small.onnx"
  !insertmacro RemoveFile "$INSTDIR\models\ppocr\PP-OCRv6_rec_small.onnx"
  RMDir "$INSTDIR\models\ppocr"
  !insertmacro RemoveFile "$INSTDIR\models\heron\model.safetensors"
  RMDir "$INSTDIR\models\heron"
  !insertmacro RemoveFile "$INSTDIR\models\tableformer\fast\tableformer_fast.safetensors"
  RMDir "$INSTDIR\models\tableformer\fast"
  RMDir "$INSTDIR\models\tableformer"
  RMDir "$INSTDIR\models"
  !insertmacro RemoveFile "$INSTDIR\ppocr\PP-OCRv6_det_small.onnx"
  !insertmacro RemoveFile "$INSTDIR\ppocr\PP-OCRv6_rec_small.onnx"
  RMDir "$INSTDIR\ppocr"
  !insertmacro RemoveFile "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  ClearErrors
  DeleteRegKey ${UNINST_ROOT} "${UNINST_KEY}"
  IfErrors failed
  !ifdef MODE_ALL
    StrCmp $9 1 done
    user_data:
    SetShellVarContext current
  !endif
  ; Never recursively delete the chosen install directory. It may be shared.
  IfFileExists "$INSTDIR\*.*" 0 ask
    MessageBox MB_OK|MB_ICONINFORMATION "${KEEP_FILES}" /SD IDOK
  ask:
    MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION "${REMOVE_DATA}" /SD IDNO IDNO done
    nsExec::ExecToLog '${MANAGE} -Action data -Local "$LOCALAPPDATA" -Roaming "$APPDATA"'
    Pop $0
    StrCmp $0 0 done
    !insertmacro StopWith "${DATA_FAILED}" 12
  undo_failed:
    !insertmacro StopWith "${UNDO_FAILED}" 2
  !ifdef MODE_ALL
    other_users:
      !insertmacro StopWith "${OTHER_USERS}" 11
  !endif
  failed:
    !insertmacro StopWith "${UNINSTALL_FAILED}" 2
  done:
SectionEnd
