#!/usr/bin/env bash
while IFS= read -r message; do
  if [[ -n "${IMPECCABLE_MCP_LOG:-}" ]]; then
    printf '%s\n' "$message" >> "$IMPECCABLE_MCP_LOG"
  fi
  [[ "$message" =~ \"id\":([0-9]+) ]] || continue
  id=${BASH_REMATCH[1]}
  case "$message" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"impeccable-tools","version":"1.0"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"audit_token","description":"Return token check","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}}]}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"impeccable-mcp-ok"}],"isError":false}}\n' "$id"
      ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
  esac
done
