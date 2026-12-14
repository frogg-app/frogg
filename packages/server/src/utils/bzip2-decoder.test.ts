import { describe, expect, test } from "vitest";

import { Bzip2FormatError, decompressBzip2 } from "./bzip2-decoder.js";

// Fixtures produced with Python's bz2 module (reference libbzip2).
// b"abcdefgh" * 40000 at level 1: 320 kB of output across several 100k blocks.
const MULTI_BLOCK =
  "QlpoMTFBWSZTWbjbFCIAGGiBAD/AIABwQwIClQB6EoLmUSgtIlBbRKC4iUFuEoLsJQXoSgvmKCskymslprTcwA9BcCAH+AQADghgQFKgDyJQWESgswlBahKC3CUFnkJQXUSgvIlBfMUFZJlNZDeYyYABJOYEAP8AgAHBDAgKVE9R6mwlBchKC7CUFuIlBeolBfIlBaiUFkJQX5igrJMprJa0ZwCAESNAgB/gEAAoQwIE1UAeJQrBKFZJQrRKFbJQrhKFdJQrviUK+LuSKcKEgiVUgmA=";
// bz2.compress(b"hello ", 1) + bz2.compress(b"world", 1): two concatenated streams.
const CONCATENATED =
  "QlpoMTFBWSZTWXZp4NQAAAERAEAAAkSgADDNAMNGKZcXckU4UJB2aeDUQlpoMTFBWSZTWVnOe8sAAAIBgAQEkIAgADDNAMGkwHF3JFOFCQWc57yw";
// bz2.compress(b"") – a stream with no blocks.
const EMPTY = "QlpoORdyRThQkAAAAAA=";

async function decode(input: Buffer, chunkSize = input.length): Promise<Buffer> {
  async function* chunks(): AsyncGenerator<Buffer> {
    for (let i = 0; i < input.length; i += chunkSize) yield input.subarray(i, i + chunkSize);
  }
  const out: Buffer[] = [];
  for await (const chunk of decompressBzip2(chunks())) out.push(chunk);
  return Buffer.concat(out);
}

describe("decompressBzip2", () => {
  test("decodes a multi-block stream fed in small chunks", async () => {
    const output = await decode(Buffer.from(MULTI_BLOCK, "base64"), 7);
    expect(output.equals(Buffer.from("abcdefgh".repeat(40000)))).toBe(true);
  });

  test("decodes concatenated streams", async () => {
    expect((await decode(Buffer.from(CONCATENATED, "base64"))).toString()).toBe("hello world");
  });

  test("decodes an empty stream", async () => {
    expect((await decode(Buffer.from(EMPTY, "base64"))).length).toBe(0);
  });

  test("rejects data that is not bzip2", async () => {
    await expect(decode(Buffer.from("not bzip2 at all"))).rejects.toBeInstanceOf(Bzip2FormatError);
  });

  test("rejects corrupt and truncated data", async () => {
    const corrupt = Buffer.from(MULTI_BLOCK, "base64");
    corrupt[60] = corrupt[60]! ^ 0xff;
    await expect(decode(corrupt)).rejects.toBeInstanceOf(Bzip2FormatError);
    const truncated = Buffer.from(MULTI_BLOCK, "base64").subarray(0, 100);
    await expect(decode(truncated)).rejects.toBeInstanceOf(Bzip2FormatError);
  });
});
