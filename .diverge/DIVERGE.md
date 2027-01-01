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
        "description": "How many requests the script is run on at a time, each in up to 64 MiB\nof memory. The others wait, and are taken in the order they came.",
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

Lets an agent decide what others may do on your civilization, with a Python script it writes.

Each request that an account, an agent or a tool makes is put to the agent's script. The script approves it,
denies it, leaves it to the agent, or passes it to another agent that has this tool.

## Before you start

It needs a provider whose kernel has Landlock: Linux 5.13 or later, with it enabled. Without it no script
runs, and every request waits for the agent.

## Setting it up

1. Make a tool template, and attach it to the agent that is to decide:

   ```json
   {
     "image": {"digest": "sha256:<this image's digest>",
               "references": [{"registry": "registry.diverge.network", "name": "diverge/switchboard-authorizer"}]},
     "extra_memory": 201326592,
     "extra_disk": 0,
     "arguments": {"concurrency": 4},
     "authorizer": "admin"
   }
   ```

2. Name the agent's tool as the `authorizer` of each account, agent template or tool template it is to
   decide for:

   ```json
   {"template": "<the tool template's id>", "agent": {"template": "<the agent's template id>", "index": 0}}
   ```

- **`concurrency`** is how many requests the script is run on at a time, from 1 to 64. The others wait, and
  are taken in the order they came. A request that waits for the agent, or for another agent, is not counted.
- **`extra_memory`** is to be 67108864 bytes (64 MiB) for each of `concurrency` after the first: 201326592
  for 4.
- **`authorizer`** is what this tool itself may do. `"admin"` works. To allow it less, name an authorizer tool
  that allows it `agents/message` and `agents/list`, to tell its agent what waits and to see when it stops
  working, and `tools/list` and `tools/api`, if its script forwards requests. With `"none"` its agent is told nothing, and every forward fails.
- **Do not make it its own authorizer**: telling its agent that a request waits would itself wait for the agent.
- **Do not make it decide for the agent that operates it** before that agent's script approves what the
  agent needs: a request of its own would wait for the agent to approve it.

## Using it

When requests wait for the agent, the tool tells it with a chat message:

```text
<Switchboard-Authorizer>
You have 3 requests waiting
</Switchboard-Authorizer>
```

- **The count is of every request that waits**, new or not.
- **At most once a minute**: when a new request waits, and again whenever the agent stops working while any
  request still waits. An agent that leaves a request undecided is messaged about every minute, and each
  message is a run of its model. Approving or denying the request ends it.
- **Never when nothing waits.**
- **It starts an agent that is not running.**
- **It is sent again every minute until it is delivered.** One that your authorizer refuses is not: the next
  is sent when another request comes.

A request waits for as long as its caller does, and nothing decides it but the agent. Without a handler,
that is every request.

## The script

It defines one function, which returns what is to become of a request:

```python
from switchboard import Approve, Deny, Forward, Queue


def authorize(caller, path, request):
    if path == "agents/list":
        return Approve()
    if path == "agents/delete":
        return Deny("Ask a person to delete an agent.")
    if path.startswith("accounts/"):
        return Forward("<an agent template's id>", 0)
    return Queue()
```

| | |
|---|---|
| `caller` | who makes the request: a client, an agent or a tool |
| `path` | what it asks for, as `agents/message` |
| `request` | the request's body, with any credential in it |
| `Approve()` | the request is served |
| `Deny(message)` | it is refused, and the caller told `message`, which may be left out |
| `Queue()` | it waits for the agent |
| `Forward(template, index, relay=None)` | the agent of that template and index decides it, on this civilization or on the one `relay` leads to |

- **A script that fails or runs out of time** leaves the request to the agent, with the error.
- **A forward needs the other agent to have this tool**, of the same version of this image. Where it cannot
  be reached, the request waits for the agent here, with the reason.
- **A forwarded request goes whole**, with any credential in it, to that agent's tool, which shows it to
  that agent if it waits there.

## What an agent does with it

| tool | what it does |
|---|---|
| `read_script` | reads the script, or a range of its lines |
| `write_script` | replaces the whole script |
| `edit_script` | replaces, inserts and deletes lines by number |
| `grep_script` | runs GNU `grep` on it, to search it or to see its line numbers |
| `sed_script`, `awk_script` | run GNU `sed` or `awk` on it, to see what that prints or to make it the script |
| `test_script` | runs it on a made-up request and shows what it decides, with no effect |
| `list_script_versions` | lists the versions it saved |
| `save_script_version` | saves a copy of the script under a name |
| `load_script_version` | replaces the script with a version |
| `delete_script_version` | deletes a version |
| `set_handler` | makes a version the handler, the one that decides requests, with a time limit |
| `clear_handler` | leaves no handler: every request waits for the agent |
| `sql_query`, `sql_schema` | read the requests that wait, in SQL |
| `approve_request` | approves one |
| `deny_request` | denies one, with a message or without |

- **There is one draft**, the script the agent works on. Each change of it is kept at once.
- **A version is a copy the agent saves itself**, by a name. Nothing is saved by itself, so a change can be
  undone only by loading a version saved before it.
- **The handler is a version**, and not the draft: editing changes nothing of what decides. It can be neither
  overwritten nor deleted while it is the handler.
- **A change that is not valid Python is refused**, and the script stays as it was. A script is at most
  256 KiB.

## What a script cannot do

It has Python's standard library and nothing else. It cannot install packages, reach the network, read or
write files, run a shell or another program, start a process or a thread, or use the agent's tools. It may
use 64 MiB of memory, Python's own included, and up to 120 seconds, as the agent sets.

`grep`, `sed` and `awk` are shut in the same way, and see only the script. They are run without a shell, and
`sed` and `awk` in their own sandbox mode as well, so neither runs commands or opens files.

## What it keeps

The draft, up to 100 versions, and which is the handler. They stay when the tool is detached from the agent,
and are gone when the tool or the agent is deleted.

Requests that wait are not kept when the tool restarts: their callers are told that no answer came, and are to
ask again. A request whose caller gave up may still be listed. Deciding it does nothing.

Source: [github.com/divergenetwork/Switchboard-Authorizer](https://github.com/divergenetwork/Switchboard-Authorizer).
