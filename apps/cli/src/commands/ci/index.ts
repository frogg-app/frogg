import { Command } from "commander";
import { addDaemonHostOption } from "../../utils/command-options.js";
import { connectToDaemon } from "../../utils/client.js";
import { runLocalCiRun } from "./run.js";

export function createCiCommand(): Command {
  const ci = new Command("ci").description("Local build runs shown in the CI pane");

  addDaemonHostOption(
    ci
      .command("run")
      .description(
        "Run a command as a local CI run: output goes to the terminal and the run's log, and the exit code is recorded",
      )
      .option("--name <name>", "Run name in the CI pane (default: the command)")
      .option("--cwd <path>", "Directory to run in (default: current directory)")
      .argument("<command...>", "Command and arguments, after --"),
  ).action(async (command: string[], options: { name?: string; cwd?: string; host?: string }) => {
    process.exitCode = await runLocalCiRun(
      { command, name: options.name, cwd: options.cwd, host: options.host },
      { connect: (host) => connectToDaemon({ host }) },
    );
  });

  return ci;
}
