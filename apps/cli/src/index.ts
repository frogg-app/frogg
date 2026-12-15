// `frogg supervisor` must idle small (its unit is capped), so it skips loading
// the rest of the CLI and the server package.
if (
  process.argv[2] === "supervisor" &&
  !process.argv.includes("--help") &&
  !process.argv.includes("-h")
) {
  const { parseSupervisorArgs, runSupervisor } =
    await import("./commands/daemon/supervisor/main.js");
  await runSupervisor(parseSupervisorArgs(process.argv.slice(3)));
} else {
  const { runCli } = await import("./run.js");
  const exitCode = await runCli(process.argv.slice(2), {
    nodeArgv: [process.argv[0] ?? "node", process.argv[1] ?? "frogg"],
  });
  process.exitCode = exitCode;
}
