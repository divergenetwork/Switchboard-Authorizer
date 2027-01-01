"""What `scripts/image-check.sh` calls the image with: see there."""

import json
import re
import subprocess
import threading
import time
import urllib.error
import urllib.request

BASE = "http://127.0.0.1:8080"
session = {}


def post(path, body, headers={}):
    request = urllib.request.Request(BASE + path, json.dumps(body).encode(), {"content-type": "application/json", "accept": "application/json, text/event-stream", **headers})
    try:
        with urllib.request.urlopen(request) as answer:
            return answer.status, answer.headers, answer.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read().decode()


def rpc(method, params, id=1):
    body = {"jsonrpc": "2.0", "method": method, "params": params}
    if id is not None:
        body["id"] = id
    status, headers, text = post("/mcp", body, session)
    if headers.get("mcp-session-id"):
        session["mcp-session-id"] = headers["mcp-session-id"]
    if id is None:
        return None
    said = [json.loads(line[5:]) for line in text.splitlines() if line.startswith("data:") and line[5:].strip()] or [json.loads(text)]
    return said[-1]["result"]


def call(name, failed=False, **arguments):
    result = rpc("tools/call", {"name": name, "arguments": arguments})
    assert bool(result.get("isError")) == failed, (name, result)
    return result.get("structuredContent") or result["content"][0]["text"]


for attempt in range(100):
    try:
        post("/api", {})
        break
    except urllib.error.URLError:
        time.sleep(0.1)

digest = "sha256:" + "0" * 64
registration = {"arguments": {"concurrency": 4}, "template": "77aa", "image": {"digest": digest, "references": []}, "kind": "tool", "owner": {"agent": {"template": "9f2c", "index": 2, "name": "operator"}}}
assert post("/register", registration)[0] == 204
assert post("/api/anything", {})[0] == 404

rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "check", "version": "1"}})
rpc("notifications/initialized", {}, None)
tools = rpc("tools/list", {})["tools"]
assert len(tools) == 17
print("tools/list is %d bytes" % len(json.dumps(tools)))

def read():
    """The draft, with its line numbers."""
    return call("grep_script", arguments=["-n", ""], timeout_seconds=5)


def versions():
    return [(one["version"], one["same_as_draft"]) for one in call("list_script_versions")["versions"]]


starter = read()
print(starter)
assert "5:    return Queue()" in starter and versions() == []

assert call("read_script", start_line=4, end_line=900) == "def authorize(caller, path, request):\n    return Queue()\n"
assert call("read_script").startswith("from switchboard import") and call("read_script", start_line=6) == ""

# Lines, by number.
print(call("edit_script", edits=[
    {"insert": {"after_line": 4, "text": "    if path == \"agents/delete\":\n        return Deny(\"No deleting.\")"}},
    {"replace": {"start_line": 1, "end_line": 1, "text": "from switchboard import *"}},
    {"delete": {"start_line": 2, "end_line": 2}},
]))
assert read().startswith("1:from switchboard import *\n2:\n3:def authorize"), read()
print(call("edit_script", failed=True, edits=[{"replace": {"start_line": 5, "end_line": 5, "text": "return Queue("}}]))
assert "no lines 9 to 9" in call("edit_script", failed=True, edits=[{"delete": {"start_line": 9, "end_line": 9}}])

# Versions, saved and held to `overwrite`.
assert "to overwrite" in call("save_script_version", failed=True, version="good", overwrite=True)
print(call("save_script_version", version="good", overwrite=False))
assert "already" in call("save_script_version", failed=True, version="good", overwrite=False)
assert versions() == [("good", True)]
good = read()

# The three programs, shown and applied.
add = ["3a\\\n    if path == \"agents/list\":\\\n        return Approve()"]
assert "return Approve()" in call("sed_script", arguments=add, timeout_seconds=5) and read() == good
print(call("sed_script", arguments=add, apply=True, timeout_seconds=5))
assert versions() == [("good", False)]
print(call("grep_script", arguments=["-nP", "return (?!Queue)\\w+\\("], timeout_seconds=5))
print(call("awk_script", arguments=["/return/ { n++ } END { print n, \"returns\" }"], timeout_seconds=5))
assert "printed nothing" in call("sed_script", failed=True, arguments=["-n", "/absent/p"], apply=True, timeout_seconds=5)
assert "would not be Python" in call("awk_script", failed=True, arguments=["{ print $1 }"], apply=True, timeout_seconds=5)
assert "changes nothing" in call("sed_script", failed=True, arguments=["s/absent/x/"], apply=True, timeout_seconds=5)
print(call("sed_script", failed=True, arguments=["1e id"], timeout_seconds=5))
print(call("awk_script", failed=True, arguments=["BEGIN { system(\"id\") }"], timeout_seconds=5))
changed = read()

# The handler, which is held.
assert "no version" in call("set_handler", failed=True, version="absent", timeout_seconds=5)
print(call("set_handler", version="good", timeout_seconds=5))
assert "is the handler" in call("save_script_version", failed=True, version="good", overwrite=True)
assert "is the handler" in call("delete_script_version", failed=True, version="good")
call("save_script_version", version="better", overwrite=False)
print(call("set_handler", version="better", timeout_seconds=5))
assert [one["version"] for one in call("list_script_versions")["versions"] if one["handler"]] == ["better"]
print(call("clear_handler"))
assert "no handler" in call("clear_handler", failed=True)
call("delete_script_version", version="better")

