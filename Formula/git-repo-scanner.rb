# 由 scripts/update-formula.sh 自动生成/同步，请勿手动修改校验和。
class GitRepoScanner < Formula
  desc "Read-only scanner for local Git repositories (compare, doctor, size)"
  homepage "https://github.com/Sunrisies/git-repo-scanner"
  version "1.2.1"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.2.1/git-repo-scanner-v1.2.1-macos-aarch64.tar.gz"
      sha256 "bf5e0fba125e95269398ebe2b6f8fb42eb32b2291bb900539eae39caa72e24d1"
    else
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.2.1/git-repo-scanner-v1.2.1-macos-x86_64.tar.gz"
      sha256 "e9edaeb566db4a4491947c0470059479b75e839a516807827e5c7a8738c3bc11"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.2.1/git-repo-scanner-v1.2.1-linux-x86_64.tar.gz"
      sha256 "18c37fa9a8a88bf5dfb8c2efeee28051fac1b0da874c44d5443276bc4f2ee0c1"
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
