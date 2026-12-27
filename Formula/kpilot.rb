class Kpilot < Formula
  desc "A fast, keyboard-driven terminal UI for Kubernetes"
  homepage "https://github.com/charalamposlamprou/kpilot"
  version "0.57.0"
  if OS.mac?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.57.0/kpilot-aarch64-apple-darwin.tar.xz"
      sha256 "485aef079476219860d8382723335e86e62724c9724b7797eaa60e22e9664abe"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.57.0/kpilot-x86_64-apple-darwin.tar.xz"
      sha256 "75d23e4f4f0cfe6281bd9b36368c3a5e145ffd7a99a0e624fb8ef3763c280e06"
    end
  end
  if OS.linux?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.57.0/kpilot-aarch64-unknown-linux-musl.tar.xz"
      sha256 "9fb4fb78a4cd381cdf2e834baeb5343260ed0b559ae870c0ea582a9568733a3f"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.57.0/kpilot-x86_64-unknown-linux-gnu.tar.xz"
      sha256 "c51ae5883675afd98ca43d5f6d52748b6a2ef913ec9078be69217428877d84ff"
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
