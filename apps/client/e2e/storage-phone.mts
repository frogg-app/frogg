// Storage on a phone: nothing on the page is wider than the screen, on any tab, during a scan and
// after it. Runs on the canned `?mock=storage` data. See plugins-rig.mts.
//
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/storage-phone.mts
//
// Env: PAGES_DAEMON_PORT (6895), PAGES_WEB_PORT (6897), PAGES_DIST, PAGES_SHOTS.
import { mkdirSync } from "node:fs";
import path from "node:path";
import { pairFirst, run, T } from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6895),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6897),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, context }) => {
    const first = await context();
    await pairFirst(await first.newPage(), url, host);
    const state = await first.storageState();
    await first.close();
    const page = await (await context(true, state)).newPage();
    await page.goto(`${url}?mock=storage`);
    await page.locator(".tab").filter({ hasText: "More" }).click();
    await page.getByText("Storage", { exact: true }).first().click();
    await page.locator(".sto-tabs").waitFor({ timeout: T });

    const fits = async (name: string) => {
      if (shots) {
        await page.locator(".sto-tabs").evaluate((e) => e.scrollIntoView());
        await page.screenshot({ path: path.join(shots, `storage-${name}.png`) });
      }
      const wide = await page.evaluate(() => {
        const body = document.querySelector(".sto-body")!;
        const out = [
          ...document.querySelectorAll(".sto-tabs > *, .sto-ticker > *, .sto-selbar > *"),
        ]
          .filter((e) => e.getBoundingClientRect().right > innerWidth + 0.5)
          .map((e) => e.className || e.tagName);
        return body.scrollWidth > body.clientWidth ? [`page ${body.scrollWidth}`, ...out] : out;
      });
      if (wide.length) throw new Error(`${name}: wider than the screen: ${wide.join(", ")}`);
      console.log(`· ${name} fits`);
    };
    const tab = (name: string) => page.locator(".sto-tabs .seg-opt").filter({ hasText: name });

    await fits("empty");
    await tab("Disk map").click();
    await page.locator(".sto-tabs").getByRole("button", { name: "Scan" }).click();
    await page.locator(".sto-tb").first().waitFor({ timeout: T });
    await fits("scanning");
    await page.locator(".sto-state", { hasText: "Scanned" }).waitFor({ timeout: 40_000 });
    await fits("map");
    await page.locator(".sto-tb:not(.frame)").first().click();
    await fits("selected");
    await tab("Clean up").click();
    await page.locator(".sto-an-open").first().click();
    await page.locator(".sto-an-item").first().waitFor({ timeout: T });
    await fits("clean");
    for (const name of ["Projects", "Worktrees", "Sessions"]) {
      await tab(name).click();
      await page.waitForTimeout(200);
      await fits(name.toLowerCase());
    }
  },
);
