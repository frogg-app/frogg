#!/usr/bin/env python3
"""A scripted Pi / Oh My Pi RPC agent (`pi --mode rpc`, `omp --mode rpc-ui`) for
the Rust Pi provider tests. No model behind it.

Flags: --mode, --session <file>, --model, --thinking (recorded in get_state).
Messages persist as JSON in the session file, so --session resumes history.
A JSONL session file is read as an entry tree instead: `branch` (OMP) and the
"/frogg_tree <payload>" extension command (Pi) move its leaf for rewinds.

Prompts:
- contains "permission": asks an extension_ui_request (a confirm for pi, an OMP
  tool approval in rpc-ui mode), then answers "answer <response json>".
- contains "hang": streams one chunk and waits for abort, then ends aborted.
- contains "fail": ends with an assistant errorMessage.
- contains "noturn": acks with agentInvoked false and runs no turn.
- contains "launch": answers with its argv, the --mcp-config contents, whether
  the --extension file exists, the images it got and the queued steers.
- contains "askuser": an ask_user tool whose select allows a comment; answers
  with what the select and its follow-up inputs got.
- contains "omp extras": a task tool with subagent progress, todos, a notice
  and a system-notice custom message.
- contains "omp subagents": a task whose subagent streams lifecycle, progress
  and transcript (`subagent_event`) frames, then completes; with "hang" it
  waits for abort instead and ends aborted.
- contains "later": ends its turn, then an extension says something, asks a
  confirm and starts a run of its own that reports the answer.
- contains "steerable": streams one chunk, waits for a `steer`, then answers
  "steered <message> <image count>".
- contains "hosttool": calls the first host tool and answers with the tools it was
  given and the result.
- "/hello": a slash command that prints output and runs no turn, without
  saying so in its ack.
- anything else: reasoning, two text chunks, a bash tool call, then agent_end.

Session files made without --session go in $FAKE_PI_DIR (the tests remove it).
"""
import json
import os
import sys
import tempfile
import time

args = sys.argv[1:]


def flag(name):
    if name in args:
        i = args.index(name)
        return args[i + 1] if i + 1 < len(args) else None
    return None


mode = flag("--mode") or "rpc"
session_file = flag("--session")
if not session_file:
    fd, session_file = tempfile.mkstemp(prefix="fake-pi-", suffix=".json", dir=os.environ.get("FAKE_PI_DIR"))
    os.close(fd)
    with open(session_file, "w") as f:
        json.dump([], f)
session_id = "pi-" + os.path.basename(session_file).split(".")[0]
state = {"model": flag("--model"), "thinking": flag("--thinking"), "autocompact": True,
         "steers": [], "last_prompt": None}


def model_info():
    if not state["model"]:
        return None
    provider, _, model_id = state["model"].partition("/")
    return {"provider": provider, "id": model_id,
            "input": ["text"] if "textonly" in model_id else ["text", "image"]}


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def respond(cmd, data=None, ok=True, error=None):
    msg = {"type": "response", "command": cmd["type"], "success": ok}
    if "id" in cmd:
        msg["id"] = cmd["id"]
    if data is not None:
        msg["data"] = data
    if error:
        msg["error"] = error
    send(msg)


def entries():
    """A JSONL session file's entries (the tree format), else None."""
    with open(session_file) as f:
        content = f.read()
    try:
        json.loads(content)
        return None
    except ValueError:
        return [json.loads(line) for line in content.splitlines() if line.strip()]


def messages():
    tree = entries()
    if tree is None:
        with open(session_file) as f:
            return json.load(f)
    by_id = {e["id"]: e for e in tree}
    leaf = state["leaf"] if "leaf" in state else (tree[-1]["id"] if tree else None)
    chain = []
    while leaf:
        entry = by_id[leaf]
        chain.append(entry)
        leaf = entry.get("parentId")
    return [e["message"] for e in reversed(chain) if e.get("type") == "message"]


def move_leaf(target):
    """Moves the branch leaf to the parent of user entry `target`."""
    entry = next((e for e in entries() or [] if e["id"] == target), None)
    if not entry:
        return "Entry " + target + " not found"
    state["leaf"] = entry.get("parentId")
    return None


