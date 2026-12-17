; Keep the native wizard's navigation, accessibility and unattended installation.
SetFont "Segoe UI" 9
!define MUI_HEADERIMAGE_RIGHT
!define MUI_TEXTCOLOR "182338"
!define MUI_BGCOLOR "FFFFFF"
!define MUI_WELCOMEPAGE_TITLE "$(tuProduct)"
!define MUI_WELCOMEPAGE_TEXT "$(tuWelcomeText)"
!define MUI_FINISHPAGE_TITLE "$(tuFinishTitle)"
!define MUI_FINISHPAGE_TEXT "$(tuFinishText)"
!define MUI_FINISHPAGE_TEXT_LARGE
!define MUI_DIRECTORYPAGE_TEXT_TOP "$(tuChooseDirectory)"
!define MUI_DIRECTORYPAGE_TEXTCOLOR "182338"
!define MUI_DIRECTORYPAGE_BGCOLOR "FFFFFF"
!define MUI_PAGE_CUSTOMFUNCTION_SHOW tuShowWelcome

; Tauri includes hooks before the first page. Declare the MUI control handles
; now and leave the bitmap path to the generated installer configuration.
!define MUI_PAGE_UNINSTALLER_PREFIX ""
!insertmacro MUI_WELCOMEPAGE_INTERFACE
!undef MUI_PAGE_UNINSTALLER_PREFIX
!undef MUI_WELCOMEFINISHPAGE_BITMAP

Var tuHeadingFont
Var tuBodyFont
Var tuCaptionFont

Function tuShowWelcome
  Push $0
  ${If} $tuHeadingFont == ""
    CreateFont $tuHeadingFont "Segoe UI" 19 600
    CreateFont $tuBodyFont "$(tuBodyFace)" 10 400
    CreateFont $tuCaptionFont "Segoe UI" 9 600
  ${EndIf}
  ShowWindow $mui.WelcomePage.Title ${SW_HIDE}
  ShowWindow $mui.WelcomePage.Text ${SW_HIDE}
  ${NSD_CreateLabel} 125u 25u 184u 14u "$(tuVersion)"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $tuCaptionFont 0
  SetCtlColors $0 "125EC4" "FFFFFF"
  ${NSD_CreateLabel} 124u 41u 185u 27u "$(tuProduct)"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $tuHeadingFont 0
  SetCtlColors $0 "111E32" "FFFFFF"
  ${NSD_CreateLabel} 125u 74u 184u 65u "$(tuWelcomeText)"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $tuBodyFont 0
  SetCtlColors $0 "35445A" "FFFFFF"
  ${NSD_CreateLabel} 125u 148u 181u 28u "$(tuScope)"
  Pop $0
  SetCtlColors $0 "50627B" "FFFFFF"
  Pop $0
FunctionEnd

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
