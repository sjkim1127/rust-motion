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
      sha256 "3fb518ffa32bc90c5a22b24559784277e302508dc0b0f7b86e69df86e7788efa"
    else
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-macos-x86_64.tar.gz"
      sha256 "83db93a82c321d24e56541e874a70bfa568e1fa6f205203efa0ac781b7306b2b"
    end
  end

  on_linux do
    if Hardware::CPU.intel?
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-linux-x86_64.tar.gz"
      sha256 "459676ccf8cd915c534f5536a13268f7a47239b5bc9fc300b799f89c4c5fb250"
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
