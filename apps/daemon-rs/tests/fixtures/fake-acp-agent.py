#!/usr/bin/env python3
"""A scripted ACP agent for the Rust ACP provider tests. No model behind it.

Prompts:
- contains "permission": asks session/request_permission, then reports the
  chosen option ("chose <optionId>" or "chose cancelled").
- contains "wait": streams one chunk, then waits for session/cancel and answers
  stopReason "cancelled".
- contains "terminal": runs `echo term-ok` through terminal/create, waits for exit
  and reports the output.
- anything else: a reasoning chunk, two assistant chunks, a tool call with an
  update, a plan, then end_turn with usage.
- contains "later": ends the turn, then says "still here" and asks a permission,
  whose answer it reports as "permission" does.
- contains "die": ends the turn, then exits.
- contains "whoami": reports FROGG_AGENT_ID and FROGG_AGENT_CWD.
- contains "options": reports each config option's value and how often it was set.
- contains "echo": reports the prompt block types and the session's MCP
  server names ("blocks text,image mcp frogg").
Supports session/load for ids it created in this process, plus session/set_mode.
After session/new it publishes available_commands_update (or, with
FAKE_ACP_KIRO=1, the `_kiro.dev/commands/available` extension). Sessions
advertise models and a thought_level config option; session/close is supported.
"""
import json
import os
import sys
import time

mcp_by_session = {}
OPTIONS = [{"id": "effort", "type": "select", "category": "thought_level",
            "name": "Effort", "currentValue": "low",
            "options": [{"value": "low", "name": "Low"},
                        {"value": "high", "name": "High"}]}]
if os.environ.get("FAKE_ACP_FAST") == "1":
    OPTIONS.append({"id": "fast", "type": "select", "name": "Fast", "currentValue": "off",
                    "options": [{"value": "off", "name": "Off"}, {"value": "on", "name": "On"}]})

# With FAKE_ACP_LEVELS=1 the models are a config option and each has its own effort levels, as
# Kimi's do; "gone" cannot be chosen.
LEVELS = {"fast": ["low", "high"], "smart": ["low", "high", "max"], "plain": []}
if os.environ.get("FAKE_ACP_LEVELS") == "1":
    OPTIONS.append({"id": "model", "type": "select", "category": "model", "name": "Model",
                    "currentValue": "fast",
                    "options": [{"value": m, "name": m} for m in [*LEVELS, "gone"]]})

# With FAKE_ACP_HISTORY=1 it lists two past sessions, on two pages, and replays "old-1".
HISTORY = os.environ.get("FAKE_ACP_HISTORY") == "1"
sessions = {"old-1"} if HISTORY else set()
next_id = [1000]
queued = []


def send(msg):
    msg["jsonrpc"] = "2.0"
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def update(sid, upd):
    send({"method": "session/update", "params": {"sessionId": sid, "update": upd}})


def read():
    if queued:
        return queued.pop(0)
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def call(method, params):
    """Sends a request to the client and waits for its response."""
    next_id[0] += 1
    rid = next_id[0]
    send({"id": rid, "method": method, "params": params})
    while True:
        msg = read()
        if msg.get("id") == rid and "method" not in msg:
            return msg
        queued.append(msg)


def wait_for_cancel():
    while True:
        msg = read()
        if msg.get("method") == "session/cancel":
            return
        queued.append(msg)


