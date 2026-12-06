#!/usr/bin/env bash
# Задаёт версию лаунчера в формате YYYYMMDDHHMM (московское время).
#
# Использование:
#   scripts/set-version.sh [YYYYMMDDHHMM]
#
# Без аргумента берётся текущее время Europe/Moscow. Cargo и Tauri требуют
# semver, поэтому в их конфиги пишется 2026.11.26-t1403, а сборка показывает
# игрокам 202611261403.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${1:-$(TZ=Europe/Moscow date +%Y%m%d%H%M)}"

if ! [[ "$VERSION" =~ ^[0-9]{12}$ ]]; then
    echo "версия должна быть 12 цифр: YYYYMMDDHHMM, получено '$VERSION'" >&2
    exit 2
fi

YEAR="${VERSION:0:4}"
# Cargo/Tauri reject leading zeroes in numeric semver components (06 → 6).
MONTH="$((10#${VERSION:4:2}))"
DAY="$((10#${VERSION:6:2}))"
TIME="${VERSION:8:4}"
SEMVER="${YEAR}.${MONTH}.${DAY}-t${TIME}"

python3 - "$ROOT/app/src-tauri/Cargo.toml" "$ROOT/app/src-tauri/tauri.conf.json" \
    "$ROOT/app/src-tauri/Cargo.lock" "$SEMVER" <<'PY'
import re
import sys

cargo_toml, tauri_conf, cargo_lock, semver = sys.argv[1:]

def replace(path, pattern, replacement):
    text = open(path, encoding="utf-8").read()
    updated, count = re.subn(pattern, replacement, text, count=1, flags=re.MULTILINE)
    if count != 1:
        raise SystemExit(f"не найдено поле версии в {path}")
    open(path, "w", encoding="utf-8").write(updated)

replace(cargo_toml, r'^version = "[^"]+"$', f'version = "{semver}"')
replace(tauri_conf, r'^  "version": "[^"]+",$', f'  "version": "{semver}",')
replace(cargo_lock, r'^(name = "forever-ai-launcher"\nversion = ")[^"]+"$', rf'\g<1>{semver}"')
PY

echo "версия лаунчера: $VERSION (semver $SEMVER)"
