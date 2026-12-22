#!/usr/bin/env python3
"""A scripted stand-in for `codex app-server` (no model, no network).

Prompts pick the script: "approve" asks a command approval, "hang" waits for
turn/interrupt, "steer" waits for turn/steer, "spawn" runs a sub-agent on a
child thread, a plan-mode turn proposes a plan, "exit-idle" exits after its turn,
"then-*" works on after its turn, "joins" ends another turn than the one it answers with,
"exit-start" exits without answering turn/start, "refuse" answers it with an error,
anything else runs a full turn.
`--version` prints $FAKE_CODEX_VERSION (default 0.130.0). Threads named
"rw-*" read back two user turns (paginated when "rw-paged*") for rewind. Every received frame is
appended to $FAKE_CODEX_LOG as one JSON line (initialize also logs the env).
"""
import json
import os
import sys
import time

LOG = os.environ.get("FAKE_CODEX_LOG")
ARCHIVED = {"thread-archived", "thread-archived-raced"}

if "--version" in sys.argv[1:]:
    print("codex-cli " + os.environ.get("FAKE_CODEX_VERSION", "0.130.0"))
    sys.exit(0)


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


def plan_turn(thread, turn):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    note("item/completed", {"threadId": thread, "item": {"type": "plan", "id": "p-1", "text": "1. Do it\n2. Check it"}})
    note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})


def steer_turn(thread, turn):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    while True:
        frame = read()
        if frame.get("method") == "turn/steer":
            p = frame["params"]
            if p.get("expectedTurnId") != turn:
                send({"id": frame["id"], "error": {"code": -32600, "message": "expected active turn id `%s` but found `%s`" % (p.get("expectedTurnId"), turn)}})
                continue
            send({"id": frame["id"], "result": {"turnId": turn}})
            text = " ".join(i.get("text", "") for i in p["input"])
            note("item/agentMessage/delta", {"threadId": thread, "itemId": "m-s", "delta": "steered=" + text})
            note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})
            return
        if frame.get("method") == "turn/interrupt":
            send({"id": frame["id"], "result": {}})
            note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "interrupted"}})
            return
        if str(frame.get("method")).startswith("thread/goal/"):
            send({"id": frame["id"], "result": {}})
        if frame.get("method") == "thread/compact/start":
            send({"id": frame["id"], "result": {}})
            note("item/started", {"threadId": thread, "item": {"type": "contextCompaction", "id": "cc-1"}})
            note("item/completed", {"threadId": thread, "item": {"type": "contextCompaction", "id": "cc-1"}})


def spawn_turn(thread, turn):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    # A child notification ahead of its tool call is buffered, then replayed.
    note("turn/started", {"threadId": "child-1", "turn": {"id": "ct-1"}})
    call = {"type": "collabAgentToolCall", "id": "sa-1", "tool": "spawnAgent", "status": "inProgress",
            "prompt": "Fix tests", "receiverThreadIds": ["child-1"]}
    note("item/started", {"threadId": thread, "item": call})
    note("item/agentMessage/delta", {"threadId": "child-1", "itemId": "cm-1", "delta": "child says hi"})
    note("item/completed", {"threadId": "child-1", "item": {"type": "agentMessage", "id": "cm-1", "text": "child says hi"}})
    cmd = {"type": "commandExecution", "id": "ccmd-1", "status": "completed", "command": "ls", "aggregatedOutput": "a\n", "exitCode": 0}
    note("item/completed", {"threadId": "child-1", "item": cmd})
    note("turn/completed", {"threadId": "child-1", "turn": {"id": "ct-1", "status": "completed"}})
    note("item/completed", {"threadId": thread, "item": dict(call, status="completed",
                                                             agentsStates={"child-1": {"status": "completed"}})})
    note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})


def hang_turn(thread, turn):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    while True:
        frame = read()
        if frame.get("method") == "turn/interrupt":
            send({"id": frame["id"], "result": {}})
            note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "interrupted"}})
            return


def text_turn(thread, turn, text):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    note("item/agentMessage/delta", {"threadId": thread, "itemId": "m-" + turn, "delta": text})
    note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})


