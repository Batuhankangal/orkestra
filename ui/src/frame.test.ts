import { describe, expect, it } from "vitest";
import { binaryStringToBytes, decodeFrame, encodeFrame } from "./frame";

describe("terminal frames", () => {
  it("prefixes data with the terminal id as little-endian u32", () => {
    expect([...encodeFrame(258, new Uint8Array([104, 105]))]).toEqual([2, 1, 0, 0, 104, 105]);
    expect([...encodeFrame(0x01020304, new Uint8Array([]))]).toEqual([4, 3, 2, 1]);
    expect([...encodeFrame(0xffffffff, new Uint8Array([7]))]).toEqual([255, 255, 255, 255, 7]);
  });

  it("decodes id and payload", () => {
    const frame = decodeFrame(new Uint8Array([7, 0, 0, 0, 27, 91, 65]).buffer);
    expect(frame?.terminalId).toBe(7);
    expect([...(frame?.data ?? [])]).toEqual([27, 91, 65]);
  });

  it("round-trips through an offset view", () => {
    const backing = new Uint8Array(12);
    backing.set(encodeFrame(65536, new TextEncoder().encode("ğş")), 3);
    const frame = decodeFrame(backing.subarray(3, 3 + 4 + 4));
    expect(frame?.terminalId).toBe(65536);
    expect(new TextDecoder().decode(frame?.data)).toBe("ğş");
  });

  it("rejects short frames and bad ids", () => {
    expect(decodeFrame(new Uint8Array([1, 0, 0]))).toBeNull();
    expect(() => encodeFrame(-1, new Uint8Array())).toThrow(RangeError);
    expect(() => encodeFrame(2 ** 32, new Uint8Array())).toThrow(RangeError);
  });

  it("maps xterm binary strings one char per byte", () => {
    expect([...binaryStringToBytes("\x1b\xff")]).toEqual([27, 255]);
  });
});
