class Tokenwhor < Formula
  desc "Local-first AI coding token usage tracker (CLI and TUI)"
  homepage "https://github.com/puri-adityakumar/tokenwhor"
  version "0.1.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/puri-adityakumar/tokenwhor/releases/download/v#{version}/tokenwhor-cli-macos-arm64.tar.gz"
      sha256 "09619f4923c00c339ba9608cebad5e40053ecf5212f27b90dddb02ca8c16348a"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/puri-adityakumar/tokenwhor/releases/download/v#{version}/tokenwhor-cli-linux-x86_64.tar.gz"
      sha256 "41c74ab4293d2e046266eb89365b89dd4642cd47d227f242b2e84fba2b755e2a"
    end
  end

  def install
    bin.install "tokenwhor-rs"
  end

  test do
    assert_match "tokenwhor-rs #{version}", shell_output("#{bin}/tokenwhor-rs --version")
  end
end