def withdrawn_turn(thread, turn, resolves):
    note("turn/started", {"threadId": thread, "turn": {"id": turn}})
    send({"id": 903, "method": "mcpServer/elicitation/request",
          "params": {"threadId": thread, "turnId": turn, "serverName": "asker", "mode": "form",
                     "message": "Which one?", "requestedSchema": {"type": "object", "properties": {}}}})
    time.sleep(0.3)
    if resolves:
        note("serverRequest/resolved", {"threadId": thread, "requestId": 903})
        time.sleep(0.6)
    note("item/agentMessage/delta", {"threadId": thread, "itemId": "m-w", "delta": "went on"})
    note("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})


def ask(rid, thread, turn):
    send({"id": rid, "method": "item/commandExecution/requestApproval",
          "params": {"itemId": "cmd-%d" % rid, "threadId": thread, "turnId": turn, "command": "ls", "cwd": "/work"}})
    while True:
        frame = read()
        if frame.get("id") == rid and "method" not in frame:
            return frame["result"]["decision"]


turns = 0
while True:
    frame = read()
    method = frame.get("method")
    fid = frame.get("id")
    params = frame.get("params") or {}
    if fid is None:
        continue
    if method == "initialize":
        if LOG:
            with open(LOG, "a") as f:
                f.write(json.dumps({"env": {k: os.environ.get(k) for k in ("OPENAI_BASE_URL", "CODEX_HOME", "FROGG_AGENT_ID", "FROGG_AGENT_CWD")}}) + "\n")
        send({"id": fid, "result": {"userAgent": "fake"}})
    elif method == "collaborationMode/list":
        send({"id": fid, "result": {"data": [
            {"name": "Default", "mode": "default"},
            {"name": "Plan", "mode": "plan", "developer_instructions": "Plan first."}]}})
    elif method == "model/list":
        send({"id": fid, "result": {"data": [
            {"id": "gpt-5", "displayName": "gpt-5", "isDefault": True, "defaultReasoningEffort": "medium",
             "supportedReasoningEfforts": [{"reasoningEffort": "low", "description": "Fast"},
                                           {"reasoningEffort": "medium"}]},
            {"id": "gpt-5-mini", "displayName": "gpt-5-mini", "description": "Small"}]}})
    elif method == "getUserSavedConfig":
        send({"id": fid, "result": {"config": {"model": "gpt-5-mini"}}})
    elif method == "config/read":
        send({"id": fid, "result": {"config": {"model_reasoning_effort": "high"}}})
    elif method == "skills/list":
        send({"id": fid, "result": {"data": [{"cwd": "/", "skills": [
            {"name": "review", "description": "Review code", "path": "/skills/review/SKILL.md"},
            {"name": "off", "description": "Disabled", "path": "/x", "enabled": False}]}]}})
    elif method == "thread/compact/start" and os.environ.get("FAKE_CODEX_COMPACT") == "slow":
        # As the real one does it: a turn of its own, here until it is interrupted.
        send({"id": fid, "result": {}})
        thread = params.get("threadId")
        note("turn/started", {"threadId": thread, "turn": {"id": "compact-1"}})
        note("item/started", {"threadId": thread, "item": {"type": "contextCompaction", "id": "cc-1"}})
        ask(910, thread, "compact-1")
        while True:
            frame = read()
            if frame.get("method") == "turn/interrupt":
                assert frame["params"]["turnId"] == "compact-1"
                send({"id": frame["id"], "result": {}})
                time.sleep(0.3)
                note("turn/completed", {"threadId": thread, "turn": {"id": "compact-1", "status": "interrupted"}})
                break
    elif method == "thread/compact/start":
        send({"id": fid, "result": {}})
        thread = params.get("threadId")
        note("item/started", {"threadId": thread, "item": {"type": "contextCompaction", "id": "cc-1"}})
        note("item/completed", {"threadId": thread, "item": {"type": "contextCompaction", "id": "cc-1"}})
    elif method == "thread/resume":
        if params.get("threadId") == "thread-known" or str(params.get("threadId")).startswith(("rw-", "fork-of-")):
            send({"id": fid, "result": {"thread": {"id": params.get("threadId")}}})
        elif params.get("threadId") in ARCHIVED:
            tid = params["threadId"]
            send({"id": fid, "error": {"code": -32600, "message": "session %s is archived. Run `codex unarchive %s` to unarchive it first." % (tid, tid)}})
        elif str(params.get("threadId")).startswith("thread-archived"):
            send({"id": fid, "result": {"thread": {"id": params["threadId"]}}})
        else:
            send({"id": fid, "error": {"code": -32600, "message": "no rollout found"}})
    elif method == "thread/archive":
        ARCHIVED.add(params["threadId"])
        send({"id": fid, "result": {}})
    elif method == "thread/unarchive":
        tid = params.get("threadId")
        ARCHIVED.discard(tid)
        if tid in ("thread-archived-raced", "gone"):
            send({"id": fid, "error": {"code": -32600, "message": "no archived rollout found for thread id " + tid}})
        else:
            send({"id": fid, "result": {}})
    elif method == "thread/start":
        send({"id": fid, "result": {"thread": {"id": THREAD}}})
        note("thread/started", {"thread": {"id": THREAD}})
    elif method == "thread/read" and str(params.get("threadId")).startswith("rw-"):
        tid = params.get("threadId")
        thread = {"id": tid, "turns": [
            {"id": "t1", "items": [{"type": "userMessage", "id": "u1", "content": [{"type": "text", "text": "one"}]}]},
            {"id": "t2", "items": [{"type": "userMessage", "id": "u2", "content": [{"type": "text", "text": "two"}]}]}]}
        if tid.startswith("rw-paged"):
            thread["historyMode"] = "paginated"
        send({"id": fid, "result": {"thread": thread}})
    elif method == "thread/fork":
        send({"id": fid, "result": {"thread": {"id": "fork-of-" + params.get("threadId")}}})
    elif method == "thread/rollback":
        send({"id": fid, "result": {"thread": {"id": params.get("threadId")}}})
    elif method in ("thread/goal/set", "thread/goal/clear"):
        send({"id": fid, "result": {}})
    elif method == "thread/read" and str(params.get("threadId")).startswith("spawned"):
        items = {
            "spawned": [
                {"type": "userMessage", "id": "u1", "content": [{"type": "text", "text": "spawn"}]},
                {"type": "collabAgentToolCall", "id": "sa-1", "tool": "spawnAgent", "status": "completed",
                 "prompt": "Fix tests", "receiverThreadIds": ["spawned-1", "gone"]}],
            "spawned-1": [
                {"type": "agentMessage", "id": "c1", "text": "child"},
                {"type": "collabAgentToolCall", "id": "sa-2", "tool": "spawnAgent", "status": "completed",
                 "prompt": "Deeper", "receiverThreadIds": ["spawned-2"]}],
            "spawned-2": [{"type": "agentMessage", "id": "c2", "text": "grandchild"}],
        }[params["threadId"]]
        send({"id": fid, "result": {"thread": {"id": params["threadId"], "turns": [
            {"id": "t1", "startedAt": 1767225600, "completedAt": 1767225660, "items": items}]}}})
    elif method == "thread/read" and params.get("threadId") == "gone":
        send({"id": fid, "error": {"code": -32600, "message": "no rollout found"}})
    elif method == "thread/read":
        send({"id": fid, "result": {"thread": {"id": params.get("threadId"), "turns": [{"id": "t1", "items": [
            {"type": "userMessage", "id": "u1", "content": [{"type": "text", "text": "hi"}]},
            {"type": "agentMessage", "id": "a1", "text": "hello"}]}]}}})
    elif method == "turn/start":
        turns += 1
        turn = "turn-%d" % turns
        thread = params.get("threadId")
        text = " ".join(i.get("text", "") for i in params["input"])
        if text.startswith("exit-start"):
            sys.exit(1)
        if text.startswith("refuse"):
            send({"id": fid, "error": {"code": -32600, "message": "refused"}})
            continue
        send({"id": fid, "result": {"turn": {"id": turn}}})
        plan = (params.get("collaborationMode") or {}).get("mode") == "plan"
        if plan:
            plan_turn(thread, turn)
        elif text.startswith("spawn"):
            spawn_turn(thread, turn)
        elif "please approve" in text:
            approval_turn(thread, turn)
        elif text.startswith("steer"):
            steer_turn(thread, turn)
        elif text.startswith("withdraw") or text.startswith("moves-on"):
            withdrawn_turn(thread, turn, text.startswith("withdraw"))
        elif text.startswith("hang"):
            hang_turn(thread, turn)
        else:
            if text.startswith("joins"):
                # Added to a turn that already runs: only that one ends.
                text_turn(thread, "auto-0", "joined")
                continue
            full_turn(thread, turn)
            # What Codex does by itself once the turn is over.
            if text.startswith("then-"):
                time.sleep(0.2)
            if text.startswith("then-auto"):
                text_turn(thread, "auto-1", "by itself")
            if text.startswith("then-ask"):
                note("turn/started", {"threadId": thread, "turn": {"id": "auto-2"}})
                note("item/agentMessage/delta", {"threadId": thread, "itemId": "m-9", "delta": ask(901, thread, "auto-2")})
                note("turn/completed", {"threadId": thread, "turn": {"id": "auto-2", "status": "completed"}})
            if text.startswith("then-child-ask"):
                ask(902, "child-thread", "ct-9")
            if text.startswith("then-hang"):
                hang_turn(thread, "auto-3")
            if text.startswith("exit-idle"):
                sys.exit(1)
    else:
        send({"id": fid, "error": {"code": -32601, "message": "unknown " + str(method)}})
