; 09-rust-engine Windows Installer Script (NSIS Modern UI 2)
; Produces: dist\09-rust-engine-setup-v0.6.0.exe

Unicode true
!include "MUI2.nsh"

!define APP_NAME "09 Rust Engine"
!define APP_ID "09-rust-engine"
!define APP_VERSION "0.6.0"
!define APP_PUBLISHER "09-rust-engine (Local Build)"
!define APP_EXE "editor_gpui.exe"
!define APP_ARGS "--auto-host"

Name "${APP_NAME} v${APP_VERSION}"
OutFile "..\dist\09-rust-engine-setup-v${APP_VERSION}.exe"
InstallDir "$LOCALAPPDATA\Programs\${APP_ID}"
InstallDirRegKey HKCU "Software\${APP_ID}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

; Modern UI Configuration
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_PARAMETERS "${APP_ARGS}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME} Editor"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

Section "09 Rust Engine Core" SecCore
  SectionIn RO
  SetOutPath "$INSTDIR"

  ; Release binaries (zero external DLL dependencies)
  File "..\target\release\engine_host.exe"
  File "..\editor\target\release\editor_gpui.exe"
  File "..\README.md"

  ; Bundled sample assets (glTF static/rigged meshes + studio HDR environment)
  SetOutPath "$INSTDIR\assets\meshes"
  File "..\assets\meshes\pbr_icosphere.glb"
  File "..\assets\meshes\rigged_beacon.glb"

  SetOutPath "$INSTDIR\assets\env"
  File "..\assets\env\studio_sky.hdr"

  ; Create writable scenes directory
  CreateDirectory "$INSTDIR\scenes"

  ; Working directory for shortcuts must be $INSTDIR
  SetOutPath "$INSTDIR"

  ; Uninstaller & Registry
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\${APP_ID}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "DisplayName" "${APP_NAME} v${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "NoRepair" 1

  ; Start Menu Shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "${APP_ARGS}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME} (Headless CLI).lnk" "$INSTDIR\engine_host.exe" ""
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe" ""

  ; Desktop Shortcut
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "${APP_ARGS}"
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME} (Headless CLI).lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  Delete "$INSTDIR\engine_host.exe"
  Delete "$INSTDIR\editor_gpui.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\assets"
  RMDir "$INSTDIR\scenes"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}"
  DeleteRegKey HKCU "Software\${APP_ID}"
SectionEnd
