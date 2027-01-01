#!/bin/sh
# What `scripts/linux-check.sh` runs in its container: see there.
set -eu

# A Postgres of a moment, which is not run as root.
export PATH="/usr/libexec/postgresql18:$PATH"
install -d -o postgres -g postgres /run/postgresql /var/lib/check-postgres
su postgres -c "initdb -D /var/lib/check-postgres -U test -A trust -E UTF8 --no-locale" > /dev/null
su postgres -c "pg_ctl -D /var/lib/check-postgres -o '-c listen_addresses=127.0.0.1 -p 5432' -l /var/lib/check-postgres/log -w start" > /dev/null
export SWITCHBOARD_TEST_POSTGRES=postgres://test@127.0.0.1:5432

# What starts a script, where the image has it.
cp -r /src/python /usr/local/lib/switchboard

cd /src
cargo clippy --all-targets --locked -- -D warnings
# What confines a script is this program run again: it is built, and
# the tests are told where it is.
cargo build --locked
export SWITCHBOARD_TEST_LAUNCHER=/target/debug/switchboard-authorizer
# One at a time: every script is of one account, and starting one ends
# whatever is of it.
cargo test --locked "$@" -- --test-threads=1 --nocapture
echo "LINUX CHECK OK"
