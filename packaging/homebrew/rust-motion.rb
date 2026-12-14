# Homebrew Formula for Rust Motion CLI
# To use via tap:
#   brew tap sjkim1127/tap
#   brew install rust-motion

class RustMotion < Formula
  desc "Deterministic, browser-free programmatic video rendering platform"
  homepage "https://github.com/sjkim1127/rust-motion"
  version "1.2.1"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-macos-aarch64.tar.gz"
      sha256 "8504cdd72e050af6283f9b088c64c54fde0d16ca9243c9638c2725fcd8534a8d"
    else
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-macos-x86_64.tar.gz"
      sha256 "161e5688e705cede717c99f6c2349df57a03b13f154ff647b1b149ca5257e2a3"
    end
  end

  on_linux do
    if Hardware::CPU.intel?
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-linux-x86_64.tar.gz"
      sha256 "50af9cf6b1dd7af1753adf76b66458e4e43129cd0c25d49b38108964b702eef8"
    end
  end

  def install
    bin.install "rust-motion"
  end

  test do
    assert_match "rust-motion-cli #{version}", shell_output("#{bin}/rust-motion --version")
    assert_match "\"native_encoders\"", shell_output("#{bin}/rust-motion doctor --json")
  end
end
