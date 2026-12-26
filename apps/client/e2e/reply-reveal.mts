// How replies come in, painted frame by painted frame: the reveal runs top to bottom, nothing shows
// before its turn or as raw markdown, and it keeps up. Then toasts: they count down by themselves.
// A real daemon with the mock provider, see plugins-rig.mts.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build --release)
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/reply-reveal.mts [phone] [fade …] [toasts]
//
// Env: PAGES_DAEMON_PORT (6885), PAGES_WEB_PORT (6887), PAGES_DIST, PAGES_SHOTS.
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import type { Page } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T, until } from "./plugins-rig.mjs";

const phone = process.argv.includes("phone");
/** The parts to walk: reveal modes and "toasts" (all when none is named), so runs can share the work. */
const named = process.argv.slice(2).filter((a) => a !== "phone");
const wants = (part: string) => !named.length || named.includes(part);
const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(what);
  console.log(`· ${what}`);
};

const REPLY = `Partly. **Code is one limit**, but the bigger one is how *little* our texture code can say, see [the docs](https://example.com/a_b) or \`cargo test\`.

## What's **holding** us back

- **One colour per surface.** The kit has 12 general surface textures (painted, clay, wool, wood, stone and so on). Each mostly makes one colour lighter or darker and adds some bumps.
- **They don't know the object's shape.** Paint can't wear off at the edges, dirt can't settle in corners, and \`highlights\` can't follow a form.

\`\`\`rust
fn main() {
    let grain = noise("**not bold**");
    println!("{grain}");
}
\`\`\`

1. First **bake the shape** into the mesh, so wear and dirt know where they belong.
2. Then *blend two materials* by that mask.

| Style | **Works** |
|---|---|
| Painted | yes, \`now\` |
| Pixel art | no |

> A quoted **thought** to end on.

---

Want me to build that test scene on a separate branch, without publishing it? END.`;

interface Frame {
  t: number;
  text: string;
  /** Each word, marker, row and line in order: what it is, and its opacity. */
  units: [string, number][];
  moving: number;
}

/** Samples the last reply on every frame until it is at rest at its END. */
async function record(page: Page) {
  await page.evaluate(() => {
    const w = window as unknown as { frames: unknown[]; sampling: boolean };
    w.frames = [];
    w.sampling = true;
    const own = (el: Element, pseudo?: string) => Number(getComputedStyle(el, pseudo).opacity);
    const frame = (t: number) => {
      if (!w.sampling) return;
      requestAnimationFrame(frame);
      const root = [...document.querySelectorAll(".chat-main .tl-reply-body")].at(-1);
      if (!root) return;
      const units: [string, number][] = [];
      const walk = (n: Node, alpha: number) => {
        for (const c of n.childNodes) {
          if (c instanceof Text) {
            for (const word of c.data.split(/\s+/)) if (word) units.push([word, alpha]);
          } else if (c instanceof HTMLElement) {
            if (c.tagName === "BUTTON" || c.matches(".rv-over, .fr-fence-lang")) continue;
            const a = Math.min(alpha, own(c));
            if (c.tagName === "LI") units.push(["<marker>", Math.min(a, own(c, "::before"))]);
            if (["TR", "HR", "BLOCKQUOTE"].includes(c.tagName)) units.push([`<${c.tagName}>`, a]);
            if (c.className === "fr-fence") units.push(["<fence>", a]);
            walk(c, a);
          }
        }
      };
      walk(root, 1);
      w.frames.push({
        t,
        text: (root as HTMLElement).innerText,
        units,
        moving: root.querySelectorAll(".rv, .rv-el, .rv-li").length,
      });
    };
    requestAnimationFrame(frame);
  });
  return async (): Promise<Frame[]> => {
    await until("reply at rest", async () =>
      page.evaluate(() => {
        const f = (window as unknown as { frames: Frame[] }).frames.at(-1);
        return !!f && f.text.includes("END.") && f.moving === 0;
      }),
    );
    return page.evaluate(() => {
      const w = window as unknown as { frames: Frame[]; sampling: boolean };
      w.sampling = false;
      return w.frames;
    });
  };
}

