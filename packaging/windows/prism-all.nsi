; All-users installer: needs admin, installs under %ProgramFiles%\prism,
; system PATH, HKLM uninstall entry.
; makensis /DVERSION=0.1.0 /DSTAGE=<folder> /DOUTFILE=<file.exe> packaging\windows\prism-all.nsi
!define MODE_ALL
!define PATH_SCOPE "Machine"
!define UNINST_ROOT "HKLM"
!ifndef OUTFILE
  !define OUTFILE "prism-all-users-setup.exe"
!endif

; Keep the wizard in the account that started it. Elevate the machine
; changes only, even when a different account supplies the UAC password.
RequestExecutionLevel user
InstallDir "$PROGRAMFILES64\prism"

!include "common.nsh"

Function .onInit
  SetShellVarContext all
  SetRegView 64
FunctionEnd

Function un.onInit
  SetShellVarContext current
  SetRegView 64
FunctionEnd