# Loaded, overwritten and deleted.
print(call("load_script_version", version="good"))
assert read() == good and "already" in call("load_script_version", version="good")
assert "changes nothing" in call("write_script", failed=True, script="\r\n".join(line.split(":", 1)[1] for line in good.splitlines()) + "\r\n")
call("write_script", script="# large\n" * 32000 + "authorize = None\n")
call("save_script_version", version="good", overwrite=True)
assert versions() == [("good", True)]
assert "no version" in call("load_script_version", failed=True, version="absent")
print(call("delete_script_version", version="good"))
assert "no version" in call("delete_script_version", failed=True, version="good") and versions() == []
assert "authorize = None" in call("sed_script", arguments=["-n", "$p"], timeout_seconds=5)
assert "at most 262144" in call("write_script", failed=True, script="#" * 262145)


# The handler at work, and the queue.
def ask(path="agents/list", door="/authorizer", **request):
    return json.loads(post(door, {"caller": {"type": "agent", "template": "9f2c", "index": 2}, "path": path, "request": request})[2])


call("write_script", script="""from switchboard import *
def authorize(caller, path, request):
    if path == "big":
        held = bytearray(30 << 20)
        for at in range(0, len(held), 4096): held[at] = 1
        return Deny(str(sum(range(3000000))))
    if path == "eat":
        held = []
        while True: held.append(bytearray(b"x" * 1000000))
    if path == "fail":
        return request["absent"]
    if path == "forward":
        return Forward("bbbb", 1)
    return Approve() if path == "agents/list" else Queue()
""")
question = {"caller": {"type": "client", "identity": {"issuer": "https://a", "subject": "b"}}, "request": {}, "timeout_seconds": 20}
print(call("test_script", path="forward", **question), call("test_script", path="agents/list", **question), call("test_script", path="fail", **question))
call("save_script_version", version="work", overwrite=False)
print(call("set_handler", version="work", timeout_seconds=20))
assert ask() == ask(door="/api/authorizer") == {"authorized": True}

# The proxy makes the reader's role and names it. Here it is made by hand,
# by the name the tool asks for.
call("sql_query", failed=True, sql="select 1")
psql = lambda sql: subprocess.run(["psql", "-h", "127.0.0.1", "-p", "5432", "-d", "admin", "-U", "admin", "-c", sql], check=True, stdout=subprocess.DEVNULL)
psql('create role reader login')
named = re.search(r'role "([^"]+)" does not exist', call("sql_query", failed=True, sql="select 1")).group(1)
psql('create role "%s"; grant "%s" to reader' % (named, named))

answers = []
asking = [threading.Thread(target=lambda path=path: answers.append((path, ask(path, text="hi")))) for path in ("queue", "fail", "forward")]
for one in asking:
    one.start()
for attempt in range(200):
    waiting = json.loads(call("sql_query", sql="select id, path, error from requests order by path"))["rows"]
    if len(waiting) == 3:
        break
    time.sleep(0.1)
for id, path, error in waiting:
    print(id, path, error)
assert [path for _, path, _ in waiting] == ["fail", "forward", "queue"]
assert "KeyError" in waiting[0][2] and "could not be forwarded" in waiting[1][2] and waiting[2][2] is None
print(call("approve_request", id=waiting[0][0]), call("deny_request", id=waiting[1][0], message="no"), call("deny_request", id=waiting[2][0]))
assert "no request" in call("approve_request", failed=True, id=waiting[0][0])
for one in asking:
    one.join()
assert sorted(answers, key=str) == [("fail", {"authorized": True}), ("forward", {"authorized": False, "message": "no"}), ("queue", {"authorized": False})], answers
assert "CREATE TABLE requests" in call("sql_schema")

# One that takes all the memory there is: it is ended, and the tool is not.
assert "out of memory" in str(call("test_script", path="eat", **question))
eating = threading.Thread(target=lambda: answers.append(ask("eat")))
eating.start()
while not (waiting := json.loads(call("sql_query", sql="select id, error from requests"))["rows"]):
    time.sleep(0.1)
print(waiting)
assert "out of memory" in waiting[0][1]
call("deny_request", id=waiting[0][0])
eating.join()
assert "failed" in call("awk_script", failed=True, arguments=['BEGIN { s = "x"; while (1) s = s s }'], timeout_seconds=30)
assert ask() == {"authorized": True}

# One after another.
began = time.monotonic()
for _ in range(200):
    assert ask() == {"authorized": True}
print("200 one after another, %.1f ms each" % ((time.monotonic() - began) * 5))

# Many at once, each with much of its memory in use, and the agent's own tools beside them.
answers = []
began = time.time()
asking = [threading.Thread(target=lambda: answers.append(ask("big"))) for _ in range(40)]
for one in asking:
    one.start()
while any(one.is_alive() for one in asking):
    call("test_script", path="big", **question)
assert len(answers) == 40 and all(answer == {"authorized": False, "message": "4499998500000"} for answer in answers), answers
print("40 at once, 4 at a time, in %.1f s" % (time.time() - began))
print("EVERY TOOL ANSWERED")
