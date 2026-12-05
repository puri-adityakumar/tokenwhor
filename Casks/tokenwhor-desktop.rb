cask "tokenwhor-desktop" do
  version "0.1.0"
  sha256 "fe0a103ecdc1aaf576186dfd1e5426031f254334abdecb3525980243556fe54a"

  url "https://github.com/puri-adityakumar/tokenwhor/releases/download/v#{version}/Tokenwhor-macos-arm64.zip"
  name "Tokenwhor"
  desc "Local-first AI coding token usage dashboard and menu-bar widget"
  homepage "https://github.com/puri-adityakumar/tokenwhor"

  depends_on arch: :arm64

  app "Tokenwhor.app"

  caveats <<~EOS
    Tokenwhor.app is ad-hoc signed rather than Apple-notarized.
    Install and upgrade with `--no-quarantine`, or clear quarantine once:
      xattr -cr /Applications/Tokenwhor.app
  EOS

  zap trash: [
    "~/Library/Application Support/tokenwhor-rs",
  ]
end
