; Per-user installer: no admin rights, installs under %LOCALAPPDATA%\Programs\prism,
; user PATH, HKCU uninstall entry.
; makensis /DVERSION=0.1.0 /DSTAGE=<folder> /DOUTFILE=<file.exe> packaging\windows\prism-user.nsi
!define MODE_USER
!define PATH_SCOPE "User"
!define UNINST_ROOT "HKCU"
!ifndef OUTFILE
  !define OUTFILE "prism-user-setup.exe"
!endif

RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\prism"

!include "common.nsh"

Function .onInit
  SetShellVarContext current
FunctionEnd

Function un.onInit
  SetShellVarContext current
FunctionEnd
