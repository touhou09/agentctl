#!/bin/sh
# Local CI entry point: runs every required check on the current checkout.
set -eu
cd "$(dirname "$0")/.."

# macOS has no timeout command. On timeout or interruption, stop the whole process group.
# The pre-push hook has a copy of this supervisor and passes --limited, so only one runs.
limit=600
if [ "${1-}" != --limited ]; then
  exec perl -e '
    my $limit = shift;
    defined(my $pid = fork) or die "fork: $!";
    if (!$pid) { setpgrp(0, 0); exec @ARGV; exit 127 }
    setpgrp($pid, $pid);
    sub stop {
      my ($code, $why) = @_;
      print STDERR "local CI: $why\n";
      kill "TERM", -$pid; sleep 1; kill "KILL", -$pid;
      exit $code;
    }
    $SIG{ALRM} = sub { stop(124, "stopped after $limit seconds") };
    $SIG{$_} = sub { stop(130, "interrupted") } for qw(INT TERM HUP);
    alarm $limit;
    waitpid $pid, 0;
    exit($? & 127 ? 128 + ($? & 127) : $? >> 8);
  ' "$limit" scripts/ci.sh --limited < /dev/null
fi

# These narrow the generated tests to some seeds, so they must not reach the checks.
unset AGENTCTL_SEED AGENTCTL_CASES AGENTCTL_TRACE

# Fail on a missing toolchain instead of downloading it.
export RUSTUP_AUTO_INSTALL=0

dirty=
status=$(git status --porcelain --untracked-files=all)
[ -z "$status" ] || dirty=' (with uncommitted changes)'
revision="$(git rev-parse HEAD)$dirty"
echo "local CI: checking $revision"

# Comparing with the empty tree checks every tracked file, not only recent edits.
git diff --check "$(git hash-object -t tree /dev/null)"
cargo +stable fmt --all -- --check
cargo +stable clippy --all-targets --all-features --locked -- -D warnings
cargo +stable test --all-targets --all-features --locked
cargo +stable build --locked
cargo +stable run --quiet --locked -- mcp --stdio --fixture \
  < examples/mcp-session.jsonl > /dev/null

echo "local CI: passed $revision"
