#!/usr/bin/env bash
set -euo pipefail

SKILL_NAME="codex-subagent-plugin"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

SCOPE="user"
PROJECT_PATH="$(pwd)"
BIN_DIR=""
NO_BUILD=false
CONFIG_BACKUP=""

cleanup() {
  if [[ -n "$CONFIG_BACKUP" && -f "$CONFIG_BACKUP" ]]; then
    rm -f "$CONFIG_BACKUP"
  fi
}
trap cleanup EXIT

usage() {
  cat <<USAGE
Usage: $0 [--scope <user|project>] [--project <path>] [--bin-dir <path>] [--no-build]

Installs $SKILL_NAME via the binary's own installer so config is sanitized automatically. Existing installs are replaced.

Options:
  --scope <type>   user (default) or project
  --project <path> project path when --scope=project (default: cwd)
  --bin-dir <path> directory containing pre-built binary
  --no-build       skip cargo build if binary not found
  -h, --help       show this help
USAGE
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --scope)
      SCOPE="$2"; shift 2 ;;
    --project)
      PROJECT_PATH="$2"; shift 2 ;;
    --bin-dir)
      BIN_DIR="$2"; shift 2 ;;
    --no-build)
      NO_BUILD=true; shift ;;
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

# Determine skills root passed to the binary installer
if [[ "$SCOPE" == "user" ]]; then
  TARGET_ROOT="${HOME}/.codex/skills"
else
  TARGET_ROOT="${PROJECT_PATH}/.codex/skills"
fi

# Locate or build the binary
SEARCH_PATHS=()
[[ -n "$BIN_DIR" ]] && SEARCH_PATHS+=("$BIN_DIR/$SKILL_NAME")
SEARCH_PATHS+=(
  "$REPO_ROOT/target/release/$SKILL_NAME"
  "$REPO_ROOT/bin/$SKILL_NAME"
)

BINARY_PATH=""
for path in "${SEARCH_PATHS[@]}"; do
  if [[ -x "$path" ]]; then
    BINARY_PATH="$path"
    break
  fi
done

if [[ -z "$BINARY_PATH" ]]; then
  if [[ "$NO_BUILD" == true ]]; then
    echo "Binary not found and --no-build is set" >&2
    exit 1
  fi
  if ! command -v cargo >/dev/null 2>&1; then
    echo "Binary not found and cargo is unavailable; specify --bin-dir" >&2
    exit 1
  fi
  echo "Building $SKILL_NAME with cargo..."
  (cd "$REPO_ROOT" && cargo build --release)
  BINARY_PATH="$REPO_ROOT/target/release/$SKILL_NAME"
fi

if [[ ! -x "$BINARY_PATH" ]]; then
  echo "Binary not executable: $BINARY_PATH" >&2
  exit 1
fi

TARGET_DIR="$TARGET_ROOT/$SKILL_NAME"
CONFIG_PATH="$TARGET_DIR/.codex/config.toml"

if [[ -f "$CONFIG_PATH" ]]; then
  CONFIG_BACKUP="$(mktemp)"
  cp "$CONFIG_PATH" "$CONFIG_BACKUP"
fi

if [[ -d "$TARGET_DIR" ]]; then
  echo "Replacing existing installation at $TARGET_DIR..."
  rm -rf "$TARGET_DIR"
fi

INSTALL_CMD=("$BINARY_PATH" install --scope "$SCOPE" --target "$TARGET_ROOT")

"${INSTALL_CMD[@]}"

if [[ -n "$CONFIG_BACKUP" && -f "$CONFIG_BACKUP" ]]; then
  mkdir -p "$TARGET_DIR/.codex"
  cp "$CONFIG_BACKUP" "$TARGET_DIR/.codex/config.toml"
  echo "Preserved existing config.toml"
fi

echo ""
echo "✓ Installed $SKILL_NAME"
echo "Skill root: $TARGET_ROOT/$SKILL_NAME"
echo "Binary: $TARGET_ROOT/$SKILL_NAME/bin/$SKILL_NAME"
