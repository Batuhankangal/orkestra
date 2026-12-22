//! Durum izleme sınamalarının sayfaları (çerez, depolama, indirme, konsol, ağ, kayıt).
//! `raw(path)`: tam HTTP cevabı (başlıklar dahil) ya da `None` (sunucu diğer sayfalara bakar).
#![allow(dead_code)]

/// Sınamalardaki gizli değer: hiçbir varsayılan çıktıda geçmemeli.
pub const SECRET: &str = "GİZLİ-DEĞER-123";
/// İndirme dosyasının içeriği (baytlar birebir karşılaştırılır).
pub const DOWNLOAD_BODY: &str = "indirme-icerigi-ÇĞ-123\nikinci satır\n";

fn resp(status: &str, ctype: &str, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut v = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len()).into_bytes();
    v.extend_from_slice(body);
    v
}

fn html(title: &str, body: &str) -> Vec<u8> {
    let page = format!("<!doctype html><html lang=\"tr\"><head><meta charset=\"utf-8\"><title>{title}</title></head><body>{body}</body></html>");
    resp("200 OK", "text/html; charset=utf-8", "", page.as_bytes())
}

pub fn raw(path: &str) -> Option<Vec<u8>> {
    Some(match path {
        "/state/home" => html("Durum", "<h1>Durum sayfası</h1>"),
        "/state/dl" => html("İndirme", "<a id=dl href=\"/state/file.txt\">Raporu indir</a><a id=dl2 href=\"/state/file2.txt\">İkinci</a>"),
        "/state/file.txt" => resp("200 OK", "application/octet-stream", "Content-Disposition: attachment; filename=\"rapor.txt\"\r\n", DOWNLOAD_BODY.as_bytes()),
        "/state/file2.txt" => resp("200 OK", "application/octet-stream", "Content-Disposition: attachment; filename=\"ikinci.txt\"\r\n", b"ikinci dosya"),
        "/state/console" => html(
            "Konsol",
            "<h1>Konsol</h1><script>console.log('günlük-iletisi', 42);console.warn('uyarı-iletisi');console.error('hata-iletisi');setTimeout(function(){throw new Error('yakalanmamış-istisna');},50);</script>",
        ),
        "/state/net" => html(
            "Ağ",
            "<h1>Ağ</h1><script>window.go=function(){return Promise.all([fetch('/state/api/ok').then(function(r){return r.text()}),fetch('/state/api/yok',{method:'POST',body:'x'}).then(function(r){return r.status}),fetch('/state/api/big').then(function(r){return r.text()})]).then(function(a){return a.length});};</script>",
        ),
        "/state/api/ok" => resp("200 OK", "application/json", "", b"{\"ok\":true,\"kaynak\":\"gercek\"}"),
        "/state/api/big" => resp("200 OK", "text/plain; charset=utf-8", "", "a".repeat(5000).as_bytes()),
        "/state/api/bin" => resp("200 OK", "application/octet-stream", "", &[0u8, 1, 2, 255, 254, 253, 0, 128]),
        "/state/block" => html("Engel", "<h1>Engel</h1><script src=\"/state/blocked.js\" onerror=\"window.blockedFailed=true\"></script>"),
        "/state/blocked.js" => resp("200 OK", "application/javascript", "", b"window.blockedLoaded=true;"),
        "/state/route" => html(
            "Yönlendirme",
            "<h1>Yönlendirme</h1><script>window.load=function(){return fetch('/state/api/data').then(function(r){return r.status+'|'+r.headers.get('x-sahte')+'|'+r});};window.loadText=function(){return fetch('/state/api/data').then(function(r){return r.text()});};</script>",
        ),
        "/state/api/data" => resp("200 OK", "application/json", "", b"{\"kaynak\":\"gercek\"}"),
        "/state/rec" => html(
            "Kayıt",
            "<h1 id=h>Kayıt</h1><script>var n=0;setInterval(function(){n++;document.body.style.background='rgb('+(n*7%255)+','+(n*13%255)+',200)';document.getElementById('h').textContent='kare '+n;},30);</script>",
        ),
        _ => return None,
    })
}
