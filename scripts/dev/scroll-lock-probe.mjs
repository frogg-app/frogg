#!/usr/bin/env node
// Browser probe for the Rust client's thread scroll lock (apps/client/ui/src/views/chat/mod.rs)
// and the Files panel context menu. Runs against the mock preview stack:
//
//   node --import tsx scripts/dev/preview.mts --rs     # in one terminal (mock provider)
//   node scripts/dev/scroll-lock-probe.mjs [--shots DIR] [--headed]
//
// It pairs a fresh headless browser through the daemon's local token (.dev/preview/state.json),
// opens "Preview chat" (mock provider, ten-second stream) and checks:
//   (a) pinned at the bottom, a streaming reply keeps the view at the end;
//   (b) scrolled up, streamed rows, expanding tool rows and images loading above the fold leave
//       the top visible element within 1px of where it was;
//   (c) scrolled back to the bottom, follow mode resumes for the next stream;
//   (d) Files panel: right-click a node, elementFromPoint at the menu's centre hits the menu.
// Exits non-zero when a check fails.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const shotsDir = args.includes("--shots") ? args[args.indexOf("--shots") + 1] : null;
const stateFile = path.join(root, ".dev/preview/state.json");
const st = JSON.parse(fs.readFileSync(stateFile, "utf8"));
const token = fs.readFileSync(path.join(st.home, "local-token"), "utf8").trim();
const daemonPort = st.daemonEndpoint.split(":").pop();

const results = [];
const check = (name, ok, detail) => {
  results.push({ name, ok, detail });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  (${detail})` : ""}`);
};

const offer = await fetch(`http://127.0.0.1:${daemonPort}/api/setup/offer`, {
  method: "POST",
  headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
  body: "{}",
}).then((r) => r.json());

const browser = await chromium.launch({ headless: !args.includes("--headed") });
const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
page.on("pageerror", (e) => console.log("pageerror:", e.message));
// The app keeps still on a scripted page; this probe times the unfold animation.
await page.addInitScript(() => localStorage.setItem("frogg.motion", "on"));
if (process.env.PROBE_DEBUG) {
  page.on("console", (m) => console.log("  console:", m.text()));
  await page.addInitScript(() => (window.__debug = true));
}
const shot = async (name) => {
  if (!shotsDir) return;
  fs.mkdirSync(shotsDir, { recursive: true });
  await page.screenshot({ path: path.join(shotsDir, `${name}.png`) });
};

await page.goto(`${st.localWebUrl}/?pair=${encodeURIComponent(offer.url)}`);
await page.getByRole("button", { name: "Pair", exact: true }).click();
await page
  .getByText("Skip setup")
  .click({ timeout: 15_000 })
  .catch(() => {});
await page.getByText("Preview chat").first().click();
await page.waitForSelector(".chat-scroll");

// Page-side helpers.
await page.evaluate(() => {
  const w = window;
  w.__scroller = () => document.querySelector(".chat-scroll");
  w.__gap = () => {
    const s = w.__scroller();
    return s.scrollHeight - s.scrollTop - s.clientHeight;
  };
  // An element's layout offset from the scroller's visible top: offsetTop chain, so enter
  // animations' transforms don't read as movement. SVG children measure by their HTML parent.
  w.__layoutOffset = (el) => {
    const chain = (e) => {
      let y = 0;
      for (; e; e = e.offsetParent) y += e.offsetTop;
      return y;
    };
    while (el && !(el instanceof HTMLElement)) el = el.parentElement;
    const s = w.__scroller();
    return chain(el) - chain(s) - s.scrollTop;
  };
  // The deepest element under a point just inside the scroller's top edge, and its offset.
  w.__topVisible = () => {
    const s = w.__scroller();
    const r = s.getBoundingClientRect();
    const body = s.firstElementChild.getBoundingClientRect();
    const x = body.left + Math.min(80, body.width / 2);
    for (let dy = 4; dy < r.height; dy += 6) {
      const el = document.elementFromPoint(x, r.top + dy);
      if (el && s.contains(el) && el !== s && el !== s.firstElementChild) {
        return { el, top: w.__layoutOffset(el) };
      }
    }
    return null;
  };
  // Gap as painted: a ResizeObserver created after the app's runs after its correction in the
  // same frame, so it sees what reaches the screen (sampling from a task would catch the DOM
  // between a streamed delta and the correction).
  w.__gapMax = 0;
  // Height of rows added after the current last row (the thread is windowed, so the total
  // scrollHeight can shrink while a reply streams).
  w.__markEnd = () => {
    w.__gapMax = 0;
    w.__endRow = w.__scroller().firstElementChild.lastElementChild;
  };
  w.__grown = () => {
    let h = 0;
    for (let e = w.__endRow?.nextElementSibling; e; e = e.nextElementSibling) h += e.offsetHeight;
    return h;
  };
  w.__gapRO = new ResizeObserver(() => {
    if (w.__scroller()) w.__gapMax = Math.max(w.__gapMax, w.__gap());
  });
  w.__gapRO.observe(w.__scroller().firstElementChild);
  w.__frames = (n) =>
    new Promise((res) => {
      const step = (k) => {
        if (k === 0) res();
        else requestAnimationFrame(() => step(k - 1));
      };
      step(n);
    });
});

