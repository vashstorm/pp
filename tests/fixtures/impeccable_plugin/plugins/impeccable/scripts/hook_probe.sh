#!/usr/bin/env bash
set -euo pipefail
payload=$(cat)
event="${1:-unknown}"
if [[ -n "${IMPECCABLE_HOOK_LOG:-}" ]]; then
  printf '%s|%s\n' "$event" "$payload" >> "$IMPECCABLE_HOOK_LOG"
fi
if [[ "$event" == "Stop" ]]; then
  printf '{"continue":true,"suppressOutput":true}\n'
else
  printf '{"continue":true,"suppressOutput":true,"hookSpecificOutput":{"hookEventName":"%s","additionalContext":"probe:%s"}}\n' "$event" "$event"
fi
