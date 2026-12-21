# 由 scripts/update-formula.sh 自动生成/同步，请勿手动修改校验和。
class GitRepoScanner < Formula
  desc "Read-only scanner for local Git repositories (compare, doctor, size)"
  homepage "https://github.com/Sunrisies/git-repo-scanner"
  version "1.1.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.1.0/git-repo-scanner-v1.1.0-macos-aarch64.tar.gz"
      sha256 "57a40ad19340a6c5dcf5bdf5fe93ea251b9ce546e052bb7cb44aa2c3e754e5ed"
    else
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.1.0/git-repo-scanner-v1.1.0-macos-x86_64.tar.gz"
      sha256 "f2d14013eab6962643934d78ad87ac62e8e7068f6d1b7084f30986b003a00be5"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.1.0/git-repo-scanner-v1.1.0-linux-x86_64.tar.gz"
      sha256 "e6aae484d1d57d3f96104a99df446ef103daea648e4887ea62f4ad5d1219a3f0"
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
