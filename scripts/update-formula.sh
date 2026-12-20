#!/usr/bin/env bash
# 根据发布标签与发布产物的 .sha256 文件生成/同步本仓 Homebrew Formula。
# 用法：scripts/update-formula.sh <tag 或 version> <checksums-dir> [output-file]
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 ]]; then
  echo "用法：$0 <tag 或 version> <checksums-dir> [output-file]" >&2
  exit 2
fi

RAW_VERSION="$1"
CHECKSUM_DIR="$2"
OUT="${3:-Formula/git-repo-scanner.rb}"

VERSION="${RAW_VERSION#v}"
TAG="v${VERSION}"
REPO_URL="https://github.com/Sunrisies/git-repo-scanner"
BASE_URL="${REPO_URL}/releases/download/${TAG}"

sha_for() {
  local suffix="$1"
  local pattern="git-repo-scanner-${TAG}-${suffix}.sha256"
  local file
  file="$(find "${CHECKSUM_DIR}" -maxdepth 2 -type f -name "${pattern}" | sort | head -n 1)"
  if [[ -z "${file}" ]]; then
    echo "缺少校验文件：${pattern}（目录：${CHECKSUM_DIR}）" >&2
    exit 1
  fi
  local hash
  hash="$(awk 'NR==1 {print $1}' "${file}")"
  if [[ ! "${hash}" =~ ^[0-9a-fA-F]{64}$ ]]; then
    echo "校验文件格式无效：${file}" >&2
    exit 1
  fi
  printf '%s' "${hash}" | tr 'A-F' 'a-f'
}

LINUX_X64_SHA="$(sha_for linux-x86_64.tar.gz)"
MAC_ARM_SHA="$(sha_for macos-aarch64.tar.gz)"
MAC_X64_SHA="$(sha_for macos-x86_64.tar.gz)"
# Windows 包不用于 Homebrew，但同步时校验发布产物齐全，避免同步出缺包的 Formula
WINDOWS_X64_SHA="$(sha_for windows-x86_64.zip)"
: "${WINDOWS_X64_SHA}"

mkdir -p "$(dirname "${OUT}")"
cat > "${OUT}" <<FORMULA
# 由 scripts/update-formula.sh 自动生成/同步，请勿手动修改校验和。
class GitRepoScanner < Formula
  desc "Read-only scanner for local Git repositories (compare, doctor, size)"
  homepage "${REPO_URL}"
  version "${VERSION}"

  on_macos do
    if Hardware::CPU.arm?
      url "${BASE_URL}/git-repo-scanner-${TAG}-macos-aarch64.tar.gz"
      sha256 "${MAC_ARM_SHA}"
    else
      url "${BASE_URL}/git-repo-scanner-${TAG}-macos-x86_64.tar.gz"
      sha256 "${MAC_X64_SHA}"
    end
  end

  on_linux do
    on_intel do
      url "${BASE_URL}/git-repo-scanner-${TAG}-linux-x86_64.tar.gz"
      sha256 "${LINUX_X64_SHA}"
    end
  end

  def install
    bin.install "git-repo-scanner"
    doc.install "README.md" if File.exist?("README.md")
    doc.install "CHANGELOG.md" if File.exist?("CHANGELOG.md")
  end

  test do
    assert_match "git-repo-scanner", shell_output("#{bin}/git-repo-scanner --version")
    assert_match "用法", shell_output("#{bin}/git-repo-scanner --help")
  end
end
FORMULA

echo "已生成 ${OUT}（version ${VERSION}, tag ${TAG}）"
