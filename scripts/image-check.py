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


def test(**more):
    asked = {"caller": {"type": "agent", "template": "9f2c", "index": 2}, "path": "agents/delete", "request": {"justification": "why"}, "timeout_seconds": 20}
    return call("test_script", **{**asked, **more})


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
assert len(tools) == 9
print("tools/list is %d bytes" % len(json.dumps(tools)))

print(call("read_script"))
assert test()["decision"] == "queue"

print(call("edit_script", edits=[
    {"old_text": "    return Queue()", "new_text": "    if path == \"agents/delete\":\n        print(\"a deletion\")\n        return Deny(\"No deleting.\")\n    return Queue()"},
]))
said = test()
assert (said["decision"], said["message"], said["output"]) == ("deny", "No deleting.", "a deletion\n"), said
assert test(path="agents/list")["decision"] == "queue"
add = ["4a\\\n    if path == \"agents/list\":\\\n        return Approve()"]
shown = call("sed_script", arguments=add, timeout_seconds=5)
assert shown.count("\n") == 10 and "return Approve()" in shown and call("read_script").startswith("Version 1."), shown
print(call("sed_script", arguments=add, save=True, version=1, timeout_seconds=5))
assert test(path="agents/list")["decision"] == "approve"
assert "not 1" in call("sed_script", failed=True, arguments=["5d"], save=True, version=1, timeout_seconds=5)
print(call("edit_script", failed=True, edits=[{"old_text": "    return Queue()", "new_text": "return Queue("}]))
assert "at version 2" in call("write_script", failed=True, script=call("read_script") and "\r\n".join(line.split("\t", 1)[1] for line in call("read_script").splitlines()[1:]) + "\r\n")
print(call("grep_script", arguments=["-nP", "return (?!Queue)\\w+\\("], timeout_seconds=5))
print(call("awk_script", arguments=["/return/ { n++ } END { print n, \"returns\" }"], timeout_seconds=5))
assert "printed nothing" in call("sed_script", failed=True, arguments=["-n", "/absent/p"], save=True, timeout_seconds=5)
assert "would not be Python" in call("awk_script", failed=True, arguments=["{ print $1 }"], save=True, timeout_seconds=5)
assert "changes nothing" in call("sed_script", failed=True, arguments=["s/absent/x/"], save=True, timeout_seconds=5)
print(call("sed_script", failed=True, arguments=["1e id"], timeout_seconds=5))
print(call("awk_script", failed=True, arguments=["BEGIN { system(\"id\") }"], timeout_seconds=5))
assert [version["version"] for version in call("list_script_versions")["versions"]] == [2, 1, 0]
assert call("restore_script_version", version=0).startswith("Version 3.")
assert test(path="agents/list")["decision"] == "queue" and test(path="agents/list", version=2)["decision"] == "approve"
assert call("write_script", script="def authorize(*asked):\n    return [0] * (1 << 40)\n").startswith("Version 4.")
print(test()["error"])
# As much as a script may have, and then the tool is still there.
call("write_script", script="def authorize(*asked):\n    held = []\n    while True:\n        held.append(bytearray(100000))\n")
print(test()["error"])
call("write_script", script="import switchboard\nauthorize = lambda *asked: switchboard.Approve()\n" + "# x\n" * 60000)
said = test()
assert said["decision"] == "approve"
print("a run takes %s seconds" % said["seconds"])
status, _, body = post("/authorizer", {"caller": {"type": "agent", "template": "9f2c", "index": 2}, "path": "agents/list", "request": {}})
assert (status, json.loads(body)["authorized"]) == (200, False)
assert test(caller={"type": "agent", "template": "9f2c", "index": 2}, version=0)["decision"] == "queue"
print("EVERY TOOL ANSWERED")
