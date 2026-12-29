// Runs CI jobs on computers lent through Frogg Workers, from another Frogg plugin or any program on
// this host. No dependencies: copy this file into your plugin. The reference is ../README.md.
import { randomBytes } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import http from "node:http";
import path from "node:path";

export class RunnersError extends Error {
  constructor(message, status) {
    super(message);
    this.name = "RunnersError";
    /** HTTP status; 0 when Frogg Workers isn't running. */
    this.status = status;
  }
}

export class Runners {
  #access = null;
  #key = null;

  /**
   * id: short and lasting, such as "jenkins". name: what people see.
   * dataDir: your plugin's data folder (ctx.plugin.dataDir); your key is kept there.
   * workersDir: the data folder of the Frogg Workers plugin; found beside yours when left out.
   */
  constructor({ id, name, dataDir, workersDir }) {
    this.id = id;
    this.name = name;
    this.keyFile = path.join(dataDir, "frogg-workers.key");
    this.workersDir = workersDir ?? path.join(dataDir, "..", "frogg.workers");
  }

  async #ownKey() {
    if (this.#key) return this.#key;
    try {
      this.#key = (await readFile(this.keyFile, "utf8")).trim();
    } catch (e) {
      if (e.code !== "ENOENT") throw e;
      const key = randomBytes(32).toString("hex");
      await mkdir(path.dirname(this.keyFile), { recursive: true });
      await writeFile(this.keyFile, key, { mode: 0o600, flag: "wx" });
      this.#key = key;
    }
    return this.#key;
  }

  /** The token changes when Frogg Workers restarts, so this is read again for every introduction. */
  async #find() {
    try {
      const a = JSON.parse(await readFile(path.join(this.workersDir, "api.json"), "utf8"));
      if (a.version !== 1) throw new RunnersError(`unknown API version ${a.version}`, 0);
      return (this.#access = a);
    } catch (e) {
      if (e instanceof RunnersError) throw e;
      throw new RunnersError("Frogg Workers isn't running on this host", 0);
    }
  }

  /** Sends one request. Resolves with the response, its body unread. */
  #send(method, to, key, body, signal) {
    const text = body === undefined ? null : JSON.stringify(body);
    const headers = { authorization: `Bearer ${key}` };
    if (text !== null) {
      headers["content-type"] = "application/json";
      headers["content-length"] = Buffer.byteLength(text);
    }
    return new Promise((resolve, reject) => {
      const r = http.request(this.#access.url + to, { method, headers, signal, agent: false });
      r.on("response", resolve);
      r.on("error", (e) => reject(e.name === "AbortError" ? e : new RunnersError(e.message, 0)));
      r.end(text ?? undefined);
    });
  }

  async #call(method, to, body, key) {
    if (!this.#access) await this.#find();
    const res = await this.#send(method, to, key ?? (await this.#ownKey()), body);
    let text = "";
    for await (const part of res) text += part;
    const out = JSON.parse(text);
    if (res.statusCode >= 400) throw new RunnersError(out.error, res.statusCode);
    return out;
  }

  /**
   * Introduces this provider; call it again after Frogg Workers restarted. Resolves with "waiting"
   * until a person allows it in Frogg, then "allowed", or "blocked".
   */
  async register() {
    const { token } = await this.#find();
    const me = { id: this.id, name: this.name, key: await this.#ownKey() };
    return (await this.#call("POST", "/providers", me, token)).state;
  }

  /** Computers: { id, name, os, arch, labels, tools, state: "free" | "busy" | "paused" | "off", why }. */
  async workers() {
    return (await this.#call("GET", "/workers")).workers;
  }

  /** Starts a job. The fields are in the README. Resolves with the job, "queued". */
  submit(job) {
    return this.#call("POST", "/jobs", job);
  }

  job(id) {
    return this.#call("GET", `/jobs/${id}`);
  }

  async jobs() {
    return (await this.#call("GET", "/jobs")).jobs;
  }

  cancel(id) {
    return this.#call("DELETE", `/jobs/${id}`);
  }

  async *#lines(to, signal) {
    if (!this.#access) await this.#find();
    const res = await this.#send("GET", to, await this.#ownKey(), undefined, signal);
    let rest = "";
    res.setEncoding("utf8");
    try {
      for await (const part of res) {
        const lines = (rest + part).split("\n");
        rest = lines.pop();
        for (const line of lines) {
          const e = JSON.parse(line);
          if (e.event !== "ping") yield e;
        }
      }
    } finally {
      res.destroy();
    }
    if (res.statusCode >= 400) throw new RunnersError(JSON.parse(rest).error, res.statusCode);
  }

  /** Changes, as they come: { event: "workers", workers } and { event: "job", job }. */
  events(signal) {
    return this.#lines("/events", signal);
  }

  /** A job until its end: { event: "output", stream, data: Buffer }, "job", then "ended". */
  async *follow(id, { from = 0, signal } = {}) {
    for await (const e of this.#lines(`/jobs/${id}/output?from=${from}`, signal)) {
      yield e.event === "output" ? { ...e, data: Buffer.from(e.data, "base64") } : e;
    }
  }
}
