import { chromium } from "playwright";
const b = await chromium.launch();
for (const v of ["x1","x2","x3"]) { const p = await b.newPage({ viewport:{width:1440,height:900} });
  await p.goto(`http://127.0.0.1:8931/${v}.html`,{waitUntil:"networkidle"}); await p.waitForTimeout(300);
  await p.screenshot({ path:`/tmp/ptree/v11/${v}.png` }); await p.close(); }
const p = await b.newPage({ viewport:{width:1440,height:900}, deviceScaleFactor:2 });
await p.goto(`http://127.0.0.1:8931/x1.html`,{waitUntil:"networkidle"});
await p.evaluate(()=>{ document.querySelector('.lbl').textContent='Usage bar · context, session, weekly radials · cost hidden (opt-in)'; });
const c=await p.locator('.composer').boundingBox();
await p.screenshot({ path:`/tmp/ptree/v11/usage-bar.png`, clip:{x:c.x+c.width-560,y:c.y-70,width:560,height:c.height+80} });
// label strip for close-up: render separately
await p.evaluate(()=>{const l=document.querySelector('.lbl'); l.style.cssText='position:fixed;left:'+(document.querySelector('.composer').getBoundingClientRect().right-560)+'px;width:560px;top:'+(document.querySelector('.composer').getBoundingClientRect().top-70)+'px;z-index:9';});
await p.screenshot({ path:`/tmp/ptree/v11/usage-bar.png`, clip:{x:c.x+c.width-560,y:c.y-70,width:560,height:c.height+80} });
await b.close();