def prompt(rid, params):
    sid = params["sessionId"]
    text = "".join(b.get("text", "") for b in params.get("prompt", []))
    if "permission" in text:
        update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t-perm", "title": "Edit file",
                     "kind": "edit", "status": "pending",
                     "locations": [{"path": "/tmp/x.txt"}]})
        resp = call("session/request_permission", {
            "sessionId": sid,
            "toolCall": {"toolCallId": "t-perm", "title": "Edit file", "kind": "edit", "status": "pending"},
            "options": [
                {"optionId": "allow-once", "name": "Allow", "kind": "allow_once"},
                {"optionId": "reject-once", "name": "Reject", "kind": "reject_once"},
            ],
        })
        outcome = resp.get("result", {}).get("outcome", {})
        chosen = outcome.get("optionId", outcome.get("outcome"))
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-perm",
                     "content": {"type": "text", "text": "chose " + str(chosen)}})
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        return
    if "die" in text:
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        time.sleep(0.3)
        sys.exit(1)
    if "later" in text:
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        time.sleep(0.3)
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-late",
                     "content": {"type": "text", "text": "still here"}})
        resp = call("session/request_permission", {
            "sessionId": sid,
            "toolCall": {"toolCallId": "t-late", "title": "Edit file", "kind": "edit", "status": "pending"},
            "options": [{"optionId": "allow-once", "name": "Allow", "kind": "allow_once"}]})
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-late-2",
                     "content": {"type": "text", "text": "chose " + str(resp["result"]["outcome"].get("optionId"))}})
        return
    if "account" in text:
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-account",
                     "content": {"type": "text", "text": str(os.environ.get("COPILOT_CONFIG_DIR"))}})
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        return
    if "whoami" in text:
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-who",
                     "content": {"type": "text", "text": "%s in %s" % (
                         os.environ.get("FROGG_AGENT_ID"), os.environ.get("FROGG_AGENT_CWD"))}})
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        return
    if "options" in text:
        state = " ".join("%s=%s/%d" % (o["id"], o["currentValue"], o.get("writes", 0)) for o in OPTIONS)
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-options",
                     "content": {"type": "text", "text": state}})
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        return
    if "echo" in text:
        kinds = ",".join(b.get("type", "") for b in params.get("prompt", []))
        names = ",".join(s.get("name", "") for s in mcp_by_session.get(sid, []))
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-echo",
                     "content": {"type": "text", "text": "blocks %s mcp %s" % (kinds, names)}})
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        return
    if "wait" in text:
        update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t-wait", "title": "sleep",
                     "kind": "execute", "status": "in_progress", "rawInput": {"command": "sleep 100"}})
        wait_for_cancel()
        send({"id": rid, "result": {"stopReason": "cancelled"}})
        return
    if "terminal" in text:
        created = call("terminal/create", {"sessionId": sid, "command": "echo term-ok"})
        tid = created["result"]["terminalId"]
        call("terminal/wait_for_exit", {"sessionId": sid, "terminalId": tid})
        out = call("terminal/output", {"sessionId": sid, "terminalId": tid})
        call("terminal/release", {"sessionId": sid, "terminalId": tid})
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-term",
                     "content": {"type": "text", "text": out["result"]["output"].strip()}})
        send({"id": rid, "result": {"stopReason": "end_turn"}})
        return
    update(sid, {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": text}})
    update(sid, {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "thinking"}})
    update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m1",
                 "content": {"type": "text", "text": "Hello"}})
    update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m1",
                 "content": {"type": "text", "text": " world"}})
    update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read file",
                 "kind": "read", "status": "in_progress", "locations": [{"path": "/tmp/a.txt"}]})
    update(sid, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                 "content": [{"type": "content", "content": {"type": "text", "text": "file body"}}]})
    update(sid, {"sessionUpdate": "plan", "entries": [
        {"content": "step one", "status": "completed", "priority": "high"},
        {"content": "step two", "status": "pending", "priority": "low"},
    ]})
    update(sid, {"sessionUpdate": "session_info_update", "title": "Fake title"})
    send({"id": rid, "result": {"stopReason": "end_turn",
                                "usage": {"inputTokens": 11, "outputTokens": 7, "totalTokens": 18,
                                          "cachedReadTokens": 5}}})


def session_state():
    if os.environ.get("FAKE_ACP_LEVELS") == "1":
        return {"configOptions": OPTIONS}
    return {
        "modes": {"currentModeId": "default", "availableModes": [
            {"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"}]},
        "models": {"currentModelId": "fast", "availableModels": [
            {"modelId": "fast", "name": "Fast"},
            {"modelId": "smart", "name": "Smart", "description": "Slower"}]},
        "configOptions": OPTIONS,
    }


