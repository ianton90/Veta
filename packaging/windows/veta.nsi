; Veta installer (NSIS). Built by scripts/release.sh:
;   makensis -DVERSION=0.1.0 -DBUILD=52 -DSRC=<dir with exes> -DOUT=<setup.exe> veta.nsi
; Installs for everyone into Program Files (asks for administrator rights),
; or just for the current user into %LOCALAPPDATA%\Programs\Veta
; (decision 112). Command line: /AllUsers or /CurrentUser, /S (silent),
; /D=<folder> (last).

Unicode true
!include "MUI2.nsh"
!include "WordFunc.nsh"

!ifndef VERSION
  !error "VERSION is not defined"
!endif
; Windows version fields take numbers only: 1.0.0 of 1.0.0-beta.1.
!ifndef NUMBER
  !define NUMBER "${VERSION}"
!endif
!ifndef BUILD
  !define BUILD 0
!endif

!define APP "Veta"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Veta"
!define USER_ENV "Environment"
!define MACHINE_ENV "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"

Name "${APP} ${VERSION}"
OutFile "${OUT}"
SetCompressor /SOLID lzma
; A file that can't be replaced stops the install (Retry or Abort), never
; skipped: Ignore would leave the old Veta in place.
AllowSkipFiles off
ManifestDPIAware true

