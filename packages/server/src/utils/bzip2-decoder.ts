/**
 * Streaming bzip2 decompressor in plain TypeScript.
 *
 * GNU tar shells out to an external `bzip2` binary for `.tar.bz2` archives, and
 * minimal server images (fresh Ubuntu cloud images, containers) often lack it
 * while the daemon user has no sudo to install it. This decoder lets the daemon
 * unpack such archives itself. It is a straightforward implementation of the
 * format (Huffman + MTF/RLE2 + inverse BWT + RLE1) and verifies every block CRC
 * and the stream CRC, so corrupt input fails instead of producing garbage.
 */

const MAX_CODE_LENGTH = 20;
const GROUP_SIZE = 50;
// A level-9 block holds at most 900k symbols at <= 20 bits each plus tables;
// buffering this much before a block guarantees the block decodes in one go.
const BLOCK_READAHEAD_BYTES = 2_500_000;
const OUTPUT_CHUNK_BYTES = 64 * 1024;

export class Bzip2FormatError extends Error {
  constructor(message: string) {
    super(`Invalid bzip2 data: ${message}`);
    this.name = "Bzip2FormatError";
  }
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i << 24;
    for (let k = 0; k < 8; k += 1) {
      c = c & 0x80000000 ? (c << 1) ^ 0x04c11db7 : c << 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

class BitReader {
  private data: Buffer = Buffer.alloc(0);
  private bytePos = 0;
  private bitBuf = 0;
  private bitCount = 0;

  append(chunk: Buffer): void {
    const rest = this.data.subarray(this.bytePos);
    this.data = rest.length === 0 ? chunk : Buffer.concat([rest, chunk]);
    this.bytePos = 0;
  }

  /** Whole unread bytes, ignoring the bits already pulled into the bit buffer. */
  availableBytes(): number {
    return this.data.length - this.bytePos;
  }

  hasMoreData(): boolean {
    return this.bitCount > 0 || this.bytePos < this.data.length;
  }

  readBits(n: number): number {
    while (this.bitCount < n) {
      if (this.bytePos >= this.data.length) {
        throw new Bzip2FormatError("unexpected end of data");
      }
      this.bitBuf = (this.bitBuf << 8) | this.data[this.bytePos++]!;
      this.bitCount += 8;
    }
    this.bitCount -= n;
    const value = (this.bitBuf >>> this.bitCount) & ((1 << n) - 1);
    this.bitBuf &= (1 << this.bitCount) - 1;
    return value;
  }

  readBit(): number {
    return this.readBits(1);
  }

  readUint32(): number {
    return this.readBits(16) * 0x10000 + this.readBits(16);
  }

  alignToByte(): void {
    const drop = this.bitCount % 8;
    this.bitCount -= drop;
    this.bitBuf &= (1 << this.bitCount) - 1;
  }
}

interface HuffmanTable {
  count: Int32Array;
  firstCode: Int32Array;
  offset: Int32Array;
  perm: Uint16Array;
  maxLen: number;
}

function buildHuffmanTable(lengths: Uint8Array, alphaSize: number): HuffmanTable {
  const count = new Int32Array(MAX_CODE_LENGTH + 2);
  let maxLen = 0;
  for (let i = 0; i < alphaSize; i += 1) {
    count[lengths[i]!]! += 1;
    if (lengths[i]! > maxLen) maxLen = lengths[i]!;
  }
  const firstCode = new Int32Array(MAX_CODE_LENGTH + 2);
  const offset = new Int32Array(MAX_CODE_LENGTH + 2);
  let code = 0;
  let index = 0;
  for (let len = 1; len <= MAX_CODE_LENGTH; len += 1) {
    firstCode[len] = code;
    offset[len] = index;
    code = (code + count[len]!) << 1;
    index += count[len]!;
  }
  const perm = new Uint16Array(alphaSize);
  let p = 0;
  for (let len = 1; len <= maxLen; len += 1) {
    for (let s = 0; s < alphaSize; s += 1) {
      if (lengths[s] === len) perm[p++] = s;
    }
  }
  return { count, firstCode, offset, perm, maxLen };
}

function decodeSymbol(reader: BitReader, table: HuffmanTable): number {
  let code = 0;
  for (let len = 1; len <= table.maxLen; len += 1) {
    code = (code << 1) | reader.readBit();
    const rel = code - table.firstCode[len]!;
    if (rel >= 0 && rel < table.count[len]!) {
      return table.perm[table.offset[len]! + rel]!;
    }
  }
  throw new Bzip2FormatError("bad Huffman code");
}

class OutputSink {
  readonly chunks: Buffer[] = [];
  private current = Buffer.allocUnsafe(OUTPUT_CHUNK_BYTES);
  private pos = 0;
  crc = 0xffffffff;

  push(byte: number): void {
    this.crc = ((this.crc << 8) ^ CRC_TABLE[((this.crc >>> 24) ^ byte) & 0xff]!) >>> 0;
    this.current[this.pos++] = byte;
    if (this.pos === this.current.length) {
      this.chunks.push(this.current);
      this.current = Buffer.allocUnsafe(OUTPUT_CHUNK_BYTES);
      this.pos = 0;
    }
  }

  finish(): Buffer[] {
    if (this.pos > 0) this.chunks.push(this.current.subarray(0, this.pos));
    return this.chunks;
  }
}

function readSymbolMap(reader: BitReader): number[] {
  const seqToUnseq: number[] = [];
  const usedGroups = reader.readBits(16);
  for (let i = 0; i < 16; i += 1) {
    if (!(usedGroups & (0x8000 >> i))) continue;
    const used = reader.readBits(16);
    for (let j = 0; j < 16; j += 1) {
      if (used & (0x8000 >> j)) seqToUnseq.push(i * 16 + j);
    }
  }
  if (seqToUnseq.length === 0) throw new Bzip2FormatError("block uses no symbols");
  return seqToUnseq;
}

function readSelectors(reader: BitReader, nGroups: number): Uint8Array {
  const nSelectors = reader.readBits(15);
  if (nSelectors === 0) throw new Bzip2FormatError("no selectors");
  const groupMtf = Array.from({ length: nGroups }, (_, i) => i);
  const selectors = new Uint8Array(nSelectors);
  for (let i = 0; i < nSelectors; i += 1) {
    let j = 0;
    while (reader.readBit()) {
      j += 1;
      if (j >= nGroups) throw new Bzip2FormatError("bad selector");
    }
    const value = groupMtf[j]!;
    groupMtf.splice(j, 1);
    groupMtf.unshift(value);
    selectors[i] = value;
  }
  return selectors;
}

function readHuffmanTables(reader: BitReader, nGroups: number, alphaSize: number): HuffmanTable[] {
  const tables: HuffmanTable[] = [];
  for (let t = 0; t < nGroups; t += 1) {
    const lengths = new Uint8Array(alphaSize);
    let current = reader.readBits(5);
    for (let s = 0; s < alphaSize; s += 1) {
      for (;;) {
        if (current < 1 || current > MAX_CODE_LENGTH) {
          throw new Bzip2FormatError("bad Huffman code length");
        }
        if (!reader.readBit()) break;
        current += reader.readBit() ? -1 : 1;
      }
      lengths[s] = current;
    }
    tables.push(buildHuffmanTable(lengths, alphaSize));
  }
  return tables;
}

/** Huffman -> RLE2/MTF: fills `tt` with the BWT vector; returns its length and histogram. */
function decodeSymbols(
  reader: BitReader,
  block: { seqToUnseq: number[]; selectors: Uint8Array; tables: HuffmanTable[] },
  maxBlockSize: number,
  tt: Uint32Array,
): { count: number; histogram: Int32Array } {
  const { seqToUnseq, selectors, tables } = block;
  const endOfBlock = seqToUnseq.length + 1;
  const mtf = new Uint8Array(256);
  for (let i = 0; i < 256; i += 1) mtf[i] = i;
  const histogram = new Int32Array(256);
  let count = 0;
  let selectorIndex = 0;
  let groupRemaining = 0;
  let table = tables[0]!;
  let runLength = 0;
  let runWeight = 1;
  for (;;) {
    if (groupRemaining === 0) {
      if (selectorIndex >= selectors.length) throw new Bzip2FormatError("ran out of selectors");
      table = tables[selectors[selectorIndex++]!]!;
      groupRemaining = GROUP_SIZE;
    }
    groupRemaining -= 1;
    const sym = decodeSymbol(reader, table);
    if (sym <= 1) {
      runLength += (sym + 1) * runWeight;
      runWeight <<= 1;
      if (runLength > maxBlockSize) throw new Bzip2FormatError("run exceeds block size");
      continue;
    }
    if (runLength > 0) {
      if (count + runLength > maxBlockSize) throw new Bzip2FormatError("block too large");
      const byte = seqToUnseq[mtf[0]!]!;
      histogram[byte]! += runLength;
      tt.fill(byte, count, count + runLength);
      count += runLength;
      runLength = 0;
      runWeight = 1;
    }
    if (sym === endOfBlock) break;
    if (count >= maxBlockSize) throw new Bzip2FormatError("block too large");
    const index = sym - 1;
    const value = mtf[index]!;
    mtf.copyWithin(1, 0, index);
    mtf[0] = value;
    const byte = seqToUnseq[value]!;
    histogram[byte]! += 1;
    tt[count++] = byte;
  }
  return { count, histogram };
}

/** Inverse BWT, then undo the initial run-length encoding (4 equal bytes + count). */
function inverseBwt(
  tt: Uint32Array,
  count: number,
  histogram: Int32Array,
  origPtr: number,
): OutputSink {
  const cumulative = new Int32Array(256);
  for (let i = 0, sum = 0; i < 256; i += 1) {
    cumulative[i] = sum;
    sum += histogram[i]!;
  }
  // Link each position to its successor in the upper 24 bits.
  for (let i = 0; i < count; i += 1) {
    const byte = tt[i]! & 0xff;
    tt[cumulative[byte]!]! |= i << 8;
    cumulative[byte]! += 1;
  }
  const sink = new OutputSink();
  let pos = tt[origPtr]! >>> 8;
  let last = -1;
  let run = 0;
  for (let k = 0; k < count; k += 1) {
    const entry = tt[pos]!;
    const byte = entry & 0xff;
    pos = entry >>> 8;
    if (run === 4) {
      for (let r = 0; r < byte; r += 1) sink.push(last);
      run = 0;
      continue;
    }
    if (byte === last) {
      run += 1;
    } else {
      last = byte;
      run = 1;
    }
    sink.push(byte);
  }
  return sink;
}

/** Decodes one block whose magic has already been consumed; returns its bytes and CRC. */
function decodeBlock(
  reader: BitReader,
  maxBlockSize: number,
  tt: Uint32Array,
): { chunks: Buffer[]; crc: number } {
  const expectedCrc = reader.readUint32();
  if (reader.readBit()) throw new Bzip2FormatError("randomised blocks are not supported");
  const origPtr = reader.readBits(24);
  const seqToUnseq = readSymbolMap(reader);
  const nGroups = reader.readBits(3);
  if (nGroups < 2 || nGroups > 6) throw new Bzip2FormatError("bad Huffman group count");
  const selectors = readSelectors(reader, nGroups);
  const tables = readHuffmanTables(reader, nGroups, seqToUnseq.length + 2);
  const { count, histogram } = decodeSymbols(
    reader,
    { seqToUnseq, selectors, tables },
    maxBlockSize,
    tt,
  );
  if (origPtr >= count) throw new Bzip2FormatError("bad BWT origin pointer");
  const sink = inverseBwt(tt, count, histogram, origPtr);
  const crc = ~sink.crc >>> 0;
  if (crc !== expectedCrc) throw new Bzip2FormatError("block CRC mismatch");
  return { chunks: sink.finish(), crc };
}

/**
 * Decompresses a bzip2 byte stream (including concatenated streams, as written
 * by pbzip2/lbzip2). Holds at most one block of input and output in memory.
 */
export async function* decompressBzip2(
  source: AsyncIterable<Buffer | Uint8Array | string>,
): AsyncGenerator<Buffer> {
  const iterator = source[Symbol.asyncIterator]();
  const reader = new BitReader();
  let sourceDone = false;

  const fill = async (minBytes: number): Promise<void> => {
    while (!sourceDone && reader.availableBytes() < minBytes) {
      const next = await iterator.next();
      if (next.done) {
        sourceDone = true;
      } else {
        const value = next.value;
        reader.append(typeof value === "string" ? Buffer.from(value) : Buffer.from(value));
      }
    }
  };

  let streams = 0;
  for (;;) {
    await fill(4);
    if (!reader.hasMoreData()) break;
    // Header "BZh1".."BZh9". Trailing non-bzip2 bytes after a complete stream
    // are ignored, like bzip2 itself does.
    if (reader.availableBytes() < 4 && streams > 0) break;
    const b = reader.readBits(8);
    const z = reader.readBits(8);
    const h = reader.readBits(8);
    const level = reader.readBits(8) - 0x30;
    if (b !== 0x42 || z !== 0x5a || h !== 0x68 || level < 1 || level > 9) {
      if (streams > 0) break;
      throw new Bzip2FormatError("missing BZh header");
    }
    streams += 1;
    const maxBlockSize = level * 100_000;
    const tt = new Uint32Array(maxBlockSize);
    let combinedCrc = 0;
    for (;;) {
      await fill(BLOCK_READAHEAD_BYTES);
      const magicHi = reader.readBits(24);
      const magicLo = reader.readBits(24);
      if (magicHi === 0x314159 && magicLo === 0x265359) {
        const block = decodeBlock(reader, maxBlockSize, tt);
        combinedCrc = (((combinedCrc << 1) | (combinedCrc >>> 31)) ^ block.crc) >>> 0;
        for (const chunk of block.chunks) yield chunk;
        continue;
      }
      if (magicHi === 0x177245 && magicLo === 0x385090) {
        const expected = reader.readUint32();
        if (expected !== combinedCrc) throw new Bzip2FormatError("stream CRC mismatch");
        reader.alignToByte();
        break;
      }
      throw new Bzip2FormatError("bad block magic");
    }
  }
  if (streams === 0) throw new Bzip2FormatError("empty input");
}
