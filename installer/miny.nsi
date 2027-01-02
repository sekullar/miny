; Miny installer (NSIS). Per-user install, no admin rights needed.
;   makensis /DVERSION=0.1.0 /DBUILD_DIR=<path to target\release> installer\miny.nsi
; Silent install (used by Sentinel Hub):  Miny-Setup-<version>.exe /S /D=<install dir>
Unicode true
!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef BUILD_DIR
  !error "Pass /DBUILD_DIR=<folder containing ade-app.exe, miny-status.exe and miny-room.exe>"
!endif

!define APPNAME "Miny"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Miny"

Name "${APPNAME}"
OutFile "Miny-Setup-${VERSION}.exe"
InstallDir "$LOCALAPPDATA\Programs\Miny"
InstallDirRegKey HKCU "Software\Miny" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "Miny ${VERSION}"

!include "MUI2.nsh"
!define MUI_ICON "..\assets\logo\miny.ico"
!define MUI_UNICON "..\assets\logo\miny.ico"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\Miny.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Turkish"

!ifndef VIVERSION
  !define VIVERSION "${VERSION}.0"
!endif
VIProductVersion "${VIVERSION}"
VIAddVersionKey "ProductName" "Miny"
VIAddVersionKey "FileDescription" "Miny installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "MIT License"

Section "Miny"
  SetOutPath "$INSTDIR"
  ; The only top-level executable is Miny.exe (the helper lives in bin\).
  File "/oname=Miny.exe" "${BUILD_DIR}\ade-app.exe"
  File "..\README.md"
  File "..\LICENSE"
  File "..\THIRD_PARTY_NOTICES.md"
  SetOutPath "$INSTDIR\bin"
  File "${BUILD_DIR}\miny-status.exe"
  File "${BUILD_DIR}\miny-room.exe"

  WriteUninstaller "$INSTDIR\Uninstall Miny.exe"

  CreateDirectory "$SMPROGRAMS\Miny"
  CreateShortcut "$SMPROGRAMS\Miny\Miny.lnk" "$INSTDIR\Miny.exe"

  WriteRegStr HKCU "Software\Miny" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "Miny"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "sekullar"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$INSTDIR\Miny.exe"
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" '"$INSTDIR\Uninstall Miny.exe"'
  WriteRegStr HKCU "${UNINSTKEY}" "QuietUninstallString" '"$INSTDIR\Uninstall Miny.exe" /S'
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\Miny.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\bin\miny-status.exe"
  Delete "$INSTDIR\bin\miny-room.exe"
  RMDir "$INSTDIR\bin"
  Delete "$INSTDIR\Uninstall Miny.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Miny\Miny.lnk"
  RMDir "$SMPROGRAMS\Miny"
  DeleteRegKey HKCU "${UNINSTKEY}"
  DeleteRegKey HKCU "Software\Miny"
  ; Your settings and saved sessions (%LOCALAPPDATA%\Miny) are intentionally left in place.
SectionEnd
