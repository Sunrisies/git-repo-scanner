#!/usr/bin/env bash
# verify-release-artifacts.sh 的离线自测：用当前构建的二进制构造四个平台包并校验，篡改应失败。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${1:-${ROOT}/target/release/git-repo-scanner}"
if [[ ! -x "${BIN}" ]]; then
  echo "找不到可执行二进制：${BIN}（先 cargo build --release）" >&2
  exit 1
fi

VERSION="v$(sed -n 's/^version = "\(.*\)"/\1/p' "${ROOT}/Cargo.toml" | head -n 1)"
TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT
DIST="${TMP}/dist"
STAGE="${TMP}/stage"
mkdir -p "${DIST}" "${STAGE}"

for platform in linux-x86_64 macos-x86_64 macos-aarch64; do
  pkg="git-repo-scanner-${VERSION}-${platform}"
  mkdir -p "${STAGE}/${pkg}"
  cp "${BIN}" "${STAGE}/${pkg}/git-repo-scanner"
  cp "${ROOT}/README.md" "${ROOT}/CHANGELOG.md" "${STAGE}/${pkg}/"
  (cd "${STAGE}" && tar czf "${DIST}/${pkg}.tar.gz" "${pkg}")
  (cd "${DIST}" && shasum -a 256 "${pkg}.tar.gz" 2>/dev/null || sha256sum "${pkg}.tar.gz") \
    | awk '{print $1 "  " $2}' > "${DIST}/${pkg}.tar.gz.sha256"
done

pkg="git-repo-scanner-${VERSION}-windows-x86_64"
mkdir -p "${STAGE}/${pkg}"
cp "${BIN}" "${STAGE}/${pkg}/git-repo-scanner.exe"
cp "${ROOT}/README.md" "${ROOT}/CHANGELOG.md" "${STAGE}/${pkg}/"
python3 - "${DIST}/${pkg}.zip" "${STAGE}" "${pkg}" <<'PY'
import os, sys, zipfile
out, stage, pkg = sys.argv[1], sys.argv[2], sys.argv[3]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    root = os.path.join(stage, pkg)
    for name in sorted(os.listdir(root)):
        z.write(os.path.join(root, name), arcname=f"{pkg}/{name}")
PY
(cd "${DIST}" && (shasum -a 256 "${pkg}.zip" 2>/dev/null || sha256sum "${pkg}.zip")) \
  | awk '{print $1 "  " $2}' > "${DIST}/${pkg}.zip.sha256"

bash "${ROOT}/scripts/verify-release-artifacts.sh" "${VERSION}" "${DIST}" >/dev/null
echo "verify-release-artifacts.sh 正向自测通过"

printf 'tamper' >> "${DIST}/${pkg}.zip"
if bash "${ROOT}/scripts/verify-release-artifacts.sh" "${VERSION}" "${DIST}" >/dev/null 2>&1; then
  echo "篡改后的 artifacts 不应通过校验" >&2
  exit 1
fi
echo "verify-release-artifacts.sh 篡改拒绝自测通过"
