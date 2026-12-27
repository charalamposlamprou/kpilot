class Kpilot < Formula
  desc "A fast, keyboard-driven terminal UI for Kubernetes"
  homepage "https://github.com/charalamposlamprou/kpilot"
  version "0.54.0"
  if OS.mac?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.54.0/kpilot-aarch64-apple-darwin.tar.xz"
      sha256 "cf7a66b6d29f8ae3449d6cb2aa569e03155c9defd8b6961cc8aaa629b17a8377"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.54.0/kpilot-x86_64-apple-darwin.tar.xz"
      sha256 "1f979fd7d08b311db46aaad565b5490905e7c8fe5157764d9472ead0cdefa612"
    end
  end
  if OS.linux?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.54.0/kpilot-aarch64-unknown-linux-musl.tar.xz"
      sha256 "7392e1a3d3202998a2452f2dcc486f3d2d82ea09eaf01852d1298f417b279f9c"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.54.0/kpilot-x86_64-unknown-linux-gnu.tar.xz"
      sha256 "2ee2fadb7334b8910bff56b38900d9a3338070286e201402685f1ee754bcbe3e"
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
