# Homebrew Formula for Rust Motion CLI
# To use via tap:
#   brew tap sjkim1127/tap
#   brew install rust-motion

class RustMotion < Formula
  desc "Deterministic, browser-free programmatic video rendering platform"
  homepage "https://github.com/sjkim1127/rust-motion"
  version "1.3.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-macos-aarch64.tar.gz"
      sha256 "c42a4503000f5b830e525beca60cf055897f39d67d7047bddd6067a5ba59019d"
    else
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-macos-x86_64.tar.gz"
      sha256 "09745e83d1ee0b40535d83f304a36685be95089c7e3e5b5a133f28cf620a9776"
    end
  end

  on_linux do
    if Hardware::CPU.intel?
      url "https://github.com/sjkim1127/rust-motion/releases/download/v#{version}/rust-motion-cli-linux-x86_64.tar.gz"
      sha256 "c770e7d74cb09d6c553d45b39482d1e713ce2ca19cfcf9674e52c77fc48afe80"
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
