; PeregrineView's installer template: cargo-packager 0.11.8's default
; (src/package/nsis/installer.nsi) with these changes, each marked "PeregrineView":
; - the uninstaller removes the file associations (the default loops over
;   `association.ext`, which doesn't exist, so it removed nothing) and leaves
;   no empty values or keys behind
; - the uninstaller removes the saved install folder key, Software\<publisher>
; - the installer writes the file type keys itself: the open command quotes
;   the exe path, and a reinstall keeps the right "before" file type
; - the file types show the file icon (resource 2 in the exe), not the app icon
; - the app is listed in "Open with" through OpenWithProgids
; - Explorer is told the file types changed after install and uninstall
; - a first install has one page with an Install button and Options (folder,
;   desktop shortcut), then a progress window that closes by itself, then a
;   Finish page that can open the app; the stock Welcome, reinstall, folder,
;   Start menu and Finish pages are gone
; - an update shows no pages: it goes into the folder of the install before
;   it, over the old files, without running the old uninstaller, and opens
;   the app (silent and passive installs open it only with /R)
; - the desktop shortcut is never made by an update, and the Start menu
;   shortcut sits at the top level, not in a one-item folder
; - a plain message when the app is open, sharp text on scaled screens, and
;   no "Nullsoft Install System" branding text
; Keep it in step with the cargo-packager version in .github/workflows/release.yml.
; Set the compression algorithm.
!if "{{compression}}" == ""
  SetCompressor /SOLID lzma
!else
  SetCompressor /SOLID "{{compression}}"
!endif

Unicode true

!include MUI2.nsh
!include FileFunc.nsh
!include x64.nsh
!include WordFunc.nsh
!include "FileAssociation.nsh"

!define MANUFACTURER "{{manufacturer}}"
!define PRODUCTNAME "{{product_name}}"
!define VERSION "{{version}}"
!define VERSIONWITHBUILD "{{version_with_build}}"
!define SHORTDESCRIPTION "{{short_description}}"
!define INSTALLMODE "{{install_mode}}"
!define LICENSE "{{license}}"
!define INSTALLERICON "{{installer_icon}}"
!define SIDEBARIMAGE "{{sidebar_image}}"
!define HEADERIMAGE "{{header_image}}"
!define MAINBINARYNAME "{{main_binary_name}}"
!define MAINBINARYSRCPATH "{{main_binary_path}}"
!define IDENTIFIER "{{identifier}}"
!define COPYRIGHT "{{copyright}}"
!define OUTFILE "{{out_file}}"
!define ARCH "{{arch}}"
!define PLUGINSPATH "{{additional_plugins_path}}"
!define ALLOWDOWNGRADES "{{allow_downgrades}}"
!define DISPLAYLANGUAGESELECTOR "{{display_language_selector}}"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"
!define MANUPRODUCTKEY "Software\${MANUFACTURER}\${PRODUCTNAME}"
!define UNINSTALLERSIGNCOMMAND "{{uninstaller_sign_cmd}}"
!define ESTIMATEDSIZE "{{estimated_size}}"

Name "${PRODUCTNAME}"
; PeregrineView: an empty BrandingText shows "Nullsoft Install System".
!if "${COPYRIGHT}" == ""
  BrandingText "${PRODUCTNAME} ${VERSION}"
!else
  BrandingText "${COPYRIGHT}"
!endif
OutFile "${OUTFILE}"
; PeregrineView: sharp text on scaled screens, and the progress window shows
; no details and moves on by itself (it stays open on an error).
ManifestDPIAware true
ShowInstDetails nevershow
AutoCloseWindow true

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${SHORTDESCRIPTION}"
VIAddVersionKey "LegalCopyright" "${COPYRIGHT}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

; Plugins path, currently exists for linux only
!if "${PLUGINSPATH}" != ""
    !addplugindir "${PLUGINSPATH}"
!endif

!if "${UNINSTALLERSIGNCOMMAND}" != ""
  !uninstfinalize '${UNINSTALLERSIGNCOMMAND}'
!endif

; Handle install mode, `perUser`, `perMachine` or `both`
!if "${INSTALLMODE}" == "perMachine"
  RequestExecutionLevel highest
!endif

!if "${INSTALLMODE}" == "currentUser"
  RequestExecutionLevel user
!endif

!if "${INSTALLMODE}" == "both"
  !define MULTIUSER_MUI
  !define MULTIUSER_INSTALLMODE_INSTDIR "${PRODUCTNAME}"
  !define MULTIUSER_INSTALLMODE_COMMANDLINE
  !if "${ARCH}" == "x64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !else if "${ARCH}" == "arm64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !endif
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${UNINSTKEY}"
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "CurrentUser"
  !define MULTIUSER_INSTALLMODEPAGE_SHOWUSERNAME
  !define MULTIUSER_INSTALLMODE_FUNCTION RestorePreviousInstallLocation
  !define MULTIUSER_EXECUTIONLEVEL Highest
  !include MultiUser.nsh
!endif

; installer icon
!if "${INSTALLERICON}" != ""
  !define MUI_ICON "${INSTALLERICON}"
!endif

; installer sidebar image
!if "${SIDEBARIMAGE}" != ""
  !define MUI_WELCOMEFINISHPAGE_BITMAP "${SIDEBARIMAGE}"
!endif

; installer header image
!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
  !define MUI_HEADERIMAGE_BITMAP  "${HEADERIMAGE}"
!endif

; Define registry key to store installer language
!define MUI_LANGDLL_REGISTRY_ROOT "HKCU"
!define MUI_LANGDLL_REGISTRY_KEY "${MANUPRODUCTKEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Installer Language"

; Installer pages, must be ordered as they appear
; PeregrineView: the stock Welcome, reinstall, folder, Start menu and Finish
; pages are replaced by PageInstall and PageFinish (below .onInit), which an
; update skips: it goes into the same folder as before (see
; RestorePreviousInstallLocation), and the app opens when done (.onInstSuccess).

; 1. Install mode (if it is set to `both`)
!if "${INSTALLMODE}" == "both"
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MULTIUSER_PAGE_INSTALLMODE
!endif

; 2. Install button, with the folder and desktop shortcut under Options
Page custom PageInstall PageInstallLeave

; 3. Installation page
!insertmacro MUI_PAGE_INSTFILES

; 4. Finish page, with "Open PeregrineView"
Page custom PageFinish PageFinishLeave

; Uninstaller Pages
; 1. Confirm uninstall page
{{#if appdata_paths}}
Var DeleteAppDataCheckbox
Var DeleteAppDataCheckboxState
!define /ifndef WS_EX_LAYOUTRTL         0x00400000
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmShow
Function un.ConfirmShow
    FindWindow $1 "#32770" "" $HWNDPARENT ; Find inner dialog
    ${If} $(^RTL) == 1
      System::Call 'USER32::CreateWindowEx(i${__NSD_CheckBox_EXSTYLE}|${WS_EX_LAYOUTRTL},t"${__NSD_CheckBox_CLASS}",t "$(deleteAppData)",i${__NSD_CheckBox_STYLE},i 50,i 100,i 400, i 25,i$1,i0,i0,i0)i.s'
    ${Else}
      System::Call 'USER32::CreateWindowEx(i${__NSD_CheckBox_EXSTYLE},t"${__NSD_CheckBox_CLASS}",t "$(deleteAppData)",i${__NSD_CheckBox_STYLE},i 0,i 100,i 400, i 25,i$1,i0,i0,i0)i.s'
    ${EndIf}
    Pop $DeleteAppDataCheckbox
    SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $1
    SendMessage $DeleteAppDataCheckbox ${WM_SETFONT} $1 1
FunctionEnd
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmLeave
Function un.ConfirmLeave
    SendMessage $DeleteAppDataCheckbox ${BM_GETCHECK} 0 0 $DeleteAppDataCheckboxState
FunctionEnd
{{/if}}
!insertmacro MUI_UNPAGE_CONFIRM

; 2. Uninstalling Page
!insertmacro MUI_UNPAGE_INSTFILES

;Languages
{{#each languages}}
!insertmacro MUI_LANGUAGE "{{this}}"
{{/each}}
!insertmacro MUI_RESERVEFILE_LANGDLL
{{#each language_files}}
  !include "{{this}}"
{{/each}}

!macro SetContext
  !if "${INSTALLMODE}" == "currentUser"
    SetShellVarContext current
  !else if "${INSTALLMODE}" == "perMachine"
    SetShellVarContext all
  !endif

  ${If} ${RunningX64}
    !if "${ARCH}" == "x64"
      SetRegView 64
    !else if "${ARCH}" == "arm64"
      SetRegView 64
    !else
      SetRegView 32
    !endif
  ${EndIf}
!macroend

Var PassiveMode
; PeregrineView: 1 when an earlier install is there, so this is an update.
Var Updating
; PeregrineView: 1 to make a desktop shortcut.
Var DesktopShortcut
Function .onInit
  ${GetOptions} $CMDLINE "/P" $PassiveMode
  IfErrors +2 0
    StrCpy $PassiveMode 1

  !if "${DISPLAYLANGUAGESELECTOR}" == "true"
    !insertmacro MUI_LANGDLL_DISPLAY
  !endif

  !insertmacro SetContext

  ReadRegStr $0 SHCTX "${UNINSTKEY}" "UninstallString"
  ${If} $0 != ""
    StrCpy $Updating 1
  ${Else}
    ; A first install makes a desktop shortcut unless it is unticked.
    StrCpy $DesktopShortcut 1
  ${EndIf}

  ${If} $INSTDIR == ""
    ; Set default install location
    !if "${INSTALLMODE}" == "perMachine"
      ${If} ${RunningX64}
        !if "${ARCH}" == "x64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else if "${ARCH}" == "arm64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else
          StrCpy $INSTDIR "$PROGRAMFILES\${PRODUCTNAME}"
        !endif
      ${Else}
        StrCpy $INSTDIR "$PROGRAMFILES\${PRODUCTNAME}"
      ${EndIf}
    !else if "${INSTALLMODE}" == "currentUser"
      StrCpy $INSTDIR "$LOCALAPPDATA\${PRODUCTNAME}"
    !endif

    Call RestorePreviousInstallLocation
  ${EndIf}


  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_INIT
  !endif
FunctionEnd

; PeregrineView: the first page of a first install. Most people just click
; Install; Options shows the folder and the desktop shortcut tick.
Var InstallOptionsLink
Var InstallDirLabel
Var InstallDirText
Var InstallDirBrowse
Var DesktopCheck
Function PageInstall
  ${If} $Updating == 1
  ${OrIf} $PassiveMode == 1
    Abort
  ${EndIf}

  !insertmacro MUI_HEADER_TEXT "${PRODUCTNAME} ${VERSION}" "${SHORTDESCRIPTION}"
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}

  ${NSD_CreateLabel} 0 0 100% 24u "Click Install to install ${PRODUCTNAME} for your account. It needs no admin rights, and opens .svg and .svgz files."
  Pop $0

  ${NSD_CreateLink} 0 34u 100u 10u "Options"
  Pop $InstallOptionsLink
  ${NSD_OnClick} $InstallOptionsLink PageInstallShowOptions

  ${NSD_CreateLabel} 0 34u 100% 10u "Install folder:"
  Pop $InstallDirLabel
  ${NSD_CreateDirRequest} 0 46u -60u 13u "$INSTDIR"
  Pop $InstallDirText
  ${NSD_CreateBrowseButton} -55u 45u 55u 15u "Browse..."
  Pop $InstallDirBrowse
  ${NSD_OnClick} $InstallDirBrowse PageInstallBrowse
  ${NSD_CreateCheckbox} 0 68u 100% 10u "Create a desktop shortcut"
  Pop $DesktopCheck
  ${IfThen} $DesktopShortcut == 1 ${|} ${NSD_Check} $DesktopCheck ${|}

  ShowWindow $InstallDirLabel ${SW_HIDE}
  ShowWindow $InstallDirText ${SW_HIDE}
  ShowWindow $InstallDirBrowse ${SW_HIDE}
  ShowWindow $DesktopCheck ${SW_HIDE}

  nsDialogs::Show
FunctionEnd

Function PageInstallShowOptions
  Pop $0 ; the link
  ShowWindow $InstallOptionsLink ${SW_HIDE}
  ShowWindow $InstallDirLabel ${SW_SHOW}
  ShowWindow $InstallDirText ${SW_SHOW}
  ShowWindow $InstallDirBrowse ${SW_SHOW}
  ShowWindow $DesktopCheck ${SW_SHOW}
  ${NSD_SetFocus} $InstallDirText
FunctionEnd

Function PageInstallBrowse
  Pop $0 ; the button
  ${NSD_GetText} $InstallDirText $0
  nsDialogs::SelectFolderDialog "Choose the folder to install ${PRODUCTNAME} in." "$0"
  Pop $0
  ${If} $0 != error
    ; Like NSIS's own folder page: install into a PeregrineView folder inside
    ; the one picked, so uninstalling never leaves files loose in it.
    ${GetFileName} $0 $1
    ${If} $1 != "${PRODUCTNAME}"
      StrCpy $1 $0 1 -1
      ${If} $1 == "\"
        StrCpy $0 "$0${PRODUCTNAME}"
      ${Else}
        StrCpy $0 "$0\${PRODUCTNAME}"
      ${EndIf}
    ${EndIf}
    ${NSD_SetText} $InstallDirText $0
  ${EndIf}
FunctionEnd

Function PageInstallLeave
  ${NSD_GetText} $InstallDirText $0
  ; A full path: on a drive (C:\...) or a network share (\\server\...).
  StrCpy $1 $0 2 1
  StrCpy $2 $0 2
  ${If} $1 != ":\"
  ${AndIf} $2 != "\\"
    MessageBox MB_ICONEXCLAMATION "Choose a full folder path, such as $LOCALAPPDATA\${PRODUCTNAME}."
    Abort
  ${EndIf}
  StrCpy $INSTDIR $0
  ${NSD_GetState} $DesktopCheck $DesktopShortcut
FunctionEnd

; PeregrineView: the last page of a first install. An update skips it and
; opens the app from .onInstSuccess.
Var OpenCheck
Function PageFinish
  ${If} $Updating == 1
  ${OrIf} $PassiveMode == 1
    Abort
  ${EndIf}

  !insertmacro MUI_HEADER_TEXT "Installed" "${PRODUCTNAME} ${VERSION} is ready to use."
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}

  ${NSD_CreateLabel} 0 0 100% 24u "Open it from the Start menu, or open any .svg file with it."
  Pop $0
  ${NSD_CreateCheckbox} 0 34u 100% 10u "Open ${PRODUCTNAME}"
  Pop $OpenCheck
  ${NSD_Check} $OpenCheck

  GetDlgItem $0 $HWNDPARENT 1
  SendMessage $0 ${WM_SETTEXT} 0 "STR:&Finish"

  nsDialogs::Show
FunctionEnd

Function PageFinishLeave
  ${NSD_GetState} $OpenCheck $0
  ${If} $0 == ${BST_CHECKED}
    Exec '"$INSTDIR\${MAINBINARYNAME}.exe"'
  ${EndIf}
FunctionEnd


{{#if preinstall_section}}
{{unescape_newlines preinstall_section}}
{{/if}}

!macro CheckIfAppIsRunning
  nsis_tauri_utils::FindProcess "${MAINBINARYNAME}.exe"
  Pop $R0
  ${If} $R0 = 0
      IfSilent kill 0
      ; PeregrineView: in plain words, instead of "is running! Click OK to kill it".
      ${IfThen} $PassiveMode != 1 ${|} MessageBox MB_OKCANCEL|MB_ICONINFORMATION "${PRODUCTNAME} is open. Click OK to close it and continue." IDOK kill IDCANCEL cancel ${|}
      kill:
        nsis_tauri_utils::KillProcess "${MAINBINARYNAME}.exe"
        Pop $R0
        Sleep 500
        ${If} $R0 = 0
          Goto app_check_done
        ${Else}
          IfSilent silent ui
          silent:
            System::Call 'kernel32::AttachConsole(i -1)i.r0'
            ${If} $0 != 0
              System::Call 'kernel32::GetStdHandle(i -11)i.r0'
              System::call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)' ; set red color
              FileWrite $0 "$(appRunning)$\n"
            ${EndIf}
            Abort
          ui:
            Abort "$(failedToKillApp)"
        ${EndIf}
      cancel:
        Abort "$(appRunning)"
  ${EndIf}
  app_check_done:
!macroend

Section Install
  SetOutPath $INSTDIR

  !insertmacro CheckIfAppIsRunning

  ; Copy main executable
  File "${MAINBINARYSRCPATH}"

  ; Create resources directory structure
  {{#each resources_dirs}}
    CreateDirectory "$INSTDIR\\{{this}}"
  {{/each}}

  ; Copy resources
  {{#each resources}}
    File /a "/oname={{this}}" "{{@key}}"
  {{/each}}

  ; Copy external binaries
  {{#each binaries}}
    File /a "/oname={{this}}" "{{@key}}"
  {{/each}}

  ; Create file associations
  {{#each file_associations as |association| ~}}
    {{#each association.extensions as |ext| ~}}
       ; PeregrineView: the same keys as APP_ASSOCIATE, except that a reinstall
       ; doesn't back up our own file type as the one from before (uninstalling
       ; would then put ours back), and the exe path is quoted for paths with spaces.
       ReadRegStr $R0 SHCTX "Software\Classes\.{{ext}}" ""
       ${If} $R0 != "{{or association.name ext}}"
         WriteRegStr SHCTX "Software\Classes\.{{ext}}" "{{or association.name ext}}_backup" "$R0"
       ${EndIf}
       WriteRegStr SHCTX "Software\Classes\.{{ext}}" "" "{{or association.name ext}}"
       WriteRegStr SHCTX "Software\Classes\\{{or association.name ext}}" "" "{{association-description association.description ext}}"
       WriteRegStr SHCTX "Software\Classes\\{{or association.name ext}}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",-2"
       WriteRegStr SHCTX "Software\Classes\\{{or association.name ext}}\shell" "" "open"
       WriteRegStr SHCTX "Software\Classes\\{{or association.name ext}}\shell\open" "" "Open with ${PRODUCTNAME}"
       WriteRegStr SHCTX "Software\Classes\\{{or association.name ext}}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
       ; PeregrineView: also list the app in "Open with", even when another app is the default.
       WriteRegStr SHCTX "Software\Classes\.{{ext}}\OpenWithProgids" "{{or association.name ext}}" ""
    {{/each}}
  {{/each}}
  ; PeregrineView: tell Explorer the file types changed, so icons update now.
  !insertmacro UPDATEFILEASSOC

  ; Register deep links
  {{#each deep_link_protocols as |protocol| ~}}
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "URL Protocol" ""
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "" "URL:${BUNDLEID} protocol"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
  {{/each}}

  ; Create uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Save $INSTDIR in registry for future installations
  WriteRegStr SHCTX "${MANUPRODUCTKEY}" "" $INSTDIR

  !if "${INSTALLMODE}" == "both"
    ; Save install mode to be selected by default for the next installation such as updating
    ; or when uninstalling
    WriteRegStr SHCTX "${UNINSTKEY}" $MultiUser.InstallMode 1
  !endif

  ; Registry information for add/remove programs
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoModify" "1"
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoRepair" "1"
  WriteRegDWORD SHCTX "${UNINSTKEY}" "EstimatedSize" "${ESTIMATEDSIZE}"

  ; PeregrineView: the Start menu shortcut is made every time, and the desktop
  ; one on a first install only (if ticked), so one the user deleted stays
  ; deleted. `/NS` skips both.
  ${GetOptions} $CMDLINE "/NS" $R0
  IfErrors 0 shortcuts_done
    ; 1.1.0 and earlier put the shortcut in a folder of its own.
    Delete "$SMPROGRAMS\${PRODUCTNAME}\${PRODUCTNAME}.lnk"
    RMDir "$SMPROGRAMS\${PRODUCTNAME}"
    Call CreateStartMenuShortcut
    ${IfThen} $DesktopShortcut == 1 ${|} Call CreateDesktopShortcut ${|}
  shortcuts_done:
SectionEnd

Function .onInstSuccess
  ; PeregrineView: an update ends with the app open; a first install asks on
  ; the Finish page. Silent and passive installs, as package managers run
  ; them, open it only with `/R`.
  IfSilent check_r_flag 0
  ${IfThen} $PassiveMode == 1 ${|} Goto check_r_flag ${|}
  ${IfThen} $Updating == 1 ${|} Goto run ${|}
  Goto run_done
  check_r_flag:
    ${GetOptions} $CMDLINE "/R" $R0
    IfErrors run_done 0
  run:
    Exec '"$INSTDIR\${MAINBINARYNAME}.exe"'
  run_done:
FunctionEnd

Function un.onInit
  !insertmacro SetContext

  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_UNINIT
  !endif

  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Section Uninstall
  !insertmacro CheckIfAppIsRunning

  ; Delete the app directory and its content from disk
  ; Copy main executable
  Delete "$INSTDIR\${MAINBINARYNAME}.exe"

  ; Delete resources
  {{#each resources}}
    Delete "$INSTDIR\\{{this}}"
  {{/each}}

  ; Delete external binaries
  {{#each binaries}}
    Delete "$INSTDIR\\{{this}}"
  {{/each}}

  ; Delete app associations
  {{#each file_associations as |association| ~}}
    {{#each association.extensions as |ext| ~}}
      ; PeregrineView: a fixed loop, and instead of APP_UNASSOCIATE, which leaves an
      ; empty default value (hiding the system's file type) and the backup value:
      ; put back the file type from before only if ours is still the default,
      ; remove what we added, and remove keys that are left empty.
      ReadRegStr $R0 SHCTX "Software\Classes\.{{ext}}" "{{or association.name ext}}_backup"
      ReadRegStr $R1 SHCTX "Software\Classes\.{{ext}}" ""
      ${If} $R1 == "{{or association.name ext}}"
        ${If} $R0 == ""
          DeleteRegValue SHCTX "Software\Classes\.{{ext}}" ""
        ${Else}
          WriteRegStr SHCTX "Software\Classes\.{{ext}}" "" "$R0"
        ${EndIf}
      ${EndIf}
      DeleteRegValue SHCTX "Software\Classes\.{{ext}}" "{{or association.name ext}}_backup"
      DeleteRegValue SHCTX "Software\Classes\.{{ext}}\OpenWithProgids" "{{or association.name ext}}"
      DeleteRegKey /ifempty SHCTX "Software\Classes\.{{ext}}\OpenWithProgids"
      DeleteRegKey /ifempty SHCTX "Software\Classes\.{{ext}}"
      DeleteRegKey SHCTX "Software\Classes\\{{or association.name ext}}"
    {{/each}}
  {{/each}}
  !insertmacro UPDATEFILEASSOC

  ; Delete deep links
  {{#each deep_link_protocols as |protocol| ~}}
    ReadRegStr $R7 SHCTX "Software\Classes\\{{protocol}}\shell\open\command" ""
    !if $R7 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
      DeleteRegKey SHCTX "Software\Classes\\{{protocol}}"
    !endif
  {{/each}}

  ; Delete uninstaller
  Delete "$INSTDIR\uninstall.exe"

  {{#each resources_dirs}}
  RMDir /REBOOTOK "$INSTDIR\\{{this}}"
  {{/each}}
  RMDir "$INSTDIR"

  ; Remove start menu shortcut
  ; PeregrineView: it has no folder now; also remove the one 1.1.0 and earlier made.
  Delete "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  Delete "$SMPROGRAMS\${PRODUCTNAME}\${PRODUCTNAME}.lnk"
  RMDir "$SMPROGRAMS\${PRODUCTNAME}"

  ; Remove desktop shortcuts
  Delete "$DESKTOP\${PRODUCTNAME}.lnk"

  ; Remove registry information for add/remove programs
  !if "${INSTALLMODE}" == "both"
    DeleteRegKey SHCTX "${UNINSTKEY}"
  !else if "${INSTALLMODE}" == "perMachine"
    DeleteRegKey HKLM "${UNINSTKEY}"
  !else
    DeleteRegKey HKCU "${UNINSTKEY}"
  !endif

  DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
  ; PeregrineView: also remove the saved install folder, and the publisher key
  ; once it is empty. An update writes the folder again after this runs.
  DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
  DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
  DeleteRegKey /ifempty SHCTX "Software\${MANUFACTURER}"
  DeleteRegKey /ifempty HKCU "Software\${MANUFACTURER}"

  ; Delete app data
  {{#if appdata_paths}}
  ${If} $DeleteAppDataCheckboxState == 1
      SetShellVarContext current
      {{#each appdata_paths}}
      RmDir /r "{{unescape_dollar_sign this}}"
      {{/each}}
  ${EndIf}
  {{/if}}

  ${GetOptions} $CMDLINE "/P" $R0
  IfErrors +2 0
    SetAutoClose true
SectionEnd

; PeregrineView: with no folder page, an update always goes into the folder of
; the install before it. The uninstall entry's quoted InstallLocation is the
; fallback when the saved folder is missing.
Function RestorePreviousInstallLocation
  ReadRegStr $4 SHCTX "${MANUPRODUCTKEY}" ""
  ${If} $4 == ""
    ReadRegStr $4 SHCTX "${UNINSTKEY}" "InstallLocation"
    StrCpy $5 $4 1
    ${IfThen} $5 == '"' ${|} StrCpy $4 $4 -1 1 ${|}
  ${EndIf}
  ${IfThen} $4 != "" ${|} StrCpy $INSTDIR $4 ${|}
FunctionEnd

!if "${INSTALLMODE}" == "both"
  Function SkipIfPassive
    ${IfThen} $PassiveMode == 1  ${|} Abort ${|}
  FunctionEnd
!endif

Function CreateDesktopShortcut
  CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  ApplicationID::Set "$DESKTOP\${PRODUCTNAME}.lnk" "${IDENTIFIER}"
FunctionEnd

Function CreateStartMenuShortcut
  CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  ApplicationID::Set "$SMPROGRAMS\${PRODUCTNAME}.lnk" "${IDENTIFIER}"
FunctionEnd
