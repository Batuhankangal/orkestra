# Orkestra

[English](README.en.md)

Windows için yapay zekâ çalışma ortamı: projelerin, gerçek terminallerin, çalışma kopyaların ve ajan programların tek yerde. Orkestra, `claude`, `codex` ve `gemini` gibi resmî programları senin kendi hesabınla açar; kimlik bilgini okumaz ve taşımaz.

![Orkestra ana ekranı](docs/gorsel/ana-ekran.png)

> Durum: 0.1.0, erken sürüm. Yalnız Windows'ta denendi. Codex ve Gemini tanımları gerçek programla henüz denenmedi.

## Ne yapar

- **Terminaller ve projeler:** Her ajan gerçek bir Windows terminalinde çalışır. Pencere kapansa da çekirdek ve terminaller sürer.
- **Ajan ağacı ve yardımcılar:** Ana oturum, yardımcılar ve alt ajanlar tek listede görünür; durum, süre ve kalan hak izlenir.
- **Ortak karar:** Modeller bir soruyu tartışır, kod farkını birlikte inceler, bir oturumu ikinci bir model izler.
- **Yerel modeller:** Motoru ve modeli Orkestra indirir, modeli bu bilgisayarda çalıştırır.
- **Bilgisayar ve tarayıcı kontrolü, zamanlanmış işler, web araması.**
- **Görsel ve PDF:** Görseli cümleyle düzenler, PDF okur ve düzenler; işlem bu bilgisayarda yapılır.
- **Telefon:** Eşlenen telefon aynı arayüzü açar.

Yeni kurulumda yalnız çekirdek özellikler açıktır. Öbür her özellik tek anahtarla açılır.

Her özellik **komut defterinde** kayıtlıdır. Ekrandaki düğme, komut satırı, telefon ve ajan aynı komutu çağırır; ajan bir özelliği kendisi arayıp bulabilir ve çalıştırabilir.

## Kurulum

Henüz yayımlanmış bir sürüm yok; kurulum dosyası kaynaktan üretilir (aşağıda). Üretilen `Orkestra_<sürüm>_x64-setup.exe` yönetici izni istemez. Dosya kod imzası taşımadığı için Windows ilk açılışta uyarı gösterebilir.

Veriler `%APPDATA%\Orkestra` klasöründe durur (`ORKESTRA_HOME` ile değişir). Kaldırma verileri bırakır; yalnız "uygulama verisini sil" kutusu işaretlenirse siler.

## Kaynaktan derleme

Gerekenler: Rust (MSVC araç zinciri, Microsoft C++ derleme araçları ve Windows SDK), Node.js 24, Git. Windows SDK'daki `rc.exe` PATH'te değilse `RC` ortam değişkenine tam yolunu yaz.

```powershell
cd ui; npm ci; cd ..
node scripts/paket.mjs --kuru    # adımları gösterir, bir şey yazmaz
node scripts/paket.mjs           # 8 programı derler, kurulum dosyasını target/release/bundle/nsis/ altına yazar
```

## Komut satırı

```powershell
orkestra search "yazı boyutu"     # komut ve ayar ara (Türkçe ya da İngilizce)
orkestra describe terminal.font_size
orkestra run settings.set --json '{"key":"terminal.font_size","value":16}'
orkestra run settings.undo        # son değişikliği geri al
orkestra guide                    # çalışan sürümden üretilen rehber
```

Bütün örnekler: [docs/KULLANIM.md](docs/KULLANIM.md).

## Geliştirme

```powershell
cd ui; npm ci; npm run build; cd ..   # önce arayüz: bir çekirdek sınaması onu yükler
cargo test --workspace            # canlıya bağlanmaz
cd ui; npx vitest run             # arayüz sınamaları
npm run e2e                       # gerçek çekirdek ve Edge ile uçtan uca
```

Hata ve öneri için GitHub Issues kullanılır.

| Klasör | İçerik |
|---|---|
| `crates/` | Rust çekirdeği `orkestrad`, komut satırı `orkestra` ve yardımcı programlar |
| `ui/` | Arayüz (React, Vite, xterm.js) |
| `desktop/` | Pencere (Tauri 2) ve kurucu ayarı |
| `agents/` | Ajan programı tanımları; yeni program için yeni bir `.toml` yeter |
| `scripts/` | Paket ve lisans listesi üretimi |
| `docs/` | [Mimari](docs/MIMARI.md), [protokol](docs/PROTOKOL.md), [kullanım](docs/KULLANIM.md) |

## Lisans

[MIT](LICENSE). Üçüncü taraf bildirimleri kurulum klasöründeki `LISANSLAR.txt` dosyasında ve uygulamanın "Lisanslar" bölümündedir. Orkestra'nın indirdiği motorlar ve modeller kendi lisanslarını taşır.
