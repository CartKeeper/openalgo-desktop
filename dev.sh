#!/usr/bin/env bash
# OpenAlgo Desktop — dev launcher
# Starts the same three processes as the Sidekick "OpenAlgo Desktop" project:
#   1. OpenAlgo backend (Flask, port 4377) via uv, in ../openalgo
#   2. Lean Trading API (port 4378) from its own Python 3.11 .venv, in ../lean-trading
#   3. Tauri dev (frontend on 4379 + native shell), in this folder
# Both backends sit next to this repo; paths are worked out from this script's folder.

HERE="$(cd "$(dirname "$0")" && pwd)"
PARENT="$(dirname "$HERE")"

cleanup() {
  echo "Shutting down all processes..."
  kill 0 2>/dev/null
  wait 2>/dev/null
}
trap cleanup EXIT INT TERM

# 1. OpenAlgo backend (its .python-version pins Python 3.13)
(cd "$PARENT/openalgo" && uv run app.py) &

# 2. Lean Trading API (frees port 4378 first, as the Sidekick command does)
(lsof -ti:4378 | xargs kill -9 2>/dev/null; cd "$PARENT/lean-trading" && .venv/bin/python app.py) &

# 3. Tauri dev
cd "$HERE" && npx tauri dev

# If tauri exits, the trap will clean up the backgrounded processes
