class Kpilot < Formula
  desc "A fast, keyboard-driven terminal UI for Kubernetes"
  homepage "https://github.com/charalamposlamprou/kpilot"
  version "0.58.0"
  if OS.mac?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.58.0/kpilot-aarch64-apple-darwin.tar.xz"
      sha256 "0d5bdbf1ebac7667ff0491cc5a363b2940d5a56658326b1f979311c90669f600"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.58.0/kpilot-x86_64-apple-darwin.tar.xz"
      sha256 "eb503030861b18f053551312ba0d63213db484a311f2f9401843344bd353ac6d"
    end
  end
  if OS.linux?
    if Hardware::CPU.arm?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.58.0/kpilot-aarch64-unknown-linux-musl.tar.xz"
      sha256 "d033cadc866ef73cb99df6e8cad4755dd6c608d85668a1317685f58f73618cdb"
    end
    if Hardware::CPU.intel?
      url "https://github.com/charalamposlamprou/kpilot/releases/download/v0.58.0/kpilot-x86_64-unknown-linux-gnu.tar.xz"
      sha256 "9e82950a7103e2b1afbe0f22dff45b034109e64eb40b5a8d66f51f1e405bfc80"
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
