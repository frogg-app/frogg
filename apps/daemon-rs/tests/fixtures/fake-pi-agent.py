#!/usr/bin/env python3
"""A scripted Pi / Oh My Pi RPC agent (`pi --mode rpc`, `omp --mode rpc-ui`) for
the Rust Pi provider tests. No model behind it.

Flags: --mode, --session <file>, --model, --thinking (recorded in get_state).
Messages persist as JSON in the session file, so --session resumes history.

Prompts:
- contains "permission": asks an extension_ui_request (a confirm for pi, an OMP
  tool approval in rpc-ui mode), then answers "answer <response json>".
- contains "hang": streams one chunk and waits for abort, then ends aborted.
- contains "fail": ends with an assistant errorMessage.
- contains "noturn": acks with agentInvoked false and runs no turn.
- anything else: reasoning, two text chunks, a bash tool call, then agent_end.
"""
import json
import os
import sys
import tempfile

args = sys.argv[1:]


def flag(name):
    if name in args:
        i = args.index(name)
        return args[i + 1] if i + 1 < len(args) else None
    return None


mode = flag("--mode") or "rpc"
session_file = flag("--session")
if not session_file:
    fd, session_file = tempfile.mkstemp(prefix="fake-pi-", suffix=".json")
    os.close(fd)
    with open(session_file, "w") as f:
        json.dump([], f)
session_id = "pi-" + os.path.basename(session_file).split(".")[0]
state = {"model": flag("--model"), "thinking": flag("--thinking")}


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


def messages():
    with open(session_file) as f:
        return json.load(f)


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


def run_prompt(cmd):
    prompt = cmd.get("message", "")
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
                      "pendingMessageCount": 0, "model": state["model"]})
    elif kind == "get_messages":
        respond(cmd, {"messages": messages()})
    elif kind == "prompt":
        run_prompt(cmd)
    elif kind == "set_model":
        state["model"] = cmd["provider"] + "/" + cmd["modelId"]
        respond(cmd, {"provider": cmd["provider"], "id": cmd["modelId"]})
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
