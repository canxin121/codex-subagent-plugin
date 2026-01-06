#!/usr/bin/env bash
set -euo pipefail

SKILL_NAME="codex-subagent-plugin"

SCOPE="user"
PROJECT_PATH="$(pwd)"

usage() {
  cat <<USAGE
Usage: $0 [--scope <user|project>] [--project <path>]

Removes the installed $SKILL_NAME skill directory. Missing installs are skipped.

Options:
  --scope <type>   user (default) or project
  --project <path> project path when --scope=project (default: cwd)
  -h, --help       show this help
USAGE
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --scope)
      SCOPE="$2"; shift 2 ;;
    --project)
      PROJECT_PATH="$2"; shift 2 ;;
    -h|--help)
      usage; exit 0 ;;
    *)
      echo "Unknown option: $1" >&2
      usage
      exit 1 ;;
  esac
done

if [[ "$SCOPE" != "user" && "$SCOPE" != "project" ]]; then
  echo "--scope must be user or project" >&2
  exit 1
fi

if [[ "$SCOPE" == "project" && -z "$PROJECT_PATH" ]]; then
  echo "--project is required when --scope=project" >&2
  exit 1
fi

if [[ "$SCOPE" == "user" ]]; then
  TARGET_ROOT="${HOME}/.codex/skills"
else
  TARGET_ROOT="${PROJECT_PATH}/.codex/skills"
fi

DEST="$TARGET_ROOT/$SKILL_NAME"

if [[ ! -d "$DEST" ]]; then
  echo "Not installed at $DEST (skipped)"
  exit 0
fi

echo "Removing $SKILL_NAME from $DEST..."
rm -rf "$DEST"

echo "✓ Removed $SKILL_NAME"
