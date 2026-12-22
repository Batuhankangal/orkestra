// E2E verisi: 12 sayfalı küçük PDF (her sayfada "Sayfa N" yazısı). Bir kez koşar, çıktısı depoda durur:
// node e2e/data/pdf-uret.mjs  →  e2e/data/on-iki-sayfa.pdf
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const PAGES = 12;
const objs = [];
const add = (body) => objs.push(body) && objs.length;
const catalog = add(null);
const pagesId = add(null);
const font = add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
const kids = [];
for (let n = 1; n <= PAGES; n++) {
  const text = `BT /F1 36 Tf 72 700 Td (Sayfa ${n}) Tj ET`;
  const content = add(`<< /Length ${text.length} >>\nstream\n${text}\nendstream`);
  kids.push(add(`<< /Type /Page /Parent ${pagesId} 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 ${font} 0 R >> >> /Contents ${content} 0 R >>`));
}
objs[catalog - 1] = `<< /Type /Catalog /Pages ${pagesId} 0 R >>`;
objs[pagesId - 1] = `<< /Type /Pages /Kids [${kids.map((k) => `${k} 0 R`).join(" ")}] /Count ${PAGES} >>`;
let out = "%PDF-1.4\n";
const offsets = [];
objs.forEach((body, i) => {
  offsets.push(Buffer.byteLength(out, "latin1"));
  out += `${i + 1} 0 obj\n${body}\nendobj\n`;
});
const xref = Buffer.byteLength(out, "latin1");
out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n${offsets.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("")}`;
out += `trailer\n<< /Size ${objs.length + 1} /Root ${catalog} 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
writeFileSync(join(dirname(fileURLToPath(import.meta.url)), "on-iki-sayfa.pdf"), Buffer.from(out, "latin1"));