def save(new):
    merged = messages() + new
    with open(session_file, "w") as f:
        json.dump(merged, f)


def wait_for(kind):
    """Reads frames until one of `kind`, answering the others."""
    while True:
        msg = read()
        if msg.get("type") == kind:
            return msg
        handle(msg)


def text(delta):
    return {"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": delta}}


def finish(user, reply):
    send(text(reply))
    done = {"role": "assistant", "content": [{"type": "text", "text": reply}], "stopReason": "stop"}
    send({"type": "agent_end", "messages": [user, done]})


def run_prompt(cmd):
    prompt = cmd.get("message", "")
    state["last_prompt"] = cmd
    if prompt.startswith("/frogg_tree "):
        import base64
        encoded = prompt.split(" ", 1)[1]
        payload = json.loads(base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4)))
        respond(cmd)
        error = move_leaf(payload["targetId"])
        result = {"requestId": payload["requestId"], "ok": not error}
        if error:
            result["error"] = error
        send({"type": "extension_ui_request", "id": "n-tree", "method": "notify",
              "message": "FROGG_COMMAND_RESULT " + json.dumps(result)})
        return
    if prompt.startswith("/hello"):
        send({"type": "command_output", "text": "\u001b[1mHello from command\u001b[0m"})
        respond(cmd, {})
        return
    if "noturn" in prompt:
        respond(cmd, {"agentInvoked": False})
        return
    respond(cmd)
    send({"type": "agent_start"})
    send({"type": "turn_start"})
    user = {"role": "user", "content": prompt}
    if "permission" in prompt:
        if mode == "rpc-ui":
            req = {"type": "extension_ui_request", "id": "ui-1", "method": "select",
                   "title": "Allow tool: bash\nCommand: rm -rf build", "options": ["Approve", "Deny"]}
        else:
            req = {"type": "extension_ui_request", "id": "ui-1", "method": "confirm",
                   "title": "Proceed?", "message": "Run the thing"}
        send(req)
        answer = wait_for("extension_ui_response")
        answer.pop("type", None)
        answer.pop("id", None)
        reply = "answer " + json.dumps(answer, sort_keys=True)
        send(text(reply))
        done = {"role": "assistant", "content": [{"type": "text", "text": reply}], "stopReason": "stop"}
        send({"type": "agent_end", "messages": [user, done]})
        save([user, done])
        return
    if "later" in prompt:
        finish(user, "done")
        time.sleep(0.3)
        send({"type": "message_end", "message": {"role": "custom", "content": "a note"}})
        send({"type": "extension_ui_request", "id": "ui-9", "method": "confirm",
              "title": "Go on?", "message": "Really"})
        answer = wait_for("extension_ui_response")
        send({"type": "agent_start"})
        send({"type": "turn_start"})
        finish(user, "confirmed " + str(answer.get("confirmed")))
        return
    if "hosttool" in prompt:
        tools = state.get("host_tools", [])
        send({"type": "host_tool_call", "id": "h1", "toolCallId": "t1",
              "toolName": tools[0]["name"], "arguments": {"x": 1}})
        finish(user, json.dumps({"tools": tools, "result": wait_for("host_tool_result")}))
        return
    if "launch" in prompt:
        mcp_path = flag("--mcp-config")
        mcp = json.load(open(mcp_path)) if mcp_path else None
        ext = flag("--extension")
        finish(user, json.dumps({"argv": args, "mcp": mcp, "agent": os.environ.get("FROGG_AGENT_ID"),
                                 "account": os.environ.get("PI_CONFIG_DIR"),
                                 "extension": bool(ext and os.path.exists(ext)),
                                 "message": prompt, "images": cmd.get("images"),
                                 "steers": state["steers"]}, sort_keys=True))
        return
    if "askuser" in prompt:
        sentinel = "\u270f\ufe0f Type custom response..."
        send({"type": "tool_execution_start", "toolCallId": "ask1", "toolName": "ask_user",
              "args": {"question": "Pick", "allowComment": True}})
        send({"type": "extension_ui_request", "id": "sel", "method": "select", "title": "Pick",
              "options": ["A", "B", sentinel]})
        got = {"select": wait_for("extension_ui_response").get("value")}
        if got["select"] == sentinel:
            send({"type": "extension_ui_request", "id": "free", "method": "input",
                  "title": "Pick", "placeholder": "Type your response"})
            got["free"] = wait_for("extension_ui_response").get("value")
        send({"type": "extension_ui_request", "id": "com", "method": "input",
              "title": "Comment", "placeholder": "Optional comment"})
        got["comment"] = wait_for("extension_ui_response").get("value")
        send({"type": "tool_execution_end", "toolCallId": "ask1", "toolName": "ask_user",
              "result": {"content": [{"type": "text", "text": "ok"}]}})
        finish(user, "asked " + json.dumps(got, sort_keys=True))
        return
    if "omp extras" in prompt:
        send({"type": "tool_execution_start", "toolCallId": "task1", "toolName": "task",
              "args": {"agent": "explore", "task": "look"}})
        send({"type": "subagent_lifecycle", "payload": {"id": "s1", "agent": "explore", "status": "started",
              "parentToolCallId": "task1", "index": 0, "sessionFile": "/tmp/child.jsonl"}})
        send({"type": "subagent_progress", "payload": {"index": 0, "agent": "explore", "task": "look",
              "parentToolCallId": "task1", "progress": {"id": "s1", "status": "running",
              "currentTool": {"tool": "read", "args": "a.rs"}, "recentOutput": ["found   it"]}}})
        send({"type": "tool_execution_end", "toolCallId": "task1", "toolName": "task",
              "result": {"content": [{"type": "text", "text": "done"}]}})
        phases = [{"name": "p", "tasks": [{"content": "one", "status": "completed"},
                                          {"content": "two", "status": "in_progress"}]}]
        send({"type": "tool_execution_start", "toolCallId": "todo1", "toolName": "todo", "args": {}})
        send({"type": "tool_execution_end", "toolCallId": "todo1", "toolName": "todo",
              "result": {"content": [], "details": {"phases": phases}}})
        send({"type": "todo_reminder", "todos": phases[0]["tasks"]})
        send({"type": "notice", "level": "warning", "message": "slow down", "source": "x"})
        notice = '<system-notice>\n<task-result id="j1" agent="explore" status="failed">x</task-result>\n</system-notice>'
        send({"type": "message_end", "message": {"role": "user", "content": prompt}})
        send({"type": "message_end", "message": {"role": "custom", "content": notice}})
        finish(user, "extras")
        return
    if "omp subagents" in prompt:
        send({"type": "tool_execution_start", "toolCallId": "task2", "toolName": "task",
              "args": {"agent": "explore", "task": "look"}})
        send({"type": "subagent_lifecycle", "payload": {"id": "s2", "agent": "explore",
              "status": "started", "parentToolCallId": "task2", "index": 0,
              "description": "Look around"}})
        send({"type": "subagent_progress", "payload": {"index": 0, "agent": "explore",
              "parentToolCallId": "task2", "progress": {"id": "s2", "status": "running",
              "resolvedModel": "anthropic/sonnet"}}})
        send({"type": "subagent_event", "payload": {"id": "s2", "event": {"type": "message_end",
              "message": {"role": "assistant", "content": [
                  {"type": "text", "text": "child looks"},
                  {"type": "toolCall", "id": "c1", "name": "read", "arguments": {"path": "a.rs"}}]}}}})
        send({"type": "subagent_event", "payload": {"id": "s2", "event": {"type": "message_update"}}})
        send({"type": "subagent_event", "payload": {"id": "s2", "event": {"type": "message_end",
              "message": {"role": "toolResult", "toolCallId": "c1", "toolName": "read",
                          "content": [{"type": "text", "text": "fn main"}]}}}})
        if "hang" in prompt:
            respond(wait_for("abort"))
            aborted = {"role": "assistant", "content": [], "stopReason": "aborted",
                       "errorMessage": "Request was aborted"}
            send({"type": "agent_end", "messages": [user, aborted]})
            return
        send({"type": "subagent_lifecycle", "payload": {"id": "s2", "agent": "explore",
              "status": "completed", "parentToolCallId": "task2", "index": 0}})
        send({"type": "tool_execution_end", "toolCallId": "task2", "toolName": "task",
              "result": {"content": [{"type": "text", "text": "done"}]}})
        reply = "subagents " + ",".join(state.get("subscriptions", []))
        finish(user, reply)
        # The child session OMP keeps next to the parent, for history replay;
        # its own task names a grandchild under the child's directory.
        child_dir = os.path.splitext(session_file)[0]
        os.makedirs(os.path.join(child_dir, "s2"), exist_ok=True)
        child = [
            {"type": "session", "id": "e0", "timestamp": "2026-01-01T00:00:00.000Z"},
            {"type": "model_change", "id": "e1", "parentId": "e0", "provider": "anthropic", "modelId": "sonnet"},
            {"type": "message", "id": "e2", "parentId": "e1", "timestamp": 1767225601000,
             "message": {"role": "user", "content": "look"}},
            {"type": "message", "id": "e3", "parentId": "e2", "timestamp": "2026-01-01T00:00:02.000Z",
             "message": {"role": "assistant", "content": [
                 {"type": "text", "text": "child looks"},
                 {"type": "toolCall", "id": "gt", "name": "task", "arguments": {"agent": "deep"}}]}},
            {"type": "message", "id": "e4", "parentId": "e3", "timestamp": "2026-01-01T00:00:03.000Z",
             "message": {"role": "toolResult", "toolCallId": "gt", "toolName": "task",
                         "content": [{"type": "text", "text": "ok"}],
                         "details": {"results": [{"id": "g1", "exitCode": 1}]}}}]
        with open(os.path.join(child_dir, "s2.jsonl"), "w") as f:
            f.write("\n".join(json.dumps(e) for e in child) + "\n")
        grandchild = [{"type": "message", "id": "x1",
                       "message": {"role": "assistant", "content": [{"type": "text", "text": "deep dive"}]}}]
        with open(os.path.join(child_dir, "s2", "g1.jsonl"), "w") as f:
            f.write(json.dumps(grandchild[0]) + "\n")
        call = {"role": "assistant", "content": [
            {"type": "toolCall", "id": "task2", "name": "task", "arguments": {"agent": "explore"}}]}
        result = {"role": "toolResult", "toolCallId": "task2", "toolName": "task",
                  "content": [{"type": "text", "text": "done"}],
                  "details": {"results": [{"id": "s2", "agent": "explore", "exitCode": 0}]}}
        done = {"role": "assistant", "content": [{"type": "text", "text": reply}], "stopReason": "stop"}
        save([user, call, result, done])
        return
    if "steerable" in prompt:
        send(text("working"))
        steer = wait_for("steer")
        state["steers"].append("steer:" + steer["message"])
        if mode == "rpc":
            respond(steer)
        finish(user, "steered " + steer["message"] + " " + str(len(steer.get("images") or [])))
        return
    if "hang" in prompt:
        send({"type": "message_start", "message": {"role": "assistant", "content": [], "responseId": "r-hang"}})
        send(text("working"))
        respond(wait_for("abort"))
        aborted = {"role": "assistant", "content": [{"type": "text", "text": "working"}],
                   "stopReason": "aborted", "errorMessage": "Request was aborted"}
        send({"type": "agent_end", "messages": [user, aborted]})
        return
    if "fail" in prompt:
        bad = {"role": "assistant", "content": [], "stopReason": "error",
               "errorMessage": "rate limited", "provider": "fake", "model": "m1"}
        send({"type": "agent_end", "messages": [user, bad]})
        return
    send({"type": "message_start", "message": {"role": "assistant", "content": [], "responseId": "r1"}})
    send({"type": "message_update", "assistantMessageEvent": {"type": "thinking_delta", "delta": "hmm"}})
    send(text("hel"))
    send(text("lo"))
    send({"type": "tool_execution_start", "toolCallId": "t1", "toolName": "bash", "args": {"command": "ls"}})
    send({"type": "tool_execution_end", "toolCallId": "t1", "toolName": "bash",
          "result": {"content": [{"type": "text", "text": "a.txt"}], "exitCode": 0}})
    send({"type": "message_end", "message": {"role": "assistant", "content": []}})
    assistant = {"role": "assistant", "responseId": "r1", "stopReason": "stop", "content": [
        {"type": "thinking", "thinking": "hmm"},
        {"type": "text", "text": "hello"},
        {"type": "toolCall", "id": "t1", "name": "bash", "arguments": {"command": "ls"}}]}
    result = {"role": "toolResult", "toolCallId": "t1", "toolName": "bash",
              "content": [{"type": "text", "text": "a.txt"}]}
    send({"type": "agent_end", "messages": [user, assistant, result]})
    save([user, assistant, result])


