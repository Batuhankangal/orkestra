// Binary terminal frames (PROTOKOL §3): 4-byte little-endian u32 terminal number, then the data bytes.

export interface Frame {
  terminalId: number;
  data: Uint8Array;
}

export function encodeFrame(terminalId: number, data: Uint8Array): Uint8Array<ArrayBuffer> {
  if (!Number.isInteger(terminalId) || terminalId < 0 || terminalId > 0xffffffff) {
    throw new RangeError("terminal id out of u32 range");
  }
  const out = new Uint8Array(4 + data.length);
  new DataView(out.buffer).setUint32(0, terminalId, true);
  out.set(data, 4);
  return out;
}

export function decodeFrame(buffer: ArrayBuffer | Uint8Array): Frame | null {
  const bytes = buffer instanceof Uint8Array ? buffer : new Uint8Array(buffer);
  if (bytes.length < 4) return null;
  const terminalId = new DataView(bytes.buffer, bytes.byteOffset, 4).getUint32(0, true);
  return { terminalId, data: bytes.subarray(4) };
}

/** xterm onBinary delivers a string with one char per byte. */
export function binaryStringToBytes(text: string): Uint8Array {
  const out = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) out[i] = text.charCodeAt(i) & 0xff;
  return out;
}
