#!/usr/bin/env python3
"""A scripted stand-in for `opencode serve --port N`, for the Rust provider tests.

Speaks the parts of OpenCode's HTTP API the provider uses: session create/get,
prompt_async, abort, messages, permission and question replies, and the
`/global/event` SSE stream. The prompt text picks the script:

  hello      text deltas, a completed text part, a tool part, usage, idle
  perm       permission.asked; on reply "once"/"always" a tool runs, "reject" fails it
  ask        question.asked; the answers come back as assistant text
  fail       session.error with a provider error
  hang       stays busy until /abort, then MessageAbortedError
  files      replies with the prompt's part types ("files text,file:image/png")
  mcp        replies with the MCP server names registered so far
  task       a running `task` tool, a child session of this one, then done
             ("task-deep": the child starts a grandchild session too)
  poke       the last child session (of any turn) answers again, then idles
  wake       after its turn: a permission request; once answered a run of its own
             ("woke <reply>")
  drop       the event streams end mid-answer; the rest is missed, then idle
  drop-ask   the same, with a permission request missed; its answer ends the turn
  drop-late  the same, but the run goes on after the streams are back
  drop-fail  the same, the run ends with an error
  steer      stays busy until a second prompt_async arrives, then replies
             "steered <its text>"

GET session/{id}/children lists child sessions; GET /session/status reports
the busy ones; GET /permission and /question list the open requests.

Also: GET /agent, /command and /provider; POST /mcp; POST
session/{id}/command (replies "command <name> <args>") and
session/{id}/summarize (a compaction and a summary message); DELETE
session/{id}.

Every request is appended to $FAKE_OPENCODE_LOG (JSON lines) when set.
"""

import json
import os
import queue
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

LOCK = threading.Lock()
SUBSCRIBERS = []
SESSIONS = {}  # id -> list of {info, parts}
PENDING = {}  # request id -> (session, kind)
ABORTS = {}  # session -> threading.Event
COUNTER = [0]
MCP = {}
INFOS = {}  # session id -> session record (children only)
LAST_CHILD = [None]
STEERS = {}  # session -> [threading.Event, text]

AGENTS = [
    {"name": "build", "mode": "primary"},
    {"name": "plan", "mode": "primary", "description": "Plans only"},
    {"name": "review", "mode": "all", "description": "Reviews code"},
    {"name": "general", "mode": "subagent"},
    {"name": "secret", "mode": "primary", "hidden": True},
]
COMMANDS = [
    {"name": "init", "description": "Create AGENTS.md", "hints": ["$ARGUMENTS"]},
    {"name": "tidy", "description": "Tidy up", "source": "skill"},
]
PROVIDERS = {
    "connected": ["anthropic"],
    "all": [
        {"id": "anthropic", "name": "Anthropic", "source": "env", "models": {
            "claude-test": {"name": "Claude Test", "family": "claude",
                            "limit": {"context": 200000, "output": 8000},
                            "variants": {"high": {}, "max": {}}}}},
        {"id": "offline", "name": "Offline", "source": "env", "models": {
            "nope": {"name": "Nope"}}},
    ],
}


REVERTS = {}
STATUS = {}  # session -> its last status, unless idle
REQUESTS = {}  # request id -> its properties


def next_id(prefix):
    with LOCK:
        COUNTER[0] += 1
        return f"{prefix}_{COUNTER[0]:04d}"


def log(entry):
    path = os.environ.get("FAKE_OPENCODE_LOG")
    if path:
        with open(path, "a") as f:
            f.write(json.dumps(entry) + "\n")


def drop_streams():
    with LOCK:
        subs = list(SUBSCRIBERS)
        SUBSCRIBERS.clear()
    for q in subs:
        q.put(None)


def publish(kind, props):
    if kind == "session.status":
        if props["status"]["type"] == "idle":
            STATUS.pop(props["sessionID"], None)
        else:
            STATUS[props["sessionID"]] = props["status"]
    if kind in ("permission.asked", "question.asked"):
        REQUESTS[props["id"]] = props
    record = {"directory": "/x", "payload": {"type": kind, "properties": props}}
    with LOCK:
        subs = list(SUBSCRIBERS)
    for q in subs:
        q.put(record)


