// Orkestra uygulama simgesini üretir: koyu yuvarlak kare üstünde açık renk "O" halkası.
// Saf Node (zlib); dış paket yok. Çıktı: desktop/icons/ altında PNG dosyaları ve icon.ico.
// Aynı çizim kuralı çekirdeğin tepsi simgesinde de vardır (crates/orkestra-daemon/src/tray.rs).
// Kullanım: node desktop/scripts/make-icon.mjs            (simgeleri yazar)
//           node desktop/scripts/make-icon.mjs --check    (yazılmış simgeleri doğrular, hata varsa çıkış 1)
import { deflateSync } from "node:zlib";
import { writeFileSync, readFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ICON_DIR = join(dirname(fileURLToPath(import.meta.url)), "..", "icons");

// Renkler (RGB). Arka plan koyu lacivert-gri, halka açık gri.
const BG = [0x1b, 0x1f, 0x2a];
const RING = [0xe8, 0xec, 0xf4];

// Çizim kuralı (boyuttan bağımsız, birim kare üstünde):
// kare: tüm alan, köşe yarıçapı 0.22; halka: merkez 0.5, orta yarıçap 0.30, kalınlık 0.11.
export function renderRgba(size) {
  const out = Buffer.alloc(size * size * 4);
  const s = size;
  const half = s / 2;
  const radius = 0.22 * s;
  const ringR = 0.3 * s;
  const ringHalfW = 0.055 * s;
  for (let y = 0; y < s; y++) {
    for (let x = 0; x < s; x++) {
      const px = x + 0.5 - half;
      const py = y + 0.5 - half;
      // Yuvarlak kare işaretli uzaklığı.
      const qx = Math.abs(px) - (half - radius);
      const qy = Math.abs(py) - (half - radius);
      const outside = Math.hypot(Math.max(qx, 0), Math.max(qy, 0));
      const inside = Math.min(Math.max(qx, qy), 0);
      const dRect = outside + inside - radius;
      const aRect = clamp01(0.5 - dRect);
      // Halka işaretli uzaklığı.
      const dRing = Math.abs(Math.hypot(px, py) - ringR) - ringHalfW;
      const aRing = clamp01(0.5 - dRing);
      const i = (y * s + x) * 4;
      for (let c = 0; c < 3; c++) {
        out[i + c] = Math.round(BG[c] + (RING[c] - BG[c]) * aRing);
      }
      out[i + 3] = Math.round(255 * aRect);
    }
  }
  return out;
}

function clamp01(v) {
  return v < 0 ? 0 : v > 1 ? 1 : v;
}

// --- PNG ---
const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}

export function encodePng(size) {
  const rgba = renderRgba(size);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit derinliği
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  const raw = Buffer.alloc(size * (size * 4 + 1));
  for (let y = 0; y < size; y++) {
    raw[y * (size * 4 + 1)] = 0; // süzgeç yok
    rgba.copy(raw, y * (size * 4 + 1) + 1, y * size * 4, (y + 1) * size * 4);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

// --- ICO (PNG girdili) ---
export function encodeIco(sizes) {
  const pngs = sizes.map((s) => encodePng(s));
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2); // simge
  header.writeUInt16LE(sizes.length, 4);
  const dir = Buffer.alloc(16 * sizes.length);
  let offset = 6 + dir.length;
  sizes.forEach((s, i) => {
    const e = i * 16;
    dir[e] = s >= 256 ? 0 : s;
    dir[e + 1] = s >= 256 ? 0 : s;
    dir[e + 2] = 0;
    dir[e + 3] = 0;
    dir.writeUInt16LE(1, e + 4); // düzlem
    dir.writeUInt16LE(32, e + 6); // bit/piksel
    dir.writeUInt32LE(pngs[i].length, e + 8);
    dir.writeUInt32LE(offset, e + 12);
    offset += pngs[i].length;
  });
  return Buffer.concat([header, dir, ...pngs]);
}

// --- Doğrulama ---
const PNG_SIG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

export function checkPng(buf, expectSize) {
  if (!buf.subarray(0, 8).equals(PNG_SIG)) throw new Error("PNG imzası yok");
  let p = 8;
  let sawIhdr = false;
  let sawIend = false;
  while (p < buf.length) {
    const len = buf.readUInt32BE(p);
    const type = buf.subarray(p + 4, p + 8).toString("ascii");
    const body = buf.subarray(p + 4, p + 8 + len);
    const crc = buf.readUInt32BE(p + 8 + len);
    if (crc32(body) !== crc) throw new Error(`CRC hatalı: ${type}`);
    if (type === "IHDR") {
      const w = buf.readUInt32BE(p + 8);
      const h = buf.readUInt32BE(p + 12);
      if (w !== expectSize || h !== expectSize) throw new Error(`boyut ${w}x${h}, beklenen ${expectSize}`);
      if (buf[p + 16] !== 8 || buf[p + 17] !== 6) throw new Error("8 bit RGBA değil");
      sawIhdr = true;
    }
    if (type === "IEND") sawIend = true;
    p += 12 + len;
  }
  if (!sawIhdr || !sawIend || p !== buf.length) throw new Error("PNG yapısı eksik");
}

export function checkIco(buf, sizes) {
  if (buf.readUInt16LE(0) !== 0 || buf.readUInt16LE(2) !== 1) throw new Error("ICO başlığı hatalı");
  const n = buf.readUInt16LE(4);
  if (n !== sizes.length) throw new Error(`girdi sayısı ${n}, beklenen ${sizes.length}`);
  let end = 6 + 16 * n;
  for (let i = 0; i < n; i++) {
    const e = 6 + i * 16;
    const w = buf[e] === 0 ? 256 : buf[e];
    const len = buf.readUInt32LE(e + 8);
    const off = buf.readUInt32LE(e + 12);
    if (w !== sizes[i]) throw new Error(`girdi ${i} genişlik ${w}`);
    if (off !== end) throw new Error(`girdi ${i} konumu ${off}, beklenen ${end}`);
    checkPng(buf.subarray(off, off + len), sizes[i]);
    end = off + len;
  }
  if (end !== buf.length) throw new Error("ICO sonunda fazla bayt");
}

const PNG_FILES = [
  ["32x32.png", 32],
  ["128x128.png", 128],
  ["128x128@2x.png", 256],
  ["icon.png", 512],
];
const ICO_SIZES = [16, 24, 32, 48, 64, 256];

function main() {
  if (process.argv.includes("--check")) {
    let failed = 0;
    for (const [name, size] of PNG_FILES) {
      try {
        checkPng(readFileSync(join(ICON_DIR, name)), size);
        console.log(`tamam ${name}`);
      } catch (e) {
        failed++;
        console.log(`HATA ${name}: ${e.message}`);
      }
    }
    try {
      checkIco(readFileSync(join(ICON_DIR, "icon.ico")), ICO_SIZES);
      console.log("tamam icon.ico");
    } catch (e) {
      failed++;
      console.log(`HATA icon.ico: ${e.message}`);
    }
    process.exit(failed ? 1 : 0);
  }
  mkdirSync(ICON_DIR, { recursive: true });
  for (const [name, size] of PNG_FILES) writeFileSync(join(ICON_DIR, name), encodePng(size));
  writeFileSync(join(ICON_DIR, "icon.ico"), encodeIco(ICO_SIZES));
  console.log(`yazıldı: ${ICON_DIR}`);
}

const self = fileURLToPath(import.meta.url).toLowerCase();
if (process.argv[1] && resolve(process.argv[1]).toLowerCase() === self) main();
