#!/usr/bin/env python3
"""A stand-in for the `claude` CLI in stream-json mode (claude_native.rs tests).

Speaks the Agent SDK control protocol: answers `initialize`, `set_permission_mode`,
`set_model`, `interrupt` and `rewind_files`, asks `can_use_tool`, and streams partials.
Prompts pick the scenario: "say hi", "run tool", "hang", "crash", "echo state",
"echo args", "echo content". Uses no credentials and makes no network calls.
"""
import json
import sys
import threading

argv = sys.argv[1:]
state = {"mode": None, "model": None, "resume": None}
for i, a in enumerate(argv):
    if a == "--permission-mode":
        state["mode"] = argv[i + 1]
    elif a == "--model":
        state["model"] = argv[i + 1]
    elif a.startswith("--resume="):
        state["resume"] = a.split("=", 1)[1]
session = state["resume"] or "sess-1"
lock = threading.Lock()
pending = {}
counter = [0]
initialized = [False]


def send(frame):
    with lock:
        sys.stdout.write(json.dumps(frame) + "\n")
        sys.stdout.flush()


def ok(rid, response=None):
    send({"type": "control_response",
          "response": {"subtype": "success", "request_id": rid, "response": response or {}}})


def text_turn(text, msg="msg-1"):
    send({"type": "stream_event", "session_id": session, "parent_tool_use_id": None,
          "event": {"type": "message_start", "message": {"id": msg}}})
    half = len(text) // 2 or len(text)
    for part in (text[:half], text[half:]):
        if part:
            send({"type": "stream_event", "session_id": session, "parent_tool_use_id": None,
                  "event": {"type": "content_block_delta", "index": 0,
                            "delta": {"type": "text_delta", "text": part}}})
    send({"type": "assistant", "session_id": session, "parent_tool_use_id": None,
          "message": {"id": msg, "role": "assistant", "content": [{"type": "text", "text": text}]}})
    send({"type": "result", "subtype": "success", "is_error": False, "session_id": session,
          "result": text, "total_cost_usd": 0.01,
          "usage": {"input_tokens": 3, "output_tokens": 5, "cache_read_input_tokens": 0}})


def ask(tool, tool_input, tool_use_id, done):
    counter[0] += 1
    rid = "cli-%d" % counter[0]
    pending[rid] = done
    send({"type": "control_request", "request_id": rid,
          "request": {"subtype": "can_use_tool", "tool_name": tool, "input": tool_input,
                      "tool_use_id": tool_use_id}})


def handle_user(msg):
    content = msg["message"]["content"]
    prompt = " ".join(b.get("text", "") for b in content if b.get("type") == "text")
    send({"type": "system", "subtype": "init", "session_id": session,
          "permissionMode": state["mode"] or "default", "model": state["model"]})
    if "run tool" in prompt:
        send({"type": "assistant", "session_id": session, "parent_tool_use_id": None,
              "message": {"id": "msg-t", "role": "assistant", "content": [
                  {"type": "tool_use", "id": "tu-1", "name": "Bash", "input": {"command": "ls"}}]}})

        def done(result):
            if result.get("behavior") == "allow":
                send({"type": "user", "session_id": session, "parent_tool_use_id": None,
                      "message": {"role": "user", "content": [
                          {"type": "tool_result", "tool_use_id": "tu-1", "content": "file"}]}})
                text_turn("allow:" + result["updatedInput"]["command"], "msg-2")
            else:
                text_turn("deny:" + result.get("message", ""), "msg-2")
        ask("Bash", {"command": "ls"}, "tu-1", done)
    elif "hang" in prompt:
        state["hanging"] = True
    elif "crash" in prompt:
        sys.stderr.write("boom\n")
        sys.stderr.flush()
        sys.exit(3)
    elif "echo state" in prompt:
        text_turn("resume=%s mode=%s model=%s" % (state["resume"], state["mode"], state["model"]))
    elif "echo args" in prompt:
        text_turn(" ".join(argv))
    elif "echo content" in prompt:
        text_turn(",".join(b["type"] + (":" + b["source"]["media_type"] if b["type"] == "image" else "")
                           for b in content))
    else:
        text_turn("Hello there")


for line in sys.stdin:
    msg = json.loads(line)
    kind = msg.get("type")
    if kind == "control_request":
        req, rid = msg["request"], msg["request_id"]
        sub = req["subtype"]
        if sub == "initialize":
            initialized[0] = True
            ok(rid, {"commands": [{"name": "review", "description": "Review", "argumentHint": ""}],
                     "models": [{"value": "default", "displayName": "Default"},
                                {"value": "opus", "displayName": "Opus"}]})
        elif sub == "set_permission_mode":
            state["mode"] = req["mode"]
            ok(rid)
        elif sub == "set_model":
            state["model"] = req["model"]
            ok(rid)
        elif sub == "interrupt":
            ok(rid)
            if state.pop("hanging", False):
                send({"type": "result", "subtype": "error_during_execution", "is_error": True,
                      "session_id": session})
        elif sub == "rewind_files":
            ok(rid, {"canRewind": True})
        else:
            send({"type": "control_response",
                  "response": {"subtype": "error", "request_id": rid, "error": "unknown " + sub}})
    elif kind == "control_response":
        resp = msg["response"]
        done = pending.pop(resp["request_id"], None)
        if done:
            done(resp.get("response", {}))
    elif kind == "user":
        if not initialized[0]:
            sys.stderr.write("user frame before initialize\n")
            sys.exit(4)
        handle_user(msg)
