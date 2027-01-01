---
{
  "type": "tool",
  "name": "switchboard-authorizer",
  "description": "Lets an agent decide what others may do on your civilization, with a Python script it writes. Not finished: it refuses all requests.",
  "schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Arguments",
    "description": "Switchboard-Authorizer takes no arguments: `{}`. Any member is refused.",
    "type": "object",
    "additionalProperties": false
  },
  "memory": 100663296,
  "disk": 1073741824,
  "mode": "lazy",
  "scope": "instance",
  "api": true,
  "authorizer": true
}
---
# Switchboard-Authorizer

Lets an agent decide what others may do on your civilization, with a Python script it writes.

**It is not finished: it refuses every request.** The agent can write its script and test it, but the
script is not asked about real requests yet. Do not name this tool as an `authorizer` until it is:
whatever does can do nothing.

## Before you start

It needs a provider whose kernel has Landlock: Linux 5.13 or later, with it enabled. Without it the
agent can read its script, and can neither change it nor test it.

## Setting it up

Make a tool template, and attach it to the agent that is to decide:

```json
{
  "image": {"digest": "sha256:<this image's digest>",
            "references": [{"registry": "registry.diverge.network", "name": "diverge/switchboard-authorizer"}]},
  "extra_memory": 0,
  "extra_disk": 0,
  "arguments": {},
  "authorizer": "none"
}
```

- **`arguments`** is empty: it takes none.
- **`authorizer`** can be `"none"`: it makes no requests of its own.
- **Each agent has a script of its own.**

## The script

It defines one function, which returns what is to become of a request:

```python
from switchboard import Approve, Deny, Queue


def authorize(caller, path, request):
    if path == "agents/list":
        return Approve()
    if path == "agents/delete":
        return Deny("Ask a person to delete an agent.")
    return Queue()
```

| | |
|---|---|
| `caller` | who makes the request: a client, an agent or a tool |
| `path` | what it asks for, as `agents/message` |
| `request` | the request's body, with any credential in it |
| `Approve()` | the request is to be served |
| `Deny(message)` | it is to be refused, and the caller told `message`, which may be left out |
| `Queue()` | it is to wait for the agent |

A new script returns `Queue()` for everything.

## What an agent does with it

| tool | what it does |
|---|---|
| `read_script` | reads the script, or some of its lines |
| `write_script` | replaces the whole script |
| `edit_script` | replaces exact text in it |
| `grep_script` | runs GNU `grep` on it |
| `sed_script`, `awk_script` | run GNU `sed` or `awk` on it, to see what that prints or to make it the script |
| `list_script_versions` | lists the versions of the script |
| `restore_script_version` | goes back to one |
| `test_script` | runs the script on a request the agent makes up, for 60 seconds at most |

A change that is not valid Python is refused, and the script stays as it was. A script is at most
256 KiB.

## What a script cannot do

It has Python's standard library and nothing else. It cannot install packages, reach the network, read or
write files, run a shell or another program, start a process or a thread, or use the agent's tools. It may
use 64 MiB of memory, Python's own included.

`grep`, `sed` and `awk` are shut in the same way, and see only the script. They are run without a shell, and
`sed` and `awk` in their own sandbox mode as well, so neither runs commands or opens files.

## What it keeps

The last 100 versions of the script. They stay when the tool is detached from the agent, and are gone when
the tool or the agent is deleted.

Source: [github.com/divergenetwork/Switchboard-Authorizer](https://github.com/divergenetwork/Switchboard-Authorizer).
