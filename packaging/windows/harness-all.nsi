; All-users installer: needs admin, installs under %ProgramFiles%\harness,
; system PATH, HKLM uninstall entry.
; makensis /DVERSION=0.1.0 /DSTAGE=<folder> /DOUTFILE=<file.exe> packaging\windows\harness-all.nsi
!define MODE_ALL
!define PATH_SCOPE "Machine"
!define UNINST_ROOT "HKLM"
!ifndef OUTFILE
  !define OUTFILE "harness-all-users-setup.exe"
!endif

RequestExecutionLevel admin
InstallDir "$PROGRAMFILES64\harness"

!include "common.nsh"

Function .onInit
  SetShellVarContext all
  SetRegView 64
FunctionEnd

Function un.onInit
  SetShellVarContext all
  SetRegView 64
FunctionEnd
