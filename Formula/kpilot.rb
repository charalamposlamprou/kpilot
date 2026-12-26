class Kpilot < Formula
  desc "A fast, keyboard-driven terminal UI for Kubernetes"
  homepage "https://github.com/charalamposlamprou/kpilot"
  version "0.52.0"
  if OS.mac?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.52.0/kpilot-aarch64-apple-darwin.tar.xz"
      sha256 "cd16227963cb5eab221524fc3492757aa41264e4a8f1b053ab2b594f5fe236ac"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.52.0/kpilot-x86_64-apple-darwin.tar.xz"
      sha256 "348a971e9372782cf196e96e4c92b46aa1413dfe9bb0fc1a318cab745a663a0a"
    end
  end
  if OS.linux?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.52.0/kpilot-aarch64-unknown-linux-musl.tar.xz"
      sha256 "e795507ee47ca59f9caf1f60a236348c36713b886f17621c3b0726ed48acb738"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.52.0/kpilot-x86_64-unknown-linux-gnu.tar.xz"
      sha256 "98fa34d6489fca84c710b024ea4962ad6f31eb280a6738144b0531ed9a17ce93"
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
