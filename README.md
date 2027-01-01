# Switchboard-Authorizer

Switchboard-Authorizer for [Diverge](https://github.com/divergenetwork/Diverge):
the authorizer an agent operates. It decides what accounts, agents and
tools may do on a civilization, by itself or with a Python script it
writes.

| | |
|---|---|
| **Image** | `registry.diverge.network/diverge/switchboard-authorizer` |
| **Document** | [`.diverge/DIVERGE.md`](.diverge/DIVERGE.md) |

Each request is put to the agent's script, which returns what is to
become of it:

```python
from switchboard import Approve, Deny, Forward, Queue


def authorize(caller, path, request):
    if path == "agents/list":
        return Approve()
    if path == "agents/delete":
        return Deny("Ask a person to delete an agent.")
    return Queue()
```

| it returns | what happens |
|---|---|
| `Approve()` | the request is served |
| `Deny(message)` | it is refused, and its caller told why |
| `Queue()` | it waits for the agent, which is told, and approves or denies it |
| `Forward(template, index, relay=None)` | another agent's Switchboard-Authorizer decides it, on this civilization or another |

A script that fails leaves the request to the agent, with the error. A
script has Python's standard library alone: no network, no files, no
other program.

The agent has 17 tools: to write, search and edit its script, to try it
on a made-up request, to keep versions of it and choose the one that
decides, and to read and decide the requests that wait. The
[document](.diverge/DIVERGE.md) lists them, and says how to set it up.

What follows is for building and releasing the image.

## How it is built

| | |
|---|---|
| `src/line.rs` | a request, from either door to its answer: the slots, first come, first served |
| `src/run.rs`, `src/confine.rs` | a script run, and what shuts it in: Landlock, seccomp and limits, each slot as an account of its own |
| `src/keep.rs` | the handler kept ready: one Python, started once and copied for each request |
| `python/` | the Python side: the `switchboard` module, what runs a script, and what keeps one ready |
| `src/queue.rs`, `src/query.rs` | the requests that wait, and the SQL they are read with |
| `src/notify.rs` | telling the agent that they wait |
| `src/peers.rs` | forwarding to another agent's |
| `src/store.rs`, `src/script.rs`, `src/filter.rs` | the draft, its versions and the handler, and the tools that change them |
| `src/mcp.rs` | the agent's tools |

`src/confine.rs` began as
[Sorcerer](https://github.com/divergenetwork/Sorcerer)'s.

```sh
podman build -f Containerfile .
```

## Testing

```sh
cargo test --locked          # what needs neither Linux nor a database
sh scripts/linux-check.sh    # clippy and every test, scripts shut in for real
sh scripts/image-check.sh    # the image: every tool over MCP, and many requests at once
```

The two scripts need a rootful podman, on a Linux with Landlock:
`PODMAN="sudo podman"` names it.

The tests play the civilization's part. Nothing here has been run
against a real one yet: not a request, a message to an agent, or a
forward.

## Releasing

By hand: Actions, `release switchboard-authorizer`, Run workflow. The
image's version is the `version` of `Cargo.toml`. See
[RELEASE.md](RELEASE.md).

## License

[MIT](LICENSE), © Objective Artificial Intelligence, Inc.
