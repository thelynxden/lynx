; The Lynx toolchain's Windows installer (docs/TASKS.md T21.3, Architecture §10).
;
; Built by build.sh with makensis, from a toolchain staged by `cargo xtask dist`:
;   makensis -DVERSION=0.1.0 -DARCH=x64 -DSTAGE=<staged dir> -DENVAR=<EnVar plugin dir>
;            -DOUTFILE=<setup.exe> lynx.nsi
; Silent use: setup.exe /S [/AllUsers | /CurrentUser] [/D=<directory>]; the uninstaller
; takes /S too. With -DSIGN=<command>, the command signs the uninstaller and the setup
; program, with the file's path appended (T21.6).

!ifndef VERSION | ARCH | STAGE | ENVAR | OUTFILE
  !error "define VERSION, ARCH (x64 or arm64), STAGE, ENVAR, and OUTFILE"
!endif

Unicode true
ManifestDPIAware true
SetCompressor /SOLID lzma
!addplugindir /x86-unicode "${ENVAR}\Plugins\x86-unicode"

Name "Lynx ${VERSION}"
OutFile "${OUTFILE}"
!ifdef SIGN
  !uninstfinalize `${SIGN} "%1"` = 0
  !finalize `${SIGN} "%1"` = 0
!endif
BrandingText "Lynx ${VERSION} (${ARCH})"

!define REGKEY "Software\Lynx"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Lynx"

; Current user or all users (MultiUser.nsh): all users needs administrator rights.
!define MULTIUSER_EXECUTIONLEVEL Highest
!define MULTIUSER_MUI
!define MULTIUSER_INSTALLMODE_COMMANDLINE
!define MULTIUSER_USE_PROGRAMFILES64
!define MULTIUSER_INSTALLMODE_INSTDIR "Lynx"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_KEY "${REGKEY}"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_VALUENAME "InstallDir"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${REGKEY}"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "InstallDir"
!include MultiUser.nsh
!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include x64.nsh
!include WinMessages.nsh

!define MUI_ABORTWARNING
!define MUI_LICENSEPAGE_TEXT_TOP "Lynx is licensed under the MIT license or the Apache License 2.0, at your option. Both are installed in share\doc\lynx."
!define MUI_FINISHPAGE_TEXT "Lynx is installed, and its bin directory is on your Path: open a new terminal and run$\r$\n$\r$\n    den new hello$\r$\n    cd hello$\r$\n    den run"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${STAGE}\share\doc\lynx\LICENSE-MIT"
!insertmacro MULTIUSER_PAGE_INSTALLMODE
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Lynx"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "Lynx ${VERSION} setup"
VIAddVersionKey "LegalCopyright" "MIT OR Apache-2.0"

Function .onInit
  ; The toolchain's executables are native: refuse the other architecture.
  !if ${ARCH} == arm64
    ${IfNot} ${IsNativeARM64}
      MessageBox MB_OK|MB_ICONSTOP "This is the Lynx installer for ARM64 Windows; use the x64 installer on this computer." /SD IDOK
      Abort
    ${EndIf}
  !else
    ${IfNot} ${IsNativeAMD64}
      MessageBox MB_OK|MB_ICONSTOP "This is the Lynx installer for x64 Windows; use the ARM64 installer on this computer." /SD IDOK
      Abort
    ${EndIf}
  !endif
  SetRegView 64
  !insertmacro MULTIUSER_INIT
FunctionEnd

Function un.onInit
  SetRegView 64
  !insertmacro MULTIUSER_UNINIT
FunctionEnd

; EnVar edits the current user's environment by default; all users means the machine's.
!macro UseEnvironment
  ${If} $MultiUser.InstallMode == "AllUsers"
    EnVar::SetHKLM
  ${Else}
    EnVar::SetHKCU
  ${EndIf}
!macroend

Section "Lynx" SecLynx
  SectionIn RO
  SetOutPath "$INSTDIR"
  File /r "${STAGE}\*"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  !insertmacro UseEnvironment
  EnVar::AddValue "Path" "$INSTDIR\bin"
  Pop $0
  ${If} $0 <> 0
    DetailPrint "Could not add $INSTDIR\bin to Path (EnVar error $0)"
  ${EndIf}
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000

  ; "Apps & features", in the registry of the install mode (SHCTX).
  WriteRegStr SHCTX "${REGKEY}" "InstallDir" "$INSTDIR"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "Lynx ${VERSION}"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTKEY}" "Publisher" "The Lynx project"
  WriteRegStr SHCTX "${UNINSTKEY}" "URLInfoAbout" "https://github.com/thelynxden/lynx"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayIcon" "$INSTDIR\bin\lynxc.exe"
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" '"$INSTDIR\uninstall.exe" /$MultiUser.InstallMode'
  WriteRegStr SHCTX "${UNINSTKEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S /$MultiUser.InstallMode'
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD SHCTX "${UNINSTKEY}" "EstimatedSize" "$0"
SectionEnd

; Programs that Lynx builds need a C compiler and linker (Architecture §10).
Function .onInstSuccess
  StrCpy $1 ""
  !if ${ARCH} == arm64
    StrCpy $2 "Microsoft.VisualStudio.Component.VC.Tools.ARM64"
  !else
    StrCpy $2 "Microsoft.VisualStudio.Component.VC.Tools.x86.x64"
  !endif
  StrCpy $3 "$PROGRAMFILES32\Microsoft Visual Studio\Installer\vswhere.exe"
  ${If} ${FileExists} "$3"
    nsExec::ExecToStack '"$3" -latest -products * -requires $2 -property installationPath'
    Pop $0
    Pop $1
  ${EndIf}
  ${If} $1 == ""
    SearchPath $1 "clang.exe"
  ${EndIf}
  ${If} $1 == ""
    SearchPath $1 "gcc.exe"
  ${EndIf}
  ${If} $1 == ""
    MessageBox MB_OK|MB_ICONINFORMATION "Lynx needs a C compiler and linker to build programs, and none was found.$\r$\n$\r$\nInstall Build Tools for Visual Studio with the $\"Desktop development with C++$\" workload:$\r$\nhttps://visualstudio.microsoft.com/visual-cpp-build-tools/$\r$\n$\r$\nClang or GCC on the Path work too." /SD IDOK
  ${EndIf}
FunctionEnd

Section "Uninstall"
  !insertmacro UseEnvironment
  EnVar::DeleteValue "Path" "$INSTDIR\bin"
  Pop $0
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000

  ; Only what the installer put there, in case the directory holds other files.
  RMDir /r "$INSTDIR\bin"
  RMDir /r "$INSTDIR\lib"
  RMDir /r "$INSTDIR\share"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey SHCTX "${UNINSTKEY}"
  DeleteRegKey SHCTX "${REGKEY}"
SectionEnd
