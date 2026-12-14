import { Command } from "commander";
import { expect, test } from "vitest";
import { addDaemonLifecycleCommands } from "./index.js";

test("the upstream build keeps its update command", () => {
  const program = addDaemonLifecycleCommands(new Command());
  expect(program.commands.map((command) => command.name())).toContain("update");
});