; For everyone or just me (NSIS's MultiUser.nsh). Administrators get the
; choice, everyone by default unless Veta is installed just for them;
; other users install just for themselves.
!define MULTIUSER_EXECUTIONLEVEL Highest
!define MULTIUSER_MUI
!define MULTIUSER_INSTALLMODE_COMMANDLINE
!define MULTIUSER_USE_PROGRAMFILES64
!define MULTIUSER_INSTALLMODE_INSTDIR "Veta"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_KEY "Software\Veta"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_VALUENAME "InstallDir"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "Software\Veta"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "InstallDir"
!include "MultiUser.nsh"

VIProductVersion "${NUMBER}.${BUILD}"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "ProductVersion" "${VERSION} (build ${BUILD})"
VIAddVersionKey "FileVersion" "${NUMBER}.${BUILD}"
VIAddVersionKey "FileDescription" "${APP} installer"
VIAddVersionKey "LegalCopyright" "Apache-2.0"

!define MUI_ICON "..\icons\veta.ico"
!define MUI_UNICON "..\icons\veta.ico"
!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_FINISHPAGE_RUN "$INSTDIR\veta.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Veta"

!insertmacro MUI_PAGE_LICENSE "${SRC}\LICENSE"
!insertmacro MULTIUSER_PAGE_INSTALLMODE
!insertmacro MUI_PAGE_COMPONENTS
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE CheckFolder
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.CheckClosed
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; The registry key of the PATH being changed: the machine's when
; installing for everyone, else the user's.
Var EnvKey

Function .onInit
  ; Veta is 64-bit: its keys go where 64-bit programs look.
  SetRegView 64
  !insertmacro MULTIUSER_INIT
FunctionEnd

Function un.onInit
  SetRegView 64
  !insertmacro MULTIUSER_UNINIT
FunctionEnd

!macro SET_ENV_KEY
  StrCpy $EnvKey "${USER_ENV}"
  StrCmp $MultiUser.InstallMode "AllUsers" 0 +2
    StrCpy $EnvKey "${MACHINE_ENV}"
!macroend

; Veta or veta-cli running from a folder: Windows won't let their files be
; replaced or deleted. Asked before anything changes, until they are
; closed or the user cancels (silent installs stop).
!macro CHECK_CLOSED UN
; $3 is "1" when the file $2 exists and is in use (can't be opened for
; writing).
Function ${UN}InUse
  StrCpy $3 ""
  IfFileExists "$2" 0 free
  ClearErrors
  FileOpen $0 "$2" a
  IfErrors used
  FileClose $0
  Goto free
  used:
  StrCpy $3 "1"
  free:
FunctionEnd

; Asks until Veta in folder $4 is closed; aborts if the user cancels.
Function ${UN}ClosedIn
  retry:
  StrCpy $1 "Veta"
  StrCpy $2 "$4\veta.exe"
  Call ${UN}InUse
  StrCmp $3 "1" ask
  StrCpy $1 "veta-cli"
  StrCpy $2 "$4\veta-cli.exe"
  Call ${UN}InUse
  StrCmp $3 "1" ask done
  ask:
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$1 is open from $4. Close it (save your work first), then press Retry." /SD IDCANCEL IDRETRY retry
  Abort
  done:
FunctionEnd

Function ${UN}CheckClosed
  StrCpy $4 "$INSTDIR"
  Call ${UN}ClosedIn
FunctionEnd
!macroend
!insertmacro CHECK_CLOSED ""
!insertmacro CHECK_CLOSED "un."

; Another installation, in folder $5 (from the registry of $6, HKLM or
; HKCU): removed with its own uninstaller once the user agrees, so Veta is
; never installed twice. The same folder for the same users is an update.
Function RemoveOther
  StrCmp $5 "" done
  IfFileExists "$5\uninstall.exe" 0 done
  StrCmp $6 "HKLM" machine user
  machine:
  StrCmp $MultiUser.InstallMode "AllUsers" same_users other
  user:
  StrCmp $MultiUser.InstallMode "CurrentUser" same_users other
  same_users:
  StrCmp $5 $INSTDIR done
  other:
  StrCpy $7 "just for you"
  StrCpy $8 "/CurrentUser"
  StrCmp $6 "HKLM" 0 +3
    StrCpy $7 "for everyone"
    StrCpy $8 "/AllUsers"
  MessageBox MB_OKCANCEL|MB_ICONQUESTION "Veta is already installed $7 in $5. It will be removed first, so there is only one Veta." /SD IDOK IDOK remove
  Abort
  remove:
  StrCpy $4 "$5"
  Call ClosedIn
  ; _? runs it in place and waits for it.
  ExecWait '"$5\uninstall.exe" $8 /S _?=$5'
  IfFileExists "$5\veta.exe" failed
  Delete "$5\uninstall.exe"
  RMDir "$5"
  Goto done
  failed:
  MessageBox MB_OK|MB_ICONSTOP "Veta in $5 couldn't be removed. Uninstall it from Settings > Apps (for everyone it needs an administrator), then run this installer again." /SD IDOK
  Abort
  done:
FunctionEnd

; Leaving the folder page: Veta in that folder closed, and any other
; installation removed.
Function CheckFolder
  Call CheckClosed
  ReadRegStr $5 HKLM "Software\Veta" "InstallDir"
  StrCpy $6 "HKLM"
  Call RemoveOther
  ReadRegStr $5 HKCU "Software\Veta" "InstallDir"
  StrCpy $6 "HKCU"
  Call RemoveOther
FunctionEnd

Section "Veta (required)" SecApp
  SectionIn RO
  SetOutPath "$INSTDIR"
  ; Veta was closed on the folder page (CheckFolder); if it was opened
  ; again since, NSIS asks to close it and retry (no skipping).
  File "${SRC}\veta.exe"
  File "${SRC}\veta-cli.exe"
  File "${SRC}\README.md"
  File "${SRC}\LICENSE"
  File "${SRC}\CHANGELOG.md"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ; The Start menu of everyone or of this user, as MultiUser set.
  CreateShortcut "$SMPROGRAMS\Veta.lnk" "$INSTDIR\veta.exe"

  ; SHCTX: HKLM for everyone, HKCU just for me.
  WriteRegStr SHCTX "Software\Veta" "InstallDir" "$INSTDIR"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayName" "${APP}"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "Publisher" "Veta"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\veta.exe"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  StrCpy $0 "/CurrentUser"
  StrCmp $MultiUser.InstallMode "AllUsers" 0 +2
    StrCpy $0 "/AllUsers"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe" $0'
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" $0 /S'
  WriteRegDWORD SHCTX "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD SHCTX "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegDWORD SHCTX "${UNINSTALL_KEY}" "EstimatedSize" 60000
SectionEnd

Section "Open .parquet files with Veta" SecAssoc
  WriteRegStr SHCTX "Software\Classes\Veta.Parquet" "" "Parquet file"
  WriteRegStr SHCTX "Software\Classes\Veta.Parquet\DefaultIcon" "" "$INSTDIR\veta.exe,0"
  WriteRegStr SHCTX "Software\Classes\Veta.Parquet\shell\open\command" "" '"$INSTDIR\veta.exe" "%1"'
  WriteRegStr SHCTX "Software\Classes\.parquet" "" "Veta.Parquet"
  WriteRegStr SHCTX "Software\Classes\.parquet\OpenWithProgids" "Veta.Parquet" ""
  WriteRegStr SHCTX "Software\Classes\.parq" "" "Veta.Parquet"
  WriteRegStr SHCTX "Software\Classes\.parq\OpenWithProgids" "Veta.Parquet" ""
  ; "Open with" list and the "Default apps" settings page.
  WriteRegStr SHCTX "Software\Classes\Applications\veta.exe\SupportedTypes" ".parquet" ""
  WriteRegStr SHCTX "Software\Classes\Applications\veta.exe\SupportedTypes" ".parq" ""
  WriteRegStr SHCTX "Software\Classes\Applications\veta.exe\shell\open\command" "" '"$INSTDIR\veta.exe" "%1"'
  ; Tell Explorer the associations changed (SHCNE_ASSOCCHANGED).
  System::Call "shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)"
SectionEnd

Section "Add veta-cli to PATH" SecPath
  !insertmacro SET_ENV_KEY
  ReadRegStr $0 SHCTX $EnvKey "Path"
  ; Already there?
  ${WordFind} "$0" "$INSTDIR" "E+1{" $1
  IfErrors 0 path_done
  ; NSIS strings are limited; never write back a truncated PATH.
  StrLen $1 $0
  IntCmp $1 900 0 0 path_too_long
  StrCmp $0 "" 0 +3
    StrCpy $0 "$INSTDIR"
    Goto path_write
  StrCpy $0 "$0;$INSTDIR"
  path_write:
  WriteRegExpandStr SHCTX $EnvKey "Path" "$0"
  WriteRegDWORD SHCTX "Software\Veta" "AddedToPath" 1
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
  Goto path_done
  path_too_long:
  DetailPrint "The PATH is too long to change safely; add $INSTDIR to it by hand to use veta-cli."
  path_done:
SectionEnd

Section "Uninstall"
  !insertmacro SET_ENV_KEY
  ReadRegDWORD $0 SHCTX "Software\Veta" "AddedToPath"
  IntCmp $0 1 0 unpath_done unpath_done
  ReadRegStr $0 SHCTX $EnvKey "Path"
  ${WordReplace} "$0" ";$INSTDIR" "" "+" $0
  ${WordReplace} "$0" "$INSTDIR;" "" "+" $0
  ${WordReplace} "$0" "$INSTDIR" "" "+" $0
  WriteRegExpandStr SHCTX $EnvKey "Path" "$0"
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
  unpath_done:

  ; File associations: only undo what points at Veta.
  ReadRegStr $0 SHCTX "Software\Classes\.parquet" ""
  StrCmp $0 "Veta.Parquet" 0 +2
    DeleteRegValue SHCTX "Software\Classes\.parquet" ""
  DeleteRegValue SHCTX "Software\Classes\.parquet\OpenWithProgids" "Veta.Parquet"
  ReadRegStr $0 SHCTX "Software\Classes\.parq" ""
  StrCmp $0 "Veta.Parquet" 0 +2
    DeleteRegValue SHCTX "Software\Classes\.parq" ""
  DeleteRegValue SHCTX "Software\Classes\.parq\OpenWithProgids" "Veta.Parquet"
  DeleteRegKey SHCTX "Software\Classes\Veta.Parquet"
  DeleteRegKey SHCTX "Software\Classes\Applications\veta.exe"
  System::Call "shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)"

  Delete "$SMPROGRAMS\Veta.lnk"
  Delete "$INSTDIR\veta.exe"
  Delete "$INSTDIR\veta-cli.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\CHANGELOG.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey SHCTX "${UNINSTALL_KEY}"
  DeleteRegKey SHCTX "Software\Veta"
  ; Settings in %APPDATA%\veta are kept.
SectionEnd
