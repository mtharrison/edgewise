; Edgewise Windows NSIS installer customization.
; Adds an opt-in checkbox page to install Windows WinUSB drivers (via libwdi)
; strictly for Edgewise's supported logic analyzer VID:PIDs (FX2 & Saleae Logic 8).

!ifndef BUILD_UNINSTALLER
Var WinUsbPage
Var WinUsbCheckbox
Var InstallWinUsbDrivers
!endif

!macro customInit
  !ifndef BUILD_UNINSTALLER
    StrCpy $InstallWinUsbDrivers "0"
  !endif
!macroend

!macro customPageAfterChangeDir
  !ifndef BUILD_UNINSTALLER
    Page custom WinUsbDriverPageCreate WinUsbDriverPageLeave

    Function WinUsbDriverPageCreate
      !insertmacro MUI_HEADER_TEXT "USB Logic Analyzer Drivers" "Optional Windows WinUSB driver setup for supported logic analyzers"
      nsDialogs::Create 1018
      Pop $WinUsbPage
      ${If} $WinUsbPage == error
        Abort
      ${EndIf}

      ${NSD_CreateLabel} 0u 0u 100% 34u "Edgewise uses Windows' built-in WinUSB driver to talk to supported Cypress FX2 (fx2lafw) and Saleae Logic 8 logic analyzers without Zadig. Only Edgewise's supported analyzer VID:PIDs are modified; boards already bound to WinUSB are skipped."
      Pop $0

      ${NSD_CreateCheckbox} 0u 44u 100% 14u "&Install WinUSB drivers for supported logic analyzers (requires administrator approval)"
      Pop $WinUsbCheckbox
      ${If} $InstallWinUsbDrivers == "1"
        ${NSD_Check} $WinUsbCheckbox
      ${EndIf}

      ${NSD_CreateLabel} 14u 64u 95% 24u "You can also install the driver later from inside Edgewise whenever you plug in a board."
      Pop $0

      nsDialogs::Show
    FunctionEnd

    Function WinUsbDriverPageLeave
      ${NSD_GetState} $WinUsbCheckbox $0
      ${If} $0 == ${BST_CHECKED}
        StrCpy $InstallWinUsbDrivers "1"
      ${Else}
        StrCpy $InstallWinUsbDrivers "0"
      ${EndIf}
    FunctionEnd
  !endif
!macroend

!macro customInstall
  !ifndef BUILD_UNINSTALLER
    ${If} $InstallWinUsbDrivers == "1"
    ${AndIf} ${FileExists} "$INSTDIR\resources\native\edgewise-winusb.exe"
      DetailPrint "Installing WinUSB drivers for supported Edgewise logic analyzers..."
      ${If} ${UAC_IsAdmin}
        nsExec::ExecToLog '"$INSTDIR\resources\native\edgewise-winusb.exe" --install-all --prestage'
        Pop $0
      ${Else}
        System::Call 'Kernel32::SetEnvironmentVariable(t "EDGEWISE_WINUSB_HELPER", t "$INSTDIR\resources\native\edgewise-winusb.exe")'
        nsExec::ExecToLog `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "Start-Process -FilePath $$env:EDGEWISE_WINUSB_HELPER -ArgumentList '--install-all','--prestage' -Verb RunAs -Wait -WindowStyle Hidden"`
        Pop $0
      ${EndIf}
    ${EndIf}
  !endif
!macroend
