//! Eylem sınamalarının sayfaları (tıklama, form, iletişim kutusu, sürükle-bırak, gecikmeli içerik, iframe).
//! `page(path)`: `(içerik türü, gövde)` ya da `None`.
#![allow(dead_code)]

const LOG_JS: &str = "<script>window.__log=[];function log(s){window.__log.push(s);var l=document.getElementById('log');if(l)l.textContent+=s+'\\n';}</script>";

fn html(title: &str, body: &str) -> (&'static str, String) {
    (
        "text/html; charset=utf-8",
        format!("<!doctype html><html lang=\"tr\"><head><meta charset=\"utf-8\"><title>{title}</title></head><body>{LOG_JS}{body}</body></html>"),
    )
}

pub fn page(path: &str) -> Option<(&'static str, String)> {
    Some(match path {
        "/act-click" => html(
            "Tıklama",
            "<h1>Tıklama</h1>\
             <button id=b1 onclick=\"log('click:b1')\">Bir</button>\
             <button id=bdbl ondblclick=\"log('dblclick')\">Çift</button>\
             <div id=ctx oncontextmenu=\"log('context');return false\" style=\"width:120px;height:30px;background:#eee\">Sağ tık alanı</div>\
             <div id=aux onauxclick=\"log('aux:'+event.button)\" style=\"width:120px;height:30px;background:#ddd\">Orta tık alanı</div>\
             <button id=mod onclick=\"log('mod:'+event.ctrlKey+':'+event.shiftKey)\">Değiştirici</button>\
             <div id=hov onmouseover=\"log('hover')\" style=\"width:120px;height:30px;background:#cde\">Üzerime gel</div>\
             <a id=lnk href=\"/b\">Bağlantı</a>\
             <button id=yenile onclick=\"var o=document.getElementById('hedef');var n=document.createElement('button');n.id='hedef';n.textContent='Hedef';n.onclick=function(){log('click:YENI-hedef')};o.replaceWith(n);\">Yenile</button>\
             <button id=hedef onclick=\"log('click:eski-hedef')\">Hedef</button>\
             <div style=\"height:1800px\"></div>\
             <button id=alt onclick=\"log('click:alt')\">Aşağıdaki</button>",
        ),
        "/act-click2" => html("Tıklama 2", "<h1>İkinci</h1><button id=b1 onclick=\"log('click:b1-ikinci')\">Bir</button><button id=hedef onclick=\"log('click:hedef-ikinci')\">Hedef</button>"),
        "/act-sonuc" => html("Sonuç Sayfası", "<h1>Sonuç sayfası</h1><p id=q></p><script>document.getElementById('q').textContent=location.search</script>"),
        "/act-form" => html(
            "Form 20",
            "<script>window.__ev=[];window.__keys=[];\
             document.addEventListener('input',function(e){__ev.push('input:'+(e.target.id||e.target.name))},true);\
             document.addEventListener('change',function(e){__ev.push('change:'+(e.target.id||e.target.name))},true);\
             document.addEventListener('keydown',function(e){__keys.push(e.key+':'+(e.ctrlKey?'C':'')+(e.shiftKey?'S':''))},true);</script>\
             <h1>Kayıt formu</h1><form action=\"/act-sonuc\" method=\"get\">\
             <input id=t1 name=t1 aria-label=\"Metin 1\"><input id=t2 name=t2 aria-label=\"Metin 2\"><input id=t3 name=t3 aria-label=\"Metin 3\"><input id=t4 name=t4 aria-label=\"Metin 4\">\
             <input id=t5 name=t5 aria-label=\"Metin 5\"><input id=t6 name=t6 aria-label=\"Metin 6\"><input id=t7 name=t7 aria-label=\"Metin 7\"><input id=t8 name=t8 aria-label=\"Metin 8\">\
             <textarea id=ta name=ta aria-label=\"Not\"></textarea>\
             <input id=em name=em type=email aria-label=\"E-posta\"><input id=num name=num type=number aria-label=\"Sayı\"><input id=pw name=pw type=password aria-label=\"Parola\">\
             <input id=dt name=dt type=date aria-label=\"Tarih\"><input id=rg name=rg type=range min=0 max=100 aria-label=\"Aralık\">\
             <select id=sehir name=sehir aria-label=\"Şehir\"><option value=ank>Ankara</option><option value=izm>İzmir</option><option value=ist>İstanbul</option></select>\
             <select id=coklu name=coklu multiple aria-label=\"Çoklu\"><option value=a>Elma</option><option value=b>Armut</option><option value=c>Çilek</option></select>\
             <label><input type=checkbox id=c1 name=c1> Bir</label><label><input type=checkbox id=c2 name=c2 checked> İki</label>\
             <label><input type=radio id=r1 name=rd value=1> Radyo1</label><label><input type=radio id=r2 name=rd value=2> Radyo2</label><label><input type=radio id=r3 name=rd value=3> Radyo3</label>\
             <div id=ce contenteditable=true role=textbox aria-label=\"Zengin\"></div>\
             <input type=file id=dosya name=dosya aria-label=\"Dosya\" onchange=\"document.getElementById('dosyalar').textContent=Array.prototype.map.call(this.files,function(f){return f.name+':'+f.size}).join(',')\">\
             <input type=file id=coklud multiple aria-label=\"Çoklu dosya\">\
             <span id=dosyalar></span><button id=gonder type=submit>Gönder</button></form><button id=pasif disabled>Pasif</button>",
        ),
        "/act-dialog" => html(
            "İletişim kutuları",
            "<button id=al onclick=\"alert('Merhaba iletişim');log('alert-sonrasi')\">Uyar</button>\
             <button id=cf onclick=\"var r=confirm('Emin misin?');log('confirm:'+r)\">Onay</button>\
             <button id=pr onclick=\"var r=prompt('Adın?','varsayılan');log('prompt:'+r)\">Sor</button>\
             <button id=gec onclick=\"setTimeout(function(){alert('Gecikmeli');log('gecikmeli-sonrasi')},200)\">Gecikmeli</button>\
             <button id=bu onclick=\"window.onbeforeunload=function(e){e.preventDefault();e.returnValue='';return ''};log('bu-hazir')\">Çıkış korumasını aç</button>\
             <a id=cik href=\"/b\">Çık</a>",
        ),
        "/act-drag" => html(
            "Sürükle",
            "<div id=src draggable=true ondragstart=\"event.dataTransfer.setData('text/plain','kutu-1')\" style=\"position:absolute;left:20px;top:60px;width:80px;height:40px;background:#9cf\">Sürükle</div>\
             <div id=zone ondragover=\"event.preventDefault()\" ondrop=\"event.preventDefault();document.getElementById('sonuc').textContent='birakildi:'+event.dataTransfer.getData('text/plain')\" style=\"position:absolute;left:300px;top:60px;width:150px;height:80px;background:#fc9\">Bırakma alanı</div>\
             <div id=knob style=\"position:absolute;left:20px;top:200px;width:40px;height:40px;background:#6c6;user-select:none\">Tut</div>\
             <div id=hedef2 style=\"position:absolute;left:300px;top:200px;width:100px;height:60px;background:#ccc\">Hedef</div>\
             <p id=sonuc style=\"position:absolute;top:320px\"></p>\
             <script>var k=document.getElementById('knob'),dr=false;window.__mouse='yok';\
             k.addEventListener('mousedown',function(e){dr=true;window.__mouse='down'});\
             document.addEventListener('mousemove',function(e){if(dr){k.style.left=(e.clientX-20)+'px';k.style.top=(e.clientY-20)+'px';}});\
             document.addEventListener('mouseup',function(e){if(dr){dr=false;window.__mouse='up@'+Math.round(e.clientX)+','+Math.round(e.clientY);}});</script>",
        ),
        "/act-delay" => html(
            "Gecikmeli",
            "<h1>Gecikmeli</h1><p id=durum>bekleniyor</p><div id=gecici>Geçici metin</div>\
             <script>setTimeout(function(){var b=document.createElement('button');b.id='gelen';b.textContent='Gelen düğme';document.body.appendChild(b);document.getElementById('durum').textContent='hazır-metin';},600);\
             setTimeout(function(){document.getElementById('gecici').remove();},900);\
             setTimeout(function(){var s=document.createElement('div');s.id='gizli';s.style.display='none';s.textContent='gizli içerik';document.body.appendChild(s);setTimeout(function(){s.style.display='block'},500)},200);</script>",
        ),
        "/act-redirect" => html("Yönlendirme", "<h1>Yönlendirme</h1><script>setTimeout(function(){location.href='/act-sonuc?x=1'},500)</script>"),
        "/act-push" => html("Pushstate", "<h1>Push</h1><script>setTimeout(function(){history.pushState({}, '', '/act-pushed')},400)</script>"),
        "/act-frame" => html("Çerçeveli", "<h1>Çerçeveli</h1><button id=dis onclick=\"log('dis')\">Dış Düğme</button><iframe id=cf src=\"/act-inner\" width=300 height=120></iframe>"),
        "/act-inner" => html(
            "İç çerçeve",
            "<button id=ic onclick=\"var n=document.getElementById('n');n.textContent=(+n.textContent)+1\">İç Düğme</button><span id=n>0</span>",
        ),
        "/act-scroll" => html(
            "Kaydırma",
            "<h1>Kaydırma</h1><div id=kutu style=\"height:100px;width:200px;overflow:auto\"><div style=\"height:1000px\">iç içerik</div></div><div style=\"height:3000px\"></div><p id=alt>Alt paragraf</p>",
        ),
        _ => return None,
    })
}
