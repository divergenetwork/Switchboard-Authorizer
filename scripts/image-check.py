"""What `scripts/image-check.sh` calls the image with: see there."""

import json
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
registration = {"arguments": {}, "template": "77aa", "image": {"digest": digest, "references": []}, "kind": "tool", "owner": {"agent": {"template": "9f2c", "index": 2, "name": "operator"}}}
assert post("/register", registration)[0] == 204
assert post("/api/anything", {})[0] == 404

rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "check", "version": "1"}})
rpc("notifications/initialized", {}, None)
tools = rpc("tools/list", {})["tools"]
assert len(tools) == 12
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
assert "no version" in call("set_handler", failed=True, version="absent")
print(call("set_handler", version="good"))
assert "is the handler" in call("save_script_version", failed=True, version="good", overwrite=True)
assert "is the handler" in call("delete_script_version", failed=True, version="good")
call("save_script_version", version="better", overwrite=False)
print(call("set_handler", version="better"))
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
status, _, body = post("/authorizer", {"caller": {"type": "agent", "template": "9f2c", "index": 2}, "path": "agents/list", "request": {}})
assert (status, json.loads(body)["authorized"]) == (200, False)
print("EVERY TOOL ANSWERED")
