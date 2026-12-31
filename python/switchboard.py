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
