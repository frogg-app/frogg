import { chromium } from "playwright";
const b = await chromium.launch();
for (const v of ["w1","w2","w3"]) { const p = await b.newPage({ viewport:{width:1440,height:900} });
  await p.goto(`http://127.0.0.1:8931/${v}.html`,{waitUntil:"networkidle"}); await p.waitForTimeout(300);
  await p.screenshot({ path:`/tmp/ptree/v10/${v}.png` }); await p.close(); }
await b.close();
