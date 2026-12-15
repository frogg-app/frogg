import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { transformSync } from "@babel/core";
import * as zustand from "zustand";
import { describe, expect, it } from "vitest";
import {
  useWorkspaceDraftSubmissionStore,
  type PendingWorkspaceDraftSubmission,
} from "./workspace-draft-submission-store";

const PENDING: PendingWorkspaceDraftSubmission = {
  serverId: "server-1",
  workspaceId: "workspace-1",
  draftId: "draft-1",
  text: "hello",
  attachments: [],
  cwd: "/repo",
  provider: "codex",
  clientMessageId: "msg-1",
  timestamp: 1,
};
const KEY = { serverId: "server-1", workspaceId: "workspace-1", draftId: "draft-1" };

/** The store as the production web export builds it: Vitest's own transform hides Babel's bugs. */
function loadWebExportStore(): typeof useWorkspaceDraftSubmissionStore {
  const require = createRequire(import.meta.url);
  const filename = path.resolve(__dirname, "workspace-draft-submission-store.ts");
  const output = transformSync(readFileSync(filename, "utf8"), {
    filename,
    babelrc: false,
    configFile: false,
    presets: [require.resolve("babel-preset-expo")],
    caller: {
      name: "metro",
      bundler: "metro",
      platform: "web",
      isDev: false,
      projectRoot: path.resolve(__dirname, "../.."),
    } as never,
  });
  const module = { exports: {} as { useWorkspaceDraftSubmissionStore: never } };
  const load = (id: string) => (id === "zustand" ? zustand : require(id));
  // oxlint-disable-next-line typescript/no-implied-eval -- runs the compiled store under test
  new Function("require", "module", "exports", output?.code ?? "")(load, module, module.exports);
  return module.exports.useWorkspaceDraftSubmissionStore;
}

describe.each([
  ["source", () => useWorkspaceDraftSubmissionStore],
  ["web export", loadWebExportStore],
])("workspace draft submission store (%s)", (_name, load) => {
  it("hands a pending submission to only one of several mounted drafts", () => {
    const store = load();
    store.getState().setPending(PENDING);
    store.getState().setPending({ ...PENDING, draftId: "draft-2" });

    expect(store.getState().consumePending(KEY)).toEqual(PENDING);
    expect(store.getState().consumePending(KEY)).toBeNull();
    expect(Object.keys(store.getState().pendingByDraftId)).toEqual(["draft-2"]);
  });
});
