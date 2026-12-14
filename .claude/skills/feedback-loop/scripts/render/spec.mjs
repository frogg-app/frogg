// SPEC env: JSON array of steps. {goto:"hash"}|{settings:"Page"}|{tool:"Hosts"}|{click:"css"}|{text:"visible text"}|{role:["button","name"]}|{fill:["css","val"]}|{key:"Escape"}|{wait:ms}|{eval:"js"}|{shot:"name",clip?,full?}|{scroll:["css",y]}
export default async (page, ctx) => {
  const steps = JSON.parse(process.env.SPEC);
  await page.goto(ctx.url); await page.waitForTimeout(2500);
  for (const s of steps) {
    try {
      if (s.settings) { await page.locator('[aria-label="Settings"]').first().click(); await page.waitForTimeout(300);
        await page.locator(".set-nav-item").filter({ hasText: new RegExp("^\\s*" + s.settings) }).first().click(); await page.waitForTimeout(900); }
      else if (s.tool) { await page.locator(`[aria-label="${s.tool}"]`).first().click(); await page.waitForTimeout(800); }
      else if (s.click) { await page.locator(s.click).first().click({ timeout: 6000, ...(s.right?{button:"right"}:{}) }); await page.waitForTimeout(500); }
      else if (s.text) { await page.getByText(s.text, { exact: !!s.exact }).first().click({ timeout: 6000, ...(s.right?{button:"right"}:{}) }); await page.waitForTimeout(500); }
      else if (s.role) { await page.getByRole(s.role[0], { name: s.role[1] }).first().click({ timeout: 6000 }); await page.waitForTimeout(500); }
      else if (s.fill) { await page.locator(s.fill[0]).first().fill(s.fill[1]); await page.waitForTimeout(500); }
      else if (s.type) { await page.keyboard.type(s.type, {delay:30}); await page.waitForTimeout(500); }
      else if (s.key) { await page.keyboard.press(s.key); await page.waitForTimeout(500); }
      else if (s.wait) await page.waitForTimeout(s.wait);
      else if (s.hover) { await page.mouse.move(s.hover[0], s.hover[1], {steps:4}); await page.waitForTimeout(800); }
      else if (s.eval) console.log("eval:", String(JSON.stringify(await page.evaluate(s.eval))).slice(0, 2000));
      else if (s.scroll) { await page.locator(s.scroll[0]).first().evaluate((el, y) => el.scrollTop = y, s.scroll[1]); await page.waitForTimeout(300); }
      else if (s.dump) console.log((await page.locator(s.dump).first().innerText()).slice(0, 2500));
      else if (s.shot) await ctx.shot(s.shot, s);
    } catch (e) { console.log("STEP FAIL", JSON.stringify(s), e.message.split("\n")[0]); if (s.must) throw e; }
  }
};
