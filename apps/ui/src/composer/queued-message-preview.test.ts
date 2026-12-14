import { describe, expect, it } from "vitest";
import { queuedMessagePreview } from "./queued-message-preview";

describe("queuedMessagePreview", () => {
  it("drops quote markers and inline code backticks", () => {
    expect(queuedMessagePreview("> The checksum is in `SHA256SUMS-desktop`. Next:")).toBe(
      "The checksum is in SHA256SUMS-desktop. Next:",
    );
  });

  it("drops headings, list markers, emphasis and link targets", () => {
    expect(
      queuedMessagePreview("# Title\n- **bold** and _it_ ~~old~~\n1. see [docs](https://x.y)"),
    ).toBe("Title\nbold and it old\nsee docs");
  });

  it("drops code fences and blank lines but keeps code", () => {
    expect(queuedMessagePreview("Run:\n\n```bash\nnpm test\n```")).toBe("Run:\nnpm test");
  });

  it("leaves snake_case and arithmetic alone", () => {
    expect(queuedMessagePreview("set my_var_name to 2 * 3 * 4")).toBe(
      "set my_var_name to 2 * 3 * 4",
    );
  });
});
