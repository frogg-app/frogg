#!/usr/bin/env python3
"""A stand-in for the `claude` CLI in stream-json mode (claude_native.rs tests).

Speaks the Agent SDK control protocol: answers `initialize`, `set_permission_mode`,
`set_model`, `interrupt` and `rewind_files`, asks `can_use_tool`, and streams partials.
Prompts pick the scenario: "say hi", "run tool", "plan", "run task", "hang", "crash", "/compact",
"/usage", "task create", "task finish", "ask me",
"work long", "work short", "work crash", "echo priority", "read on", "then wake", "then ask", "echo answer", "after notice",
"echo state", "echo agent", "echo args", "echo uuid", "echo content". Frames follow what the real CLI (2.1.x) sends:
`message_start` / `message_delta` usage, `modelUsage` and `iterations` on the result, `status`
frames carrying `permissionMode`, a `hook_callback` before each `can_use_tool`, and `task_*`
frames around a sub-agent. Uses no credentials and makes no network calls.
"""
import json
import os
import sys
import threading
import time

argv = sys.argv[1:]
# How it behaves whatever the prompt: "refuse mode", "ignore mode", "forbid bypass"
# or "no take back".
scenario = os.environ.get("FAKE_CLAUDE_SCENARIO", "")
state = {"mode": None, "model": None, "resume": None}
for i, a in enumerate(argv):
    if a == "--permission-mode":
        state["mode"] = argv[i + 1]
    elif a == "--model":
        state["model"] = argv[i + 1]
    elif a.startswith("--resume="):
        state["resume"] = a.split("=", 1)[1]
    elif a.startswith("--session-id="):
        state["session_id"] = a.split("=", 1)[1]
if "forbid bypass" in scenario and state["mode"] == "bypassPermissions":
    state["mode"] = "default"
session = state["resume"] or state.get("session_id") or "sess-1"
lock = threading.Lock()
pending = {}
hooks = []
# Messages sent while it works.
queue = []
counter = [0]
initialized = [False]


def send(frame):
    with lock:
        sys.stdout.write(json.dumps(frame) + "\n")
        sys.stdout.flush()


def ok(rid, response=None):
    send({"type": "control_response",
          "response": {"subtype": "success", "request_id": rid, "response": response or {}}})


def status():
    send({"type": "system", "subtype": "status", "status": None, "session_id": session,
          "permissionMode": state["mode"] or "default"})


