import { createReadStream, createWriteStream } from "node:fs";
import { mkdir, rename, rm, stat } from "node:fs/promises";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import type pino from "pino";

import { getSherpaOnnxModelSpec, type SherpaOnnxModelId } from "./model-catalog.js";
import { decompressBzip2 } from "../../../../../utils/bzip2-decoder.js";
import { spawnProcess } from "../../../../../utils/spawn.js";

export interface EnsureSherpaOnnxModelOptions {
  modelsDir: string;
  modelId: SherpaOnnxModelId;
  logger: pino.Logger;
  signal?: AbortSignal;
}

export function getSherpaOnnxModelDir(modelsDir: string, modelId: SherpaOnnxModelId): string {
  const spec = getSherpaOnnxModelSpec(modelId);
  return path.join(modelsDir, spec.extractedDir);
}

async function hasRequiredFiles(modelDir: string, requiredFiles: string[]): Promise<boolean> {
  const results = await Promise.all(
    requiredFiles.map(async (rel) => {
      const abs = path.join(modelDir, rel);
      try {
        const s = await stat(abs);
        if (s.isDirectory()) {
          return true;
        }
        return s.isFile() && s.size > 0;
      } catch {
        return false;
      }
    }),
  );
  return results.every((present) => present);
}

interface DownloadToFileOptions {
  url: string;
  outputPath: string;
  signal?: AbortSignal;
}

async function downloadToFile(options: DownloadToFileOptions): Promise<void> {
  const { url, outputPath } = options;
  const res = await fetch(url, { signal: options.signal });
  if (!res.ok) {
    throw new Error(`Failed to download ${url}: ${res.status} ${res.statusText}`);
  }
  if (!res.body) {
    throw new Error(`Failed to download ${url}: missing response body`);
  }

  const tmpPath = `${outputPath}.tmp-${Date.now()}`;
  await mkdir(path.dirname(outputPath), { recursive: true });

  // The fetch ReadableStream type is slightly different from what Readable.fromWeb expects
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const nodeStream = Readable.fromWeb(res.body as any);

  try {
    await pipeline(nodeStream, createWriteStream(tmpPath), { signal: options.signal });
    await rename(tmpPath, outputPath);
  } catch (error) {
    await rm(tmpPath, { force: true }).catch(() => undefined);
    throw error;
  }
}

function runTar(
  args: string[],
  signal: AbortSignal | undefined,
  input?: AsyncIterable<Buffer>,
): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const child = spawnProcess("tar", args, {
      stdio: [input ? "pipe" : "ignore", "ignore", "pipe"],
      signal,
    });
    let stderr = "";
    let inputError: unknown = null;
    child.stderr?.on("data", (chunk: Buffer) => {
      stderr = (stderr + chunk.toString()).slice(-2000);
    });
    if (input && child.stdin) {
      pipeline(Readable.from(input), child.stdin).catch((error: unknown) => {
        inputError = error;
        child.kill();
      });
    }
    child.on("error", reject);
    child.on("close", (code) => {
      if (inputError) reject(inputError);
      else if (code === 0) resolve();
      else
        reject(
          new Error(`tar exited with code ${code}${stderr.trim() ? `: ${stderr.trim()}` : ""}`),
        );
    });
  });
}

/**
 * Unpacks a model archive. Plain `tar xf` is tried first; GNU tar needs an
 * external `bzip2` binary for .tar.bz2, which minimal server images lack (and
 * the daemon user cannot install), so bzip2 archives fall back to decompressing
 * in-process and streaming the plain tar into `tar xf -`.
 */
export async function extractTarArchive(
  archivePath: string,
  destDir: string,
  signal?: AbortSignal,
  logger?: pino.Logger,
): Promise<void> {
  await mkdir(destDir, { recursive: true });
  let tarError: unknown;
  try {
    await runTar(["xf", archivePath, "-C", destDir], signal);
    return;
  } catch (error) {
    if (signal?.aborted || !/\.(tbz2?|bz2)$/i.test(archivePath)) {
      throw new Error(`Failed to extract ${path.basename(archivePath)}: ${errorMessage(error)}`, {
        cause: error,
      });
    }
    tarError = error;
  }
  logger?.warn(
    { err: tarError, archivePath },
    "tar could not decompress bzip2 archive (is bzip2 installed?); decompressing in-process",
  );
  try {
    await runTar(
      ["xf", "-", "-C", destDir],
      signal,
      decompressBzip2(createReadStream(archivePath)),
    );
  } catch (error) {
    throw new Error(
      `Failed to extract ${path.basename(archivePath)}: ${errorMessage(error)} (system tar also failed: ${errorMessage(tarError)})`,
      { cause: error },
    );
  }
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

async function isNonEmptyFile(filePath: string): Promise<boolean> {
  try {
    const s = await stat(filePath);
    return s.isFile() && s.size > 0;
  } catch {
    return false;
  }
}

export async function ensureSherpaOnnxModel(
  options: EnsureSherpaOnnxModelOptions,
): Promise<string> {
  const logger = options.logger.child({
    module: "speech",
    provider: "local",
    component: "model-downloader",
    modelId: options.modelId,
  });

  const spec = getSherpaOnnxModelSpec(options.modelId);
  const modelDir = path.join(options.modelsDir, spec.extractedDir);
  if (await hasRequiredFiles(modelDir, spec.requiredFiles)) {
    return modelDir;
  }

  logger.info({ modelsDir: options.modelsDir }, "Starting model download");

  try {
    const downloadsDir = path.join(options.modelsDir, ".downloads");
    const archiveFilename = path.basename(new URL(spec.archiveUrl).pathname);
    const archivePath = path.join(downloadsDir, archiveFilename);

    if (!(await isNonEmptyFile(archivePath))) {
      await downloadToFile({
        url: spec.archiveUrl,
        outputPath: archivePath,
        signal: options.signal,
      });
    }

    logger.info(
      {
        modelId: options.modelId,
        archivePath,
        modelDir,
      },
      "Extracting model archive",
    );
    await extractTarArchive(archivePath, options.modelsDir, options.signal, logger);

    logger.info(
      {
        modelId: options.modelId,
        modelDir,
      },
      "Verifying downloaded model files",
    );
    if (!(await hasRequiredFiles(modelDir, spec.requiredFiles))) {
      throw new Error(
        `Downloaded and extracted ${archiveFilename}, but required files are still missing in ${modelDir}.`,
      );
    }

    logger.info(
      {
        modelId: options.modelId,
        archivePath,
      },
      "Finalizing model artifacts",
    );
    try {
      await rm(archivePath, { force: true });
    } catch {
      // ignore
    }

    logger.info({ modelDir }, "Model download completed");
    return modelDir;
  } catch (error) {
    logger.error({ err: error }, "Model download failed");
    throw error;
  }
}

export async function ensureSherpaOnnxModels(options: {
  modelsDir: string;
  modelIds: SherpaOnnxModelId[];
  logger: pino.Logger;
  signal?: AbortSignal;
}): Promise<Record<SherpaOnnxModelId, string>> {
  const uniq = Array.from(new Set(options.modelIds));
  const entries: Array<[SherpaOnnxModelId, string]> = await Promise.all(
    uniq.map(async (id) => {
      const modelPath = await ensureSherpaOnnxModel({
        modelsDir: options.modelsDir,
        modelId: id,
        logger: options.logger,
        signal: options.signal,
      });
      return [id, modelPath] as [SherpaOnnxModelId, string];
    }),
  );
  // oxlint-disable-next-line typescript-eslint/no-unsafe-type-assertion
  return Object.fromEntries(entries) as Record<SherpaOnnxModelId, string>;
}
