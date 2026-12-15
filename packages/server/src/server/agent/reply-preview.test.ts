import { describe, expect, it } from "vitest";

import { REPLY_PREVIEW_MAX, toReplyPreview } from "./reply-preview.js";

describe("toReplyPreview", () => {
  it("strips light markdown and collapses whitespace", () => {
    expect(
      toReplyPreview("## Done\n\n- Fixed **the bug** in `foo.ts`\n- See [docs](http://x)\n"),
    ).toBe("Done Fixed the bug in foo.ts See docs");
  });

  it("drops code blocks", () => {
    expect(toReplyPreview("Here:\n```ts\nconst a = 1;\n```\nall good")).toBe("Here: all good");
  });

  it("truncates long replies with an ellipsis", () => {
    const out = toReplyPreview("word ".repeat(100))!;
    expect(Array.from(out).length).toBeLessThanOrEqual(REPLY_PREVIEW_MAX);
    expect(out.endsWith("…")).toBe(true);
  });

  it("returns undefined for empty text", () => {
    expect(toReplyPreview("  \n```\ncode\n```  ")).toBeUndefined();
  });
});
