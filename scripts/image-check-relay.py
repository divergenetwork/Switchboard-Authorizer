"""The proxy's part before a Postgres, for `scripts/image-check.sh`: whoever
connects to the port 81, as whichever role, reaches the tool's one database,
whatever database it names."""

import socket
import struct
import threading


def copy(source, to):
    try:
        while piece := source.recv(65536):
            to.sendall(piece)
    except OSError:
        pass
    for end in (source, to):
        try:
            end.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def serve(client):
    whole = client.makefile("rb", buffering=0)
    head = whole.read(4)
    if len(head) < 4:
        return client.close()
    rest = b""
    length = struct.unpack("!I", head)[0] - 4
    while len(rest) < length:
        rest += whole.read(length - len(rest))
    said = rest[4:].split(b"\0")
    named = dict(zip(said[::2], said[1::2]))
    named.pop(b"", None)
    named[b"database"] = b"admin"
    begun = rest[:4] + b"".join(name + b"\0" + value + b"\0" for name, value in named.items()) + b"\0"
    server = socket.create_connection(("127.0.0.1", 5432))
    server.sendall(struct.pack("!I", len(begun) + 4) + begun)
    threading.Thread(target=copy, args=(client, server), daemon=True).start()
    copy(server, client)


listener = socket.create_server(("127.0.0.1", 81), backlog=64)
while True:
    threading.Thread(target=serve, args=(listener.accept()[0],), daemon=True).start()
