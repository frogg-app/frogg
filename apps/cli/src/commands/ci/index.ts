import { Command } from "commander";
import { runCiWatchCommand } from "./watch.js";

export function createCiCommand(): Command {
  const ci = new Command("ci").description("Wait for CI runs");
  ci.command("watch")
    .description("Wait for a GitHub Actions run and print how it ended")
    .argument("[run]", "Run number or address (default: the newest on the current branch)")
    .option("--repo <owner/name>", "Repository (default: the current directory's)")
    .option("--branch <name>", "Branch to find the newest run on (default: the current one)")
    .option("--then <workflow>", "When it passes, wait for the run of this workflow it starts too")
    .option("--interval <seconds>", "Time between checks (at least 5)", "30")
    .option("--timeout <minutes>", "Give up after this long (0: never)", "0")
    .option("--json", "Output in JSON format")
    .action((run: string | undefined, _options: unknown, command: Command) =>
      runCiWatchCommand(run, command.optsWithGlobals()),
    );
  return ci;
}