def assistant(session, text, extra_parts=(), facts=None):
    mid = next_id("msg")
    info = dict({"id": mid, "sessionID": session, "role": "assistant", "time": {"created": 1}},
                **(facts or {}))
    publish("message.updated", {"info": info})
    parts = []
    pid = next_id("prt")
    half = len(text) // 2
    publish("message.part.delta", {"sessionID": session, "messageID": mid, "partID": pid,
                                    "field": "text", "delta": text[:half]})
    publish("message.part.delta", {"sessionID": session, "messageID": mid, "partID": pid,
                                    "field": "text", "delta": text[half:]})
    part = {"id": pid, "sessionID": session, "messageID": mid, "type": "text", "text": text,
            "time": {"start": 1, "end": 2}}
    publish("message.part.updated", {"part": part})
    parts.append(part)
    for p in extra_parts:
        p = dict(p, sessionID=session, messageID=mid)
        publish("message.part.updated", {"part": p})
        parts.append(p)
    info = dict(info, time={"created": 1, "completed": 3})
    publish("message.updated", {"info": info})
    SESSIONS[session].append({"info": info, "parts": parts})


def idle(session):
    publish("session.status", {"sessionID": session, "status": {"type": "idle"}})
    publish("session.idle", {"sessionID": session})


def ask_permission(session, kind="permission"):
    rid = next_id("per")
    PENDING[rid] = (session, kind)
    publish("permission.asked", {"id": rid, "sessionID": session, "permission": "bash",
                                 "patterns": ["rm *"], "metadata": {"command": "rm -rf build"}})


def interrupted_answer(session, text):
    mid = next_id("msg")
    info = {"id": mid, "sessionID": session, "role": "assistant", "time": {"created": 1}}
    publish("message.updated", {"info": info})
    pid = next_id("prt")
    delta = {"sessionID": session, "messageID": mid, "partID": pid, "field": "text"}
    part = {"id": pid, "sessionID": session, "messageID": mid, "type": "text", "text": "one two ",
            "time": {"start": 1}}
    publish("message.part.delta", dict(delta, delta="one "))
    time.sleep(0.2)
    message = {"info": info, "parts": [part]}
    SESSIONS[session].append(message)
    drop_streams()
    publish("message.part.delta", dict(delta, delta="two "))
    if text.startswith("drop-ask"):
        ask_permission(session)
        return
    if text.startswith("drop-fail"):
        message["info"] = dict(info, error={"name": "Boom", "data": {"message": "it broke"}})
        STATUS.pop(session, None)
        return
    if text.startswith("drop-late"):
        time.sleep(1.5)
        publish("message.part.delta", dict(delta, delta="three"))
        part["text"] = "one two three"
        part["time"] = {"start": 1, "end": 2}
        publish("message.part.updated", {"part": part})
        idle(session)
        return
    part["text"] = "one two three"
    part["time"] = {"start": 1, "end": 2}
    STATUS.pop(session, None)


