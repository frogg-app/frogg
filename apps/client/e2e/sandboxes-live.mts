// Sandboxes for real: a daemon of its own, a real container and the real client in a browser, as
// the owner who makes one and as the person who signs in to it. The provider is played here, so
// no account or key is used, and no tunnel is opened.
//
//   (cd apps/client/ui && FROGG_BRAND_DIR=<a brand with guestAccess.enabled> trunk build)
//   deploy/docker/sandbox/build.sh --daemon <frogg-daemond> --web apps/client/ui/dist --tag <image>
//   DAEMON=<frogg-daemond> IMAGE=<image> CLAUDE=<folder with claude> SHOTS=/tmp/shots \
//     node --import tsx apps/client/e2e/sandboxes-live.mts
//
// DAEMON must be built with the same brand. BUNDLE is an unpacked daemon bundle, for its Node and
// worker (default: the installed Frogg Next). Removes the containers it makes, by name.
import {
  ANSWER,
  check,
  devices,
  errors,
  failures,
  finish,
  leave,
  open,
  owner,
  sandboxes,
  seen,
  shot,
  startDaemon,
  type Json,
} from "./sandbox-host.mts";

async function walk(phone: boolean) {
  const size = phone ? "phone" : "desktop";
  const page = await owner(phone);
  await (await devices(page, phone)).click();
  const sheet = page.locator(".sheet");
  await sheet.locator(".gst-prov.on").waitFor();
  await shot(page, "1-dialog", phone);
  const link = sheet
    .locator("label, .gst-row, .set-row")
    .filter({ hasText: "Public link" })
    .getByRole("switch")
    .first();
  if ((await link.getAttribute("aria-checked")) !== "false") await link.click();
  await sheet.locator(".sheet-body").evaluate((e) => e.scrollTo(0, 9_999));
  await shot(page, "2-dialog-end", phone);
  const inputs = sheet.locator("input");
  const values = await inputs.evaluateAll((all) => all.map((e) => (e as HTMLInputElement).value));
  await page.getByRole("button", { name: "Create sandbox" }).click();
  await page.getByText(/ is ready/).waitFor({ timeout: 120_000 });
  await shot(page, "3-ready", phone);
  const text = await sheet.innerText();
  const all = [
    ...values,
    ...(await inputs.evaluateAll((l) => l.map((e) => (e as HTMLInputElement).value))),
    ...text.split(/\s+/),
  ];
  const url = all.find((v) => /^https?:\/\//.test(v)) ?? "";
  check(/^http:\/\/[^/]*:\d+/.test(url), `${size}: the owner's client made a sandbox: ${url}`);
  const guests = sandboxes();
  const made = guests.at(-1) as Json;
  const username = String(made.username);
  const password = /· (\S+)/.exec(text)?.[1] ?? "";
  check(JSON.stringify(made.grants).includes("key:claude"), `${size}: with the owner's API key`);
  await page.keyboard.press("Escape");
  await page
    .getByRole("button", { name: /Done|Close/ })
    .first()
    .click({ timeout: 2_000 })
    .catch(() => {});

  // The other side.
  const guest = await open(phone);
  await guest.goto(url);
  await guest.locator("#username").waitFor();
  await shot(guest, "4-sign-in", phone);
  await guest.locator("#username").fill(username);
  await guest.locator("#password, input[type=password]").first().fill("wrong password");
  await guest.keyboard.press("Enter");
  await guest.getByText("That username or password isn't right.").waitFor();
  check(true, `${size}: a wrong password stays outside`);
  await guest.locator("#username").fill(username);
  await guest.locator("#password, input[type=password]").first().fill(password);
  await guest.keyboard.press("Enter");
  await guest.locator(".guest-bar").waitFor();
  check(true, `${size}: one sign-in opens the sandbox`);
  await shot(guest, "5-inside", phone);
  await guest.locator(".guest-note").getByRole("button", { name: "New chat" }).click();
  const composer = guest
    .locator("textarea, [contenteditable=true]")
    .filter({ visible: true })
    .first();
  await composer.waitFor();
  await shot(guest, "5-new-chat", phone);
  check(
    (await guest
      .locator(".rail, .tab, .tb-host, .status-bar")
      .filter({ visible: true })
      .count()) === 0,
    `${size}: nothing of a full client shows`,
  );
  await composer.fill("Is the checkout total right?");
  if (phone) await guest.getByRole("button", { name: "Start chat" }).click();
  else await guest.keyboard.press("Enter");
  await guest.getByText(ANSWER).first().waitFor();
  check(true, `${size}: the agent answers`);
  await shot(guest, "6-chat", phone);
  await guest.reload();
  await guest.locator(".guest-bar").waitFor();
  check(true, `${size}: a reload stays signed in`);

  // Sign out.
  await guest.locator(".guest-user").click();
  await guest.waitForTimeout(500);
  await shot(guest, "7-menu", phone);
  await guest
    .getByText(/Sign out/)
    .last()
    .click();
  const sure = guest.locator(".sheet").getByRole("button", { name: /Sign out/ });
  if (await sure.isVisible().catch(() => false)) await sure.click();
  await guest.waitForTimeout(3_000);
  await guest.goto(url);
  const out = await guest
    .locator("#username")
    .waitFor({ timeout: 10_000 })
    .then(
      () => true,
      () => false,
    );
  check(out, `${size}: signing out asks for the password again`);
  await shot(guest, "8-signed-out", phone);

  // The owner stops, starts and removes it.
  const row = page.locator(".gst").filter({ hasText: username }).first();
  await row.scrollIntoViewIfNeeded();
  await shot(page, "9-list", phone);
  await row.getByRole("button", { name: "Stop" }).click();
  await row.getByRole("button", { name: "Start", exact: true }).waitFor();
  check(
    await fetch(url).then(
      () => false,
      () => true,
    ),
    `${size}: stopped, the page is gone`,
  );
  await row.getByRole("button", { name: "Start", exact: true }).click();
  await row.getByRole("button", { name: "Stop" }).waitFor({ timeout: 120_000 });
  let back = false;
  for (let i = 0; i < 120 && !back; i++) {
    back = await fetch(url, { headers: { accept: "text/html" } }).then(
      (r) => r.ok,
      () => false,
    );
    await page.waitForTimeout(500);
  }
  check(back, `${size}: started, it is back at the same address`);
  await row.getByRole("button", { name: "Remove…" }).click();
  await shot(page, "10-remove", phone);
  await page.getByRole("button", { name: "Remove and delete copy" }).click();
  await row.waitFor({ state: "detached" });
  const left = sandboxes();
  check(!left.some((g) => g.id === made.id), `${size}: removed`);
  await guest.context().close();
  await page.context().close();
}

try {
  await startDaemon();
  for (const phone of [false, true]) {
    try {
      await walk(phone);
    } catch (error) {
      check(false, `${phone ? "phone" : "desktop"}: ${String(error).slice(0, 700)}`);
      await leave(phone);
    }
  }
  check(
    seen.length > 0 && seen.every((s) => s.key === "HOSTKEY"),
    `the provider got the real key: ${JSON.stringify([
      ...new Set(seen.map((s) => `${s.model} ${s.effort}`)),
    ])}`,
  );
  check(errors.length === 0, `no errors in the pages ${errors.join(" | ")}`);
} finally {
  await finish();
}
process.exit(failures() ? 1 : 0);
