# Orkestra çekirdek protokolü (sözleşme, 19.12.2026)

Bu dosya çekirdek (`orkestrad`) ile istemciler (arayüz, komut satırı, pencere, ajan kapısı) arasındaki sözleşmedir. Yapı kararları `MIMARI.md` dosyasındadır.

## 1. Veri klasörü
- Klasör: `ORKESTRA_HOME` ortam değişkeni varsa o klasör; yoksa `%APPDATA%/Orkestra/`.
- `orkestra.db`: SQLite (ayarlar, ayar geçmişi, olay kaydı, projeler, terminal kayıtları).
- `token`: 64 onaltılık karakterlik belirteç (tek satır, sonda satır sonu yok). Çekirdek ilk açılışta üretir.
- `daemon.lock`: çekirdek çalışırken dosyayı özel kilitle tutar. İkinci çekirdek kilidi alamaz ve çıkış 3 ile kapanır.
- `daemon.json`: `{"pid": 1234, "port": 47317, "version": "0.1.0", "started_at": "2026-12-19T07:05:00Z"}`. Çekirdek dinlemeye başlayınca yazar, kapanırken siler.
- Port: `ORKESTRA_PORT` ortam değişkeni (0 = rastgele boş port); yoksa 47317; 47317 doluysa rastgele boş port. Adres her zaman `127.0.0.1`.

## 2. HTTP
- `POST /v1/invoke` · başlık `Authorization: Bearer <token>` · gövde `{"id": "settings.get", "params": {...}, "actor": "user:cli"}`.
- Cevap her zaman HTTP 200 ve JSON: başarıda `{"ok": true, "result": <değer>}`; hatada `{"ok": false, "error": {"code": "<kod>", "message": "<metin>"}}`. Belirteç yanlışsa HTTP 401.
- `actor` biçimi: `user:desktop` · `user:phone` · `user:cli` · `agent:<oturum>`. Başka biçim `bad_actor` hatası verir.
- Hata kodları: `unknown_command`, `bad_params`, `not_found`, `approval_required`, `denied`, `conflict`, `internal`, `bad_actor`.
- `GET /` ve öbür yollar: yapılmış arayüz (`ui/dist`). Arayüz klasörü `ORKESTRA_UI_DIR` ortam değişkeninden, yoksa çekirdek programının yanındaki `ui/` klasöründen, yoksa depodaki `ui/dist` klasöründen okunur.

## 3. WebSocket
- `GET /v1/ws?token=<token>&actor=user:desktop` (tarayıcı başlık koyamadığı için belirteç sorgudadır).
- İstemciden metin çerçeve: `{"type": "invoke", "req": 7, "id": "terminal.open", "params": {...}}`.
- Çekirdekten metin çerçeve:
  - `{"type": "result", "req": 7, "ok": true, "result": ...}` ya da `{"type": "result", "req": 7, "ok": false, "error": {"code": ..., "message": ...}}`
  - `{"type": "event", "event": {"kind": "settings.changed", "at": "...", "data": {...}}}` (yalnız `events.subscribe` komutundan sonra)
- Terminal veri akışı ikili çerçevedir: ilk 4 bayt terminal numarası (u32, küçük uçlu, little-endian), kalan baytlar veridir.
  - Çekirdekten istemciye: terminal çıktısı. `terminal.attach` sonucu gönderildikten hemen sonra ilk ikili çerçeve tamponun tamamıdır (yeniden çizim için), sonra canlı veri gelir.
  - İstemciden çekirdeğe: klavye girdisi. Yalnız bu bağlantının `terminal.attach` ile bağlandığı terminale yazılır; öbür çerçeve yok sayılır. Girdi olay kaydına yazılmaz.
- `terminal.detach` ya da bağlantının kapanması akışı bırakır; terminal çalışmayı sürdürür.

## 4. Olaylar (`kind` değerleri)
- `command.invoked` `{id, actor, ok}` · `settings.changed` `{key, scope, scope_id, old, new, actor}` · `terminal.opened` `{terminal}` · `terminal.exited` `{terminal_id, exit_code}` · `terminal.closed` `{terminal_id}` · `terminal.renamed` `{terminal_id, title}` · `project.changed` `{}` · `agent.status` `{terminal_id, status}` · `approval.requested` `{approval_id, command_id, actor, params}` · `approval.resolved` `{approval_id, approved}`.

## 5. Arayüz kuralı (defter sınaması b)
- Arayüz çekirdeği yalnız `invoke("<komut.id>", params)` biçiminde çağırır; komut adı kaynakta düz metin olarak yazılır (`"..."` ya da `'...'`).
- `cargo test --workspace` içindeki sınama `ui/src` altındaki bütün `invoke(` çağrılarını tarar. Defterde olmayan ad ya da düz metin olmayan ad kırmızı verir.

## 6. Arayüze belirteç ulaştırma
- Pencere ve `orkestra open` komutu arayüzü `http://127.0.0.1:<port>/#token=<token>` adresiyle açar.
- Arayüz belirteci adres parçasından okur, `sessionStorage` içine yazar ve adres çubuğundan siler.

## 7. Ajan kapısı (`orkestra mcp`)
- Standart giriş ve çıkış üzerinden MCP (JSON-RPC 2.0, satır başına bir ileti).
- Dört araç: `orkestra_search(query)`, `orkestra_describe(id)`, `orkestra_invoke(id, params)`, `orkestra_guide(topic?)`.
- Ajan kapısı çekirdeğe HTTP ile bağlanır; `actor` değeri `agent:<ORKESTRA_SESSION ya da mcp-<pid>>` olur.
