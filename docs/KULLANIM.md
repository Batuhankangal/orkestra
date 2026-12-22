# Orkestra kullanımı

Kurulum ve tanıtım kökteki `README.md` dosyasındadır. Yapı kararları `MIMARI.md`, çekirdek protokolü `PROTOKOL.md`.

## Komut satırı

Orkestra'nın her özelliği komut defterinde kayıtlı bir komuttur. Ekran, komut satırı ve ajan aynı komutu çağırır.

```powershell
orkestra search "yazı boyutu"                 # komut ve ayar ara (Türkçe ya da İngilizce)
orkestra search "yazı boyutu" --json
orkestra describe terminal.font_size          # kaydın tamamı
orkestra run settings.set --json '{"key":"terminal.font_size","value":16}'
orkestra run settings.undo                    # son değişikliği geri al
orkestra guide                                # çalışan sürümden üretilen rehber
orkestra guide terminal
orkestra status                               # app.info
orkestra open                                 # arayüzü tarayıcıda aç
```

Yardımcı oturum ve kota (adım 2):

```powershell
orkestra run helper.start --json '{"name":"arastirma","brief":"C:/is/brif.md","tier":"orta","eta_min":30}'
orkestra run helper.list                      # kartlar: şef, model, durum, süre, kaynak
orkestra run helper.result --json '{"name":"arastirma"}'
orkestra run helper.stop --json '{"name":"arastirma","confirm":true}'
orkestra run settings.set --json '{"key":"agents.max_running","value":6}'
orkestra run usage.read                       # durum satırının son bildirdiği kota
```

Kota bildirimi için durum satırı betiğinin bağlanması: `GECIS.md` bölüm 5.

Kalan pay eşiği, devir, haber ve ortak donanım (adım 3):

```powershell
orkestra run settings.set --json '{"key":"handover.chain","value":"codex, gemini"}'   # yedek hedef sırası
orkestra run settings.set --json '{"key":"usage.stop_remaining_percent","value":8}'
orkestra run helper.handover --json '{"name":"arastirma","target":"codex","confirm":true}'   # devir anahtarı kapalıyken de çalışır
orkestra run usage.limit_clear --json '{"program":"claude"}'   # sınır durumunu elle kaldır
orkestra run notice.list                     # eşik, devir, devir olmadı, donanım farkı
orkestra run notice.close --json '{"all":true}'
orkestra run kit.status                      # ortak donanım: her programda aynı mı (yalnız okur)
orkestra run kit.sync --json '{"program":"codex","confirm":true}'   # önce yedek, yedeğin yolunu döner
orkestra run kit.sync --json '{"confirm":true}'                     # kurucu komut tanımlıysa: bütün programlar, tek çalıştırma
orkestra run kit.restore --json '{"backup":"codex-2026-12-19T18-00-00-000Z","confirm":true}'
```

Donanım dosyasının örneği `donanim.ornek.toml`; kendi dosyan `%APPDATA%/Orkestra/donanim.toml`. Klasör ağacı kalemi `include` desen listesi taşımak zorundadır; ayar dosyası gibi JSON dosyaları `compare = "json_keys"` ile yalnız listelenen anahtar yollarıyla karşılaştırılır. Kota bildirimi yalnız kullanıcıdan ya da o programın kendi ajan terminalinden kabul edilir. Eşik ve devir kuralları: `MIMARI.md` bölüm 5 ve 7a–7d.

Yardımcının izni ajan tanımındadır (`agents/claude.toml`, `[helper.permission_args]`): `helper.start` o anki `permissions.mode` kademesini programın kendi izin kipine çevirir; görev metninin ve sonuç dosyasının klasörü yardımcıya izinli klasör olarak verilir. `denetimli`, `duzenleme-serbest` ve `otomatik` kademelerde yardımcının izin soruları Orkestra'nın onay listesine düşer. Yardımcı çıkış 0 ile bitip sonuç dosyasını kendisi yazmadıysa kart `done_no_result` (arayüzde "bitti, sonuç yazmadı") gösterir.

