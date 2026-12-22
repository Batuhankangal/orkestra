"""Sınama PDF'lerini üretir (crates/orkestra-media/tests/data/*.pdf). Çalıştırma (depo kökünden):

    python -P -E crates/orkestra-media/tests/data/uret/uret.py crates/orkestra-media/tests/data

PDF'ler elle yazılır (reportlab ve pypdf bu bilgisayarda kurulu değil; kurulum yapılmadı). Yazı tipi gömülmez:
standart Helvetica + WinAnsiEncoding, Türkçe harfler `/Differences` ile glif adına bağlanır (gbreve, scedilla,
dotlessi, Idotaccent ...). Böylece dosyalar küçük kalır ve ürünün kullandığı Pdfium'dan bağımsız üretilir.
Taranmış sayfa: Pillow ile çizilmiş JPEG görüntü (metin katmanı yok). Çıktı her koşuda aynı baytları verir.
"""

import io
import sys
from pathlib import Path

# Türkçe harflerin kodu: WinAnsi'de olanlar (ç Ç ö Ö ü Ü) cp1252, olmayanlar 0x80..0x85'e konur.
EXTRA = {"ğ": 0x80, "Ğ": 0x81, "ş": 0x82, "Ş": 0x83, "ı": 0x84, "İ": 0x85}
DIFF = "[128 /gbreve /Gbreve /scedilla /Scedilla /dotlessi /Idotaccent]"


def enc(text: str) -> bytes:
    out = bytearray()
    for ch in text:
        if ch in EXTRA:
            out.append(EXTRA[ch])
        else:
            out += ch.encode("cp1252")
    # PDF dizgesi: ( ) \ kaçırılır.
    return b"(" + bytes(out).replace(b"\\", b"\\\\").replace(b"(", b"\\(").replace(b")", b"\\)") + b")"


def utf16(text: str) -> bytes:
    return b"<FEFF" + text.encode("utf-16-be").hex().upper().encode() + b">"


class Pdf:
    def __init__(self):
        self.objs = []  # bayt gövdeleri; numara = sıra + 1

    def add(self, body: bytes) -> int:
        self.objs.append(body)
        return len(self.objs)

    def reserve(self) -> int:
        self.objs.append(None)
        return len(self.objs)

    def set(self, n: int, body: bytes):
        self.objs[n - 1] = body

    def stream(self, data: bytes, extra: bytes = b"") -> int:
        return self.add(b"<< /Length %d %s>>\nstream\n" % (len(data), extra) + data + b"\nendstream")

    def write(self, path: Path, root: int, info: int | None = None):
        out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offs = []
        for i, body in enumerate(self.objs, 1):
            offs.append(len(out))
            out += b"%d 0 obj\n" % i + body + b"\nendobj\n"
        x = len(out)
        out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(self.objs) + 1)
        for o in offs:
            out += b"%010d 00000 n \n" % o
        tr = b"<< /Size %d /Root %d 0 R" % (len(self.objs) + 1, root)
        if info:
            tr += b" /Info %d 0 R" % info
        out += b"trailer\n" + tr + b" >>\nstartxref\n%d\n%%%%EOF\n" % x
        path.write_bytes(bytes(out))


def font(pdf: Pdf) -> int:
    e = pdf.add(b"<< /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences " + DIFF.encode() + b" >>")
    return pdf.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding %d 0 R >>" % e)


def text_ops(lines):
    """lines: [(x, y, size, text)]"""
    ops = bytearray()
    for x, y, size, t in lines:
        ops += b"BT /F1 %d Tf %g %g Td " % (size, x, y) + enc(t) + b" Tj ET\n"
    return bytes(ops)


def simple_doc(path: Path, pages, size=(595, 842), title=None, author=None):
    """pages: her sayfa için lines listesi."""
    pdf = Pdf()
    f = font(pdf)
    pages_id = pdf.reserve()
    kids = []
    for lines in pages:
        c = pdf.stream(text_ops(lines))
        kids.append(pdf.add(b"<< /Type /Page /Parent %d 0 R /MediaBox [0 0 %d %d] /Resources << /Font << /F1 %d 0 R >> >> /Contents %d 0 R >>" % (pages_id, size[0], size[1], f, c)))
    pdf.set(pages_id, b"<< /Type /Pages /Kids [" + b" ".join(b"%d 0 R" % k for k in kids) + b"] /Count %d >>" % len(kids))
    root = pdf.add(b"<< /Type /Catalog /Pages %d 0 R >>" % pages_id)
    info = None
    if title or author:
        d = b"<<"
        if title:
            d += b" /Title " + utf16(title)
        if author:
            d += b" /Author " + utf16(author)
        info = pdf.add(d + b" >>")
    pdf.write(path, root, info)


def turkce(path: Path):
    simple_doc(
        path,
        [[(72, 700, 18, "Çağrı şığ ÜĞİ"), (72, 660, 12, "Işık ılık; öğün çörek şeker."), (72, 630, 12, "Güneşli İstanbul, ağaç ve göğüs.")]],
        size=(612, 792),
        title="Türkçe sınama",
        author="Orkestra",
    )


