"""Bağımsız denetim: ürünün yazdığı PDF'i pdfplumber/pdfminer ile açar (Pdfium değil) ve JSON yazar.

    python -P -E denetle.py pages <pdf>     -> {"pages": n, "texts": [...], "rotations": [...]}
    python -P -E denetle.py fields <pdf>    -> {"fields": {ad: değer}}
    python -P -E denetle.py images <pdf>    -> {"images": [{"page", "x0", "y0", "width", "height"}]}
"""

import json
import sys

import pdfplumber
from pdfminer.pdftypes import resolve1
from pdfminer.psparser import PSLiteral


def text_of(v):
    v = resolve1(v)
    if isinstance(v, PSLiteral):
        return "/" + v.name
    if isinstance(v, bytes):
        if v.startswith(b"\xfe\xff"):
            return v[2:].decode("utf-16-be")
        return v.decode("latin-1")
    return v


def pages(path):
    with pdfplumber.open(path) as pdf:
        texts = [(p.extract_text() or "") for p in pdf.pages]
        rots = [int(resolve1(p.page_obj.attrs.get("Rotate", 0)) or 0) % 360 for p in pdf.pages]
        return {"pages": len(pdf.pages), "texts": texts, "rotations": rots}


def fields(path):
    out = {}
    with pdfplumber.open(path) as pdf:
        acro = resolve1(pdf.doc.catalog.get("AcroForm"))

        def walk(ref, prefix):
            f = resolve1(ref)
            name = text_of(f.get("T")) if f.get("T") is not None else None
            full = (prefix + "." + name if prefix else name) if name else prefix
            kids = resolve1(f.get("Kids")) or []
            if kids and any(resolve1(k).get("T") is not None for k in kids):
                for k in kids:
                    walk(k, full)
                return
            out[full] = text_of(f.get("V")) if f.get("V") is not None else None

        for r in resolve1(acro.get("Fields")) or []:
            walk(r, "")
    return {"fields": out}


def images(path):
    res = []
    with pdfplumber.open(path) as pdf:
        for i, p in enumerate(pdf.pages, 1):
            for im in p.images:
                res.append({"page": i, "x0": im["x0"], "y0": im["y0"], "width": im["width"], "height": im["height"]})
    return {"images": res}


def main():
    cmd, path = sys.argv[1], sys.argv[2]
    r = {"pages": pages, "fields": fields, "images": images}[cmd](path)
    sys.stdout.buffer.write(json.dumps(r, ensure_ascii=True).encode("ascii"))


if __name__ == "__main__":
    main()
