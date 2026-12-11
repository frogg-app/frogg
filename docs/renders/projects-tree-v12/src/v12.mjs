import { chromium } from "playwright";
const b = await chromium.launch(); const fav=process.argv[2]||"y2";
for (const v of ["y1","y2","y3","y4","y5"]) { const p = await b.newPage({ viewport:{width:1440,height:960}, deviceScaleFactor:2 });
  await p.goto(`http://127.0.0.1:8931/${v}.html`,{waitUntil:"networkidle"}); await p.waitForTimeout(300);
  if (v===fav) await p.screenshot({ path:`/tmp/ptree/v12/${v}-full.png` });
  await p.evaluate(()=>{const l=document.querySelector('.lbl'), a=document.querySelector('.list'); l.style.cssText='height:auto;padding:10px 12px;font-size:13px;line-height:18px;margin:-14px -10px 10px;white-space:normal'; a.prepend(l);});
  const r=await p.locator('.list').boundingBox(); await p.screenshot({ path:`/tmp/ptree/v12/${v}.png`, clip:{x:r.x,y:r.y,width:r.width,height:Math.min(r.height,900)} }); await p.close(); }
await b.close();
