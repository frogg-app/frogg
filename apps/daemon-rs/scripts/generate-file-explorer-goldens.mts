// Runs the real TS WorkspaceFilesSession over tests/fixtures/files/spec.json and writes
// tests/fixtures/files/expected.json, the goldens the Rust file explorer is checked against.
//   node --import tsx apps/daemon-rs/scripts/generate-file-explorer-goldens.mts
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import pino from "pino";
import { WorkspaceFilesSession } from "../../../packages/server/src/server/session/files/workspace-files-session.ts";

const fixtures = path.resolve(import.meta.dirname, "../tests/fixtures/files");
const spec = JSON.parse(readFileSync(path.join(fixtures, "spec.json"), "utf8"));
const T = mkdtempSync(path.join(tmpdir(), "frogg-files-golden-"));
const at = (p: string) => path.join(T, p);
const sub = (s: string) => s.replaceAll("<T>", T);

for (const dir of spec.dirs) mkdirSync(at(dir.path), { recursive: true });
for (const file of spec.files) {
  mkdirSync(path.dirname(at(file.path)), { recursive: true });
  writeFileSync(
    at(file.path),
    file.base64 !== undefined ? Buffer.from(file.base64, "base64") : file.text,
  );
  utimesSync(at(file.path), new Date(file.mtime), new Date(file.mtime));
}
for (const link of spec.symlinks) symlinkSync(link.target, at(link.path));
// Directory mtimes last, deepest first, since creating children moves them.
for (const dir of spec.dirs.toReversed())
  utimesSync(at(dir.path), new Date(dir.mtime), new Date(dir.mtime));

const roots = spec.workspaces
  .filter((w: { archived: boolean }) => !w.archived)
  .map((w: { cwd: string }) => at(w.cwd));
const results: Record<string, unknown> = {};
for (const c of spec.cases) {
  let emitted: unknown = null;
  const session = new WorkspaceFilesSession({
    host: {
      emit: (m: unknown) => (emitted = m),
      emitBinary: async () => {},
      hasBinaryChannel: () => false,
    },
    downloadTokenStore: {} as never,
    froggHome: at("home"),
    logger: pino({ level: "silent" }),
    getRole: () => c.role,
    listWorkspaceRoots: async () => roots,
  } as never);
  const cwd = c.cwd.trim() ? c.cwd.replace(c.cwd.trim(), at(c.cwd.trim())) : c.cwd;
  await session.handleFileExplorerRequest({
    type: "file_explorer_request",
    cwd,
    ...(c.path !== undefined ? { path: sub(c.path) } : {}),
    mode: c.mode,
    requestId: c.name,
    ...(c.probe ? { probe: true } : {}),
    ...(c.maxBytes ? { maxBytes: c.maxBytes } : {}),
  } as never);
  session.dispose();
  results[c.name] = JSON.parse(
    JSON.stringify(emitted)
      .replaceAll(T, "<T>")
      .replace(/"revision":"\d+:\d+:(\d+):(\d+)"/g, '"revision":"<DEV>:<INO>:$1:$2"'),
  );
}
writeFileSync(path.join(fixtures, "expected.json"), JSON.stringify(results, null, 2) + "\n");
rmSync(T, { recursive: true, force: true });
console.log(`wrote ${Object.keys(results).length} cases`);
