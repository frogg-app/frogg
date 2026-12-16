// Checks tests/fixtures/store/timeline against the real TS store:
//   node --experimental-strip-types apps/daemon-rs/scripts/verify-timeline-goldens.ts apps/daemon-rs/tests/fixtures/store/timeline
import { InMemoryAgentTimelineStore } from "../../../packages/server/src/server/agent/agent-timeline-store.ts";
import { readFileSync, readdirSync } from "node:fs";
import { isDeepStrictEqual } from "node:util";
const dir = process.argv[2];
let bad = 0;
for (const f of readdirSync(dir)) {
  const fx = JSON.parse(readFileSync(`${dir}/${f}`, "utf8"));
  const s = new InMemoryAgentTimelineStore();
  s.initialize("a", fx.seed);
  const got = s.fetch("a", fx.options);
  if (!isDeepStrictEqual(JSON.parse(JSON.stringify(got)), fx.expected)) {
    bad++;
    console.log("MISMATCH", f, JSON.stringify(got));
  }
}
console.log(bad ? "FAIL" : "all match");