Çağıran kimliği: ajan çağrısının açtığı ya da içine yazdığı terminal ajan soyundan sayılır (`terminal.list` ve `terminal.identity` çıktısında `agent_lineage`); o terminalin içinden gelen her çağrı ajan kurallarına uyar. Çekirdek çağıranın sürecini bulamazsa geri alınamaz komut ve izin kademesini gevşetme onaya düşer (`MIMARI.md` bölüm 5).

## Ajan kapısı (MCP)

`orkestra mcp` dört araç sunar: `orkestra_search`, `orkestra_describe`, `orkestra_invoke`, `orkestra_guide`. Ajan isteği kendi sözcükleriyle arar, kaydı okur ve çağırır. Beşinci araç `orkestra_permission` ajan için değil programın kendisi içindir: `claude --permission-prompt-tool` izin sorularını oraya gönderir ve soru onay listesine düşer.

Orkestra'nın içinde `agent.launch` ile açılan `claude` ajan kapısını kendiliğinden alır: çekirdek `claude` programına `--mcp-config "%APPDATA%/Orkestra/mcp-orkestra.json"` verir; kullanıcının kendi `claude` ayar dosyası değişmez. Bağlantıyı `agents.claude.connect_orkestra` ayarı açar ve kapatır (varsayılan açık).

Orkestra dışında açılan `claude` için elle bağlantının biçimi `claude mcp --help` çıktısındadır (sürüm 2.1.349): `add [options] <name> <commandOrUrl> [args...]`. Ad `orkestra`, program `orkestra.exe`, argüman `mcp` olur. Önceki sürümdeki kapsam seçeneği bu turda doğrulanmadı; doğrulanmayan satır belgeden çıkarıldı.

Ajan programları veri dosyasıdır: `agents/claude.toml`, `agents/codex.toml`, `agents/gemini.toml`. Yeni program eklemek için yeni bir `.toml` dosyası yeter.

## Telefon ve uzak erişim

Çekirdek varsayılan olarak yalnız bu bilgisayardan (127.0.0.1) bağlantı kabul eder. Eşleşen telefon tam yetkilidir: bilgisayardaki kullanıcının yaptığı her şeyi yapar.

1. Uzak erişimi açma ve telefonu eşleme (tek adım): arayüzde Ayarlar → "Telefon ve cihazlar" bölümünde adres seç ve "Eşle" de. Komut satırında:
   ```powershell
   orkestra run remote.status                         # "candidates": bu bilgisayarın adresleri
   orkestra run device.pair.start --json '{"address":"192.168.1.20"}'
   ```
   Çıktıdaki `url` adresini telefonda aç, `code` kodunu gir. Kod 5 dakika geçerlidir; 5 yanlış denemede iptal olur. İlk dinlemede Windows güvenlik duvarı izin sorabilir.
2. Ana ekrana ekleme: iPhone'da Safari'de Paylaş → "Ana Ekrana Ekle". Eşlemeyi ana ekrandaki uygulamanın içinde yap (Safari ile ana ekran uygulaması aynı depoyu paylaşmayabilir).
3. Cihazlar: `orkestra run device.list`; ad verme `device.rename`; iptal `orkestra run device.revoke --json '{"device_id":"...","confirm":true}'`.
4. Dar kapsam (isteğe bağlı): `device.pair.start --json '{"scope":"gor"}'` (yalnız okur) ya da `"onayla"` (okur, onay verir, haberi kapatır).
5. Ev ağı dışından bağlantı: kendi kurduğun özel ağ uygulamasının (ör. Tailscale) adresini `remote.address` olarak seç. Orkestra araya sunucu koymaz, modem ayarı istemez.

### Telegram bağlayıcısı

```powershell
orkestra telegram setup --chat-id <sohbet kimliği>   # sonra bot anahtarını yapıştır ve Enter'a bas
orkestra run telegram.status
orkestra telegram forget          # kapatır, cihazı iptal eder, anahtarları siler
```

