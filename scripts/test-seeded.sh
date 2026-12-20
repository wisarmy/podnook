#!/bin/sh
# Run end-to-end UI tests against an isolated SQLite database seeded under .nsh/test-data.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

export PATH="${HOME}/.cargo/bin:${HOME}/.local/bin:${PATH}"

TMP_DATA="$ROOT/.nsh/test-data"
cleanup() {
    rm -rf "$TMP_DATA"
}
trap cleanup EXIT INT TERM

for FILE in History.test.tsx Menu.test.tsx Editor.test.tsx Snippets.test.tsx; do
    python3 "$ROOT/scripts/seed-screenshots.py" "$TMP_DATA" >/dev/null
    PODNOOK_DATA_DIR="$TMP_DATA" nsh test -j 1 "$FILE"
done
