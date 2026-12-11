import { chromium } from "playwright";
const b = await chromium.launch(); const p = await b.newPage({ viewport:{width:1440,height:900}, deviceScaleFactor:2 });
await p.goto(`http://127.0.0.1:8931/y5.html`,{waitUntil:"networkidle"}); await p.waitForTimeout(300);
await p.screenshot({ path:`/tmp/ptree/v12/y5-full.png` }); await b.close();
