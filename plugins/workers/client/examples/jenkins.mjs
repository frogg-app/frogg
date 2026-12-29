// A sketch of a provider for Jenkins, to copy into a plugin of its own. While builds wait for its label, it
// runs a Jenkins agent on a lent computer, in a fresh sandbox for each build. Not run against a real Jenkins.
//
// In Jenkins, make a permanent agent: launched by connecting it to the controller, 1 executor, the label
// below, used only for jobs that ask for it. On this host, make the `jdk` tool pack. If the
// controller is on your own network, add its host:port to "Private addresses CI jobs may reach".
//
//   JENKINS_URL=http://jenkins.lan:8080 JENKINS_USER=me JENKINS_TOKEN=... node jenkins.mjs <data folder>
import { Runners } from "../runners.mjs";

const url = process.env.JENKINS_URL.replace(/\/$/, "");
const agent = process.env.JENKINS_AGENT ?? "frogg";
const label = process.env.JENKINS_LABEL ?? "frogg";
const wait = (ms) => new Promise((done) => setTimeout(done, ms));

const login = Buffer.from(`${process.env.JENKINS_USER}:${process.env.JENKINS_TOKEN}`);
async function jenkins(path) {
  const r = await fetch(url + path, {
    headers: { authorization: `Basic ${login.toString("base64")}` },
    signal: AbortSignal.timeout(20_000),
  });
  if (!r.ok) throw new Error(`Jenkins answered ${r.status} for ${path}`);
  return r;
}
const json = async (path) => (await jenkins(path)).json();

const runners = new Runners({ id: "jenkins", name: "Jenkins", dataDir: process.argv[2] });

/** Runs the agent for one build. */
async function runOne() {
  // The user's login stays here. The sandbox gets this agent's own secret, which only joins as it.
  const jnlp = await (await jenkins(`/computer/${agent}/jenkins-agent.jnlp`)).text();
  const secret = jnlp.match(/<argument>([0-9a-f]{64})<\/argument>/)[1];
  const jar = Buffer.from(await (await jenkins("/jnlpJars/agent.jar")).arrayBuffer());
  const job = await runners.submit({
    label: `Jenkins: ${label}`,
    os: "windows",
    tools: ["jdk"],
    // In a file, so that it isn't in the list of processes.
    files: [
      { path: "agent.jar", data: jar.toString("base64") },
      { path: "secret", data: Buffer.from(secret).toString("base64") },
    ],
    command: [
      "java",
      "-jar",
      "agent.jar",
      "-url",
      `${url}/`,
      "-name",
      agent,
      "-secret",
      "@secret",
    ].concat("-webSocket", "-noReconnect", "-workDir", "${work}"),
    timeLimitMinutes: 120,
  });
  let built = false;
  while (true) {
    await wait(5000);
    const now = await runners.job(job.id);
    if (now.state === "ended") return console.log(`agent ended: ${now.reason} ${now.detail}`);
    const { idle, offline } = await json(`/computer/${agent}/api/json`);
    built ||= !idle;
    // One build per sandbox, so that builds can't leave anything for each other.
    if (built && idle && !offline) await runners.cancel(job.id);
  }
}

while (true) {
  try {
    const state = await runners.register();
    const queue = state === "allowed" ? (await json("/queue/api/json")).items : [];
    const ours = queue.some((i) => i.why?.includes(`‘${label}’`) || i.why?.includes(`‘${agent}’`));
    if (ours && (await runners.workers()).some((w) => w.state === "free")) await runOne();
  } catch (e) {
    console.log(e.message);
  }
  await wait(15_000);
}