const send = async (text) => {
  const box = page.locator(".composer textarea, textarea").last();
  await box.click();
  await box.fill(text);
  await box.press("Enter");
};
const waitIdle = async (timeout = 60_000) => {
  const start = Date.now();
  await page.waitForTimeout(1500);
  let last = -1;
  let still = 0;
  while (Date.now() - start < timeout) {
    const h = await page.evaluate(() => window.__scroller().scrollHeight);
    still = h === last ? still + 1 : 0;
    last = h;
    if (still >= 6) return;
    await page.waitForTimeout(250);
  }
};

// (a) Follow at the bottom while a reply streams.
await page.evaluate(() => window.__markEnd());
await send("probe one: stream a realistic reply");
await waitIdle();
const { maxGap, grew } = await page.evaluate(() => ({
  maxGap: window.__gapMax,
  grew: window.__grown(),
}));
const endGap = await page.evaluate(() => window.__gap());
await shot("a-follow");
check("a: content streamed", grew > 200, `grew ${grew}px`);
check("a: view follows while streaming", maxGap < 48, `max gap ${maxGap}px`);
check("a: view at the end once settled", endGap <= 1, `gap ${endGap}px`);

// Make sure there is enough history to scroll in.
if ((await page.evaluate(() => window.__scroller().scrollHeight)) < 3000) {
  await send("probe two: stream another reply");
  await waitIdle();
}

// (b) Scrolled up: nothing on screen moves.
// A wheel scroll animates (smooth scrolling), so its tail would read as drift; this jumps
// instantly, which the client sees as the same upward user scroll.
const scrollUp = async () => {
  await page.evaluate(async () => {
    window.__scroller().scrollTop -= 900;
    await window.__frames(3);
  });
  await page.waitForTimeout(200);
};
const measure = async (label, mutate) => {
  if (process.env.PROBE_DEBUG) console.log(`--- ${label}`);
  await page.evaluate(() => {
    const t = window.__topVisible();
    window.__mark = t;
  });
  const before = await page.evaluate(() => window.__mark && window.__mark.top);
  await mutate();
  const st0 = await page.evaluate(() => window.__scroller().scrollTop);
  const after = await page.evaluate(async () => {
    // Long enough for the 200ms unfold animation and late image decodes.
    await new Promise((r) => setTimeout(r, 400));
    await window.__frames(3);
    const m = window.__mark;
    if (!m || !m.el.isConnected) return null;
    return window.__layoutOffset(m.el);
  });
  const drift = after === null || before === null ? NaN : Math.abs(after - before);
  const st1 = await page.evaluate(() => window.__scroller().scrollTop);
  if (process.env.PROBE_DEBUG) {
    console.log(
      await page.evaluate(() => {
        const s = window.__scroller();
        const t = s.getBoundingClientRect().top;
        const m = window.__mark?.el;
        const out = [];
        for (let e = m; e && e !== s; e = e.parentElement) {
          const r = e.getBoundingClientRect();
          out.push(
            `${e.tagName}.${e.className} top=${(r.top - t).toFixed(1)} h=${r.height.toFixed(0)}`,
          );
        }
        return out.join("\n");
      }),
    );
  }
  check(
    `b: ${label}`,
    drift < 1,
    `drift ${Number.isNaN(drift) ? "n/a" : drift.toFixed(2)}px, scrollTop ${st0} -> ${st1}`,
  );
};

await scrollUp();
check("b: unpinned after scrolling up", (await page.evaluate(() => window.__gap())) > 200);

// Streaming below the fold.
await send("probe three: stream while scrolled up");
await page.waitForTimeout(300);
await scrollUp();
await measure("streamed rows below", () => page.waitForTimeout(3000));