def handle(cmd):
    kind = cmd.get("type")
    if kind == "get_state":
        respond(cmd, {"sessionId": session_id, "sessionFile": session_file, "thinkingLevel": state["thinking"] or "off",
                      "isStreaming": False, "isCompacting": False, "messageCount": len(messages()),
                      "pendingMessageCount": 0, "model": model_info(),
                      "autoCompactionEnabled": state["autocompact"]})
    elif kind in ("get_commands", "get_available_commands"):
        respond(cmd, {"commands": [
            {"name": "mcp", "source": "extension", "sourceInfo": {"path": "/x/pi-mcp-adapter/index.ts"}},
            {"name": "review", "description": "Review code", "source": "prompt", "input": {"hint": "<path>"}},
            {"name": "tdd", "source": "skill"},
            {"name": "compact", "description": "Compact now", "source": "builtin"}]})
    elif kind == "get_available_models":
        respond(cmd, {"models": [
            {"provider": "anthropic", "id": "opus", "name": "Anthropic: Claude_Opus", "reasoning": True},
            {"provider": "openai", "id": "mini", "reasoning": False}]})
    elif kind == "get_session_stats":
        respond(cmd, {"tokens": {"input": 10, "output": 5, "cacheRead": 2}, "cost": 0.5,
                      "contextUsage": {"tokens": 17, "contextWindow": 1000}})
    elif kind == "compact":
        if cmd.get("customInstructions") == "chatty":
            send({"type": "message_end", "message": {"role": "custom", "content": "packing"}})
        send({"type": "compaction_start", "reason": "manual"})
        send({"type": "compaction_end", "reason": "manual"})
        if cmd.get("customInstructions") == "boom":
            respond(cmd, ok=False, error="nothing to compact")
        else:
            respond(cmd, {})
    elif kind == "set_auto_compaction":
        state["autocompact"] = cmd["enabled"]
        respond(cmd)
    elif kind == "set_subagent_subscription":
        state.setdefault("subscriptions", []).append(cmd["level"])
        respond(cmd)
    elif kind == "set_host_tools":
        state["host_tools"] = cmd["tools"]
        respond(cmd, {"toolNames": [t["name"] for t in cmd["tools"]]})
    elif kind in ("steer", "follow_up"):
        state["steers"].append(kind + ":" + cmd["message"])
        if mode == "rpc" and "id" in cmd:
            respond(cmd)
    elif kind == "branch":
        error = move_leaf(cmd["entryId"])
        if error:
            respond(cmd, ok=False, error=error)
        else:
            respond(cmd, {"text": "restored", "cancelled": False})
    elif kind == "handoff":
        respond(cmd, ok=False, error="no plan")
    elif kind == "get_messages":
        respond(cmd, {"messages": messages()})
    elif kind == "prompt":
        run_prompt(cmd)
    elif kind == "set_model":
        state["model"] = cmd["provider"] + "/" + cmd["modelId"]
        respond(cmd, model_info())
    elif kind == "set_thinking_level":
        state["thinking"] = cmd["level"]
        respond(cmd)
    elif kind == "clear_queue":
        respond(cmd, ok=False, error="Unknown command: clear_queue")
    elif kind == "abort":
        respond(cmd)
    elif kind == "extension_ui_response":
        pass
    else:
        respond(cmd, ok=False, error="Unknown command: " + str(kind))


while True:
    handle(read())