def text_turn(text, msg="msg-1", origin=None):
    send({"type": "stream_event", "session_id": session, "parent_tool_use_id": None,
          "event": {"type": "message_start", "message": {"id": msg, "usage": {
              "input_tokens": 2, "cache_creation_input_tokens": 100,
              "cache_read_input_tokens": 1000, "output_tokens": 1}}}})
    half = len(text) // 2 or len(text)
    for part in (text[:half], text[half:]):
        if part:
            send({"type": "stream_event", "session_id": session, "parent_tool_use_id": None,
                  "event": {"type": "content_block_delta", "index": 0,
                            "delta": {"type": "text_delta", "text": part}}})
    send({"type": "stream_event", "session_id": session, "parent_tool_use_id": None,
          "event": {"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"input_tokens": 2, "output_tokens": 5}}})
    send({"type": "assistant", "session_id": session, "parent_tool_use_id": None,
          "message": {"id": msg, "role": "assistant", "content": [{"type": "text", "text": text}]}})
    # Totals add up every request of the turn; `iterations` holds each request.
    send({"type": "result", "subtype": "success", "is_error": False, "session_id": session,
          "result": text, "total_cost_usd": 0.01,
          "usage": {"input_tokens": 3, "output_tokens": 5, "cache_read_input_tokens": 0,
                    "iterations": [{"input_tokens": 3, "output_tokens": 5,
                                    "cache_read_input_tokens": 0}]},
          "modelUsage": {"claude-haiku": {"inputTokens": 3, "outputTokens": 5,
                                          "contextWindow": 200000}},
          **({"origin": {"kind": origin}} if origin else {})})


def ask(tool, tool_input, tool_use_id, done):
    # The CLI runs the PreToolUse hooks registered at initialize first.
    for hook in hooks:
        counter[0] += 1
        send({"type": "control_request", "request_id": "hook-%d" % counter[0], "flush": True,
              "request": {"subtype": "hook_callback", "callback_id": hook,
                          "input": {"hook_event_name": "PreToolUse", "tool_name": tool}}})
    counter[0] += 1
    rid = "cli-%d" % counter[0]
    pending[rid] = done
    send({"type": "control_request", "request_id": rid,
          "request": {"subtype": "can_use_tool", "tool_name": tool, "input": tool_input,
                      "tool_use_id": tool_use_id}})


def end_work(finish):
    # The real CLI starts on queued messages a moment after the turn they were sent into.
    finish()
    state["working"] = False
    time.sleep(0.2)
    while queue and not state.get("working"):
        handle_user(queue.pop(0))


def handle_user(msg):
    content = msg["message"]["content"]
    prompt = " ".join(b.get("text", "") for b in content if b.get("type") == "text")
    if state.get("working"):
        queue.append(msg)
        send({"type": "command_lifecycle", "command_uuid": msg.get("uuid"), "state": "queued"})
        return
    if os.environ.get("FAKE_CLAUDE_LOG"):
        with open(os.environ["FAKE_CLAUDE_LOG"], "a") as log:
            log.write(prompt + "\n")
    send({"type": "system", "subtype": "init", "session_id": session,
          "permissionMode": state["mode"] or "default", "model": state["model"],
          "capabilities": ["msg_lifecycle_v1"]})
    if "after notice" in prompt:
        # Claude reports on a background task before it reads the prompt.
        text_turn("Noted.", "msg-n", "task-notification")
    send({"type": "command_lifecycle", "command_uuid": msg.get("uuid"), "state": "started"})
    if "elicit" in prompt:
        # An MCP server asks the user for something.
        pending["elicit-1"] = lambda answer: text_turn("answer " + str(answer.get("action")), "msg-e")
        send({"type": "control_request", "request_id": "elicit-1",
              "request": {"subtype": "elicitation", "mcp_server_name": "s", "message": "Your name?"}})
        return
    if "/usage" in prompt:
        # Answered without a model turn: the text comes on the result alone.
        text = "Session: 12% used"
        if "said" in prompt:
            send({"type": "assistant", "session_id": session, "parent_tool_use_id": None,
                  "message": {"id": "msg-u", "role": "assistant",
                              "content": [{"type": "text", "text": text}]}})
        send({"type": "result", "subtype": "success", "is_error": False, "session_id": session,
              "result": text, "uuid": "res-1", "usage": {"input_tokens": 0, "output_tokens": 0}})
        return
    if "task create" in prompt or "task finish" in prompt:
        # The result carries the task's id; later calls name the task by it.
        name, given, answer = (
            ("TaskCreate", {"subject": "Write tests"}, {"task": {"id": "1", "subject": "Write tests"}})
            if "create" in prompt else
            ("TaskUpdate", {"taskId": "1", "status": "completed"}, {"success": True, "taskId": "1"}))
        send({"type": "assistant", "session_id": session, "parent_tool_use_id": None,
              "message": {"id": "msg-k", "role": "assistant", "content": [
                  {"type": "tool_use", "id": "tu-" + name, "name": name, "input": given}]}})
        send({"type": "user", "session_id": session, "parent_tool_use_id": None,
              "tool_use_result": answer, "message": {"role": "user", "content": [
                  {"type": "tool_result", "tool_use_id": "tu-" + name, "content": "ok"}]}})
        text_turn("Done", "msg-2")
        return
    if "read on" in prompt:
        # Read into the turn that is under way.
        return
    if prompt.startswith("work "):
        state["working"] = True
        if "short" in prompt:
            threading.Timer(0.3, end_work, [lambda: text_turn("Worked")]).start()
        if "crash" in prompt:
            threading.Timer(0.3, os._exit, [3]).start()
        return
    if "echo priority" in prompt:
        text_turn(str(msg.get("priority")), "msg-2")
        return
    if "ask me" in prompt:
        # Says back the input it is given.
        questions = [{"question": "Which colour?", "header": "Colour", "multiSelect": False,
                      "options": [{"label": "Red"}, {"label": "Blue"}]}]
        ask("AskUserQuestion", {"questions": questions}, "tu-q",
            lambda result: text_turn(json.dumps(result.get("updatedInput")), "msg-2"))
        return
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
    elif "plan" in prompt:
        plan = "1. Write NOTES.md"
        send({"type": "assistant", "session_id": session, "parent_tool_use_id": None,
              "message": {"id": "msg-p", "role": "assistant", "content": [
                  {"type": "tool_use", "id": "tu-p", "name": "ExitPlanMode", "input": {}}]}})

        def approved(result):
            if result.get("behavior") == "allow":
                # Approval leaves plan mode; the CLI reports the mode it is in now.
                if state["mode"] == "plan":
                    state["mode"] = "default"
                status()
                send({"type": "user", "session_id": session, "parent_tool_use_id": None,
                      "message": {"role": "user", "content": [
                          {"type": "tool_result", "tool_use_id": "tu-p",
                           "content": "User has approved your plan."}]}})
                text_turn("approved mode=%s" % state["mode"], "msg-2")
            else:
                text_turn("rejected", "msg-2")
        ask("ExitPlanMode", {"plan": plan}, "tu-p", approved)
    elif "run task" in prompt:
        send({"type": "assistant", "session_id": session, "parent_tool_use_id": None,
              "message": {"id": "msg-t", "role": "assistant", "content": [
                  {"type": "tool_use", "id": "tu-a", "name": "Agent", "input": {
                      "description": "Compute 6*7", "prompt": "6*7?",
                      "subagent_type": "general-purpose"}}]}})
        send({"type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": "tu-a",
              "description": "Compute 6*7", "subagent_type": "general-purpose",
              "task_type": "local_agent", "session_id": session})
        send({"type": "user", "session_id": session, "parent_tool_use_id": "tu-a",
              "agent_id": "a1", "message": {"role": "user", "content": [
                  {"type": "text", "text": "6*7?"}]}})
        for hook in hooks[:1]:
            send({"type": "control_request", "request_id": "hook-a",
                  "request": {"subtype": "hook_callback", "callback_id": hook, "input": {
                      "hook_event_name": "PreToolUse", "agent_id": "a1",
                      "effort": {"level": "high"}}}})
        for block in ({"type": "tool_use", "id": "tu-c", "name": "Bash",
                       "input": {"command": "echo 42"}},
                      {"type": "text", "text": "Multiplying"}):
            if block["type"] == "text" and not state.get("forward"):
                continue
            send({"type": "assistant", "session_id": session, "parent_tool_use_id": "tu-a",
                  "message": {"id": "msg-c", "role": "assistant", "content": [block]}})
        send({"type": "system", "subtype": "task_notification", "task_id": "a1",
              "tool_use_id": "tu-a", "status": "completed", "session_id": session})
        send({"type": "user", "session_id": session, "parent_tool_use_id": None,
              "message": {"role": "user", "content": [
                  {"type": "tool_result", "tool_use_id": "tu-a",
                   "content": [{"type": "text", "text": "42"}]}]}})
        text_turn("42", "msg-2")
    elif "then wake" in prompt:
        text_turn("Started it")
        send({"type": "system", "subtype": "task_notification", "task_id": "b1",
              "tool_use_id": "tu-b", "status": "completed", "summary": "Build finished",
              "session_id": session})
        text_turn("The build passed", "msg-2", "task-notification")
    elif "then die" in prompt:
        text_turn("Working in the background")
        time.sleep(0.3)
        sys.exit(3)
    elif "then ask" in prompt:
        text_turn("Working in the background")
        ask("Bash", {"command": "ls"}, "tu-1",
            lambda result: state.__setitem__("answer", result.get("behavior")))
    elif "echo answer" in prompt:
        text_turn(str(state.get("answer")))
    elif "flood" in prompt:
        def flood():
            while True:
                send({"type": "system", "subtype": "status", "status": None, "session_id": session})
                time.sleep(0.05)
        threading.Thread(target=flood, daemon=True).start()
    elif "hang" in prompt:
        state["hanging"] = True
    elif "crash" in prompt:
        sys.stderr.write("boom\n")
        sys.stderr.flush()
        sys.exit(3)
    elif "/compact" in prompt:
        send({"type": "system", "subtype": "status", "status": "compacting", "session_id": session})
        send({"type": "system", "subtype": "compact_boundary", "session_id": session,
              "compact_metadata": {"trigger": "manual", "pre_tokens": 1107, "post_tokens": 300}})
        send({"type": "user", "session_id": session, "parent_tool_use_id": None,
              "message": {"role": "user", "content": "Summary of the conversation"}})
        send({"type": "result", "subtype": "success", "is_error": False, "session_id": session,
              "result": "", "total_cost_usd": 0.01,
              "usage": {"input_tokens": 0, "output_tokens": 0, "cache_read_input_tokens": 0}})
    elif "echo state" in prompt:
        text_turn("resume=%s mode=%s model=%s" % (state["resume"], state["mode"], state["model"]))
    elif "echo agent" in prompt:
        text_turn("%s in %s" % (os.environ.get("FROGG_AGENT_ID"), os.environ.get("FROGG_AGENT_CWD")))
    elif "echo args" in prompt:
        text_turn(" ".join(argv))
    elif "hit limit" in prompt:
        send({"type": "rate_limit_event", "session_id": session,
              "rate_limit_info": {"status": "rejected", "resetsAt": 4102444800}})
        text_turn("Not today.")
    elif "echo uuid" in prompt:
        text_turn(msg.get("uuid", "none"))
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
            state["forward"] = req.get("forwardSubagentText")
            for matchers in (req.get("hooks") or {}).values():
                for m in matchers:
                    hooks.extend(m.get("hookCallbackIds", []))
            ok(rid, {"commands": [{"name": "review", "description": "Review", "argumentHint": ""}],
                     "models": [{"value": "default", "displayName": "Default"},
                                {"value": "opus", "supportsFastMode": True, "displayName": "Opus",
                                 "resolvedModel": "claude-opus-9", "supportsEffort": True,
                                 "supportsAdaptiveThinking": True,
                                 "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]}]})
        elif sub == "set_permission_mode" and "refuse mode" in scenario:
            send({"type": "control_response", "response": {
                "subtype": "error", "request_id": rid, "error": "not allowed here"}})
        elif sub == "set_permission_mode" and "ignore mode" in scenario:
            pass
        elif sub == "set_permission_mode":
            state["mode"] = req["mode"]
            ok(rid, {"mode": req["mode"]})
            status()
        elif sub == "set_model":
            state["model"] = req["model"]
            ok(rid)
        elif sub == "interrupt":
            ok(rid)
            if state.get("working"):
                threading.Thread(target=end_work, daemon=True, args=[lambda: send({
                    "type": "result", "subtype": "error_during_execution", "is_error": True,
                    "session_id": session})]).start()
            if state.pop("hanging", False):
                send({"type": "result", "subtype": "error_during_execution", "is_error": True,
                      "session_id": session})
        elif sub == "cancel_async_message" and "no take back" not in scenario:
            before = len(queue)
            queue[:] = [m for m in queue if m.get("uuid") != req["message_uuid"]]
            ok(rid, {"cancelled": len(queue) != before})
        elif sub == "rewind_files":
            if os.environ.get("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING") == "true":
                ok(rid, {"canRewind": True})
            else:
                ok(rid, {"canRewind": False, "error": "File rewinding is not enabled."})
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
