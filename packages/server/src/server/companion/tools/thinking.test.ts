import { describe, expect, it, vi } from "vitest";
import pino from "pino";

const resolveMock = vi.fn(async () => [{ provider: "claude", model: "haiku" }]);
const generateMock = vi.fn(async () => ({ answer: "ok" }));

vi.mock("../../agent/structured-generation-providers.js", () => ({
  resolveStructuredGenerationProviders: resolveMock,
}));
vi.mock("../../agent/agent-response-loop.js", () => ({
  generateStructuredAgentResponseWithFallback: generateMock,
}));

const { createCompanionSubagentRunner } = await import("./thinking.js");

describe("createCompanionSubagentRunner", () => {
  it("reads the generated-text model config on every job", async () => {
    let providers = [{ provider: "claude", model: "haiku" }];
    const run = createCompanionSubagentRunner({
      agentManager: {} as never,
      providerSnapshotManager: { listProviders: async () => [] },
      daemonConfig: () => ({ metadataGeneration: { providers } }),
      cwd: "/tmp",
      logger: pino({ level: "silent" }),
    });
    const request = { kind: "think", label: "x", question: "q", agentId: null } as const;
    await run(request);
    providers = [{ provider: "codex", model: "gpt-5.4-mini" }];
    await run(request);
    const seen = resolveMock.mock.calls.map(
      (call) => (call as unknown as [{ daemonConfig: unknown }])[0].daemonConfig,
    );
    expect(seen).toEqual([
      { metadataGeneration: { providers: [{ provider: "claude", model: "haiku" }] } },
      { metadataGeneration: { providers: [{ provider: "codex", model: "gpt-5.4-mini" }] } },
    ]);
    expect(generateMock).toHaveBeenCalledWith(
      expect.objectContaining({ providers: [{ provider: "claude", model: "haiku" }] }),
    );
  });
});
