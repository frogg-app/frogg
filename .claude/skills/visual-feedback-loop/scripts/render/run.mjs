// node run.mjs <before|after> <steps.mjs> [w] [h]   — steps default-export async (page, ctx)
import { chromium } from "playwright"; import { existsSync } from "node:fs"; import path from "node:path";
const [variant, steps, w="1440", h="900"] = process.argv.slice(2);
const port = variant==="before"?6802:6803;
const statePath = `@VFL_ROOT@/state/${variant}-${w}.json`;
const url = `http://127.0.0.1:${port}/?daemon=127.0.0.1:6801`;
const browser = await chromium.launch(process.env.DICT ? { args: ["--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream"] } : {});
const context = await browser.newContext({ viewport:{width:+w,height:+h}, deviceScaleFactor: +w<700?2:1, ...(process.env.UA?{userAgent:process.env.UA,isMobile:true,hasTouch:true}:{}),
  ...(existsSync(statePath)?{storageState:statePath}:{}) });
await context.route(/api\.github\.com/, r=>r.fulfill({status:200,body:"[]",contentType:"application/json"}));
if (process.env.TAURI) await context.addInitScript({ path: "@VFL_ROOT@/tools/tauri-stub.js" });
if (process.env.INIT) await context.addInitScript(process.env.INIT);
if (process.env.WSFIX) await context.routeWebSocket(/6801/, ws => { const s = ws.connectToServer(); ws.onMessage(m => s.send(typeof m === "string" ? m.replace(/"limit":500/g, "\"limit\":200") : m)); s.onMessage(m => ws.send(process.env.DICT && typeof m === "string" ? m.replace(/"dictation":\{"enabled":false,"reason":"[^"]*"\}/g, "\"dictation\":{\"enabled\":true,\"reason\":\"\"}") : m)); });
const page = await context.newPage();
const logs=[]; page.on("console",m=>{if(m.type()==="error")logs.push("console: "+m.text().slice(0,300))}); page.on("pageerror",e=>logs.push("pageerror: "+e.message.slice(0,300)));
const ctx = { variant, url, w:+w, h:+h, statePath,
  shot: async (name, opts={}) => { const f=`@VFL_ROOT@/site/img/${name}-${variant}.png`; if (!opts.nomove) await page.mouse.move(+w/2+1, 5); await page.waitForTimeout(opts.wait??400); await page.screenshot({path:f, ...opts.clip?{clip:opts.clip}:{} , fullPage:!!opts.full}); console.log("shot", f); },
  text: async (sel="body") => (await page.locator(sel).first().innerText()).slice(0, 3000),
  save: async () => context.storageState({path:statePath}),
  sleep: (ms)=>page.waitForTimeout(ms) };
try {
  const mod = await import(path.resolve(steps));
  await mod.default(page, ctx);
} catch (e) { console.log("ERROR", e.message.split("\n").slice(0,4).join(" | ")); await page.screenshot({path:`@VFL_ROOT@/err-${variant}.png`}).catch(()=>{}); process.exitCode=1; }
finally { for (const l of logs.slice(0,8)) console.log(l); await browser.close(); }
