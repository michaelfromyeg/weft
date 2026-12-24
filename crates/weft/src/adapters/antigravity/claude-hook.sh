#!/bin/sh
# Written by weft. Runs a hook made for Claude Code in Antigravity, whose hooks get other
# JSON on stdin and answer in other JSON on stdout:
#   sh claude-hook.sh <event> <command>
# Not translated: PostToolUse output, a rewritten tool input (updatedInput), and the
# arguments of tools not listed in claude_tool_call.
event=$1
command=$2
input=$(cat)

# The raw JSON of a key of the object on stdin; nothing if it has no such key. It goes
# from quote to quote, as a file being written can be far too long to read by character.
json_get() {
  LC_ALL=C awk -v key="$1" '
    { text = text separator $0; separator = "\n" }
    END {
      count = split(text, parts, "\"")
      position = 1
      for (p = 1; p <= count; p++) {
        part = parts[p]
        size = length(part)
        if (quoted) {
          # A quote after an odd number of backslashes is part of the string.
          for (slashes = 0; substr(part, size - slashes, 1) == "\\"; slashes++) if (slashes == size) break
          if (depth == 1) string = string part
          quoted = slashes % 2
        } else {
          for (i = 1; i <= size; i++) {
            c = substr(part, i, 1)
            if (c == ":" && depth == 1 && !value && string == key) {
              value = position + i
            } else if (c == "{" || c == "[") {
              depth++
            } else if (c == "}" || c == "]" || c == ",") {
              if (depth == 1 && value) {
                result = substr(text, value, position + i - 1 - value)
                sub(/^[ \t\n]+/, "", result)
                sub(/[ \t\n]+$/, "", result)
                printf "%s", result
                exit
              }
              if (c != ",") depth--
            }
          }
          quoted = 1
          string = ""
        }
        position += size + 1
      }
    }'
}

# A JSON string on stdin as plain text, for names and paths. Of the unicode escapes it
# knows the three Antigravity writes, for & < >.
json_text() {
  sed -e 's/^"//' -e 's/"$//' -e 's/\\\u0026/\&/g' -e 's/\\\u003c/</g' -e 's/\\\u003e/>/g' \
    -e 's/\\\(["/\\]\)/\1/g'
}

# The text on stdin as a JSON string.
json_string() {
  printf '"'
  tr '\t' ' ' | tr -d '\001-\010\013-\037' | LC_ALL=C sed 's/["\\]/\\&/g' |
    LC_ALL=C awk '{ printf "%s%s", separator, $0; separator = "\\n" }'
  printf '"'
}

# The tool call as Claude Code's tool_name and tool_input. A quote inside a JSON string is
# escaped, so "Path": can only be a key.
claude_tool_call() {
  call=$(printf '%s' "$input" | json_get toolCall)
  tool=$(printf '%s' "$call" | json_get name | json_text)
  arguments=$(printf '%s' "$call" | json_get args)
  rename=
  case $tool in
    run_command)
      tool=Bash
      rename='s/"CommandLine" *:/"command":/'
      ;;
    read_file)
      tool=Read
      rename='s/"Path" *:/"file_path":/'
      ;;
    write_file)
      tool=Write
      rename='s/"Path" *:/"file_path":/; s/"Content" *:/"content":/'
      ;;
    edit_file)
      tool=Edit
      rename='s/"Path" *:/"file_path":/; s/"Target" *:/"old_string":/; s/"Replacement" *:/"new_string":/'
      ;;
  esac
  [ -n "$arguments" ] || arguments='{}'
  arguments=$(printf '%s' "$arguments" | sed "$rename")
  printf '"tool_name":"%s","tool_input":%s,' "$tool" "$arguments"
}

# Antigravity's input with Claude Code's fields added.
claude_input() {
  case $input in
    \{*) ;;
    *)
      printf '%s' "$input"
      return
      ;;
  esac
  session=$(printf '%s' "$input" | json_get conversationId)
  transcript=$(printf '%s' "$input" | json_get transcriptPath)
  printf '{"hook_event_name":"%s","session_id":%s,"transcript_path":%s,' \
    "$event" "${session:-null}" "${transcript:-null}"
  case $event in
    PreToolUse | PostToolUse) claude_tool_call ;;
    Stop)
      active=$(printf '%s' "$input" | json_get continuationActive)
      printf '"stop_hook_active":%s,' "${active:-false}"
      ;;
  esac
  printf '%s' "${input#?}"
}

CLAUDE_PROJECT_DIR=$(printf '%s' "$input" | json_get cwd | json_text)
export CLAUDE_PROJECT_DIR

errors=$(mktemp) || exit 1
trap 'rm -f "$errors"' EXIT
output=$(claude_input | sh -c "$command" 2> "$errors")
code=$?
cat "$errors" >&2

answer() { printf '%s' "$output" | json_get "$1"; }
specific() { answer hookSpecificOutput | json_get "$1"; }

# In Claude Code, exit code 2 blocks, with stderr as the reason.
if [ "$code" -eq 2 ]; then
  decision='"block"'
  reason=$(json_string < "$errors")
elif [ "$code" -ne 0 ]; then
  exit "$code"
else
  decision=$(specific permissionDecision)
  reason=$(specific permissionDecisionReason)
  [ -n "$decision" ] || decision=$(answer decision)
  [ -n "$reason" ] || reason=$(answer reason)
fi
case $reason in '' | '""') reason='"Blocked by a hook."' ;; esac

case $event in
  PreToolUse)
    case $decision in
      '"block"' | '"deny"') printf '{"decision":"deny","reason":%s}\n' "$reason" ;;
      '"ask"') printf '{"decision":"ask","reason":%s}\n' "$reason" ;;
      *) echo '{}' ;;
    esac
    ;;
  Stop)
    case $decision in
      '"block"') printf '{"decision":"continue","reason":%s}\n' "$reason" ;;
      *) echo '{}' ;;
    esac
    ;;
  SessionStart)
    # Text a hook prints, or its additionalContext, is context for the model.
    case $output in
      '' | \{*) context=$(specific additionalContext) ;;
      *) context=$(printf '%s' "$output" | json_string) ;;
    esac
    if [ -n "$context" ]; then
      printf '{"injectSteps":[{"systemMessage":{"systemMessage":%s}}]}\n' "$context"
    else
      echo '{}'
    fi
    ;;
  *) echo '{}' ;;
esac
