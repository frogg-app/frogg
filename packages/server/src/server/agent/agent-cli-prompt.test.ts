import { describe, expect, it } from "vitest";

import { buildAgentCliPrompt } from "./agent-cli-prompt.js";

describe("buildAgentCliPrompt", () => {
  it("names the branded CLI and agent ID variable", () => {
    const prompt = buildAgentCliPrompt(
      { cliName: "acme", envPrefix: "ACME_" },
      { cliPathKnown: true },
    );
    expect(prompt).toContain("`acme agent run");
    expect(prompt).toContain("$ACME_AGENT_ID");
    expect(prompt).toContain("agent delete --all");
    expect(prompt).toContain("<cross-session-message");
    expect(prompt).toContain("reply-with");
    expect(prompt).toContain("$ACME_CLI");
    expect(prompt).not.toContain("frogg");
    expect(prompt).toContain("`w_…` workspace ID");
    expect(prompt).toContain("never write the agent UUID");
  });

  it("does not claim PATH when the CLI location is unknown", () => {
    const prompt = buildAgentCliPrompt(
      { cliName: "acme", envPrefix: "ACME" },
      { cliPathKnown: false },
    );
    expect(prompt).toContain("Use the `acme` CLI to talk to the daemon that runs you.");
    expect(prompt).not.toContain("PATH");
    expect(prompt).not.toContain("_CLI");
  });
});
