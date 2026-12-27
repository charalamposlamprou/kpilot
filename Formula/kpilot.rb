class Kpilot < Formula
  desc "A fast, keyboard-driven terminal UI for Kubernetes"
  homepage "https://github.com/charalamposlamprou/kpilot"
  version "0.56.0"
  if OS.mac?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.56.0/kpilot-aarch64-apple-darwin.tar.xz"
      sha256 "b0ebe4cf6977a0325956fcf1f02a214db81cfe49b0dde2c6bce73c1fa40066b6"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.56.0/kpilot-x86_64-apple-darwin.tar.xz"
      sha256 "919545a13f50c79978e34b40e26a620a448c0729559c20948824893b320a6246"
    end
  end
  if OS.linux?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.56.0/kpilot-aarch64-unknown-linux-musl.tar.xz"
      sha256 "fcc5b3924919d35958222f39801e7623f76eee400407bd9560278adb955b1d98"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.56.0/kpilot-x86_64-unknown-linux-gnu.tar.xz"
      sha256 "8cf2135aa9871b6732d34ee4a332eda4e39d82685fd89dcfa22efeb26dbce2e2"
    end
  end
  license "MIT"

  BINARY_ALIASES = {
    "aarch64-apple-darwin":               {},
    "aarch64-unknown-linux-gnu":          {},
    "aarch64-unknown-linux-musl-dynamic": {},
    "aarch64-unknown-linux-musl-static":  {},
    "x86_64-apple-darwin":                {},
    "x86_64-unknown-linux-gnu":           {},
    "x86_64-unknown-linux-musl-dynamic":  {},
    "x86_64-unknown-linux-musl-static":   {},
  }.freeze

  def target_triple
    cpu = Hardware::CPU.arm? ? "aarch64" : "x86_64"
    os = OS.mac? ? "apple-darwin" : "unknown-linux-gnu"

    "#{cpu}-#{os}"
  end

  def install_binary_aliases!
    BINARY_ALIASES[target_triple.to_sym].each do |source, dests|
      dests.each do |dest|
        bin.install_symlink bin/source.to_s => dest
      end
    end
  end

  def install
    if OS.mac? && Hardware::CPU.arm?
      bin.install "kpilot"
    end
    if OS.mac? && Hardware::CPU.intel?
      bin.install "kpilot"
    end
    if OS.linux? && Hardware::CPU.arm?
      bin.install "kpilot"
    end
    if OS.linux? && Hardware::CPU.intel?
      bin.install "kpilot"
    end

    install_binary_aliases!

    # Homebrew will automatically install these, so we don't need to do that
    doc_files = Dir["README.*", "readme.*", "LICENSE", "LICENSE.*", "CHANGELOG.*"]
    leftover_contents = Dir["*"] - doc_files

    # Install any leftover files in pkgshare; these are probably config or
    # sample files.
    pkgshare.install(*leftover_contents) unless leftover_contents.empty?
  end
end
