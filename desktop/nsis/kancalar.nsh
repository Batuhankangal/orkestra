; Orkestra kurucu kancaları (MIMARI §16.3). Dosya UTF-8 (BOM) olmalıdır.
; Kurucu yönetici izni istemez; aşağıdaki her adım kullanıcının kendi süreçleri ve klasörleriyle çalışır.

; Orkestra'nın veri (ev) klasörü, programdaki kuralla aynı: ORKESTRA_HOME, yoksa %APPDATA%\Orkestra.
!macro ORKESTRA_EV CIKTI
  ReadEnvStr ${CIKTI} ORKESTRA_HOME
  ${If} ${CIKTI} == ""
    SetShellVarContext current
    StrCpy ${CIKTI} "$APPDATA\Orkestra"
  ${EndIf}
  ; Yol Windows biçimine çevrilir: "C:/..." yazılmış bir ORKESTRA_HOME için RMDir hiçbir şey silmez.
  Push ${CIKTI}
  System::Call 'kernel32::GetFullPathName(t s, i ${NSIS_MAX_STRLEN}, t .s, p 0)'
  Pop ${CIKTI}
!macroend

; Kurulum klasöründen çalışan Orkestra süreçlerini kapatır. Yalnız bu klasörden (ve MOTORLAR
; klasöründen) çalışanlara dokunur: aynı adlı başka bir süreç kapatılmaz. Süreç kalırsa kurulum
; görünür biçimde durur (yoksa dosya sessizce eski kalır: Tauri #15134).
!macro ORKESTRA_SURECLERI_KAPAT MOTORLAR
  Push $0
  ; 1) Çekirdekten kendi kapanışı istenir; terminaller ve oturum kayıtları yazılır.
  ${If} ${FileExists} "$INSTDIR\orkestra.exe"
    nsExec::Exec '"$INSTDIR\orkestra.exe" run app.shutdown --json "{\"confirm\":true}"'
    Pop $0
  ${EndIf}
  ; 2) 4 saniye beklenir, kalan süreç kapatılır, 10 saniyede kapanmayan süreç kurulumu durdurur.
  System::Call 'kernel32::SetEnvironmentVariable(t "ORKESTRA_KURULUM", t "$INSTDIR")'
  System::Call 'kernel32::SetEnvironmentVariable(t "ORKESTRA_MOTORLAR", t "${MOTORLAR}")'
  nsExec::Exec `powershell -NoProfile -NonInteractive -Command "$$k = @($$env:ORKESTRA_KURULUM, $$env:ORKESTRA_MOTORLAR) | Where-Object { $$_ } | ForEach-Object { $$_.TrimEnd('\') + '\' }; function Kalan { Get-Process | Where-Object { $$p = $$_.Path; $$p -and $$_.Name -ne 'uninstall' -and $$_.Id -ne $$PID -and ($$k | Where-Object { $$p.StartsWith($$_, [System.StringComparison]::OrdinalIgnoreCase) }) } }; foreach ($$i in 1..20) { if (-not (Kalan)) { exit 0 }; if ($$i -gt 8) { Kalan | Stop-Process -Force -ErrorAction SilentlyContinue }; Start-Sleep -Milliseconds 500 }; if (Kalan) { exit 1 }; exit 0"`
  Pop $0
  ${If} $0 != 0
    ${If} $LANGUAGE == 1055
      MessageBox MB_ICONSTOP|MB_OK "Çalışan Orkestra süreçleri kapatılamadı. Orkestra'yı kapatıp yeniden deneyin." /SD IDOK
    ${Else}
      MessageBox MB_ICONSTOP|MB_OK "Running Orkestra processes could not be closed. Close Orkestra and try again." /SD IDOK
    ${EndIf}
    SetErrorLevel 2
    Abort
  ${EndIf}
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro ORKESTRA_SURECLERI_KAPAT ""
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Push $1
  !insertmacro ORKESTRA_EV $1
  !insertmacro ORKESTRA_SURECLERI_KAPAT "$1\engines"
  Pop $1
!macroend

; Kaldırma kullanıcı verisini VARSAYILAN olarak bırakır. Veri klasörü yalnız "uygulama verisini sil"
; kutusu işaretliyse ve güncelleme değilse silinir; klasörde Orkestra'nın kendi dosyaları yoksa
; (ör. yanlış bir ORKESTRA_HOME) hiçbir şey silinmez.
; ORKESTRA_HOME ile seçilen klasör yalnız Orkestra onu kendisi oluşturduysa (.orkestra-ev işareti) silinir:
; içinde kullanıcının başka dosyaları olabilir.
!macro NSIS_HOOK_POSTUNINSTALL
  Push $1
  Push $2
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    !insertmacro ORKESTRA_EV $1
    ReadEnvStr $2 ORKESTRA_HOME
    ${If} $2 == ""
    ${OrIf} ${FileExists} "$1\.orkestra-ev"
      ${If} ${FileExists} "$1\orkestra.db"
      ${AndIf} ${FileExists} "$1\token"
        RMDir /r "$1"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  Pop $2
  Pop $1
!macroend