/** What a run of frames got wrong. */
function faults(frames: Frame[], mode: string) {
  const out: string[] = [];
  let last = 0;
  let prev: Frame | null = null;
  let since: number | null = null;
  for (const f of frames) {
    // Scramble's noise has every character in it.
    const raw = /\*\*[^n ]|```|\]\(|^\s*[-#>|]+\s*$/m;
    if (mode !== "scramble" && raw.test(f.text.replace('"**not bold**"', "")))
      out.push(`raw markdown: ${JSON.stringify(f.text.slice(-60))}`);
    const size = f.units.reduce((n, [what]) => n + what.length, 0);
    if (size < last) out.push(`went back from ${last} to ${size}`);
    last = size;
    if (["fade", "blur", "slide", "type"].includes(mode)) {
      // Nothing is there in full the first time it is painted.
      const known = prev?.units.length ?? 0;
      const flash = f.units.slice(known).find(([, a]) => a > 0.75);
      if (flash && f.text !== prev?.text && f.t - (prev?.t ?? 0) < 40)
        out.push(`shown before its turn: ${flash[0]}`);
      // Nor ahead of what is above it, but for the frame or two a new element's animation takes to
      // start.
      let low = 1;
      let by = "";
      let ahead = "";
      for (const [what, a] of f.units) {
        if (a > low + 0.2)
          ahead ||= `${what} is ahead: ${a.toFixed(2)} over ${by} ${low.toFixed(2)}`;
        if (a < low) [low, by] = [a, what];
      }
      since = ahead ? (since ?? f.t) : null;
      if (since !== null && f.t - since > 60) out.push(ahead);
    }
    prev = f;
  }
  return [...new Set(out)];
}

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6885),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6887),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const c = new DaemonClient({
      url: `ws://127.0.0.1:${host.port}/ws`,
      clientId: "e2e-reveal",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (u, o) => new WebSocket(u, o?.protocols, { headers: o?.headers }) as never,
    });
    await c.connect();
    const cwd = path.join(scratch, "work", "talk");
    mkdirSync(cwd, { recursive: true });
    await c.addProject(cwd);
    const agent = await c.createAgent({
      provider: "mock",
      cwd,
      title: "Talk",
      initialPrompt: "hi",
    });
    const send = (parts: string[], ms: number) =>
      c.sendAgentMessage(
        agent.id,
        `emit timeline items: ${JSON.stringify(
          parts.flatMap((text) => [
            { item: { type: "wait", ms } },
            { item: { type: "assistant_message", text } },
          ]),
        )}`,
      );
    const first = await context();
    const setup = await first.newPage();
    await pairFirst(setup, url, host);
    const state = await first.storageState();
    await first.close();
    const ctx = await context(phone, state);
    // tsx names the functions it compiles with a helper the page does not have.
    await ctx.addInitScript(
      "globalThis.__name = (f) => f; localStorage.setItem('frogg.motion', 'on')",
    );
    const page = await ctx.newPage();
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    const open = async (mode: string) => {
      await page.goto(url);
      await page.evaluate((m) => {
        const p = JSON.parse(localStorage.getItem("frogg.next.prefs") ?? "{}");
        localStorage.setItem("frogg.next.prefs", JSON.stringify({ ...p, textReveal: m }));
      }, mode);
      await page.reload();
      const tab = page.locator(".tab").filter({ hasText: "Sessions" });
      if (phone) await tab.click();
      else await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
      await page.locator(".srow2").filter({ hasText: "Talk" }).first().click();
      await page.locator(".tl-reply-body").first().waitFor({ timeout: T });
      await page.waitForTimeout(700);
    };

    const chunks = (n: number) => REPLY.match(new RegExp(`[^]{1,${n}}`, "g")) ?? [];
    let plain = "";
    for (const mode of ["fade", "blur", "slide", "type", "glow", "wipe", "scramble", "caret"]) {
      if (!wants(mode)) continue;
      await open(mode);
      check(
        (await page.locator(".tl-reply-body .rv, .tl-reply-body .rv-el").count()) === 0,
        `${mode}: history does not animate`,
      );
      for (const [name, texts, ms] of [
        ["all at once", [REPLY], 0],
        ["in pieces", chunks(37), 60],
      ] as const) {
        if (mode !== "fade" && name === "all at once") continue;
        const done = await record(page);
        const replies = await page.locator(".tl-reply-body").count();
        await send([...texts], ms);
        await until("a new reply", async () => {
          return (await page.locator(".tl-reply-body").count()) > replies;
        });
        if (shots) {
          await page.waitForTimeout(name === "in pieces" ? 700 : 150);
          await page.screenshot({
            path: path.join(shots, `${mode}-${name.replace(/ /g, "-")}.png`),
          });
        }
        const all = await done();
        // From the first frame of the new reply; before it is the one above.
        const start = all.findLastIndex((f) => f.units.length < 3);
        const frames = all.slice(Math.max(start, 0));
        const bad = faults(frames, mode);
        if (bad.length) throw new Error(`${mode}, ${name}:\n${bad.slice(0, 12).join("\n")}`);
        const end = frames.find((f) => f.text.includes("END."));
        const took = Math.round((end?.t ?? 0) - (frames[0]?.t ?? 0));
        const wait = texts.length * ms;
        check(
          took < wait * 1.25 + 1400,
          `${mode}, ${name}: in order, ${took} ms (sent in ${wait})`,
        );
        const text = frames.at(-1)?.text ?? "";
        plain ||= text;
        check(text === plain, `${mode}, ${name}: ends as the plain reply`);
      }
    }

    // Toasts. The pointer rests where they come up, and raising one does not move it.
    if (!phone && wants("toasts")) {
      if (!wants("caret")) await open("fade");
      await page.locator('[aria-label="Settings"]').filter({ visible: true }).first().click();
      await page.getByText("About", { exact: true }).first().click();
      const show = page.getByRole("button", { name: "Show done" });
      await show.waitFor({ timeout: T });
      const raise = () => show.evaluate((b) => (b as HTMLElement).click());
      const toast = page.locator(".toast");
      const gone = async (what: string, from: number) => {
        await until(what, async () => (await toast.count()) === 0);
        const ms = Date.now() - from;
        check(ms < 6500, `${what}: gone in ${ms} ms`);
      };
      await raise();
      await toast.first().waitFor();
      await page.waitForTimeout(400);
      const box = await toast.first().boundingBox();
      if (!box) throw new Error("no toast");
      const at = [box.x + 60, box.y + box.height - 12] as const;
      await until("the first toast goes", async () => (await toast.count()) === 0);
      await page.mouse.move(...at);
      await raise();
      await gone("a toast under a resting pointer", Date.now());

      // Closing the one under the pointer does not hold the one below it.
      await raise();
      await raise();
      await page.waitForTimeout(400);
      await toast.first().getByRole("button", { name: "Dismiss" }).click();
      await gone("the toast left after closing one", Date.now());

      // A mouse that moves over it does hold it, until it leaves.
      await raise();
      await page.waitForTimeout(400);
      for (let i = 0; i < 7; i++) {
        await page.mouse.move(at[0] + i, at[1]);
        await page.waitForTimeout(1000);
      }
      check((await toast.count()) === 1, "a moving mouse holds a toast");
      check((await page.locator(".toast-drain.held").count()) === 1, "and its line");
      await page.mouse.move(300, 700);
      await gone("the toast the mouse left", Date.now());
    }
    check(errors.length === 0, `no page errors ${errors.join("\n")}`);
    await c.close();
  },
);
