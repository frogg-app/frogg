; Frogg Next one-click installer UI, included by ../installer.nsi (Tauri's stock template with
; the wizard pages skipped). A borderless chamfered window in the Frogg Next theme
; (apps/client/ui/styles/theme.css): logo, name, mono version label, a thin accent bar and the
; step text while installing; Launch Frogg / Close / Start on login when done.
;
; Plain Win32 via System, since NSIS has no themed controls. Sizes are 96-dpi px, scaled by the
; window's DPI (the installer is PerMonitorV2 aware). Mockups: installer-mock a2 (progress) and
; a3 (finish). This file is UTF-8 with a BOM so makensis reads the "·" and "×" glyphs.

!include nsDialogs.nsh
!include LogicLib.nsh
!include WinMessages.nsh

!define FROGG_FONTS "${TAURIDIR}\..\ui\assets\fonts"

; Theme tokens, RRGGBB for SetCtlColors.
!define FROGG_BG 131416
!define FROGG_PANEL 1C1D21
!define FROGG_TEXT E4E5E8
!define FROGG_MUTED AAADB3
!define FROGG_FAINT 7C8088
!define FROGG_CYAN 94B4E8
; The same as COLORREF (0x00BBGGRR) for the progress bar.
!define FROGG_CYAN_REF 0xE8B494
!define FROGG_TRACK_REF 0x2A2726

!define FROGG_W 600
!define FROGG_H 400
!define FROGG_CUT 14
!define FROGG_BTN_CUT 6
!define FROGG_LOGO 64

; STATIC: WS_CHILD|WS_VISIBLE|SS_CENTER|SS_CENTERIMAGE|SS_NOPREFIX, and with SS_NOTIFY.
!define FROGG_LABEL 0x50000281
!define FROGG_CLICK 0x50000381

!define FROGG_RUNKEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define FROGG_APPROVEDKEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"

Var FroggDpi
Var FroggLogo
Var FroggFontTitle
Var FroggFontLabel
Var FroggFontBody
Var FroggFontButton
; The real /P flag while the reinstall page borrows PassiveMode.
Var FroggPassive
Var FroggLaunch
Var FroggLogin
Var FroggTitle
Var FroggNsd
Var FroggLoginLabel

!macro FroggPx out v
  IntOp ${out} ${v} * $FroggDpi
  IntOp ${out} ${out} / 96
!macroend

; Cuts the top-left and bottom-right corners of a window ($R0) of $R1 x $R2 px by $R3 px.
Function FroggChamfer
  IntOp $R4 $R2 - $R3
  IntOp $R5 $R1 - $R3
  System::Call '*(i R3, i 0, i R1, i 0, i R1, i R4, i R5, i R2, i 0, i R2, i 0, i R3)p.R6'
  System::Call 'gdi32::CreatePolygonRgn(p R6, i 6, i 1)p.R7'
  System::Free $R6
  System::Call 'user32::SetWindowRgn(p R0, p R7, i 1)'
FunctionEnd

; A centred static on $R0: text $R1, top $R2, width $R3, height $R4 (96-dpi px), font $R5,
; style $R8. (Colours are the caller's: SetCtlColors only takes them as literals.) Created through nsDialogs when $R0 is an nsDialogs page (so
; NSD_OnClick works), else directly. Returns the hwnd in $R9.
Function FroggStatic
  IntOp $R9 ${FROGG_W} - $R3
  IntOp $R9 $R9 / 2
  !insertmacro FroggPx $R9 $R9
  !insertmacro FroggPx $R2 $R2
  !insertmacro FroggPx $R3 $R3
  !insertmacro FroggPx $R4 $R4
  ${If} $FroggNsd = 1
    nsDialogs::CreateControl STATIC $R8 0 $R9 $R2 $R3 $R4 $R1
    Pop $R9
  ${Else}
    System::Call 'user32::CreateWindowEx(i 0, w "STATIC", w R1, i R8, i R9, i R2, i R3, i R4, p R0, p 0, p 0, p 0)p.R9'
  ${EndIf}
  SendMessage $R9 ${WM_SETFONT} $R5 1
FunctionEnd

; MUI shows Back / Next / Cancel again on every page.
Function FroggHideNav
  ${ForEach} $5 1 3 + 1
    GetDlgItem $6 $HWNDPARENT $5
    ShowWindow $6 ${SW_HIDE}
  ${Next}
FunctionEnd

