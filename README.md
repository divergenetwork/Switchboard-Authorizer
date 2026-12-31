# Switchboard-Authorizer

A tool for [Diverge](https://github.com/divergenetwork/Diverge): an
authorizer that an agent operates. Each request it is asked about reaches
the agent, which answers it itself, or writes a handler that answers every
one like it.

It is not finished: it authorizes nothing yet.

What follows is for building and releasing the image.

## Building

```sh
cargo check --locked
podman build -f Containerfile .
```

## Releasing

By hand: Actions, `release switchboard-authorizer`, Run workflow. The
image's version is the `version` of `Cargo.toml`. See
[RELEASE.md](RELEASE.md).

## License

[MIT](LICENSE), © Objective Artificial Intelligence, Inc.