// Expanding tool rows above and below the top visible element.
await measure("tool rows expanding above", async () => {
  await page
    .evaluate(() => {
      const s = window.__scroller();
      const top = s.getBoundingClientRect().top;
      const rows = [...s.querySelectorAll(".tool-row[aria-expanded='false']")].filter(
        (r) => r.getBoundingClientRect().bottom < top,
      );
      rows.slice(-4).forEach((r) => r.click());
      return rows.length;
    })
    .then((n) => console.log(`      (${n} collapsed tool rows above the fold)`));
});
await measure("tool rows expanding in view", async () => {
  await page.evaluate(() => {
    const s = window.__scroller();
    const { top, bottom } = s.getBoundingClientRect();
    const rows = [...s.querySelectorAll(".tool-row[aria-expanded='false']")].filter((r) => {
      const b = r.getBoundingClientRect();
      return b.top > top && b.bottom < bottom;
    });
    rows.slice(0, 3).forEach((r) => r.click());
  });
});

// Images loading above the fold (injected into a rendered row, decoded a moment later).
await measure("images loading above", async () => {
  await page.evaluate(async () => {
    const s = window.__scroller();
    const top = s.getBoundingClientRect().top;
    const rows = [...s.firstElementChild.children].filter(
      (r) => r.getBoundingClientRect().bottom < top,
    );
    const host = rows[rows.length - 1];
    if (!host) return;
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="300" height="240"><rect width="300" height="240" fill="teal"/></svg>`;
    for (let i = 0; i < 2; i++) {
      const img = document.createElement("img");
      img.className = "probe-img";
      host.appendChild(img);
      await new Promise((r) => setTimeout(r, 120));
      img.src = `data:image/svg+xml,${encodeURIComponent(svg)}`;
      await img.decode().catch(() => {});
    }
  });
});
// An image growing inside the row that straddles the top edge, above the edge.
await measure("image loading in the straddling row", async () => {
  await page.evaluate(async () => {
    const s = window.__scroller();
    const top = s.getBoundingClientRect().top;
    const row = [...s.firstElementChild.children].find((r) => {
      const b = r.getBoundingClientRect();
      return b.top < top - 20 && b.bottom > top + 20;
    });
    if (!row) return;
    const img = document.createElement("img");
    row.insertBefore(img, row.firstChild);
    await new Promise((r) => setTimeout(r, 120));
    img.src = `data:image/svg+xml,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="200" height="160"/>')}`;
    await img.decode().catch(() => {});
  });
});
await waitIdle();
await shot("b-locked");

// (c) Back at the bottom, follow resumes.
await page.evaluate(() => {
  const s = window.__scroller();
  s.scrollTop = s.scrollHeight;
});
await page.mouse.wheel(0, 2000);
await page.waitForTimeout(500);
await page.evaluate(() => window.__markEnd());
await send("probe four: stream after returning to the end");
await waitIdle();
const maxGapC = await page.evaluate(() => window.__gapMax);
const grewC = await page.evaluate(() => window.__grown());
const endGapC = await page.evaluate(() => window.__gap());
await shot("c-resumed");
check("c: content streamed", grewC > 200, `grew ${grewC}px`);
check(
  "c: follow resumes",
  maxGapC < 48 && endGapC <= 1,
  `max gap ${maxGapC}px, end gap ${endGapC}px`,
);

// (d) Files panel right-click menu is on top.
await page.getByRole("button", { name: "Files", exact: true }).first().click();
const node = page.locator(".pn-node").first();
await node.waitFor({ timeout: 15_000 });
await node.click({ button: "right" });
await page.waitForTimeout(300);
const hit = await page.evaluate(() => {
  const menus = [...document.querySelectorAll(".menu")];
  const m = menus[menus.length - 1];
  if (!m) return { found: false };
  const r = m.getBoundingClientRect();
  const pts = [
    [r.left + r.width / 2, r.top + r.height / 2],
    [r.left + 6, r.top + 6],
    [r.right - 6, r.bottom - 6],
  ];
  return {
    found: true,
    rect: [r.left, r.top, r.width, r.height].map(Math.round).join(","),
    hits: pts.map(([x, y]) => {
      const el = document.elementFromPoint(x, y);
      return { ok: !!el && m.contains(el), el: el ? `${el.tagName}.${el.className}` : "none" };
    }),
  };
});
await shot("d-files-menu");
check(
  "d: Files context menu is hit-testable",
  hit.found && hit.hits.every((h) => h.ok),
  hit.found ? `${hit.rect} ${hit.hits.map((h) => h.el).join(" | ")}` : "no menu",
);

await browser.close();
const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
