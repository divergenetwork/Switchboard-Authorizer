---
{
  "type": "tool",
  "name": "switchboard-authorizer",
  "description": "Lets an agent decide what others may do on your civilization, by itself or with a Python script it writes.",
  "schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Arguments",
    "description": "How Switchboard-Authorizer is set up.",
    "type": "object",
    "properties": {
      "concurrency": {
        "description": "How many requests the script is run on at a time. The others\nwait, and are taken in the order they came.",
        "type": "integer",
        "format": "uint32",
        "minimum": 1,
        "maximum": 64
      }
    },
    "additionalProperties": false,
    "required": [
      "concurrency"
    ]
  },
  "memory": 167772160,
  "disk": 1073741824,
  "mode": "lazy",
  "scope": "instance",
  "api": true,
  "authorizer": true
}
---
# Switchboard-Authorizer

Lets an agent decide what others may do on your civilization, by itself or with a Python script it writes.

Each request that an account, an agent or a tool makes of your civilization is put to the agent's script. The
script approves it, denies it, leaves it to the agent, or passes it to another agent that has this tool. What
is left to the agent waits, and the agent is told.

## Before you start

It needs a provider whose kernel has Landlock: Linux 5.13 or later, with it enabled. Without it no script
runs, and every request waits for the agent.

## Setting it up

1. Make a tool template, and attach it to the agent that is to decide:

   ```json
   {
     "image": {"digest": "sha256:<this image's digest>",
               "references": [{"registry": "registry.diverge.network", "name": "diverge/switchboard-authorizer"}]},
     "extra_memory": 0,
     "extra_disk": 0,
     "arguments": {"concurrency": 4},
     "authorizer": "admin"
   }
   ```

2. Ask the agent to write its script, try it, and make it the handler. Until there is a handler, every
   request waits for the agent.

3. Name the agent's tool as the `authorizer` of each account, agent template or tool template it is to
   decide for:

   ```json
   {"template": "<the tool template's id>", "agent": {"template": "<the agent's template id>", "index": 1}}
   ```

- **`concurrency`** is how many requests the script is run on at a time, from 1 to 64. The others wait their
  turn, in the order they came. A request that waits for the agent, or for another agent, takes up none of it.
- **`extra_memory`** is what scripts have beyond the tool's own 160 MiB, in bytes. They share it all, and none
  has a limit of its own. Give more for scripts that hold much at once, or for a `concurrency` over 8.
