import { describe, expect, it } from "vitest";
import type { ProjectTodoItem } from "@frogg/protocol/todos/schemas";
import { updateItem } from "./operations.js";

function item(): ProjectTodoItem {
  return {
    id: "t1",
    title: "Title",
    description: "",
    category: null,
    priority: "medium",
    status: "ready",
    allowParallel: false,
    claims: [],
    progress: [],
    createdAt: "2026-01-01T00:00:00.000Z",
    updatedAt: "2026-01-01T00:00:00.000Z",
    planUpdatedAt: null,
  };
}

describe("updateItem order", () => {
  it("sets the board order without touching updatedAt", () => {
    const it1 = item();
    updateItem(it1, { order: 1500 }, "2026-02-02T00:00:00.000Z");
    expect(it1.order).toBe(1500);
    expect(it1.updatedAt).toBe("2026-01-01T00:00:00.000Z");
  });

  it("bumps updatedAt when other fields change with the order", () => {
    const it1 = item();
    updateItem(it1, { order: 500, title: "New" }, "2026-02-02T00:00:00.000Z");
    expect(it1.order).toBe(500);
    expect(it1.updatedAt).toBe("2026-02-02T00:00:00.000Z");
  });

  it("clears the order with null", () => {
    const it1 = { ...item(), order: 10 };
    updateItem(it1, { order: null }, "2026-02-02T00:00:00.000Z");
    expect(it1.order).toBeNull();
  });
});
