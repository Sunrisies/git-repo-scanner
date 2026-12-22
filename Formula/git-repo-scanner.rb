# 由 scripts/update-formula.sh 自动生成/同步，请勿手动修改校验和。
class GitRepoScanner < Formula
  desc "Read-only scanner for local Git repositories (compare, doctor, size)"
  homepage "https://github.com/Sunrisies/git-repo-scanner"
  version "1.2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.2.0/git-repo-scanner-v1.2.0-macos-aarch64.tar.gz"
      sha256 "79f5ce26255938bf297c68d37f5470f13f8cdcf1412baa76d2e9230d38791545"
    else
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.2.0/git-repo-scanner-v1.2.0-macos-x86_64.tar.gz"
      sha256 "f5af35e94ccbcd234e40c99c282fbaaa48d214afa7e0cd37a9089659b436e976"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.2.0/git-repo-scanner-v1.2.0-linux-x86_64.tar.gz"
      sha256 "78e152c9fa0631c175ebaba88034bcceffb0a9ab1f8f2dddf4f96ad4d33489fe"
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
