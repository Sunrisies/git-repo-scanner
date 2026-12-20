#!/usr/bin/env bash
# 校验发布 artifacts：四个平台压缩包与 .sha256 完整、哈希匹配、压缩包内容正确；生成 SHA256SUMS。
# 用法：scripts/verify-release-artifacts.sh <package-version> <dist-dir>
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "用法：$0 <package-version> <dist-dir>" >&2
  exit 2
fi

VERSION="$1"
DIST="$2"
cd "${DIST}"

sha256_of() {
  local file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${file}" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "${file}" | awk '{print $1}'
  else
    certutil -hashfile "${file}" SHA256 | sed -n '2p' | tr -d ' \r'
  fi
}

unix_archives=(
  "linux-x86_64.tar.gz"
  "macos-x86_64.tar.gz"
  "macos-aarch64.tar.gz"
)
win_archive="windows-x86_64.zip"
all_archives=()
for suffix in "${unix_archives[@]}"; do
  all_archives+=("git-repo-scanner-${VERSION}-${suffix}")
done
win_name="git-repo-scanner-${VERSION}-${win_archive}"
all_archives+=("${win_name}")

for name in "${all_archives[@]}"; do
  if [[ ! -f "${name}" ]]; then
    echo "缺少发布压缩包：${name}" >&2
    exit 1
  fi
  if [[ ! -f "${name}.sha256" ]]; then
    echo "缺少校验文件：${name}.sha256" >&2
    exit 1
  fi
  expected="$(awk 'NR==1 {print $1}' "${name}.sha256")"
  if [[ ! "${expected}" =~ ^[0-9a-fA-F]{64}$ ]]; then
    echo "校验文件格式无效：${name}.sha256" >&2
    exit 1
  fi
  actual="$(sha256_of "${name}")"
  expected_lc="$(printf '%s' "${expected}" | tr 'A-F' 'a-f')"
  actual_lc="$(printf '%s' "${actual}" | tr 'A-F' 'a-f')"
  if [[ "${actual_lc}" != "${expected_lc}" ]]; then
    echo "SHA256 不匹配：${name} expected=${expected} actual=${actual}" >&2
    exit 1
  fi
done

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

for suffix in "${unix_archives[@]}"; do
  archive="git-repo-scanner-${VERSION}-${suffix}"
  platform="${suffix%.tar.gz}"
  out="${TMP}/${platform}"
  mkdir -p "${out}"
  tar -xzf "${archive}" -C "${out}"
  root="${out}/git-repo-scanner-${VERSION}-${platform}"
  if [[ ! -f "${root}/README.md" || ! -f "${root}/CHANGELOG.md" ]]; then
    echo "压缩包缺少 README.md/CHANGELOG.md：${archive}" >&2
    exit 1
  fi
  if [[ "${platform}" == "linux-x86_64" ]]; then
    if [[ ! -x "${root}/git-repo-scanner" ]]; then
      echo "Linux 可执行文件缺失或不可执行：${archive}" >&2
      exit 1
    fi
    version_out="$("${root}/git-repo-scanner" --version)"
    [[ "${version_out}" == git-repo-scanner* ]]
    help_out="$("${root}/git-repo-scanner" --help)"
    [[ "${help_out}" == *用法* ]]
  else
    if [[ ! -f "${root}/git-repo-scanner" ]]; then
      echo "macOS 二进制缺失：${archive}" >&2
      exit 1
    fi
  fi
done

win_root="${TMP}/windows"
mkdir -p "${win_root}"
unzip -q "${win_name}" -d "${win_root}"
win_pkg="${win_root}/git-repo-scanner-${VERSION}-windows-x86_64"
if [[ ! -f "${win_pkg}/git-repo-scanner.exe" || ! -f "${win_pkg}/README.md" || ! -f "${win_pkg}/CHANGELOG.md" ]]; then
  echo "Windows 压缩包内容不完整：${win_name}" >&2
  exit 1
fi

cat ./*.sha256 | sort -k2 > SHA256SUMS
if [[ "$(wc -l < SHA256SUMS | tr -d ' ')" -ne 4 ]]; then
  echo "SHA256SUMS 行数异常" >&2
  exit 1
fi
cat SHA256SUMS
echo "发布 artifacts 校验通过：${VERSION}"
