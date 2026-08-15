Unicode true
ManifestDPIAware true

!include "MUI2.nsh"

!ifndef PRODUCT_VERSION
  !define PRODUCT_VERSION "0.0.0"
!endif

!ifndef VI_PRODUCT_VERSION
  !define VI_PRODUCT_VERSION "0.0.0.0"
!endif

!ifndef SOURCE_DIR
  !define SOURCE_DIR "target\nsis\app"
!endif

!ifndef OUT_FILE
  !define OUT_FILE "target\nsis\tokito-setup.exe"
!endif

!ifndef ICON_FILE
  !define ICON_FILE "assets\icons\tokito.ico"
!endif

!define APP_NAME "Tokito"
!define COMPANY_NAME "TokitoAI"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tokito"
!define APP_PATH_KEY "Software\Microsoft\Windows\CurrentVersion\App Paths\Tokito.exe"

Name "${APP_NAME}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Tokito"
InstallDirRegKey HKCU "Software\Tokito" "InstallDir"
RequestExecutionLevel user

VIProductVersion "${VI_PRODUCT_VERSION}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "CompanyName" "${COMPANY_NAME}"
VIAddVersionKey "FileDescription" "${APP_NAME} installer"
VIAddVersionKey "FileVersion" "${PRODUCT_VERSION}"
VIAddVersionKey "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright 2026 ${COMPANY_NAME}"

!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Tokito" SecMain
  SetShellVarContext current
  SetOutPath "$INSTDIR"

  File /r "${SOURCE_DIR}\*.*"

  WriteUninstaller "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "Software\Tokito" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${PRODUCT_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${COMPANY_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\assets\icons\tokito.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegStr HKCU "${APP_PATH_KEY}" "" "$INSTDIR\Tokito.exe"
  WriteRegStr HKCU "${APP_PATH_KEY}" "Path" "$INSTDIR"

  CreateDirectory "$SMPROGRAMS\Tokito"
  CreateShortcut "$SMPROGRAMS\Tokito.lnk" "$INSTDIR\Tokito.exe" "" "$INSTDIR\assets\icons\tokito.ico"
  CreateShortcut "$SMPROGRAMS\Tokito\Tokito.lnk" "$INSTDIR\Tokito.exe" "" "$INSTDIR\assets\icons\tokito.ico"
  CreateShortcut "$DESKTOP\Tokito.lnk" "$INSTDIR\Tokito.exe" "" "$INSTDIR\assets\icons\tokito.ico"
SectionEnd

Section "Uninstall"
  SetShellVarContext current

  Delete "$DESKTOP\Tokito.lnk"
  Delete "$SMPROGRAMS\Tokito.lnk"
  Delete "$SMPROGRAMS\Tokito\Tokito.lnk"
  RMDir "$SMPROGRAMS\Tokito"

  Delete "$INSTDIR\Tokito.exe"
  Delete "$INSTDIR\README.txt"
  RMDir /r "$INSTDIR\assets"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${APP_PATH_KEY}"
  DeleteRegKey HKCU "Software\Tokito"
SectionEnd
