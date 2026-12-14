import { describe, expect, test } from "vitest";
import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import pino from "pino";

import {
  ensureSherpaOnnxModel,
  extractTarArchive,
  getSherpaOnnxModelDir,
} from "./model-downloader.js";

function makeTmpDir(): string {
  return mkdtempSync(path.join(tmpdir(), "frogg-speech-models-"));
}

const logger = pino({ level: "silent" });

describe("sherpa model downloader", () => {
  test("getSherpaOnnxModelDir maps modelId to extractedDir", () => {
    const modelsDir = "/tmp/models";
    expect(getSherpaOnnxModelDir(modelsDir, "parakeet-tdt-0.6b-v2-int8")).toContain(
      "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8",
    );
    expect(getSherpaOnnxModelDir(modelsDir, "kokoro-en-v0_19")).toContain("kokoro-en-v0_19");
  });

  test("ensureSherpaOnnxModel succeeds without downloading when files exist", async () => {
    const modelsDir = makeTmpDir();
    const modelDir = getSherpaOnnxModelDir(modelsDir, "kokoro-en-v0_19");

    mkdirSync(path.join(modelDir, "espeak-ng-data"), { recursive: true });
    writeFileSync(path.join(modelDir, "model.onnx"), "x");
    writeFileSync(path.join(modelDir, "voices.bin"), "x");
    writeFileSync(path.join(modelDir, "tokens.txt"), "x");

    const out = await ensureSherpaOnnxModel({
      modelsDir,
      modelId: "kokoro-en-v0_19",
      logger,
    });

    expect(out).toBe(modelDir);
  });
});

// tar of model-x/{tokens.txt,sub/model.onnx}, bzip2-compressed with Python's bz2.
const MODEL_TAR_BZ2 =
  "QlpoOTFBWSZTWfpknFgAAOh/hMmQAIBAA/+AEBEEQHaPnkAAAQEIMAD4Aw0MmQMjEGJk0NMGGhkyBkYgxMmhpgKlCCZTTQPUGRoDJp6nI16V2u9uWL2dCMMUiMNGmwsaKNDcwvjGHaUJKn7UsfpU/Iu+OulJg6j0yE4evHjtJeKFB2mNZ7Urcd9h3XWvsWPA2l3piXLMtyuBsSpQ2GVrjFmrlvzjJiMJJwN50dI+45uY5C5zjlrq5XxEkl6NYiSTWOt/fMhJJs6jB2GapfQ+zC7GzUvalJCSTPQk/xdyRThQkPpknFg=";

describe("extractTarArchive", () => {
  test("extracts a .tar.bz2 even when system tar cannot run bzip2", async () => {
    const dir = makeTmpDir();
    const archivePath = path.join(dir, "model.tar.bz2");
    writeFileSync(archivePath, Buffer.from(MODEL_TAR_BZ2, "base64"));
    // An empty PATH apart from tar's own directory hides any bzip2 binary.
    const tarDir = path.dirname(execFileSync("sh", ["-c", "command -v tar"]).toString().trim());
    const bzip2Visible = existsSync(path.join(tarDir, "bzip2"));
    const fakeBin = mkdtempSync(path.join(tmpdir(), "frogg-tar-only-"));
    symlinkSync(path.join(tarDir, "tar"), path.join(fakeBin, "tar"));
    const originalPath = process.env.PATH;
    process.env.PATH = bzip2Visible ? fakeBin : `${fakeBin}:${originalPath}`;
    try {
      await extractTarArchive(archivePath, path.join(dir, "out"));
    } finally {
      process.env.PATH = originalPath;
    }
    expect(readFileSync(path.join(dir, "out", "model-x", "tokens.txt"), "utf8")).toBe("tokens\n");
    expect(readFileSync(path.join(dir, "out", "model-x", "sub", "model.onnx"), "utf8")).toBe(
      "onnx".repeat(500),
    );
  });

  test("reports a clear error for a corrupt archive", async () => {
    const dir = makeTmpDir();
    const archivePath = path.join(dir, "broken.tar.bz2");
    writeFileSync(archivePath, "this is not an archive");
    await expect(extractTarArchive(archivePath, path.join(dir, "out"))).rejects.toThrow(
      /Failed to extract broken\.tar\.bz2: .*bzip2/,
    );
  });
});
