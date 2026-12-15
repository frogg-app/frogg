import { describe, expect, it } from "vitest";
import {
  decodeEncodedAudio,
  floatChannelsToPcm16Mono,
  isSupportedEncodedMime,
} from "./encoded-audio.js";

function wav(samples: number[], rate: number): Buffer {
  const data = Buffer.alloc(samples.length * 2);
  samples.forEach((s, i) => data.writeInt16LE(s, i * 2));
  const h = Buffer.alloc(44);
  h.write("RIFF", 0);
  h.writeUInt32LE(36 + data.length, 4);
  h.write("WAVE", 8);
  h.write("fmt ", 12);
  h.writeUInt32LE(16, 16);
  h.writeUInt16LE(1, 20);
  h.writeUInt16LE(1, 22);
  h.writeUInt32LE(rate, 24);
  h.writeUInt32LE(rate * 2, 28);
  h.writeUInt16LE(2, 32);
  h.writeUInt16LE(16, 34);
  h.write("data", 36);
  h.writeUInt32LE(data.length, 40);
  return Buffer.concat([h, data]);
}

describe("encoded audio", () => {
  it("recognises supported mime types", () => {
    expect(isSupportedEncodedMime("audio/ogg; codecs=opus")).toBe(true);
    expect(isSupportedEncodedMime("audio/x-wav")).toBe(true);
    expect(isSupportedEncodedMime("audio/mpeg")).toBe(false);
  });

  it("decodes PCM16 WAV", async () => {
    const out = await decodeEncodedAudio(wav([1, -2, 3], 22050), "audio/wav");
    expect(out.sampleRate).toBe(22050);
    expect([...new Int16Array(out.pcm16.buffer, out.pcm16.byteOffset, 3)]).toEqual([1, -2, 3]);
  });

  it("downmixes float channels to PCM16", () => {
    const pcm = floatChannelsToPcm16Mono([Float32Array.of(1, -1), Float32Array.of(1, 1)], 2);
    expect(pcm.readInt16LE(0)).toBe(0x7fff);
    expect(pcm.readInt16LE(2)).toBe(0);
  });

  it("rejects bytes that are not Ogg/Opus", async () => {
    await expect(decodeEncodedAudio(Buffer.from("not audio"), "audio/ogg")).rejects.toMatchObject({
      code: "invalid_request",
    });
  });

  it("rejects unsupported formats", async () => {
    await expect(decodeEncodedAudio(Buffer.from("x"), "audio/mpeg")).rejects.toThrow(/unsupported/);
  });
});
