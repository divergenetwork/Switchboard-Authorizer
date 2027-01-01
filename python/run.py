"""What Switchboard-Authorizer starts an agent's script with.

Its input is one JSON object: the script's text as `script`, and, where
the script is to be run and not only checked, a `question` of `caller`,
`path` and `request`. Its output is one JSON object:

- `{"ok": true}`: the script compiles. Only where there is no question.
- `{"syntax": {"line", "message"}}`: it does not.
- `{"decision": "approve" | "deny" | "queue" | "forward"}`, with a denial's
  `message`, and a forward's `template`, `index` and `relay`.
- `{"error": "..."}`: it decided nothing, and why.

What the script prints goes where its errors go, and never into the
answer.
"""

import json
import linecache
import os
import sys
import traceback
import types

NAME = "script.py"


def compiled(text):
    """The script's code, or None and what is wrong with it."""
    try:
        return compile(text, NAME, "exec", dont_inherit=True), None
    except SyntaxError as error:
        return None, {"line": error.lineno, "message": error.msg}
    except (ValueError, RecursionError, MemoryError) as error:
        return None, {"line": None, "message": str(error) or type(error).__name__}


def decided(code, text, question):
    """What the script decides of the question."""
    import switchboard

    # A traceback shows the script's own lines, though it is in no file.
    linecache.cache[NAME] = (len(text), None, text.splitlines(True), NAME)
    script = types.ModuleType("script")
    script.__file__ = NAME
    sys.modules["script"] = script
    try:
        exec(code, script.__dict__)
        authorize = getattr(script, "authorize", None)
        if not callable(authorize):
            return {"error": "the script defines no function `authorize(caller, path, request)`"}
        decision = authorize(question["caller"], question["path"], question["request"])
    except BaseException as error:
        # From the script's own first line: what ran it is no part of it.
        trace = error.__traceback__
        while trace is not None and trace.tb_frame.f_code.co_filename != NAME:
            trace = trace.tb_next
        # What the script held is let go: where it ran out of memory, there is
        # none to say so with.
        traceback.clear_frames(error.__traceback__)
        return {"error": "".join(traceback.format_exception(type(error), error, trace))}
    if isinstance(decision, switchboard.Approve):
        return {"decision": "approve"}
    if isinstance(decision, switchboard.Deny):
        if decision.message is None:
            return {"decision": "deny"}
        return {"decision": "deny", "message": str(decision.message)}
    if isinstance(decision, switchboard.Queue):
        return {"decision": "queue"}
    if isinstance(decision, switchboard.Forward):
        said = {"decision": "forward", "template": decision.template, "index": decision.index}
        if decision.relay:
            said["relay"] = decision.relay
        return said
    return {"error": "`authorize` returned %.200r, and it is to return Approve(), Deny(), Queue() or Forward()" % (decision,)}


def written(said):
    """The answer, as it is sent. Half of a character is no text anywhere
    else."""
    return json.dumps(said, ensure_ascii=False).encode("utf-8", "replace")


def main():
    asked = json.loads(sys.stdin.buffer.read())
    # The answer's way out, kept apart from what the script prints.
    answer = os.fdopen(os.dup(1), "wb")
    os.dup2(2, 1)
    nothing = os.open(os.devnull, os.O_RDONLY)
    os.dup2(nothing, 0)
    os.close(nothing)
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

    code, wrong = compiled(asked["script"])
    if wrong is not None:
        said = {"syntax": wrong}
    elif asked.get("question") is None:
        said = {"ok": True}
    else:
        said = decided(code, asked["script"], asked["question"])
    answer.write(written(said))
    answer.flush()


if __name__ == "__main__":
    main()
