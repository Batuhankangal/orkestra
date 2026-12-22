// Writes the add-to-home-screen icons (public/icon-180.png, icon-192.png, icon-512.png) from the same
// drawing as public/icon.svg: dark ground, accent ring. Node built-ins only (zlib).
// Run: node scripts/ikon-uret.mjs
import { writeFileSync } from "node:fs";
import { crc32, deflateSync } from "node:zlib";
import { fileURLToPath } from "node:url";

const GROUND = [0x1b, 0x1a, 0x18];
const ACCENT = [0xdc, 0x8f, 0x50];
// Same proportions as icon.svg (viewBox 0 0 512 512): ring centre 256, radii 150 and 100, dot r 34.
const OUTER = 150 / 512;
const INNER = 100 / 512;
const DOT = 34 / 512;
const SAMPLES = 4;

function coverage(size, x, y) {
  let hit = 0;
  for (let sy = 0; sy < SAMPLES; sy++) {
    for (let sx = 0; sx < SAMPLES; sx++) {
      const px = (x + (sx + 0.5) / SAMPLES) / size - 0.5;
      const py = (y + (sy + 0.5) / SAMPLES) / size - 0.5;
      const d = Math.hypot(px, py);
      if ((d <= OUTER && d >= INNER) || d <= DOT) hit++;
    }
  }
  return hit / (SAMPLES * SAMPLES);
}

function chunk(type, data) {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, "ascii");
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([Buffer.from(type, "ascii"), data])) >>> 0, 0);
  return Buffer.concat([head, data, crc]);
}

export function png(size) {
  const rows = Buffer.alloc(size * (size * 3 + 1));
  for (let y = 0; y < size; y++) {
    const row = y * (size * 3 + 1);
    rows[row] = 0;
    for (let x = 0; x < size; x++) {
      const a = coverage(size, x, y);
      for (let c = 0; c < 3; c++) rows[row + 1 + x * 3 + c] = Math.round(GROUND[c] * (1 - a) + ACCENT[c] * a);
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // RGB
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(rows, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const out = fileURLToPath(new URL("../public/", import.meta.url));
for (const size of [180, 192, 512]) {
  const data = png(size);
  writeFileSync(out + `icon-${size}.png`, data);
  console.log(`icon-${size}.png ${data.length} bayt`);
}
