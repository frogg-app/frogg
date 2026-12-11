import { chromium } from "playwright"; import fs from "node:fs"; import { execFileSync } from "node:child_process";
const SPEED=0.3, out="/tmp/ptree/v9";
const b = await chromium.launch();
for (const mode of ["comfortable","compact"]) {
  const dir=`${out}/${mode}-frames`; fs.rmSync(dir,{recursive:true,force:true}); fs.mkdirSync(dir,{recursive:true});
  const p = await b.newPage({ viewport:{width:340,height:760} });
  await p.goto(`http://127.0.0.1:8931/v9.html?mode=${mode}`,{waitUntil:"networkidle"});
  // slow CSS transitions/animations by the same factor
  await p.addStyleTag({content:`.row{transition-duration:${0.7/SPEED}s!important}.ic svg{transition-duration:${0.35/SPEED}s!important}.ic .spin{animation-duration:${1.2/SPEED}s!important}.ic .blink{animation-duration:${1.2/SPEED}s!important}.row.enter{animation-duration:${0.45/SPEED}s!important}`});
  await p.waitForTimeout(300);
  const loop=await p.evaluate(()=>window.LOOP); await p.evaluate(s=>window.start(s),SPEED);
  const times=[]; const t0=Date.now(); const args=[]; let i=0, prev=0;
  while(true){ const el=(Date.now()-t0)*SPEED; if(el>loop) break;
    await p.waitForTimeout(25); const f=`${dir}/${String(i).padStart(4,"0")}.png`; await p.screenshot({path:f}); const now=(Date.now()-t0)*SPEED;
    if(i>0) args.push("-delay", String(Math.max(2,Math.round((now-prev)/10))), `${dir}/${String(i-1).padStart(4,"0")}.png`);
    times.push(now); prev=now; i++; }
  args.push("-delay","120",`${dir}/${String(i-1).padStart(4,"0")}.png`);
  execFileSync("convert",["-loop","0",...args,"-layers","Optimize",`${out}/${mode}.gif`]);
  const keys={start:0,needs:3200,failed:4600,unread:9200}; 
  for (const [k,t] of Object.entries(keys)) { let best=0,bd=1e9; let acc=0; times.forEach((x,j)=>{ if(Math.abs(x-t)<bd){bd=Math.abs(x-t);best=j} }); fs.copyFileSync(`${dir}/${String(best).padStart(4,"0")}.png`,`${out}/${mode}-${k}.png`); }
  console.log(mode,i,"frames"); await p.close();
}
await b.close();
