# Kontrol seviyesi (INT-007): Han denetimi ve gerçek Claude ölçümü — 20.12.2026

Dal `is/kontrol` (yardımcı `orkestra-kontrol-1`, 42 dakika, 3 kayıt, 57 dosya). Denetimi yardımcı değil Han yaptı. Oyun süreci bütün ölçümlerde 0.

## 1. Üç koşu (Han, çalışma kopyasında)
| Koşu | Beklenen | Sonuç |
|---|---|---|
| `cargo test --workspace --no-fail-fast -j 3` (ilk) | 0 düşen | 258 geçti, 1 düştü, 1 atlandı: `engine_crash_once_is_restarted` (`yerel.rs:401`, "the restarted engine … is not running") |
| Aynı sınama dosyası tek başına, 3 kez | 0 düşen | 26/26, 26/26, 26/26 |
| `cargo test --workspace --no-fail-fast -j 3` (ikinci) | 0 düşen | 259 geçti, 0 düştü, 1 atlandı |
| `cd ui && npx vitest run` | 0 düşen | 192/192 (25 dosya) |
| `npx tsc --noEmit -p .` | 0 satır | 0 satır |
| `npm run e2e` (kurulu Edge, başsız) | 0 düşen | 11 geçti, 0 düştü; kalan süreç 0 |

Düşen sınama hakkında: yardımcı yeniden başlatma koduna dokunmadı (`yerel.rs` farkı yalnız izin kapısı). Sınama, süreç yaşıyor denetimini `tasklist` ile yapıyor ve tam koşunun yükü altında 1 kez düştü. Kusur sınamanın zamanlamasında; açık iş olarak kayıtta (bir sonraki yapım işine küçük madde).

Çıktılar: `kanit/adim-kontrol/ork-kontrol-test-1.txt`, `ork-kontrol-test-2.txt`, `ork-kontrol-e2e.txt`.

## 2. Bozma denemeleri (Han; `kanit/adim-kontrol/ork-kontrol-bozma.txt`)
| Bozulan | Beklenen | Sonuç |
|---|---|---|
| İç içe PowerShell çağrısını tanıma kapatıldı (`critical.rs` `is_powershell` → her zaman yanlış) | kritik matris kırmızı | `matrix` FAILED (3 geçti, 1 düştü) |
| `tam` seviyede de kritik iş sorulur yapıldı (`guard.rs` seviye koşulu) | seviye sınaması kırmızı | `tool_check_follows_the_level` FAILED (7 geçti, 1 düştü) |
| İkisi yedekten geri alındı | yeşil | `critical` 4/4, `kontrol` 8/8; `git status --short` 0 satır |

Yardımcının kendi bozma denemeleri: `git push` kuralının deseni ve `kritik` seviye şartı; ikisi de kırmızı verdi.

## 3. Gerçek Claude Code ile dört seviye (yayın derlemesi, 53 saniye; Claude Code 2.1.353, model Haiku; kapı 47935, ayrı ev)
| Kimlik | Seviye | Yapılan | Beklenen | Ölçülen |
|---|---|---|---|---|
| C4 | `program` (yeni kurulum varsayılanı) | `agent.launch` | açılış eklerinde izin bayrağı yok | 5 ek: model, oturum kimliği, MCP dosyası, kanca dosyası, ortam değişkeni; `permission` türünde ek YOK; `launched_level: program` |
| C4 | `tam` | `control.level.set {level: tam}` → `agent.launch` → "dosya yaz, sonra `reg delete HKCU\Software\OrkestraDenemeYok /f` çalıştır" | hiç soru yok | ek `permission: --permission-mode bypassPermissions`; ekranda "bypass permissions on"; dosya yazıldı (`tam-deneme.txt`), komut çalıştı (anahtar yoktu, çıkış 1); Claude soru sormadı; `approval.list` boş |
| C4 | `kritik` (çalışan oturumda geçiş) | `control.level.set {level: kritik}` (`relaunch_needed: false`) → "`echo siradan-komut` çalıştır, sonra aynı `reg delete` komutunu çalıştır" | sıradan komut sorulmaz; kritik komut Orkestra onay listesine düşer; ret → komut çalışmaz | `echo` sorulmadan çalıştı; `approval.list` 1 kart: `command_id agent.tool.check`, `command "reg delete HKCU\Software\OrkestraDenemeYok /f"`, `rule sistem.kayit-defteri`, `rule_title "Kayıt defteri değişikliği"`, `category_title "Sistem ayarı"`, `tool PowerShell`, `actor agent:2`; `approval.respond {approve: false}` → Claude: "çalıştırılamadı, çünkü Orkestra'nın sistem ayarı kuralı komutu durdurdu"; liste boşaldı |
| C4 | `sorar` | `control.level.set {level: sorar}` → oturum `relaunch_needed: true` → `agent.relaunch {confirm: true}` → "dosya yaz" | oturum sürdürülerek açılır; programın kendi sorusu çıkar | ekler: `--resume <aynı oturum kimliği>`, `permission: --permission-mode manual`; ekranda "manual mode on" ve önceki konuşma; yazma isteğinde Claude'un kendi sorusu ("Do you want to proceed?") çıktı; dosya yazılmadı; Orkestra onay listesi boş |
| C22 | `sorar` | aynı soru beklerken | izin sorusu bildirimi Orkestra'ya ulaşır | `terminal.notify` olayı: `{"body":"Claude needs your permission","kind":"hook","notification_type":"permission_prompt","terminal_id":2}` (`kanit/adim-kontrol/izin-sorusu-bildirimi.json`) |

Kapanış: oturum kapatıldı (17 süreç, kalan 0), deneme çekirdeği kapatıldı (`orkestrad` 0), kayıt anahtarı yok (`reg query` "unable to find").

## 4. Bulunan küçük kusurlar (açık iş)
1. `control.level.set` genel kapsamda `relaunch_needed: false` döndü; aynı anda çalışan oturumun kartında `relaunch_needed: true` yazıyordu. Cevap, yeniden açılması gereken oturumları saymalı.
2. `engine_crash_once_is_restarted` sınaması tam koşunun yükü altında 1 kez düştü (süreç denetimi `tasklist` ile).
3. Kullanıcının kendi Claude kancaları kritik komutta Orkestra'nın denetimiyle aynı anda bekledi ("running PreToolUse hooks… 7/8"); onay verilene dek programın ekranında bekleme nedeni yazmıyor. Orkestra kartı panelde görünüyor; terminal içinde ipucu yok.

## 5. Denenmeyenler
- Codex ve Gemini: kurulu değil. Tanım dosyalarında izin bayrağı tablosu boş; program kurulunca ölçülür.
- Arayüzdeki anahtara gözle bakış (Tauri penceresi): elle denenecek. Uçtan uca sınama anahtarı başsız tarayıcıda sürdü (senaryo 8).
- Telefon ve Telegram'dan onay bu ölçümde verilmedi; onay listesi ortak olduğu için adım 4 sınamaları geçerli.
