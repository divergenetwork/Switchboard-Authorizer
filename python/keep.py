"""What keeps the handler ready: one Python, started, with the script
compiled, which is copied for each request.

It runs none of the script itself. A copy, a fork of this process, does,
and is thrown away with everything it did: nothing of one request is there
for the next.

Its input is a Unix socket. First comes one message, its length as four
bytes and then JSON: the `script`, and the `filters`, seccomp's, that a copy
is shut in with. It answers one byte once it is ready. Each message after is
a request: four bytes, the account its copy is to be, and with them four
descriptors: what the copy reads the question from, what it answers on, what
it prints on, and a socket that this process writes the copy's exit code to
once it has ended. Where the other end of that is closed first, the copy is
ended. Where the input ends, so does this, after the last of its copies.

This process is root, with nothing of root's but to become a script's
account and to end one. See `confine.rs`, which starts it.
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import ctypes
import gc
import json
import resource
import select
import signal
import socket
import struct

# What scripts use, so that no copy has to load it.
import base64, collections, copy, dataclasses, datetime, decimal, enum, fnmatch, functools, hashlib, hmac, ipaddress, itertools, math, operator, random, re, string, textwrap, time, typing, urllib.parse

import run
import switchboard

# As in `confine.rs`.
OPEN = 64
UNCONFINED = 125
KILLED = 137

PR_SET_PDEATHSIG = 1
PR_SET_SECCOMP = 22
SECCOMP_MODE_FILTER = 2

libc = ctypes.CDLL(None, use_errno=True)


class Program(ctypes.Structure):
    """A filter, as the kernel takes it."""

    _fields_ = [("length", ctypes.c_ushort), ("instructions", ctypes.c_void_p)]


def prctl(what, *arguments):
    """Every argument as wide as the kernel reads it."""
    if libc.prctl(ctypes.c_int(what), *(ctypes.c_ulong(argument) for argument in arguments + (0,) * (4 - len(arguments)))) != 0:
        raise OSError(ctypes.get_errno(), "prctl %d" % what)


def shut(account, filters, parent):
    """Shut this copy in, before it is given anything. Landlock is on it
    already, and no new privileges."""
    os.setgroups([])
    os.setresgid(account, account, account)
    # With its last root account goes every capability.
    os.setresuid(account, account, account)
    try:
        os.setresuid(0, 0, 0)
    except PermissionError:
        pass
    else:
        raise RuntimeError("the account could be left again")
    resource.setrlimit(resource.RLIMIT_NOFILE, (OPEN, OPEN))
    # It ends with this process's parent, which is looked for after: it may
    # have ended before.
    prctl(PR_SET_PDEATHSIG, signal.SIGKILL)
    if os.getppid() != parent:
        raise RuntimeError("what started it is gone")
    for program in filters:
        prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, ctypes.addressof(program))


def copied(account, filters, parent, given, kept):
    """A copy, from its start to its end."""
    question, answer, printed = given
    os.dup2(question, 0)
    os.dup2(printed, 1)
    os.dup2(printed, 2)
    if answer != 3:
        os.dup2(answer, 3)
    # This process's own, and every other copy's.
    os.closerange(4, resource.getrlimit(resource.RLIMIT_NOFILE)[0])
    try:
        shut(account, filters, parent)
    except BaseException as error:
        os.write(2, ("the script was not run, because it could not be confined: %s" % error).encode())
        os._exit(UNCONFINED)
    gc.enable()
    with open(0, "rb", closefd=False) as asked:
        asked = json.loads(asked.read())
    nothing = os.open(os.devnull, os.O_RDONLY)
    os.dup2(nothing, 0)
    os.close(nothing)
    code, wrong, text = kept
    said = {"syntax": wrong} if wrong is not None else run.decided(code, text, asked)
    with open(3, "wb") as answer:
        answer.write(run.written(said))


def exactly(control, size):
    """The next `size` bytes."""
    read = b""
    while len(read) < size:
        piece = control.recv(size - len(read))
        if not piece:
            sys.exit(0)
        read += piece
    return read


def main():
    control = socket.socket(fileno=0)
    asked = json.loads(exactly(control, struct.unpack("<I", exactly(control, 4))[0]))
    # Each is eight bytes an instruction, and is kept for as long as this is.
    instructions = [ctypes.create_string_buffer(bytes.fromhex(written)) for written in asked["filters"]]
    filters = [Program((len(written) - 1) // 8, ctypes.addressof(written)) for written in instructions]
    if not filters:
        raise RuntimeError("there are no filters to shut a script in with")
    text = asked["script"]
    kept = (*run.compiled(text), text)
    del asked
    # What is here now is every copy's, and is not written to by looking for
    # garbage in it.
    gc.collect()
    gc.disable()
    gc.freeze()
    control.sendall(b"\1")

    own = os.getpid()
    poll = select.poll()
    poll.register(0, select.POLLIN)
    # Each copy, by what says it ended; and that, by its status.
    copies, statuses = {}, {}
    listening = True
    while listening or copies:
        for ready, _ in poll.poll():
            if ready == 0:
                message, given, _, _ = socket.recv_fds(control, 4, 4)
                if not message:
                    listening = False
                    poll.unregister(0)
                    continue
                *given, status = given
                try:
                    copy = os.fork()
                except OSError:
                    os.write(status, bytes([KILLED]))
                    os.close(status)
                    copy = None
                if copy == 0:
                    try:
                        copied(struct.unpack("<I", message)[0], filters, own, given, kept)
                        os._exit(0)
                    finally:
                        # It never goes on as this process, whatever failed.
                        os._exit(1)
                for descriptor in given:
                    os.close(descriptor)
                if copy is not None:
                    ended = os.pidfd_open(copy)
                    copies[ended] = (copy, status)
                    statuses[status] = ended
                    poll.register(ended, select.POLLIN)
                    poll.register(status, select.POLLIN)
            elif ready in copies:
                copy, status = copies.pop(ready)
                code = os.waitstatus_to_exitcode(os.waitpid(copy, 0)[1])
                if statuses.pop(status, None) is not None:
                    poll.unregister(status)
                poll.unregister(ready)
                try:
                    os.write(status, bytes([code if code >= 0 else 128 - code]))
                except OSError:
                    pass
                os.close(status)
                os.close(ready)
            elif ready in statuses:
                # It is waited for no longer. It is not reaped yet, so its
                # number is no other's.
                copy, _ = copies[statuses.pop(ready)]
                poll.unregister(ready)
                os.kill(copy, signal.SIGKILL)


main()
