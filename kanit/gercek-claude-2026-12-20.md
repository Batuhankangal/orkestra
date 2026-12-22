Kaynak: Han'ın kendi denemesi (20.12.2026 00:36–00:44), gerçek Claude Code 2.1.353, Orkestra yayın derlemesi (ana dal 6812b2eb)

# Gerçek Claude Code ile deneme — AC-031 için

Yöntem: ayrı veri klasörüyle çalışan gerçek çekirdek (`orkestrad.exe`, yalnız 127.0.0.1, port 47931); `agent.launch` ile gerçek `claude` Orkestra'nın terminalinde penceresiz açıldı; tuşlar `terminal.write` ile bayt olarak yazıldı, ekran `terminal.read` ile okundu. Model Haiku 5.5, klasör geçici deneme klasörü. Arayüz penceresi açılmadı: tarayıcı tarafındaki tuş işleyicileri bu denemenin dışında (birim sınamalarında).

## Çalışan (15)

| Kimlik | Satır | Ne yapıldı | Ne görüldü |
|---|---|---|---|
| C53 | Açılış | `agent.launch`, program `claude` | Claude Code açıldı; klasör güven sorusu aşağı ok ve Enter ile geçildi |
| C1 | Çok satırlı giriş | `ESC CR` ve `ESC[13;2u` | iki biçimde de giriş kutusunda 2 satır, gönderilmedi |
| C3 | İzin kipi değiştirme | `ESC[Z` (Shift+Tab) | "accept edits" → "plan mode" → "auto mode" |
| C6 | Uzun metin yapıştırma | ayraçlı yapıştırma, 6 satır | `[Pasted text #1 +5 lines]` |
| C9 | `@` dosya bahsi | `@no` | öneri listesi açıldı |
| C10 | Eğik çizgi komutları | `/he`, `/mcp`, `/exit` | menü açıldı; komutlar çalıştı |
| C11 | Kabuk kipi | `!echo ORK-KABUK-41` | çıktı ekranda |
| C46 | Model seçimi | `--model haiku` | "Haiku 5.5" |
| C20 | Durum satırı | — | kullanıcının kendi durum satırı göründü |
| C24 | Terminal başlığı | — | kartta `osc_title` = Claude'un başlığı |
| C29 | Bağlantılar (MCP) | `/mcp` | kullanıcının kendi bağlantıları ve `orkestra ✔ 5 tools`; `orkestra_search` çağrısı çekirdeğe `command.search` olarak ulaştı |
| C28 | Kancalar | — | kullanıcının kendi kancaları çalıştı (alt ajanın ilk denemesini kullanıcının kapısı durdurdu); Orkestra'nın araç denetimi 4, tur sonu 3, alt ajan 2 kez çağrıldı |
| C12 | Alt ajanlar | Explore alt ajanı | ağaçta `subagent` düğümü: ad Explore, başladı 00:39:46, bitti 00:39:53, durum `done` |
| C15 | Oturum sürdürme | çıkış, sonra `resume_session` | eski konuşma ekranda |
| C54 | Sade açılış | `plain: true`, `extra_args: ["--model","haiku"]` | komut satırı yalnız kullanıcının bayrakları; ek listesi boş; `/mcp` içinde `orkestra` yok |

## Bulunan kusurlar (gerçek programla çıktı, vekille çıkmamıştı)

1. **Oda mesajı ve danışman notu gönderilmiyor.** `room.rs:98` ve `advisor.rs:182` metni ve Enter'ı tek yazımda yolluyor. Gerçek Claude uzun bir yazımı yapıştırma sayıyor, sondaki Enter'ı satır sonu yapıyor: mesaj giriş kutusunda kalıyor. İki kez görüldü (170 ve 150 karakter). Kısa metinde (`/mcp` + Enter) sorun yok. Denenen çare: metin yazılır, 400 ms sonra Enter ayrı yazılır; mesaj gönderildi ve cevap geldi.
2. **Başlık olayı seli.** Claude çalışırken başlığın başındaki işareti saniyede bir değiştiriyor (◐, ◑); her değişim bir `terminal.title` olayı üretiyor. 8 dakikalık denemede 147 olayın 40'ı buydu. Olay kaydı ve arayüz saniyede bir uyarılıyor.
3. **Kart çalışan ajanı göstermiyor.** Tur boyunca ve tur bitince kartta durum `running`, `agent_status` boş kaldı. Tur sonu bildirimi çekirdeğe geliyor ve başlık işareti çalışmayı gösteriyor, ama karta işlenmiyor.
4. **Durum dizisi ve bildirim gelmedi.** Claude bu terminalde OSC 7501 durum dizisi göndermedi (`agent_status_source` boş) ve bildirim olayı 0. Yardımcının bulgusuyla uyumlu: sorgu cevabı programa ulaşmıyor.
5. **Özellik listesi gerçek denemeyi kaydedemiyor.** "çalışıyor" durumu bir sınama adı istiyor; gerçek programla elle deneme için alan yok. Yukarıdaki 15 satır listede hâlâ "denenmedi".

## Denenmeyen

Resim yapıştırma, dosya sürükleme, bağlantı açma, panoya kopyalama (arayüz penceresi ister); sesli giriş, IDE ve tarayıcı bağlantısı, giriş ve çıkış, vim kipi, tam ekran çizim ve fare; Codex (kurulu değil).

## Kapanış

