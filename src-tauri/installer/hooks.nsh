; Texts for the first and last installer pages. The strings live in installer/lang/*.nsh.
!define MUI_WELCOMEPAGE_TITLE "$(tuWelcomeTitle)"
!define MUI_WELCOMEPAGE_TEXT "$(tuWelcomeText)"
!define MUI_FINISHPAGE_TEXT "$(tuFinishText)"

!define TU_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define TU_APPROVAL_KEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"

; Match the complete executable token, with optional arguments. $0 is the Run command.
!macro tuMatchStartupExe filename
  StrCpy $1 "$INSTDIR\${filename}"
  StrCpy $2 $0 1
  ${If} $2 == '"'
    StrCpy $1 '"$1"'
  ${EndIf}
  StrLen $2 $1
  StrCpy $3 $0 $2
  ${If} $3 == $1
    StrCpy $3 $0 1 $2
    ${If} $3 == ""
    ${OrIf} $3 == " "
    ${OrIf} $3 == "$\t"
      StrCpy $4 1
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "${TU_RUN_KEY}" "${PRODUCTNAME}"
    DeleteRegValue HKCU "${TU_APPROVAL_KEY}" "${PRODUCTNAME}"
    Push $0
    Push $1
    Push $2
    Push $3
    Push $4
    StrCpy $4 0
    ReadRegStr $0 HKLM "${TU_RUN_KEY}" "${PRODUCTNAME}"
    !insertmacro tuMatchStartupExe "${MAINBINARYNAME}.exe"
    !insertmacro tuMatchStartupExe "session-manager.exe"
    ${If} $4 == 1
      StrCpy $4 0
      ClearErrors
      DeleteRegValue HKLM "${TU_RUN_KEY}" "${PRODUCTNAME}"
      ${If} ${Errors}
        StrCpy $4 1
      ${Else}
        ; The approval value is optional and binary. Only delete it if present.
        StrCpy $1 0
        ${Do}
          EnumRegValue $2 HKLM "${TU_APPROVAL_KEY}" $1
          ${If} $2 == ""
            ClearErrors
            ${ExitDo}
          ${EndIf}
          ${If} $2 == "${PRODUCTNAME}"
            ClearErrors
            DeleteRegValue HKLM "${TU_APPROVAL_KEY}" "${PRODUCTNAME}"
            ${If} ${Errors}
              StrCpy $4 1
            ${EndIf}
            ${ExitDo}
          ${EndIf}
          IntOp $1 $1 + 1
        ${Loop}
      ${EndIf}
      ${If} $4 == 1
        DetailPrint "$(tuMachineStartupCleanup)"
        MessageBox MB_OK|MB_ICONEXCLAMATION "$(tuMachineStartupCleanup)" /SD IDOK
      ${EndIf}
    ${EndIf}
    Pop $4
    Pop $3
    Pop $2
    Pop $1
    Pop $0
    ClearErrors
  ${EndIf}
!macroend