def run_prompt(session, text, uid=None):
    uid = uid or next_id("msg")
    user_info = {"id": uid, "sessionID": session, "role": "user", "time": {"created": 1}}
    SESSIONS[session].append({"info": user_info, "parts": [
        {"id": next_id("prt"), "type": "text", "text": text, "sessionID": session, "messageID": uid}]})
    publish("message.updated", {"info": user_info})
    publish("session.status", {"sessionID": session, "status": {"type": "busy"}})
    if text.startswith("hello"):
        tool = {"id": "prt_tool", "callID": "call_1", "type": "tool", "tool": "bash",
                "state": {"status": "completed", "input": {"command": "ls"}, "output": "a.txt"}}
        step = {"id": next_id("prt"), "type": "step-finish", "cost": 0.01,
                "tokens": {"input": 10, "output": 5, "reasoning": 0, "cache": {"read": 2, "write": 0}}}
        assistant(session, "Hello there", [tool, step])
        idle(session)
    elif text.startswith("perm"):
        ask_permission(session)
    elif text.startswith("wake"):
        assistant(session, "ok")
        idle(session)
        time.sleep(0.2)
        ask_permission(session, "wake")
    elif text.startswith("drop"):
        interrupted_answer(session, text)
    elif text.startswith("ask"):
        rid = next_id("que")
        PENDING[rid] = (session, "question")
        publish("question.asked", {"id": rid, "sessionID": session, "questions": [
            {"question": "Which colour?", "header": "Colour",
             "options": [{"label": "Red"}, {"label": "Blue"}]}]})
    elif text.startswith("fail"):
        publish("session.error", {"sessionID": session, "error": {
            "name": "ProviderAuthError", "data": {"message": "bad key"}}})
    elif text.startswith("task"):
        child = next_id("ses")
        SESSIONS[child] = []
        LAST_CHILD[0] = child
        INFOS[child] = {"id": child, "parentID": session, "title": "Look around", "agent": "explore",
                        "directory": "/tmp/child", "model": {"id": "claude-test", "variant": "xhigh"}}
        task_input = {"subagent_type": "general", "description": "Look around"}
        mid = next_id("msg")
        info = {"id": mid, "sessionID": session, "role": "assistant", "time": {"created": 1}}
        publish("message.updated", {"info": info})
        running = {"id": "prt_task", "callID": "call_task", "type": "tool", "tool": "task",
                   "sessionID": session, "messageID": mid,
                   "state": {"status": "running", "input": task_input}}
        publish("message.part.updated", {"part": running})
        publish("session.created", {"info": INFOS[child]})
        publish("session.status", {"sessionID": child, "status": {"type": "busy"}})
        child_tool = {"id": "prt_ctool", "callID": "call_c1", "type": "tool", "tool": "bash",
                      "state": {"status": "completed", "input": {"command": "ls"},
                                "output": "b.txt"}}
        assistant(child, "child found b", [child_tool],
                  {"agent": "explore", "modelID": "claude-test", "variant": "high",
                   "tokens": {"input": 1000, "output": 500, "cache": {"read": 34}}})
        if text.startswith("task-deep"):
            grand = next_id("ses")
            SESSIONS[grand] = []
            INFOS[grand] = {"id": grand, "parentID": child, "title": "Dig", "agent": "general"}
            publish("session.created", {"info": INFOS[grand]})
            assistant(grand, "grandchild dug")
            idle(grand)
        idle(child)
        done = dict(running, state={"status": "completed", "input": task_input,
                                    "output": "found it", "metadata": {"sessionId": child}})
        publish("message.part.updated", {"part": done})
        if text.startswith("task-delete"):
            publish("session.deleted", {"info": {"id": child, "parentID": session}})
        idle(session)
    elif text.startswith("poke"):
        child = LAST_CHILD[0]
        publish("session.status", {"sessionID": child, "status": {"type": "busy"}})
        assistant(child, "child again")
        idle(child)
        assistant(session, "poked")
        idle(session)
    elif text.startswith("steer"):
        ev = threading.Event()
        STEERS[session] = [ev, None]
        ev.wait(30)
        assistant(session, "steered " + str(STEERS.pop(session)[1]))
        idle(session)
    elif text.startswith("hang"):
        ev = threading.Event()
        ABORTS[session] = ev
        ev.wait(30)
        publish("session.error", {"sessionID": session, "error": {"name": "MessageAbortedError"}})
        publish("session.status", {"sessionID": session, "status": {"type": "idle"}})
    elif text.startswith("files") or text.startswith("command"):
        assistant(session, text)
        idle(session)
    elif text.startswith("mcp"):
        assistant(session, "mcp " + ",".join(sorted(MCP)))
        idle(session)
    else:
        assistant(session, "ok")
        idle(session)


