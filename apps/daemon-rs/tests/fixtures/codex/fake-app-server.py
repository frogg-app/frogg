#!/usr/bin/env python3
"""A scripted stand-in for `codex app-server` (no model, no network).

Prompts pick the script: "approve" asks a command approval, "hang" waits for
turn/interrupt, anything else runs a full turn. Every received frame is appended
to $FAKE_CODEX_LOG as one JSON line.
"""
import json
import os
import sys

LOG = os.environ.get("FAKE_CODEX_LOG")


def send(frame):
    sys.stdout.write(json.dumps(frame) + "\n")
    sys.stdout.flush()


def note(method, params):
    send({"method": method, "params": params})


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    frame = json.loads(line)
    if LOG:
        with open(LOG, "a") as f:
            f.write(json.dumps(frame) + "\n")
    return frame


THREAD = "thread-new"


def full_turn(thread, turn):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    cmd = {"type": "commandExecution", "id": "cmd-1", "status": "inProgress",
           "command": ["/bin/zsh", "-lc", "echo hi"], "cwd": "/work"}
    note("item/started", {"threadId": thread, "item": cmd})
    note("item/completed", {"threadId": thread, "item": dict(cmd, status="completed",
                                                             aggregatedOutput="hi\n", exitCode=0)})
    note("item/reasoning/summaryTextDelta", {"threadId": thread, "itemId": "r-1", "delta": "Thinking"})
    note("item/completed", {"threadId": thread, "item": {"type": "reasoning", "id": "r-1", "summary": ["Thinking"]}})
    note("item/agentMessage/delta", {"threadId": thread, "itemId": "m-1", "delta": "Hel"})
    note("item/agentMessage/delta", {"threadId": thread, "itemId": "m-1", "delta": "lo"})
    note("item/completed", {"threadId": thread, "item": {"type": "agentMessage", "id": "m-1", "text": "Hello!"}})
    note("item/agentMessage/delta", {"threadId": "child-thread", "itemId": "x", "delta": "ignored"})
    note("turn/plan/updated", {"threadId": thread, "plan": [{"step": "Say hi", "status": "completed"}]})
    note("thread/tokenUsage/updated", {"threadId": thread, "tokenUsage": {
        "modelContextWindow": 1000, "last": {"inputTokens": 10, "outputTokens": 5, "totalTokens": 15}}})
    note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})


def approval_turn(thread, turn):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    send({"id": 900, "method": "item/commandExecution/requestApproval",
          "params": {"itemId": "cmd-2", "threadId": thread, "turnId": turn,
                     "command": "rm -rf build", "cwd": "/work", "reason": "cleanup"}})
    while True:
        frame = read()
        if frame.get("id") == 900 and "method" not in frame:
            break
    decision = frame.get("result", {}).get("decision")
    note("item/agentMessage/delta", {"threadId": thread, "itemId": "m-2", "delta": "decision=" + str(decision)})
    note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})


def hang_turn(thread, turn):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    while True:
        frame = read()
        if frame.get("method") == "turn/interrupt":
            send({"id": frame["id"], "result": {}})
            note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "interrupted"}})
            return


turns = 0
while True:
    frame = read()
    method = frame.get("method")
    fid = frame.get("id")
    params = frame.get("params") or {}
    if fid is None:
        continue
    if method == "initialize":
        send({"id": fid, "result": {"userAgent": "fake"}})
    elif method == "thread/resume":
        if params.get("threadId") == "thread-known":
            send({"id": fid, "result": {"thread": {"id": "thread-known"}}})
        else:
            send({"id": fid, "error": {"code": -32600, "message": "no rollout found"}})
    elif method == "thread/start":
        send({"id": fid, "result": {"thread": {"id": THREAD}}})
        note("thread/started", {"thread": {"id": THREAD}})
    elif method == "thread/read":
        send({"id": fid, "result": {"thread": {"id": params.get("threadId"), "turns": [{"id": "t1", "items": [
            {"type": "userMessage", "id": "u1", "content": [{"type": "text", "text": "hi"}]},
            {"type": "agentMessage", "id": "a1", "text": "hello"}]}]}}})
    elif method == "turn/start":
        turns += 1
        turn = "turn-%d" % turns
        thread = params.get("threadId")
        send({"id": fid, "result": {"turn": {"id": turn}}})
        text = params["input"][0]["text"]
        if "approve" in text:
            approval_turn(thread, turn)
        elif "hang" in text:
            hang_turn(thread, turn)
        else:
            full_turn(thread, turn)
    else:
        send({"id": fid, "error": {"code": -32601, "message": "unknown " + str(method)}})
