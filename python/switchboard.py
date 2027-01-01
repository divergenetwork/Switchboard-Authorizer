"""What a switchboard's script decides with.

The script defines `authorize(caller, path, request)`, which returns one
of these.
"""


class Approve:
    """The request is served."""

    def __repr__(self):
        return "Approve()"


class Deny:
    """The request is refused, and whoever made it is told `message`."""

    def __init__(self, message=None):
        if message is not None and not isinstance(message, str):
            raise TypeError("the message of a Deny is text, not %s" % type(message).__name__)
        self.message = message

    def __repr__(self):
        return "Deny(%r)" % (self.message,)


class Queue:
    """The request waits for the agent to decide it."""

    def __repr__(self):
        return "Queue()"


class Forward:
    """The request is put to another agent's Switchboard-Authorizer, and
    what that answers is the answer. The agent is named by its template and
    its index, and, on another civilization, the `relay` to it: a list of
    civilization ids."""

    def __init__(self, template, index, relay=None):
        if not isinstance(template, str):
            raise TypeError("the template of a Forward is text, not %s" % type(template).__name__)
        if not isinstance(index, int) or isinstance(index, bool):
            raise TypeError("the index of a Forward is a whole number, not %s" % type(index).__name__)
        if not 0 <= index < 2**64:
            raise ValueError("the index of a Forward is not %d" % index)
        if relay is not None and not (isinstance(relay, (list, tuple)) and all(isinstance(hop, str) for hop in relay)):
            raise TypeError("the relay of a Forward is a list of civilization ids")
        self.template = template
        self.index = index
        self.relay = None if relay is None else list(relay)

    def __repr__(self):
        return "Forward(%r, %r, relay=%r)" % (self.template, self.index, self.relay)
