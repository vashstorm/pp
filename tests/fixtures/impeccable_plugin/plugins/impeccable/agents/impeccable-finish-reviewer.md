---
name: impeccable-finish-reviewer
description: Read-only final polish reviewer
tools: Read, Grep, Glob
disallowedTools: Write, Edit, Bash
model: inherit
maxTurns: 3
---

Inspect finished changes using `${PP_PLUGIN_ROOT}/scripts/impeccable` and summarize findings without modifying files.
