# Switchboard-Authorizer

A tool for [Diverge](https://github.com/divergenetwork/Diverge): an
authorizer that an agent operates, with a Python script it writes. What
it does and how it is set up is in
[its document](.diverge/DIVERGE.md).

It is not finished: the agent can write and test its script, and every
request is refused.

What follows is for building and releasing the image.

## Building

```sh
cargo check --locked
podman build -f Containerfile .
```

## Testing

```sh
cargo test --locked          # what needs neither Linux nor a database
sh scripts/linux-check.sh    # clippy and every test, scripts shut in for real
sh scripts/image-check.sh    # the image, every tool called over MCP
```

The two scripts need a rootful podman, on a Linux with Landlock:
`PODMAN="sudo podman"` names it.

What shuts a script in is `src/confine.rs`, which began as
[Sorcerer](https://github.com/divergenetwork/Sorcerer)'s.

## Releasing

By hand: Actions, `release switchboard-authorizer`, Run workflow. The
image's version is the `version` of `Cargo.toml`. See
[RELEASE.md](RELEASE.md).

## License

[MIT](LICENSE), © Objective Artificial Intelligence, Inc.