; Logo, $FroggTitle and the mono label $R1 on page $R0.
Function FroggHeader
  StrCpy $R9 $R1
  Push $R9
  StrCpy $R1 ""
  StrCpy $R2 100
  StrCpy $R3 ${FROGG_LOGO}
  StrCpy $R4 ${FROGG_LOGO}
  StrCpy $R5 $FroggFontBody
  IntOp $R8 0x50000000 | 0x20E ; SS_BITMAP|SS_CENTERIMAGE
  Call FroggStatic
  SendMessage $R9 0x172 0 $FroggLogo ; STM_SETIMAGE, IMAGE_BITMAP
  SetCtlColors $R9 ${FROGG_TEXT} ${FROGG_BG}

  StrCpy $R1 $FroggTitle
  StrCpy $R2 190
  StrCpy $R3 520
  StrCpy $R4 32
  StrCpy $R5 $FroggFontTitle
  StrCpy $R8 ${FROGG_LABEL}
  Call FroggStatic
  SetCtlColors $R9 ${FROGG_TEXT} ${FROGG_BG}

  Pop $R1
  StrCpy $R2 226
  StrCpy $R3 520
  StrCpy $R4 18
  StrCpy $R5 $FroggFontLabel
  Call FroggStatic
  SetCtlColors $R9 ${FROGG_FAINT} ${FROGG_BG}
FunctionEnd

Function FroggGuiInit
  System::Call 'user32::GetDpiForWindow(p $HWNDPARENT)i.r0'
  ${If} $0 < 96
    StrCpy $0 96
  ${EndIf}
  StrCpy $FroggDpi $0

  InitPluginsDir
  File "/oname=$PLUGINSDIR\frogg-display.ttf" "${FROGG_FONTS}\SpaceGrotesk-SemiBold.ttf"
  File "/oname=$PLUGINSDIR\frogg-mono.ttf" "${FROGG_FONTS}\JetBrainsMono-Medium.ttf"
  File "/oname=$PLUGINSDIR\frogg-logo.bmp" "${TAURIDIR}\windows\installer\logo.bmp"
  ; FR_PRIVATE: visible to this process only, gone when it exits.
  System::Call 'gdi32::AddFontResourceEx(w "$PLUGINSDIR\frogg-display.ttf", i 0x10, p 0)'
  System::Call 'gdi32::AddFontResourceEx(w "$PLUGINSDIR\frogg-mono.ttf", i 0x10, p 0)'
  ; GDI knows the static weights by their legacy family names.
  CreateFont $FroggFontTitle "Space Grotesk SemiBold" 15 400
  CreateFont $FroggFontButton "Space Grotesk SemiBold" 9 400
  CreateFont $FroggFontLabel "JetBrains Mono Medium" 7 400
  CreateFont $FroggFontBody "Segoe UI" 9 400

  !insertmacro FroggPx $1 ${FROGG_LOGO}
  System::Call 'user32::LoadImage(p 0, w "$PLUGINSDIR\frogg-logo.bmp", i 0, i r1, i r1, i 0x10)p.r0' ; LR_LOADFROMFILE
  StrCpy $FroggLogo $0

  ; Borderless: WS_POPUP|WS_CLIPCHILDREN|WS_SYSMENU|WS_MINIMIZEBOX, WS_EX_APPWINDOW for the
  ; taskbar button.
  System::Call 'user32::SetWindowLong(p $HWNDPARENT, i -16, i 0x820A0000)'
  System::Call 'user32::SetWindowLong(p $HWNDPARENT, i -20, i 0x00040000)'
  !insertmacro FroggPx $1 ${FROGG_W}
  !insertmacro FroggPx $2 ${FROGG_H}
  System::Call 'user32::GetSystemMetrics(i 0)i.r3'
  System::Call 'user32::GetSystemMetrics(i 1)i.r4'
  IntOp $3 $3 - $1
  IntOp $3 $3 / 2
  IntOp $4 $4 - $2
  IntOp $4 $4 / 2
  ; SWP_NOZORDER|SWP_FRAMECHANGED
  System::Call 'user32::SetWindowPos(p $HWNDPARENT, p 0, i r3, i r4, i r1, i r2, i 0x24)'
  SetCtlColors $HWNDPARENT "" ${FROGG_BG}

  ; The wizard chrome: Next, Cancel, Back, branding, MUI header and rules.
  Call FroggHideNav
  ${ForEach} $5 1028 1045 + 1
    ${If} $5 <> 1018
      GetDlgItem $6 $HWNDPARENT $5
      ShowWindow $6 ${SW_HIDE}
    ${EndIf}
  ${Next}
  GetDlgItem $6 $HWNDPARENT 1256
  ShowWindow $6 ${SW_HIDE}
  ; Pages fill the window.
  GetDlgItem $6 $HWNDPARENT 1018
  System::Call 'user32::MoveWindow(p r6, i 0, i 0, i r1, i r2, i 0)'

  StrCpy $R0 $HWNDPARENT
  StrCpy $R1 $1
  StrCpy $R2 $2
  !insertmacro FroggPx $R3 ${FROGG_CUT}
  Call FroggChamfer
FunctionEnd