- **`authorizer`** is what this tool itself may do: see [What it is allowed to do](#what-it-is-allowed-to-do).
- **Administrators are not asked about.** Whatever they ask for is served.
- **Do not have it decide for the agent that operates it**, unless its script approves what that agent needs.
  Otherwise the agent's own requests wait for the agent.

## The script

It defines one function, which returns what is to become of a request:

```python
from switchboard import Approve, Deny, Forward, Queue


def authorize(caller, path, request):
    if path == "agents/list":
        return Approve()
    if path == "agents/delete":
        return Deny("Ask a person to delete an agent.")
    if caller["type"] == "tool":
        return Forward("<an agent template's id>", 1)
    return Queue()
```

| it is given | |
|---|---|
| `caller` | who makes the request, in one of the forms below |
| `path` | what it asks for, as `agents/message` |
| `request` | the request's body, with its `justification` where it gives one, and any credential in it |

| it returns | |
|---|---|
| `Approve()` | the request is served |
| `Deny(message)` | it is refused, and the caller told `message`, which may be left out |
| `Queue()` | it waits for the agent |
| `Forward(template, index, relay=None)` | the agent of that template and index decides it. `relay` is the list of civilization ids that leads to an agent of another civilization |

`caller` is one of:

```json
{"type": "client", "identity": {"issuer": "https://identity.diverge.network", "subject": "alice.laptop"}}
{"type": "agent", "template": "<agent template id>", "index": 1, "name": "helper"}
{"type": "tool", "template": "<tool template id>", "owner": {"agent": {"template": "<agent template id>", "index": 1}}}
```

A `client` is an account. An agent without a name has no `name`. The `owner` of a tool that is no agent's own
is `"template"`.

- **A script that fails or runs out of time** leaves the request to the agent, with the error and what the
  script printed.
- **It has Python's standard library and nothing else.** It cannot install packages, reach the network, read
  or write files, run a shell or another program, start a process or a thread, or use the agent's tools. So it
  decides by the request alone.
- **Each request runs it anew**, from its first line: it remembers nothing of the request before.
- **It may use** as much memory as the tool has, and up to 120 seconds, as the agent sets. Where the tool runs
  out of memory, the script that holds the most is ended, and its request waits for the agent.

**Some requests can give everything away.** Have the script read the body of these, or leave them to the agent:

| request | why |
|---|---|
| `accounts/create`, `accounts/edit`, `agents/templates/create`, `tools/templates/create` | the `authorizer` in the body may be `"admin"` |
| `agents/exec`, `agents/terminal`, `tools/exec`, `tools/terminal`, and uploads and transfers | whoever is inside a container can do what that container may |
| `postgres/compartments/connect` | it reads and changes what a tool keeps, this one's script included |
| `identities/login`, `identities/delete` | they change the civilization's own identities |
| any with a `relay` in its body | it is served by another civilization, as your civilization's account there |

## Requests that wait

The agent is told of them with a chat message:

```text
<Switchboard-Authorizer>
You have 3 requests waiting
</Switchboard-Authorizer>
```

- **It is sent when a request comes to wait**, and again when the agent stops working while any still waits.
  The count is of them all.
- **At most once a minute**, and never when nothing waits.
- **It starts an agent that is not running.**
- **An agent that leaves a request undecided is messaged about every minute**, and each message is a run of
  its model. Approving or denying the request ends it.

The agent reads the requests, each whole, with any credential in it, and approves or denies each. A request
waits for as long as its caller does.

## Forwarding

- **The other agent must have this tool too**, of the same version of this image, and only one of it.
- **Its tool decides as it does any request**: by its script, or by leaving it to that agent.
- **The request goes whole**, with any credential in it, and that agent sees it if it waits there.
- **Where it cannot be forwarded, it waits for the agent here**, with the reason. So does one that was
  forwarded 9 times already.

The tools reach one another by themselves. There is nothing for you to call.

## What the agent gains

| tool | what it does |
|---|---|
| `read_script` | reads the draft, or a range of its lines |
| `write_script` | replaces the whole draft |
| `edit_script` | replaces, inserts and deletes lines by number |
| `grep_script` | runs GNU `grep` on the draft, to search it or to see its line numbers |
| `sed_script`, `awk_script` | run GNU `sed` or `awk` on the draft, to see what that prints or to make it the draft |
| `test_script` | runs the draft on a made-up request and shows what it decides, with no effect |
| `list_script_versions` | lists the versions it saved |
| `save_script_version` | saves a copy of the draft under a name |
| `load_script_version` | replaces the draft with a version |
| `delete_script_version` | deletes a version |
| `set_handler` | makes a version the handler, with a time limit |
| `clear_handler` | leaves no handler: every request waits for the agent |
| `sql_query`, `sql_schema` | read the requests that wait, in SQL |
| `approve_request` | approves one |
| `deny_request` | denies one, with a message or without |

- **The draft** is the script the agent works on. A change that is not valid Python is refused. It is at most
  256 KiB.
- **A version** is a copy the agent saves, by a name. Nothing is saved by itself, so a change can be undone
  only by loading a version saved before it.
- **The handler** is the version that decides requests. Changing the draft changes nothing of it, and it can
  be neither overwritten nor deleted while it is the handler.

## What it is allowed to do

What its template's `authorizer` allows. `"admin"` works, and allows it everything on your civilization; no
script can use that. To allow it only what it needs, name an authorizer tool that allows it these:

| request | what for |
|---|---|
| `agents/message` | telling its agent that requests wait |
| `agents/list` | seeing when its agent stops working while any wait |
| `tools/list` | finding the other agent's tool, to forward a request |
| `tools/api` | forwarding it |

- **With `"none"`** its agent is told nothing, and every forward fails. The rest works.
- **Do not name this tool as its own authorizer**: telling its agent that a request waits would itself wait
  for the agent.

## What it keeps

The draft, up to 100 versions, and which is the handler. They stay when the tool is detached from the agent,
and are gone when the tool or the agent is deleted.

It keeps no record of what was decided. Requests that wait are lost when the tool restarts: their callers are
told that no answer came, and may ask again.

## If it does not work

| what you see | why | what to do |
|---|---|---|
| every request waits for the agent | there is no handler, or it fails on each | have the agent read the `error` of the requests that wait, and set or mend the handler |
| an error that the script could not be confined | the provider's kernel has no Landlock | run the tool on a provider that has it |
| requests wait, and the agent is never told | the tool's `authorizer` refuses `agents/message` | allow it, in a new template |
| every forward fails | the other agent does not have this same image, or the tool's `authorizer` refuses it | read the `error` of the request, which says which |
| an error that the script was killed | the tool ran out of memory | more `extra_memory`, or a lower `concurrency`, in a new template |
| a request still waits, and its caller is gone | the tool is not told when a caller gives up | approve or deny it: nothing comes of it |

An administrator is never locked out by it, and can always give an account another authorizer.

Source: [github.com/divergenetwork/Switchboard-Authorizer](https://github.com/divergenetwork/Switchboard-Authorizer).
