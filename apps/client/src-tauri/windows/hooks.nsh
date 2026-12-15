; NSIS installer hooks (tauri.conf.json bundle.windows.nsis.installerHooks).
;
; Moving off Electron: the last Electron Frogg Next build updates itself to this installer through
; its electron-updater feed (frogg-next-latest.yml, see docs/plans/rust-switch-ci-contract.md). The
; Electron app is a separate per-user install (electron-builder, appId app.frogg.next), so before
; this one lays down its files and shortcuts, remove it quietly. Its user data stays put.
;
; 7da083fd-cd78-57f2-adb9-8a529c6ef92b is electron-builder's app GUID for app.frogg.next:
; UUIDv5(appId, 50e065bc-3134-11e6-9bab-38c9862bdaf3).
!define FROGG_ELECTRON_GUID "7da083fd-cd78-57f2-adb9-8a529c6ef92b"
!define FROGG_ELECTRON_UNINSTALLER "Uninstall Frogg Next.exe"

!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $R9 HKCU "Software\${FROGG_ELECTRON_GUID}" "InstallLocation"
  ${If} $R9 != ""
  ${AndIf} $R9 != $INSTDIR
  ${AndIf} ${FileExists} "$R9\${FROGG_ELECTRON_UNINSTALLER}"
    DetailPrint "Removing the Electron build of Frogg Next from $R9"
    ; _?= runs the uninstaller in place, so ExecWait really waits for it.
    ExecWait '"$R9\${FROGG_ELECTRON_UNINSTALLER}" /currentuser /S _?=$R9'
    Delete "$R9\${FROGG_ELECTRON_UNINSTALLER}"
    RMDir /r "$R9"
    DeleteRegKey HKCU "Software\${FROGG_ELECTRON_GUID}"
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${FROGG_ELECTRON_GUID}"
  ${EndIf}
!macroend

; Uninstalling drops the Start on login entry the finish page (or Settings) wrote; an update's
; uninstall (/UPDATE) keeps it.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
  ${EndIf}
!macroend
