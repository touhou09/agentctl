#!/bin/sh
# Installs the pre-push hook for this clone and its worktrees. Changes no Git configuration.
set -eu
source=$(cd "$(dirname "$0")" && pwd)/pre-push

if git config --get core.hooksPath > /dev/null; then
  echo "core.hooksPath is set; add $source to that hook setup yourself" >&2
  exit 1
fi
hook=$(git rev-parse --path-format=absolute --git-common-dir)/hooks/pre-push
if [ -e "$hook" ] || [ -L "$hook" ]; then
  if [ ! -L "$hook" ] && cmp -s "$source" "$hook"; then
    if [ ! -x "$hook" ]; then
      echo "installed but inactive; left unchanged. To activate it: chmod +x '$hook'" >&2
      exit 1
    fi
    echo "already installed: $hook"
    exit 0
  fi
  echo "a different pre-push hook exists; left unchanged: $hook" >&2
  exit 1
fi
mkdir -p "$(dirname "$hook")"
cp "$source" "$hook"
chmod 755 "$hook"
echo "installed: $hook"
