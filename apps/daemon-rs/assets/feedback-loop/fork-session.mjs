// Native fork of a Claude session (Agent SDK forkSession): copies the transcript under a new
// session id with no model call. Used by the Rust daemon's feedback-loop worker.
//   node fork-session.mjs <sessionId> <cwd>   prints {"sessionId": "<new>"}
// Env: CLAUDE_CONFIG_DIR (account config dir), FL_SDK (path to the SDK's sdk.mjs).
import fs from "node:fs"; import os from "node:os"; import path from "node:path";
const [sid, cwd] = process.argv.slice(2);
if (!sid || !cwd) { console.error("usage: fork-session.mjs <sessionId> <cwd>"); process.exit(2) }
const rel = "node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs";
const cands = [process.env.FL_SDK, process.env.FROGG_DAEMON_DIR && path.join(process.env.FROGG_DAEMON_DIR, rel),
  path.join(os.homedir(), ".local/share/frogg/current/daemon", rel), path.join(process.cwd(), rel)].filter(Boolean);
const sdkPath = cands.find(p => fs.existsSync(p));
if (!sdkPath) { console.error("claude-agent-sdk not found; set FL_SDK"); process.exit(3) }
const sdk = await import(sdkPath);
const fork = await sdk.forkSession(sid, { dir: cwd });
console.log(JSON.stringify({ sessionId: fork.sessionId }));