Anahtar komut satırına argüman olarak yazılmaz (komut geçmişine düşmesin diye). Bot anahtarı Windows kimlik deposunda durur (Denetim Masası → Kimlik Bilgileri Yöneticisi → `Orkestra/telegram-bot`); ayar deposuna ve günlüğe yazılmaz. Bağlayıcı haberleri ve onay isteklerini (Onayla/Reddet düğmeleriyle) kayıtlı sohbete gönderir; `/durum`, `/onaylar`, `/kod` komutlarını cevaplar; düz mesajı Han terminaline yazar (`telegram.forward_to_chef` ile kapanır, hedef `telegram.chef_terminal`). Başka sohbetten gelen mesaj işlenmez.

### Oturum açılışında başlama

`orkestra run app.autostart.enable` çekirdeği Windows oturum açılış kaydına yazar; `app.autostart.disable` siler, `app.autostart.status` okur. Pencere kapansa da çekirdek ve terminaller çalışmaya devam eder (tepsi simgesinden kapatılır).

## İlk kurulum: tek program, özellikler, hazır düzen

Yeni kurulumda yalnız çekirdek açıktır: projeler, terminaller, ajan açma, onay, ajan ağacı, ayarlar. Öbür her özellik tek anahtarla açılır ve kapalıyken görünmez, iş yapmaz.

Tek program yeter. Orkestra kurulu programı yoldan bulur; `agent.default_program` ve `han.program` boşsa ilk kurulu program kullanılır. Hiç program yoksa ajan açma, tanımdaki kurulum adresini söyler.

```powershell
orkestra run agent.programs                 # tanımlı programlar: kurulu mu, yolu, sürümü, kurulum adresi
orkestra run feature.list                   # 12 özellik: açık mı, ne işe yarar, neye ihtiyaç duyar
orkestra run feature.enable --json '{"name":"debate"}'     # yeniden başlatma gerekmez
orkestra run feature.disable --json '{"name":"debate"}'    # çalışan tartışma durur, kayıtlar kalır
```

Kapalı özelliğin komutu `feature_off` hatası verir ve özelliği açan komutu yazar. Arayüzde aynı iş kenar çubuğundaki "Özellikler" ekranındadır: her satırda ad, tek cümle ve anahtar, üstte hazır düzen seçimi.

Hazır düzen bir grup özelliği tek komutla kurar; önce neyin değişeceğini gösterir, geri alınır:

```powershell
orkestra run preset.show --json '{"name":"tek-program"}'   # değişecekler ve atlananlar (nedeniyle)
orkestra run preset.apply --json '{"name":"tek-program"}'  # sade | tek-program | cok-model | kendi düzeniniz
orkestra run preset.undo                                   # son uygulamayı geri alır
orkestra run preset.save --json '{"name":"benim"}'         # bugünkü anahtarları kendi düzeniniz olarak saklar
```

`tek-program` tartışma, inceleme ve danışmanı aynı programın ayrı oturumlarıyla açar. Yalnız yedek programa devir (`handover`) ikinci bir program ya da hesap ister; yoksa açılmaz ve nedenini söyler.

Sade açılış: `plain` programı Orkestra'nın hiçbir eki olmadan açar (yalnız program ve sizin bayraklarınız; o oturum Orkestra'dan sürdürülemez). `extra_args` kendi bayraklarınızı sırasını ve tırnaklarını bozmadan geçirir. Orkestra'nın eklediği her şey (`launch_additions`) sonuçta ve kartta, kapatma yoluyla birlikte listelenir; Orkestra bağlantısı `agents.<program>.connect_orkestra`, bildirim kancaları `agents.<program>.child_hooks` ile ayrı ayrı kapanır.

```powershell
orkestra run agent.launch --json '{"plain":true,"extra_args":["--chrome"]}'
orkestra run agent.features --json '{"program":"claude","status":"calismiyor"}'   # program özellik listesi ve durumu
```

