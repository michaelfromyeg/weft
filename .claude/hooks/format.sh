#!/usr/bin/env bash
# Format-on-save: rustfmt the single Rust file Claude just wrote.
# Wired as a PostToolUse hook on Edit|Write|MultiEdit. Reads the hook payload
# (JSON on stdin), pulls out the edited file path, and formats it in place.
file="$(jq -r '.tool_input.file_path // .tool_response.filePath // empty')"
[ -n "$file" ] || exit 0
case "$file" in
  *.rs) ;;
  *) exit 0 ;;
esac
[ -f "$file" ] || exit 0
rustfmt --edition 2024 "$file" > /dev/null 2>&1 || true
exit 0