def publish_commands(sid):
    if os.environ.get("FAKE_ACP_KIRO") == "1":
        send({"method": "_kiro.dev/commands/available", "params": {
            "sessionId": sid,
            "commands": [{"name": "/agent", "description": "Switch agent",
                          "meta": {"hint": "<name>"}}],
            "prompts": [{"name": "review", "description": "Review code",
                         "serverName": "skill:review"}]}})
    else:
        update(sid, {"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "compact", "description": "Compact the conversation"}]})


def replay(sid):
    for kind, text in [("user_message_chunk", "What is "), ("user_message_chunk", "this?"),
                       ("agent_thought_chunk", "hm"), ("agent_message_chunk", "A "),
                       ("agent_message_chunk", "test.")]:
        update(sid, {"sessionUpdate": kind, "content": {"type": "text", "text": text}})
    call = {"toolCallId": "old-t", "title": "ls", "kind": "execute"}
    update(sid, dict(call, sessionUpdate="tool_call", status="in_progress"))
    update(sid, dict(call, sessionUpdate="tool_call_update", status="completed"))


def main():
    while True:
        msg = read()
        method = msg.get("method")
        rid = msg.get("id")
        params = msg.get("params") or {}
        if method == "initialize":
            send({"id": rid, "result": {"protocolVersion": 1,
                                        "agentCapabilities": {"loadSession": os.environ.get("FAKE_ACP_NO_LOAD") != "1",
                                                              "sessionCapabilities": dict(
                                                                  {"close": {}}, **({"list": {}} if HISTORY else {}))}}})
        elif method == "session/list":
            first = params.get("cursor") is None
            send({"id": rid, "result": {
                "sessions": [{"sessionId": "old-1" if first else "old-2", "cwd": params.get("cwd", "/tmp"),
                              "title": "Past chat", "updatedAt": "2026-01-02T00:00:00Z"}],
                "nextCursor": "p2" if first else None}})
        elif method == "session/new":
            sid = "acp-%d" % (len(sessions) + 1)
            sessions.add(sid)
            mcp_by_session[sid] = params.get("mcpServers", [])
            send({"id": rid, "result": dict(sessionId=sid, **session_state())})
            publish_commands(sid)
        elif method == "session/load":
            if params.get("sessionId") in sessions:
                if params["sessionId"] == "old-1":
                    replay("old-1")
                send({"id": rid, "result": session_state()})
            else:
                send({"id": rid, "error": {"code": -32002, "message": "Resource not found"}})
        elif method == "session/set_mode":
            sys.stderr.write("set_mode %s\n" % params.get("modeId"))
            if params.get("modeId") == os.environ.get("FAKE_ACP_REFUSE_MODE"):
                send({"id": rid, "error": {"code": -32602, "message": "mode refused"}})
            else:
                send({"id": rid, "result": {}})
        elif method == "session/set_config_option":
            option = next(o for o in OPTIONS if o["id"] == params["configId"])
            if params["value"] in [c["value"] for c in option["options"]] and params["value"] != "gone":
                if option["id"] == "model":
                    OPTIONS[0]["options"] = [{"value": v, "name": v} for v in LEVELS[params["value"]]]
                option["currentValue"] = params["value"]
                option["writes"] = option.get("writes", 0) + 1
                send({"id": rid, "result": {"configOptions": OPTIONS}})
            else:
                send({"id": rid, "error": {"code": -32602, "message": "no such value"}})
        elif method == "session/prompt":
            prompt(rid, params)
        elif method == "session/close":
            send({"id": rid, "result": {}})
            sys.exit(0)
        elif method == "session/cancel":
            pass
        elif rid is not None and method:
            send({"id": rid, "error": {"code": -32601, "message": "Method not found"}})


main()