def summarize(session):
    publish("session.status", {"sessionID": session, "status": {"type": "busy"}})
    mid = next_id("msg")
    info = {"id": mid, "sessionID": session, "role": "assistant", "time": {"created": 1}}
    publish("message.updated", {"info": info})
    pid = next_id("prt")
    publish("message.part.delta", {"sessionID": session, "messageID": mid, "partID": pid,
                                    "field": "text", "delta": "secret summary"})
    publish("session.compacted", {"sessionID": session})
    idle(session)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def body(self):
        n = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(n) if n else b""
        return json.loads(raw) if raw else None

    def reply(self, status, value=None):
        data = b"" if value is None else json.dumps(value).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def route(self, method):
        url = urlparse(self.path)
        path = url.path
        query = parse_qs(url.query)
        body = self.body() if method in ("POST", "PATCH") else None
        log({"method": method, "path": path, "directory": query.get("directory", [None])[0],
             "body": body})
        parts = path.strip("/").split("/")
        if method == "GET" and path == "/global/event":
            return self.stream()
        if method == "GET" and path == "/agent":
            return self.reply(200, AGENTS)
        if method == "GET" and path == "/command":
            return self.reply(200, COMMANDS)
        if method == "GET" and path == "/experimental/session":
            return self.reply(200, [
                {"id": "ses_past", "directory": query.get("directory", ["/tmp"])[0], "title": " Past chat ",
                 "time": {"created": 1000, "updated": 2000}},
                {"id": "ses_plain", "directory": "/tmp", "title": "", "time": {"created": 500}}])
        if method == "GET" and path == "/provider":
            return self.reply(200, PROVIDERS)
        if method == "POST" and path == "/mcp":
            MCP[body["name"]] = body["config"]
            return self.reply(200, {body["name"]: {"status": "connected"}})
        if method == "GET" and path == "/session/status":
            return self.reply(200, STATUS)
        if method == "GET" and path in ("/permission", "/question"):
            kind = {"/permission": "per_", "/question": "que_"}[path]
            return self.reply(200, [r for r in REQUESTS.values() if r["id"].startswith(kind)])
        if method == "POST" and path == "/session":
            sid = next_id("ses")
            SESSIONS[sid] = []
            return self.reply(200, {"id": sid, "directory": query.get("directory", [""])[0]})
        if parts[0] == "session" and len(parts) >= 2:
            sid = parts[1]
            if sid not in SESSIONS:
                return self.reply(404, {"name": "NotFoundError", "data": {"message": "no session"}})
            if method == "GET" and len(parts) == 2:
                info = {"id": sid}
                if sid in REVERTS:
                    info["revert"] = REVERTS[sid]
                return self.reply(200, info)
            if method == "POST" and parts[2:] == ["revert"]:
                mid = body.get("messageID")
                if not any(m["info"]["id"] == mid for m in SESSIONS[sid]):
                    return self.reply(400, {"name": "BadRequest", "data": {"message": "no message"}})
                REVERTS[sid] = {"messageID": mid}
                return self.reply(200, {"id": sid, "revert": REVERTS[sid]})
            if method == "PATCH" and len(parts) == 2:
                return self.reply(200, {"id": sid, "time": body["time"]})
            if method == "DELETE" and len(parts) == 2:
                SESSIONS.pop(sid, None)
                return self.reply(200, True)
            if method == "POST" and parts[2:] == ["command"]:
                text = "command %s %s" % (body.get("command"), body.get("arguments"))
                threading.Thread(target=run_prompt, args=(sid, text, body.get("messageID")), daemon=True).start()
                return self.reply(200, {})
            if method == "POST" and parts[2:] == ["summarize"]:
                threading.Thread(target=summarize, args=(sid,), daemon=True).start()
                return self.reply(200, True)
            if method == "GET" and parts[2:] == ["children"]:
                return self.reply(200, [i for i in INFOS.values() if i["parentID"] == sid])
            if method == "GET" and parts[2:] == ["message"]:
                return self.reply(200, SESSIONS[sid])
            if method == "POST" and parts[2:] == ["prompt_async"]:
                text = "".join(p.get("text", "") for p in body.get("parts", []))
                if text.startswith("files"):
                    text = "files " + ",".join(
                        p["type"] + (":" + p["mime"] if p.get("mime") else "")
                        for p in body.get("parts", []))
                waiting = STEERS.get(sid)
                if waiting and waiting[1] is None:
                    waiting[1] = text
                    waiting[0].set()
                    return self.reply(204)
                threading.Thread(target=run_prompt, args=(sid, text, body.get("messageID")), daemon=True).start()
                return self.reply(204)
            if method == "POST" and parts[2:] == ["abort"]:
                ev = ABORTS.pop(sid, None)
                if ev:
                    ev.set()
                return self.reply(200, True)
        if method == "POST" and parts[0] in ("permission", "question") and len(parts) == 3:
            rid = parts[1]
            session, kind = PENDING.pop(rid, (None, None))
            REQUESTS.pop(rid, None)
            if session is None:
                return self.reply(404, {"name": "NotFoundError"})
            self.reply(200, True)
            if kind == "wake":
                publish("session.status", {"sessionID": session, "status": {"type": "busy"}})
                assistant(session, "woke " + body.get("reply"))
            elif kind == "permission":
                ok = body.get("reply") in ("once", "always")
                state = ({"status": "completed", "input": {"command": "rm -rf build"}, "output": "done"}
                         if ok else {"status": "error", "input": {"command": "rm -rf build"},
                                     "error": "rejected"})
                tool = {"id": "prt_rm", "callID": "call_rm", "type": "tool", "tool": "bash",
                        "state": state}
                assistant(session, "reply " + body.get("reply"), [tool])
            elif parts[2] == "reply":
                assistant(session, "answers " + json.dumps(body.get("answers")))
            else:
                assistant(session, "rejected")
            return idle(session)
        return self.reply(404, {"name": "NotFound"})

    def stream(self):
        q = queue.Queue()
        with LOCK:
            SUBSCRIBERS.append(q)
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()

        def send(record):
            data = f"data: {json.dumps(record)}\n\n".encode()
            self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
            self.wfile.flush()

        try:
            send({"payload": {"type": "server.connected", "properties": {}}})
            while True:
                try:
                    record = q.get(timeout=1)
                except queue.Empty:
                    continue
                if record is None:
                    self.close_connection = True
                    self.wfile.write(b"0\r\n\r\n")
                    return
                send(record)
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            with LOCK:
                if q in SUBSCRIBERS:
                    SUBSCRIBERS.remove(q)

    def do_GET(self):
        self.route("GET")

    def do_POST(self):
        self.route("POST")

    def do_PATCH(self):
        self.route("PATCH")

    def do_DELETE(self):
        self.route("DELETE")


def main():
    args = sys.argv[1:]
    port = int(args[args.index("--port") + 1])
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.daemon_threads = True
    print(f"opencode server listening on http://127.0.0.1:{port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