def cok_sayfa(path: Path):
    simple_doc(path, [[(72, 760, 16, f"Sayfa {i}"), (72, 730, 11, f"Bu {i}. sayfadır; şığ.")] for i in range(1, 13)], title="Çok sayfalı sınama", author="Orkestra sınama")


TABLE = [["Ürün", "Adet", "Fiyat"], ["Çay", "3", "45,00"], ["Şeker", "12", "8,50"], ["Kağıt", "100", "1,25"]]


def tablo(path: Path):
    lines = [(72, 760, 14, "Satış tablosu (Aralık)")]
    xs = [72, 250, 400]
    for r, row in enumerate(TABLE):
        y = 700 - r * 22
        for x, cell in zip(xs, row):
            lines.append((x, y, 11, cell))
    lines.append((72, 560, 11, "Toplam üç kalem."))
    simple_doc(path, [lines])


def form(path: Path):
    pdf = Pdf()
    f = font(pdf)
    helv = pdf.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")
    zadb = pdf.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>")
    pages_id = pdf.reserve()
    page_id = pdf.reserve()
    yes = pdf.stream(b"q 0 g BT /ZaDb 12 Tf 2 3 Td (4) Tj ET Q", b"/Type /XObject /Subtype /Form /BBox [0 0 16 16] /Resources << /Font << /ZaDb %d 0 R >> >> " % zadb)
    off = pdf.stream(b"", b"/Type /XObject /Subtype /Form /BBox [0 0 16 16] ")
    ad = pdf.add(b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ad) /Rect [150 690 400 710] /F 4 /P %d 0 R /DA (/Helv 11 Tf 0 g) /V () >>" % page_id)
    sehir = pdf.add(b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (sehir) /Rect [150 650 400 670] /F 4 /P %d 0 R /DA (/Helv 11 Tf 0 g) /V (Ankara) >>" % page_id)
    onay = pdf.add(b"<< /Type /Annot /Subtype /Widget /FT /Btn /T (onay) /Rect [150 610 166 626] /F 4 /P %d 0 R /DA (/ZaDb 0 Tf 0 g) /V /Off /AS /Off /MK << /CA (4) >> /AP << /N << /Yes %d 0 R /Off %d 0 R >> >> >>" % (page_id, yes, off))
    c = pdf.stream(text_ops([(72, 760, 16, "Başvuru formu"), (72, 695, 11, "Ad:"), (72, 655, 11, "Şehir:"), (72, 613, 11, "Onay:")]))
    pdf.set(page_id, b"<< /Type /Page /Parent %d 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 %d 0 R >> >> /Contents %d 0 R /Annots [%d 0 R %d 0 R %d 0 R] >>" % (pages_id, f, c, ad, sehir, onay))
    pdf.set(pages_id, b"<< /Type /Pages /Kids [%d 0 R] /Count 1 >>" % page_id)
    acro = pdf.add(b"<< /Fields [%d 0 R %d 0 R %d 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv %d 0 R /ZaDb %d 0 R >> >> >>" % (ad, sehir, onay, helv, zadb))
    root = pdf.add(b"<< /Type /Catalog /Pages %d 0 R /AcroForm %d 0 R >>" % (pages_id, acro))
    pdf.write(path, root)


SCAN_TEXT = "Çağrı şığ ÜĞİ"


def taranmis(path: Path):
    from PIL import Image, ImageDraw, ImageFont

    # 612x792 pt sayfa, 100 dpi görüntü: 850x1100 piksel.
    img = Image.new("L", (850, 1100), 255)
    d = ImageDraw.Draw(img)
    fnt = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 56)
    d.text((100, 150), SCAN_TEXT, font=fnt, fill=0)
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=85)
    jpg = buf.getvalue()
    pdf = Pdf()
    pages_id = pdf.reserve()
    im = pdf.stream(jpg, b"/Type /XObject /Subtype /Image /Width 850 /Height 1100 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode ")
    c = pdf.stream(b"q 612 0 0 792 0 0 cm /Im1 Do Q")
    page = pdf.add(b"<< /Type /Page /Parent %d 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im1 %d 0 R >> >> /Contents %d 0 R >>" % (pages_id, im, c))
    pdf.set(pages_id, b"<< /Type /Pages /Kids [%d 0 R] /Count 1 >>" % page)
    root = pdf.add(b"<< /Type /Catalog /Pages %d 0 R >>" % pages_id)
    pdf.write(path, root)


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    turkce(out / "turkce.pdf")
    cok_sayfa(out / "cok-sayfa.pdf")
    tablo(out / "tablo.pdf")
    form(out / "form.pdf")
    taranmis(out / "taranmis.pdf")
    for p in sorted(out.glob("*.pdf")):
        print(p.name, p.stat().st_size)


if __name__ == "__main__":
    main()
