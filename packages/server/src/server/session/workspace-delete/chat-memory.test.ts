import { existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { claudeProjectDirSync } from "../../agent/providers/claude/project-dir.js";
import { findChatMemory, removeChatMemory } from "./chat-memory.js";

describe("a chat's Claude memory on delete", () => {
  let root: string;
  let chat: string;
  let defaultDir: string;
  let accountDir: string;

  const projectDir = (configDir: string, cwd: string) => claudeProjectDirSync(cwd, { configDir });

  function writeMemory(configDir: string, cwd: string): string {
    const memory = path.join(projectDir(configDir, cwd), "memory");
    mkdirSync(memory, { recursive: true });
    writeFileSync(path.join(memory, "MEMORY.md"), "- remembered\n");
    return memory;
  }

  function writeTranscript(configDir: string, slugOf: string, cwd: string, name: string): void {
    const dir = projectDir(configDir, slugOf);
    mkdirSync(dir, { recursive: true });
    writeFileSync(
      path.join(dir, `${name}.jsonl`),
      `${JSON.stringify({ type: "summary" })}\n${JSON.stringify({ type: "user", cwd })}\n`,
    );
  }

  beforeEach(() => {
    root = mkdtempSync(path.join(os.tmpdir(), "frogg-chat-memory-"));
    chat = path.join(root, "home", "chats", "c-1");
    mkdirSync(chat, { recursive: true });
    defaultDir = path.join(root, ".claude");
    accountDir = path.join(root, "accounts", "work");
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
  });

  it("finds the chat's memory under every config dir and removes it, then the empty project folder", async () => {
    const own = writeMemory(defaultDir, chat);
    const other = writeMemory(accountDir, chat);
    // A hand-run session in the chat's own folder is the chat's too.
    writeTranscript(defaultDir, chat, chat, "hand-run");

    const found = findChatMemory(chat, [defaultDir, accountDir]);
    expect(found.gaps).toEqual([]);
    expect(found.memories.map((memory) => memory.directory)).toEqual([own, other]);

    expect(await removeChatMemory(found.memories)).toEqual([]);
    expect(existsSync(own)).toBe(false);
    expect(existsSync(other)).toBe(false);
    // The leftover transcript keeps its folder; the account's folder held only memory.
    expect(existsSync(path.join(projectDir(defaultDir, chat), "hand-run.jsonl"))).toBe(true);
    expect(existsSync(projectDir(accountDir, chat))).toBe(false);
    expect(existsSync(path.join(accountDir, "projects"))).toBe(true);
  });

  it("finds nothing, and reports nothing, when the chat has no memory", () => {
    mkdirSync(projectDir(defaultDir, chat), { recursive: true });
    expect(findChatMemory(chat, [defaultDir, accountDir])).toEqual({ memories: [], gaps: [] });
  });

  it("never touches another directory's memory, a worktree's main repository included", async () => {
    const repo = path.join(root, "repo");
    const worktree = path.join(root, "home", "worktrees", "h1", "feature");
    mkdirSync(worktree, { recursive: true });
    const repoMemory = writeMemory(defaultDir, repo);
    writeMemory(defaultDir, chat);

    await removeChatMemory(findChatMemory(chat, [defaultDir]).memories);

    expect(existsSync(path.join(repoMemory, "MEMORY.md"))).toBe(true);
    expect(existsSync(projectDir(defaultDir, worktree))).toBe(false);
  });

  it("keeps memory whose folder another directory's transcripts share, and says so", () => {
    // `/…/chats/c-1` and `/…/chats-c-1` encode to the same folder.
    const lookalike = path.join(root, "home", "chats-c-1");
    expect(projectDir(defaultDir, lookalike)).toBe(projectDir(defaultDir, chat));
    const memory = writeMemory(defaultDir, chat);
    writeTranscript(defaultDir, chat, lookalike, "other");

    const found = findChatMemory(chat, [defaultDir]);

    expect(found.memories).toEqual([]);
    expect(found.gaps).toEqual([
      `The chat's Claude memory in ${memory} was kept: ${lookalike} uses the same folder.`,
    ]);
  });

  it("refuses a memory folder that is a symlink, leaving its target alone", () => {
    const target = path.join(root, "elsewhere");
    mkdirSync(target);
    writeFileSync(path.join(target, "keep.md"), "keep\n");
    mkdirSync(projectDir(defaultDir, chat), { recursive: true });
    const memory = path.join(projectDir(defaultDir, chat), "memory");
    symlinkSync(target, memory);

    const found = findChatMemory(chat, [defaultDir]);

    expect(found.memories).toEqual([]);
    expect(found.gaps).toEqual([
      `The chat's Claude memory was kept: ${memory} is a symlink, not a folder.`,
    ]);
    expect(existsSync(path.join(target, "keep.md"))).toBe(true);
  });

  it("refuses a project folder that is a symlink", () => {
    const target = path.join(root, "elsewhere");
    mkdirSync(path.join(target, "memory"), { recursive: true });
    mkdirSync(path.join(defaultDir, "projects"), { recursive: true });
    symlinkSync(target, projectDir(defaultDir, chat));

    const found = findChatMemory(chat, [defaultDir]);

    expect(found.memories).toEqual([]);
    expect(found.gaps).toHaveLength(1);
    expect(found.gaps[0]).toContain("is a symlink");
  });
});