; The reinstall page always takes Tauri's passive branch: no question, an older version is
; upgraded in place (the same path the in-app updater's /P install takes).
Function FroggReinstall
  StrCpy $FroggPassive $PassiveMode
  StrCpy $PassiveMode 1
  Call PageReinstall
FunctionEnd

Function FroggInstPre
  ; Move on to the finish page by itself (the stock template kept the log up instead).
  SetAutoClose true
  ; PageReinstall Aborts when nothing is installed, so restore here rather than after it.
  ${If} $FroggPassive != ""
    StrCpy $PassiveMode $FroggPassive
  ${EndIf}
FunctionEnd

Function FroggInstShow
  FindWindow $R0 "#32770" "" $HWNDPARENT
  ; Built-in pages keep their resource size (only nsDialogs pages fill the 1018 rect).
  !insertmacro FroggPx $1 ${FROGG_W}
  !insertmacro FroggPx $2 ${FROGG_H}
  System::Call 'user32::MoveWindow(p R0, i 0, i 0, i r1, i r2, i 0)'
  SetCtlColors $R0 "" ${FROGG_BG}
  Call FroggHideNav
  StrCpy $FroggNsd 0
  ; The details list and its button.
  GetDlgItem $1 $R0 1016
  ShowWindow $1 ${SW_HIDE}
  GetDlgItem $1 $R0 1027
  ShowWindow $1 ${SW_HIDE}

  StrCpy $FroggTitle "${PRODUCTNAME}"
  ${If} $UpdateMode = 1
    StrCpy $R1 "UPDATING · ${VERSION}"
  ${Else}
    StrCpy $R1 "INSTALLING · ${VERSION}"
  ${EndIf}
  Push $R0
  Call FroggHeader
  Pop $R0

  ; The bar: unthemed so it takes our colours, smooth, borderless, 3 px.
  GetDlgItem $1 $R0 1004
  System::Call 'uxtheme::SetWindowTheme(p r1, w " ", w " ")'
  System::Call 'user32::GetWindowLong(p r1, i -16)i.r2'
  IntOp $2 $2 & 0xFF7FFFFF ; ~WS_BORDER
  IntOp $2 $2 | 0x1 ; PBS_SMOOTH
  System::Call 'user32::SetWindowLong(p r1, i -16, i r2)'
  System::Call 'user32::SetWindowLong(p r1, i -20, i 0)'
  SendMessage $1 0x409 0 ${FROGG_CYAN_REF} ; PBM_SETBARCOLOR
  SendMessage $1 0x2001 0 ${FROGG_TRACK_REF} ; PBM_SETBKCOLOR
  !insertmacro FroggPx $3 140
  !insertmacro FroggPx $4 262
  !insertmacro FroggPx $5 320
  !insertmacro FroggPx $6 3
  System::Call 'user32::SetWindowPos(p r1, p 0, i r3, i r4, i r5, i r6, i 0x24)'

  ; The step text NSIS writes as it goes.
  GetDlgItem $1 $R0 1006
  System::Call 'user32::GetWindowLong(p r1, i -16)i.r2'
  IntOp $2 $2 & 0xFFFFFFE0 ; drop the type (NSIS's SS_LEFTNOWORDWRAP), or SS_CENTER makes it owner-draw
  IntOp $2 $2 | 0x4201 ; SS_CENTER|SS_CENTERIMAGE|SS_ENDELLIPSIS
  System::Call 'user32::SetWindowLong(p r1, i -16, i r2)'
  SendMessage $1 ${WM_SETFONT} $FroggFontBody 1
  SetCtlColors $1 ${FROGG_MUTED} ${FROGG_BG}
  !insertmacro FroggPx $3 80
  !insertmacro FroggPx $4 278
  !insertmacro FroggPx $5 440
  !insertmacro FroggPx $6 20
  System::Call 'user32::SetWindowPos(p r1, p 0, i r3, i r4, i r5, i r6, i 0x24)'
FunctionEnd

Function FroggFinish
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
  nsDialogs::Create 1018
  Pop $R0
  ${If} $R0 == error
    Abort
  ${EndIf}
  SetCtlColors $R0 "" ${FROGG_BG}
  Call FroggHideNav
  StrCpy $FroggNsd 1

  StrCpy $FroggTitle "${PRODUCTNAME} is ready"
  StrCpy $R1 "INSTALLED · ${VERSION}"
  Push $R0
  Call FroggHeader
  Pop $R0

  ; × (top right).
  !insertmacro FroggPx $1 560
  !insertmacro FroggPx $2 10
  !insertmacro FroggPx $3 28
  nsDialogs::CreateControl STATIC ${FROGG_CLICK} 0 $1 $2 $3 $3 "×"
  Pop $1
  SendMessage $1 ${WM_SETFONT} $FroggFontBody 1
  SetCtlColors $1 ${FROGG_FAINT} ${FROGG_BG}
  ${NSD_OnClick} $1 FroggClose

  ; Close | Launch Frogg, centred as a pair (72 + 8 + 128).
  !insertmacro FroggPx $1 196
  !insertmacro FroggPx $2 256
  !insertmacro FroggPx $3 72
  !insertmacro FroggPx $4 32
  nsDialogs::CreateControl STATIC ${FROGG_CLICK} 0 $1 $2 $3 $4 "Close"
  Pop $R0
  SendMessage $R0 ${WM_SETFONT} $FroggFontButton 1
  SetCtlColors $R0 ${FROGG_TEXT} ${FROGG_PANEL}
  ${NSD_OnClick} $R0 FroggClose
  StrCpy $R1 $3
  StrCpy $R2 $4
  !insertmacro FroggPx $R3 ${FROGG_BTN_CUT}
  Call FroggChamfer

  !insertmacro FroggPx $1 276
  !insertmacro FroggPx $3 128
  nsDialogs::CreateControl STATIC ${FROGG_CLICK} 0 $1 $2 $3 $4 "Launch Frogg"
  Pop $R0
  SendMessage $R0 ${WM_SETFONT} $FroggFontButton 1
  SetCtlColors $R0 ${FROGG_BG} ${FROGG_CYAN}
  ${NSD_OnClick} $R0 FroggLaunchNow
  StrCpy $R1 $3
  StrCpy $R2 $4
  !insertmacro FroggPx $R3 ${FROGG_BTN_CUT}
  Call FroggChamfer

  ; Start on login: a bare check box (its themed text can't be recoloured) and a label that
  ; toggles it. Ticked on a fresh install; on a reinstall it shows the current setting.
  !insertmacro FroggPx $1 242
  !insertmacro FroggPx $2 306
  !insertmacro FroggPx $3 16
  nsDialogs::CreateControl BUTTON 0x50010003 0 $1 $2 $3 $3 "" ; BS_AUTOCHECKBOX|WS_TABSTOP
  Pop $FroggLogin
  SetCtlColors $FroggLogin ${FROGG_TEXT} ${FROGG_BG}
  ReadRegStr $5 HKCU "${FROGG_RUNKEY}" "${PRODUCTNAME}"
  ${If} $5 != ""
  ${OrIf} $ExistingVersion == ""
    ${NSD_Check} $FroggLogin
  ${EndIf}
  !insertmacro FroggPx $1 262
  !insertmacro FroggPx $3 100
  !insertmacro FroggPx $4 16
  ; Left-aligned: WS_CHILD|WS_VISIBLE|SS_NOTIFY|SS_CENTERIMAGE|SS_NOPREFIX.
  nsDialogs::CreateControl STATIC 0x50000380 0 $1 $2 $3 $4 "Start on login"
  Pop $FroggLoginLabel
  SendMessage $FroggLoginLabel ${WM_SETFONT} $FroggFontBody 1
  SetCtlColors $FroggLoginLabel ${FROGG_FAINT} ${FROGG_BG}
  ${NSD_OnClick} $FroggLoginLabel FroggToggleLogin

  StrCpy $FroggLaunch 0
  nsDialogs::Show
FunctionEnd

Function FroggToggleLogin
  Pop $0
  ${NSD_GetState} $FroggLogin $0
  ${If} $0 = ${BST_CHECKED}
    ${NSD_Uncheck} $FroggLogin
  ${Else}
    ${NSD_Check} $FroggLogin
  ${EndIf}
FunctionEnd

; Both end the installer through the (hidden) Finish button, so FroggFinishLeave runs.
Function FroggClose
  Pop $0
  StrCpy $FroggLaunch 0
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 0
FunctionEnd

Function FroggLaunchNow
  Pop $0
  StrCpy $FroggLaunch 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 0
FunctionEnd

Function FroggFinishLeave
  ; The stock finish page made the desktop shortcut (its box was ticked by default).
  Call CreateOrUpdateDesktopShortcut
  ; The same Run entry tauri-plugin-autostart writes (app name, quoted exe, --autostart), so
  ; Settings › Start on login reads it back.
  ${NSD_GetState} $FroggLogin $0
  ${If} $0 = ${BST_CHECKED}
    WriteRegStr HKCU "${FROGG_RUNKEY}" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --autostart'
    WriteRegBin HKCU "${FROGG_APPROVEDKEY}" "${PRODUCTNAME}" 020000000000000000000000
  ${Else}
    DeleteRegValue HKCU "${FROGG_RUNKEY}" "${PRODUCTNAME}"
    DeleteRegValue HKCU "${FROGG_APPROVEDKEY}" "${PRODUCTNAME}"
  ${EndIf}
  ${If} $FroggLaunch = 1
    Call RunMainBinary
  ${EndIf}
FunctionEnd
