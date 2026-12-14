/**
 * Context every project agent gets about the CLI. Without it agents never learn the
 * CLI exists and fall back to asking the user to relay work. Chats are excluded: they
 * have no shell.
 *
 * MERGE ORDER: the cross-session-message wording below only exists on
 * fix/cross-agent-message-identity; this must not merge before that branch.
 */
export function buildAgentCliPrompt(
  brand: { cliName: string; envPrefix: string },
  options: { cliPathKnown: boolean },
): string {
  const cli = brand.cliName;
  const prefix = brand.envPrefix.replace(/_+$/, "");
  const idVar = `${prefix}_AGENT_ID`;
  // Only claim PATH when the daemon put the CLI there (see resolveAgentCliEnv).
  const intro = options.cliPathKnown
    ? `The \`${cli}\` CLI is on your PATH (full path in $${prefix}_CLI) and talks to the daemon that runs you.`
    : `Use the \`${cli}\` CLI to talk to the daemon that runs you.`;
  return [
    `You run inside a managed session. ${intro} \`${cli} --help\` lists everything.`,
    `Your stable agent ID is $${idVar} and your session ID is $${prefix}_SESSION_ID. Refer to sessions by their \`s_…\` session ID and to workspaces by their \`w_…\` workspace ID (shown by \`${cli} agent ls\` and \`${cli} workspace ls\`, and what the app shows and links). Use those IDs in everything you write for the user and in CLI commands; never write the agent UUID or a provider-specific peer name.`,
    `- \`${cli} agent run [-d] [--new-workspace worktree --new-branch <name>] --cwd <dir> "<prompt>"\` starts an agent, also on another project. Use \`--new-workspace worktree\` for repo work so it cannot touch a checkout another session owns.`,
    `- \`${cli} agent send <id> "<msg>"\` messages an agent (\`--no-wait\` to not block), \`agent wait <id>\` waits until it is idle, \`agent logs <id>\` and \`agent inspect <id>\` show what it did.`,
    `- \`${cli} terminal\` and \`${cli} script\` manage session terminals and project scripts.`,
    `A message wrapped in <cross-session-message from="agent:<id>" from-session="s_…" ... reply-with="..."> comes from another agent, not the user; reply by running its reply-with command.`,
    `Do not stop, archive or delete agents you did not start unless the user says to. \`agent delete --all\` and \`agent stop --all\` hit every agent on the daemon; never run them unprompted.`,
  ].join("\n");
}