Üç deneme oturumu `/exit` ile kapandı (terminal durumları `done`); deneme çekirdeği süreç kimliğiyle kapatıldı; çalışan `orkestrad` 0.

## İkinci deneme — düzeltmelerden sonra (20.12.2026 03:21, dal `is/gercek` bc659b11)

Han'ın denetimi: çekirdek 229 geçti, 0 kaldı, 1 atlandı; arayüz 189/189; tür denetimi çıkış 0. Bozma: ortak gönderme işlevi eski tek yazım biçimine çevrildi → `room_message_is_text_first_and_enter_second`, `two_lines_at_once_stay_two_messages`, `terminal_write_submit_and_multi_line_text` kırmızı; geri alındı. Yayın derlemesi 40 saniye.

Gerçek Claude Code 2.1.353, aynı yöntem:

| Kusur | Önce | Sonra |
|---|---|---|
| Oda mesajı | giriş kutusunda kaldı | `room.post` ile 230 karakterlik mesaj gönderildi; Claude cevapladı (ekranda `ODA-UC`) |
| Başlık olayı | 8 dakikada 40 | açılış ve 1 tur boyunca 4 (yalnız metin değişince) |
| Kart durumu | boş | açılışta "bekliyor"; tur başlayınca "çalışıyor", bitince "bekliyor"; kaynak `title`; 3 durum olayı |
| Özellik listesi | 54 satırın 54'ü "denenmedi" | 15 "çalışıyor" (kanıt bu dosya), 2 "çalışmıyor" (C21 bildirim kanalı, C23 OSC 7501), 37 "denenmedi"; açık iş 2 |
| Durum dizisi ve bildirim | gelmiyor | hâlâ gelmiyor; "çalışmıyor" satırı olarak izleniyor |

Yardımcının türettiği 3 karar Han tarafından kabul edildi: iki yeni satır (C53 açılış, C54 sade açılış); program komutu satırlarının yeni tur sayılmaması; başlık işaretlerinin ayrımı (`◐ ◑` çalışıyor, `✳` bekliyor) gerçek denemede doğru çıktı.

Yük altında bir kez düşen sınama: `yerel::engine_crash_once_is_restarted` (yardımcının koşusunda; Han'ın tam koşusunda geçti). İzlenecek.

AC-031 için kalan: bildirim kanalı (C21); arayüz penceresi isteyen satırlar (resim yapıştırma, dosya sürükleme, bağlantı açma, panoya kopyalama); Codex (kurulu değil).

## Üçüncü deneme — bildirim yolu ve uçtan uca arayüz sınaması (20.12.2026 03:57, dal `is/uc`)

Han'ın denetimi: çekirdek 243 geçti, 0 kaldı, 1 atlandı; arayüz 189/189; tür denetimi çıkış 0; uçtan uca (`npm run e2e`, kurulu Edge başsız, gerçek çekirdek) 10 senaryo geçti, 0 düştü; kalan süreç 0. Çıktılar `kanit/adim-uc/`.

Bozma denemeleri (`kanit/adim-uc/ork-uc-bozma.txt`):
- Bildirim komutu olay üretmez → `notification_hook_becomes_a_terminal_notify_event` kırmızı.
- Bildirim ayarı kapalıyken de olay üretir → aynı sınama kırmızı.
- Shift+Enter düz Enter gönderir → ilk koşuda 10/10 geçti. Kusur: uçtan uca sınama `ui/dist` içindeki eski derlemeyi deniyordu. Düzeltme (1e040547): düzenek arayüzü her koşuda kaynaktan derler. Yinelenen bozmada senaryo 4 ve 4b kırmızı; geri alınca 10/10.

Gerçek Claude Code 2.1.353 (Haiku, yayın derlemesi, port 47934):

| Kimlik | Satır | Ne yapıldı | Ne görüldü |
|---|---|---|---|
| C22 | Notification kancası | `agent.launch`; bir tur bittikten sonra 60 saniye beklendi | Orkestra'nın kanca dosyasında `Notification` → `orkestra notify-report` yazılı; `events.list {kind:"terminal.notify"}` 1 olay: `kind: hook`, `notification_type: idle_prompt`, `body: "Claude is waiting for your input"`, `terminal_id: 1` (`kanit/adim-uc/bildirim-olayi.json`) |

İzin sorusu bildirimi denenemedi: kullanıcının kendi ayarı düzenlemeyi ve denenen kabuk komutunu sormadan kabul ediyor. C21 (programın kendi terminal bildirimi) "çalışmıyor" kalır; Orkestra bildirimi kanca yolundan alır.

Gerçek yerel modelle ajan (4B Q4_K_S, port 47932): görüntü eki dosyaları model listesinde modelin eki olarak göründü (3 model, 0 sahipsiz ek); eki `local.use` ile seçme `not_a_model` hatası ve ait olduğu modelin adını verdi; ajan terminalinin başlığı "Orkestra ajanı · <model>"; ajan iki kabuk komutu çalıştırdı, ekranda ve oturum kaydında `CLIXML` 0, gerçek hata metni korundu; model kabuğu "PowerShell 5.1" diye doğru söyledi. Sonunda `orkestrad` 0, `llama-server` 0, kart 2.880 MB.

AC-031 için kalan: arayüzün Tauri penceresinde gözle kullanımı (uçtan uca sınama tarayıcıda geçti), izin sorusu bildirimi, Codex (kurulu değil), 36 "denenmedi" satır.