Terminal: Shift+Enter programa ESC CR olarak gider (program genişletilmiş tuş isterse ESC[13;2u); ayraçlı yapıştırma, pano dizisi (OSC 52), bağlantılar, dosya sürükleme, zil ve bildirim dizileri (OSC 9, OSC 777; ayar `terminal.notifications`), başlık ve durum dizisi (OSC 7501) çalışır. Orkestra'nın kendi kısayolları terminal odaktayken programın tuşunu yutmaz (istisnalar `ui.shortcut_exceptions`, varsayılan boş).

## Yerel modeller ve Orkestra ajanı

Kapalı gelir. Açınca Orkestra çalıştırma motorunu (llama.cpp `llama-server`) ve model dosyasını kendisi indirir, modeli bu bilgisayarda yalnız 127.0.0.1 üzerinde çalıştırır ve o modelle kod işi yapan kendi ajanını terminalde açar. Ayrı program kurmanız gerekmez; bulut hesabı ve giriş yoktur.

```powershell
orkestra run feature.enable --json '{"name":"local_models"}'
orkestra run local.engine.status                    # önerilen motor paketi (ekran kartına göre) ve kurulu sürümler
orkestra run local.engine.update                    # önerilen paketi indirir ve kurar; eski sürüm kalır
orkestra run local.list                             # katalog, bu bilgisayardaki dosyalar (LM Studio dahil), uçlar
orkestra run local.pull --json '{"model":"gpt-oss-20b-q4_k_m"}'          # indirir; yarım kalırsa aynı komut sürdürür
orkestra run local.pull --json '{"repo":"unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF","file":"Qwen3-Coder-30B-A3B-Instruct-UD-Q3_K_XL.gguf"}'
orkestra run local.use --json '{"model":"gpt-oss-20b-q4_k_m"}'           # ya da {"path":"D:/modeller/x.gguf"}
orkestra run local.start                            # motoru başlatır (ajan bunu kendisi de çağırır)
orkestra run agent.launch --json '{"program":"orkestra"}'                # Orkestra ajanını terminalde açar
orkestra run local.stop                             # motoru kapatır; boşta local.idle_minutes (10) sonra kendisi kapanır
```

- LM Studio'da indirilmiş bir model varsa yeniden indirilmez; Orkestra o klasöre yazmaz ve oradaki dosyayı silmez (`local.lmstudio_dir`, `-` taramayı kapatır).
- Kendi sunucunuz (LM Studio, Ollama ya da başka OpenAI uyumlu uç) varsa motor indirmeden onu kullanın: `orkestra run local.endpoints --json '{"action":"add","name":"lms","url":"http://127.0.0.1:1234/v1","model":"qwen"}'`, sonra `local.use --json '{"endpoint":"lms"}'`.
- Kart belleğine sığmayan model yüklenmez; öneri gelir (`local.context` ile küçük pencere ya da `force`). Sessiz kip açıkken listedeki program çalışıyorsa model yüklenmez.
- Hugging Face erişim anahtarı gerekirse yalnız `HF_TOKEN` ortam değişkeniyle verilir; Orkestra saklamaz.
- Ajanın her yazma, düzenleme ve kabuk çağrısı onay kapısından geçer (`permissions.mode`; `denetimli` her yazmayı sorar). Ajan tek görevle de koşar: `orkestra-agent --prompt "..."`. Düzenleme ölçümü `orkestra-agent bench --dir <klasör>` gerçek modeli yorar; yalnız istediğinizde koşun.
- Arayüzde aynı iş kenar çubuğundaki "Yerel modeller" ekranındadır.

## Ajan ağacı

Sol liste ajan ağacıdır: en üstte Han, altında projeler ve her projede çalışan oturumlar, yardımcılar ve alt ajanlar. Aynı bilgi `orkestra run tree.show` ile okunur. Han'ı açma: `orkestra run han.open` (ayarlar `han.*`).

## Ortak karar ve denetim

Arayüzde "Karar" sayfası üç sekme taşır: Odalar, Tartışmalar, İncelemeler. Danışman, izlenen oturumun ayrıntı panelinden bağlanır. Aynı işler komut satırından:

Tartışma açma (üyeler aynı anda başlar; önce herkes ötekini görmeden görüş yazar, sonra itiraz turu, sonra karar belgesi):

```powershell
orkestra run debate.start --json '{"question":"Önbellek mi, yeniden hesap mı?","members":[{"program":"claude","model":"opus"},{"program":"codex"}]}'
orkestra run debate.show --json '{"debate_id":"d-..."}'      # aşama, görüşler, itirazlar, karar
orkestra run debate.decide --json '{"debate_id":"d-...","decision":"...","rationale":"...","agreed":[],"divergent":[],"rejected":[]}'
orkestra run debate.stop --json '{"debate_id":"d-..."}'
```

İnceleme (fark parçalara bölünür, her parçaya iki salt okur inceleyici gider):

```powershell
orkestra run review.start --json '{"path":"C:/depo","base":"main"}'
orkestra run review.show --json '{"review_id":"r-..."}'      # önem sayıları, ayrışan bulgular, "bulgu yok" / "cevap yok"
orkestra run debate.start --json '{"from_review":{"review_id":"r-...","group_id":"g1"}}'   # ayrışan bulguyu tartışmaya aç
```

Danışman bağlama (çalışan bir oturumu ikinci bir model izler; kaygı ve engel notları oturumun girdisine düşer):

```powershell
orkestra run advisor.attach --json '{"terminal_id":3,"program":"claude","model":"opus"}'
orkestra run advisor.list
orkestra run advisor.detach --json '{"advisor_id":"adv-..."}'
```

Oda: `room.open`, `room.post`, `room.read`. Kısıtlı klasör: `orkestra run settings.set --json '{"key":"permission.restricted_folders","value":"C:/gizli"}'` (varsayılan boş; ajanın bu klasöre her dokunuşu onay ister).

## Sınama

```powershell
cargo test --workspace     # canlıya bağlanmaz; gerçek ConPTY terminalleri açar ve kapatır
cd ui; npm test            # canlıya bağlanmaz
```

Defter kuralları (`MIMARI.md` §3 kural 3) sınamadadır:
- (a) her kaydın bütün alanları dolu: `crates/orkestra-core/tests/registry_rules.rs`
- (b) `ui/src` içindeki her `invoke("…")` kimliği defterde var: aynı dosya
- (c) defterdeki her komut en az bir sınamada başarıyla çağrılıyor: `crates/orkestra-daemon/tests/daemon.rs` (`registry_coverage`, çekirdeğin olay kaydından okur)

### Uçtan uca arayüz sınaması

```powershell
cd ui; npm install; npm run build   # ui/dist
cd ui; npm run e2e                  # olağan `npm test` koşusuna girmez
```

`npm run e2e` (`ui/e2e/run.mjs`) şunları yapar: `League of Legends.exe` ya da `LeagueClient.exe` açıksa hiçbir şey koşmaz ve "oyun açıktı, koşmadı" yazar. Değilse hata ayıklama derlemesini yapar (`cargo build -p orkestra-daemon -p orkestra-cli -j 4`; atlamak için `E2E_NO_BUILD=1`), çekirdeği boş veri klasörüyle, boş bir portta, yalnız 127.0.0.1'de başlatır ve bilgisayarda kurulu Edge'i başsız açar (tarayıcı indirilmez; sürücü kitaplığı `playwright-core` yalnız `ui/` içinde geliştirme bağımlılığıdır). Arayüzü çekirdeğin kendi sunduğu adresten açar. Terminallerde `orkestra-vekil.exe` çalışır: aldığı her baytı dosyaya yazar, sınama bu baytları beklenen dizilerle karşılaştırır. Ajan ağacı için vekil, geçici bir ajan tanımıyla (depodaki `agents/` klasörüne yazılmaz) ajan olarak açılır. `app.open_url` çağrısı yakalanır, gerçek tarayıcı açılmaz. Bitince çekirdek ve tarayıcı kapanır; son satır kalan süreç sayısını yazar (beklenen 0). `E2E_ONLY=<ad parçası>` tek senaryoyu koşar.

## Ölçüm

`powershell -NoProfile -ExecutionPolicy Bypass -File olcum/olc.ps1` — soğuk açılış, çekirdek boşta, çekirdek ve pencere 3 terminalle, aynı dakikada Orca. Sonuçlar `olcum/` altındadır.
