# 由 scripts/update-formula.sh 自动生成/同步，请勿手动修改校验和。
class GitRepoScanner < Formula
  desc "Read-only scanner for local Git repositories (compare, doctor, size)"
  homepage "https://github.com/Sunrisies/git-repo-scanner"
  version "0.1.1"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v0.1.1/git-repo-scanner-v0.1.1-macos-aarch64.tar.gz"
      sha256 "16ebf81abd695da1d60e1c993b936d440b2033b6f0320c45e576cfb8123adde6"
    else
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v0.1.1/git-repo-scanner-v0.1.1-macos-x86_64.tar.gz"
      sha256 "515ed65f8c9dba5004540bb5ed5ee4b63304c40f5e0ae217f4dfcdcbdceb27ff"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v0.1.1/git-repo-scanner-v0.1.1-linux-x86_64.tar.gz"
      sha256 "0eefe9f573e720a57c7872e00889021e5b732e9e28ecd8ec4280b14216219566"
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
