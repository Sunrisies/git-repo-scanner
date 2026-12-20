# 由 scripts/update-formula.sh 自动生成/同步，请勿手动修改校验和。
class GitRepoScanner < Formula
  desc "Read-only scanner for local Git repositories (compare, doctor, size)"
  homepage "https://github.com/Sunrisies/git-repo-scanner"
  version "1.0.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.0.0/git-repo-scanner-v1.0.0-macos-aarch64.tar.gz"
      sha256 "a8572af66a93367c5bf39ed4610495cc5f42de185e4cb040c78a4de750adee24"
    else
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.0.0/git-repo-scanner-v1.0.0-macos-x86_64.tar.gz"
      sha256 "f21a1b20eadb15d6d08ab96eecd19b3c8ba438e69abae1c68b8932c6d2d0712f"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/Sunrisies/git-repo-scanner/releases/download/v1.0.0/git-repo-scanner-v1.0.0-linux-x86_64.tar.gz"
      sha256 "458324a865d26b373dd5d190f104b9d271a845f01830b22b9cb881617bca8a29"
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
