#!/usr/bin/env python3
"""A stand-in for provider-sidecar.js speaking its JSON-RPC protocol (sidecar.rs tests)."""
import json
import os
import sys
import threading
import time


lock = threading.Lock()


def send(frame):
    frame["jsonrpc"] = "2.0"
    with lock:
        sys.stdout.write(json.dumps(frame) + "\n")
        sys.stdout.flush()


def event(agent, ev):
    send({"method": "session.event", "params": {"agentId": agent, "event": ev}})


def flood(agent):
    while True:
        event(agent, {"type": "timeline", "provider": "claude",
                      "item": {"type": "assistant_message", "text": "more"}})
        time.sleep(0.05)


config = {}
asked = 0
waiting = None

for line in sys.stdin:
    msg = json.loads(line)
    method, params, rid = msg.get("method"), msg.get("params", {}), msg.get("id")
    agent = params.get("agentId")
    if method == "session.open":
        config = params.get("config")
        send({"id": rid, "result": {"persistence": None}})
    elif method == "session.configure":
        if params["changes"].get("modeId") == "nope":
            send({"id": rid, "error": {"code": -32000, "message": "Invalid mode"}})
        else:
            text = json.dumps(params["changes"], separators=(",", ":"))
            send({"id": rid, "result": {"notice": {"type": "info", "message": text}}})
    elif method == "session.turn" and params["prompt"] == "lease":
        event(agent, {"type": "turn_started", "provider": "claude"})
        waiting = rid
    elif method == "session.turn":
        if "background" in params.get("prompt", ""):
            # A background sub-agent opened a turn of its own; the new prompt closes it.
            event(agent, {"type": "turn_completed", "provider": "claude", "turnId": "auto-1"})
        send({"id": rid, "result": {"turnId": "t1"}})
        event(agent, {"type": "turn_started", "provider": "claude"})
        if "permission" in params.get("prompt", ""):
            event(agent, {"type": "permission_requested", "provider": "claude",
                          "request": {"id": "p1", "provider": "claude", "name": "Bash", "kind": "tool"}})
        elif "hang" in params.get("prompt", ""):
            pass
        elif params["prompt"] == "flood":
            threading.Thread(target=flood, args=(agent,), daemon=True).start()
        else:
            event(agent, {"type": "timeline", "provider": "claude",
                          "item": {"type": "assistant_message", "text": json.dumps(config) if params.get("prompt") == "config" else "hi"}})
            event(agent, {"type": "turn_completed", "provider": "claude"})
            if "terminal" in params.get("prompt", ""):
                time.sleep(0.3)
                event(agent, {"type": "timeline", "provider": "claude",
                              "item": {"type": "user_message", "text": "from a terminal"}})
            if "shell" in params.get("prompt", ""):
                event(agent, {"type": "background_tasks", "count": 1})
                os._exit(3)
            if "die" in params.get("prompt", ""):
                event(agent, {"type": "turn_failed", "provider": "claude", "error": "Claude stopped unexpectedly"})
            if "wake" in params.get("prompt", ""):
                # A sub-agent finished: the session answers in a turn of its own.
                event(agent, {"type": "turn_started", "provider": "claude", "turnId": "auto-2"})
                event(agent, {"type": "timeline", "provider": "claude", "turnId": "auto-2",
                              "item": {"type": "assistant_message", "text": "sub-agent finished"}})
                event(agent, {"type": "turn_completed", "provider": "claude", "turnId": "auto-2"})
    elif method == "session.permission":
        send({"id": rid, "result": {}})
        event(agent, {"type": "timeline", "provider": "claude",
                      "item": {"type": "assistant_message", "text": params["response"]["behavior"]}})
        event(agent, {"type": "turn_completed", "provider": "claude"})
    elif method == "session.interrupt":
        send({"id": rid, "result": {}})
        if threading.active_count() > 1:
            continue
        event(agent, {"type": "turn_canceled", "provider": "claude", "reason": "interrupted"})
        if waiting is not None:
            send({"id": waiting, "result": {"turnId": "t1"}})
            waiting = None
    elif method == "session.persistence":
        send({"id": rid, "result": {"persistence": {"provider": "claude", "sessionId": "real-1",
                                                    "metadata": {"cwd": "/tmp"}}}})
    elif method == "session.rewind":
        if params.get("handle") and params["config"].get("mcpServers") and params["messageId"]:
            session = "real-1" if params["mode"] == "files" else "fork-1"
            fresh = params["mode"] != "files" and params["messageId"] == "first"
            send({"id": rid, "result": {"persistence": None if fresh else {
                "provider": "claude", "sessionId": session, "metadata": {"cwd": "/tmp"}}}})
        else:
            send({"id": rid, "error": {"code": -32000, "message": "Cannot open the session"}})
    elif method == "commands.list":
        asked += 1
        c = params["config"]
        assert "persistence" not in c and agent is None
        name = f"{params['accountId']} {c['cwd']} {c.get('model')} {asked}"
        send({"id": rid, "result": {"commands": [{"name": name}]}})
    elif method == "history.load":
        send({"id": rid, "result": {"items": [{"type": "user_message", "text": "earlier"}]}})
    else:
        send({"id": rid, "error": {"code": -32601, "message": "unknown"}})
