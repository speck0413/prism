; Shared by prism-user.nsi and prism-all.nsi.
; Defines expected from the caller: VERSION, STAGE (folder with the files), OUTFILE,
; and one of MODE_USER / MODE_ALL.
Unicode true
!include "MUI2.nsh"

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
VIAddVersionKey "FileDescription" "prism installer"
VIAddVersionKey "FileVersion" "${VERSION}"

!searchparse /file "messages.md" "launch_failed: " LAUNCH_FAILED
Function RunPrism
  ClearErrors
  !ifdef MODE_ALL
    ; Ask the interactive shell to launch the window as the desktop user.
    ExecShell "open" "$WINDIR\explorer.exe" '"$INSTDIR\prism-gui.exe"'
  !else
    ExecShell "open" "$INSTDIR\prism-gui.exe"
  !endif
  IfErrors 0 +2
    MessageBox MB_ICONEXCLAMATION|MB_OK "${LAUNCH_FAILED}"
FunctionEnd

Section "Install"
  SetOutPath "$INSTDIR"
  File "${STAGE}\prism.exe"
  File "${STAGE}\prism-gui.exe"
  File "${STAGE}\LICENSE"
  File "${STAGE}\path.ps1"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Start-menu shortcuts (current user or all users, set by SetShellVarContext in .onInit).
  CreateDirectory "$SMPROGRAMS\prism"
  CreateShortCut "$SMPROGRAMS\prism\prism.lnk" "$INSTDIR\prism-gui.exe" "" "$INSTDIR\prism-gui.exe" 0
  CreateShortCut "$SMPROGRAMS\prism\Uninstall prism.lnk" "$INSTDIR\uninstall.exe"

  ; PATH
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\path.ps1" -Action add -Scope ${PATH_SCOPE} -Dir "$INSTDIR"'
  Pop $0

  ; Add/Remove Programs entry
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "DisplayName" "prism"
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr ${UNINST_ROOT} "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\prism-gui.exe"
  WriteRegDWORD ${UNINST_ROOT} "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD ${UNINST_ROOT} "${UNINST_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\path.ps1" -Action remove -Scope ${PATH_SCOPE} -Dir "$INSTDIR"'
  Pop $0
  Delete "$SMPROGRAMS\prism\prism.lnk"
  Delete "$SMPROGRAMS\prism\Uninstall prism.lnk"
  RMDir "$SMPROGRAMS\prism"
  Delete "$INSTDIR\prism.exe"
  Delete "$INSTDIR\prism-gui.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\path.ps1"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey ${UNINST_ROOT} "${UNINST_KEY}"
SectionEnd
