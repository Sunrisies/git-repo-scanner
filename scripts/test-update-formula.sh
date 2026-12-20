#!/usr/bin/env bash
# update-formula.sh 的离线自测（用于本地与 CI）。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

mkdir -p "${TMP}/dist"
for suffix in linux-x86_64.tar.gz macos-aarch64.tar.gz macos-x86_64.tar.gz windows-x86_64.zip; do
  case "${suffix}" in
    linux-x86_64.tar.gz) hash="1111111111111111111111111111111111111111111111111111111111111111" ;;
    macos-aarch64.tar.gz) hash="2222222222222222222222222222222222222222222222222222222222222222" ;;
    macos-x86_64.tar.gz) hash="3333333333333333333333333333333333333333333333333333333333333333" ;;
    windows-x86_64.zip) hash="4444444444444444444444444444444444444444444444444444444444444444" ;;
  esac
  printf '%s  git-repo-scanner-v1.0.0-%s\n' "${hash}" "${suffix}" \
    > "${TMP}/dist/git-repo-scanner-v1.0.0-${suffix}.sha256"
done

"${ROOT}/scripts/update-formula.sh" "v1.0.0" "${TMP}/dist" "${TMP}/git-repo-scanner.rb" >/dev/null
grep -q 'version "1.0.0"' "${TMP}/git-repo-scanner.rb"
grep -q 'releases/download/v1.0.0/git-repo-scanner-v1.0.0-macos-aarch64.tar.gz' "${TMP}/git-repo-scanner.rb"
grep -q '2222222222222222222222222222222222222222222222222222222222222222' "${TMP}/git-repo-scanner.rb"
grep -q '3333333333333333333333333333333333333333333333333333333333333333' "${TMP}/git-repo-scanner.rb"
grep -q '1111111111111111111111111111111111111111111111111111111111111111' "${TMP}/git-repo-scanner.rb"
if command -v ruby >/dev/null 2>&1; then
  ruby -c "${TMP}/git-repo-scanner.rb" >/dev/null
fi

rm "${TMP}/dist/git-repo-scanner-v1.0.0-windows-x86_64.zip.sha256"
if "${ROOT}/scripts/update-formula.sh" "v1.0.0" "${TMP}/dist" "${TMP}/missing.rb" >/dev/null 2>&1; then
  echo "应在缺少校验文件时失败" >&2
  exit 1
fi
echo "update-formula.sh 自测通过"
