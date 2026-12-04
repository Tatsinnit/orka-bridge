; Hooks for the Windows installer (installer/windows.conf.json).
;
; Uninstalling removes the files the installer put in place, its Start menu entry and its
; registry entries. Bridge's workspace and settings go only when the user ticks the
; uninstall page's checkbox and confirms, or a silent uninstall passes /DELETEAPPDATA:
;   %LOCALAPPDATA%\ai.orka.bridge  workspace disks, cached images, results, WebView data
;   %APPDATA%\ai.orka.bridge       setup and model choices
;   ai.orka.bridge.signin.v1/*     saved sign-ins in Windows Credential Manager
;                                  (src/runtime/credential_store.rs)
; The user's agent files (Orka\agents under the home folder) are never touched.
;
; Tauri's template deletes only the two folders, and without checking that no Bridge or VM
; still uses them. These hooks take that choice over: the template's own deletion never
; runs, and the data goes after the checks below.

!define MUI_UNCONFIRMPAGE_TEXT_TOP "Bridge will be removed from the folder below. Your agent files in Orka\agents are never deleted."

Var BridgeDeleteData

!macro NSIS_HOOK_PREUNINSTALL
  StrCpy $BridgeDeleteData $DeleteAppDataCheckboxState
  StrCpy $DeleteAppDataCheckboxState 0
  ClearErrors
  ${GetOptions} $CMDLINE "/DELETEAPPDATA" $R0
  ${IfNot} ${Errors}
    StrCpy $BridgeDeleteData 1
  ${EndIf}
  ${If} $UpdateMode = 1
    StrCpy $BridgeDeleteData 0
  ${EndIf}
  ${If} $BridgeDeleteData = 1
  ${AndIfNot} ${Silent}
    MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "This also permanently deletes Bridge's workspace, cached images, results and settings (often 10 GB or more) and Bridge's saved GitHub sign-in. It can't be undone.$\r$\n$\r$\nYour agent files in Orka\agents under your home folder are not touched, and GitHub CLI stays signed in.$\r$\n$\r$\nDelete them?" IDYES bridge_delete_confirmed
    StrCpy $BridgeDeleteData 0
    bridge_delete_confirmed:
  ${EndIf}
  ; Ask for Quit Bridge, which stops the workspace cleanly. A silent uninstall leaves
  ; Bridge to the template, which asks Windows to close it as at sign-out.
  bridge_quit_check:
  nsis_tauri_utils::FindProcessCurrentUser "${MAINBINARYNAME}.exe"
  Pop $R0
  ${If} $R0 = 0
  ${AndIfNot} ${Silent}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Bridge is still open. Choose Quit Bridge from its icon in the notification area, wait for Bridge to close, then choose Retry." IDRETRY bridge_quit_check
    Abort
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; The template forgets the remembered install folder only with app data.
  ${If} $UpdateMode <> 1
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"
  ${EndIf}
  ${If} $BridgeDeleteData = 1
    ; Never delete a workspace under a running Bridge (any copy: the ZIP shares these
    ; folders) or VM. Closing Bridge ends its VM; allow a few seconds for that.
    StrCpy $R1 0
    bridge_running_check:
    nsis_tauri_utils::FindProcessCurrentUser "${MAINBINARYNAME}.exe"
    Pop $R0
    ${If} $R0 <> 0
      nsis_tauri_utils::FindProcessCurrentUser "qemu-system-x86_64.exe"
      Pop $R0
    ${EndIf}
    ${If} $R0 <> 0
      nsis_tauri_utils::FindProcessCurrentUser "qemu-img.exe"
      Pop $R0
    ${EndIf}
    ${If} $R0 = 0
    ${AndIf} $R1 < 20
      IntOp $R1 $R1 + 1
      Sleep 500
      Goto bridge_running_check
    ${EndIf}
    ${If} $R0 = 0
      DetailPrint "Bridge or its workspace is still running, so its workspace and settings were kept."
      ${IfNot} ${Silent}
        MessageBox MB_OK|MB_ICONEXCLAMATION "Bridge or its workspace is still running, so its workspace and settings were kept. Quit Bridge, then delete them as the Bridge setup guide describes."
      ${EndIf}
      SetErrorLevel 2
    ${Else}
      Call un.BridgeDeleteSignIns
      SetShellVarContext current
      RMDir /r "$LOCALAPPDATA\${BUNDLEID}"
      RMDir /r "$APPDATA\${BUNDLEID}"
      ${If} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\*.*"
      ${OrIf} ${FileExists} "$APPDATA\${BUNDLEID}\*.*"
        DetailPrint "Some of Bridge's workspace or settings could not be deleted."
        SetErrorLevel 2
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

; Deletes every generic credential named ai.orka.bridge.signin.v1/<workspace id>.
Function un.BridgeDeleteSignIns
  System::Call 'advapi32::CredEnumerateW(w "ai.orka.bridge.signin.v1/*", i 0, *i .r1, *p .r2) i .r0'
  ${If} $0 <> 0
    StrCpy $3 0
    ${DoWhile} $3 < $1
      IntOp $4 $3 * ${NSIS_PTR_SIZE}
      IntPtrOp $5 $2 + $4
      System::Call '*$5(p .r6)'
      ; CREDENTIALW begins DWORD Flags, DWORD Type, LPWSTR TargetName: Type at offset 4 and
      ; TargetName at offset 8 on both 32- and 64-bit Windows. Read each field by its offset.
      IntPtrOp $4 $6 + 4
      System::Call '*$4(i .r8)'
      IntPtrOp $4 $6 + 8
      System::Call '*$4(p .r4)'
      ${If} $8 = 1
        ; The enumerated copy stays valid while its credentials are deleted.
        System::Call 'advapi32::CredDeleteW(p r4, i 1, i 0) i .r9'
        ${If} $9 = 0
          System::Call 'kernel32::lstrcpynW(w .r7, p r4, i ${NSIS_MAX_STRLEN})'
          DetailPrint "Could not delete the saved sign-in $7."
          SetErrorLevel 2
        ${EndIf}
      ${EndIf}
      IntOp $3 $3 + 1
    ${Loop}
    System::Call 'advapi32::CredFree(p r2)'
  ${EndIf}
FunctionEnd
