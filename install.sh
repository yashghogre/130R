#!/bin/sh
# 130R one-line installer for macOS on Apple Silicon (arm64).
# Downloads the release archive and its SHA-256 checksum from GitHub Releases,
# verifies the checksum, installs `130r` into a user bin directory, clears the
# macOS quarantine flag and reports PATH status. No sudo is used.
#
# Environment overrides:
#   130R_VERSION            release version to install, with or without a leading "v"
#                           (default: the latest GitHub Release)
#   130R_REPO               GitHub repository "owner/name" (default: yashghogre/130r)
#   130R_BIN_DIR            install directory (default: $HOME/.local/bin)
#   130R_RELEASE_BASE_URL   URL directory holding the release assets
#                           (default: https://github.com/$130R_REPO/releases/...)
set -eu

die() {
  printf 'install.sh: %s\n' "$1" >&2
  exit 1
}

# POSIX sh cannot expand names that start with a digit, so read the
# environment overrides through printenv.
env_or() {
  value="$(printenv "$1" 2>/dev/null || true)"
  if [ -n "$value" ]; then
    printf '%s' "$value"
  else
    printf '%s' "$2"
  fi
}

command -v printenv >/dev/null 2>&1 || die "printenv is required"
repo="$(env_or 130R_REPO yashghogre/130r)"
version="$(env_or 130R_VERSION "")"
bin_dir="$(env_or 130R_BIN_DIR "$HOME/.local/bin")"
release_base_url="$(env_or 130R_RELEASE_BASE_URL "")"
asset="130r-aarch64-apple-darwin.tar.gz"

os="$(uname -s)"
arch="$(uname -m)"
source_hint="install Rust 1.91+ and run: cargo install --git https://github.com/$repo.git --locked --bin 130r cli"
if [ "$os" != "Darwin" ]; then
  die "prebuilt 130R installs are for macOS on Apple Silicon only (this system is $os). To build from source, $source_hint"
fi
if [ "$arch" != "arm64" ]; then
  die "the prebuilt 130R binary is for Apple Silicon Macs (arm64); this Mac reports $arch. To build from source, $source_hint"
fi

command -v curl >/dev/null 2>&1 || die "curl is required to download 130R"
command -v tar >/dev/null 2>&1 || die "tar is required to unpack 130R"
command -v install >/dev/null 2>&1 || die "install is required to place 130R in $bin_dir"
if command -v shasum >/dev/null 2>&1; then
  sha_tool="shasum"
elif command -v sha256sum >/dev/null 2>&1; then
  sha_tool="sha256sum"
else
  die "need shasum or sha256sum to verify the download"
fi

if [ -n "$release_base_url" ]; then
  base_url="${release_base_url%/}"
elif [ -n "$version" ]; then
  case "$version" in
    v*) tag="$version" ;;
    *) tag="v$version" ;;
  esac
  base_url="https://github.com/$repo/releases/download/$tag"
else
  base_url="https://github.com/$repo/releases/latest/download"
fi

tmp="$(mktemp -d "${TMPDIR:-/tmp}/130r-install.XXXXXX")"
cleanup() {
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'cleanup; exit 1' HUP INT TERM

echo "Downloading 130R from $base_url ..."
curl -fsSL "$base_url/$asset" -o "$tmp/$asset" || die "could not download $base_url/$asset"
curl -fsSL "$base_url/$asset.sha256" -o "$tmp/$asset.sha256" || die "could not download $base_url/$asset.sha256"

if [ "$sha_tool" = "shasum" ]; then
  (cd "$tmp" && shasum -a 256 -c "$asset.sha256") || die "checksum verification failed for $asset; nothing was installed"
else
  (cd "$tmp" && sha256sum -c "$asset.sha256") || die "checksum verification failed for $asset; nothing was installed"
fi

mkdir -p "$tmp/unpack"
tar -xzf "$tmp/$asset" -C "$tmp/unpack" 130r || die "could not extract 130r from $asset; nothing was installed"

mkdir -p "$bin_dir" || die "could not create $bin_dir"
target="$bin_dir/130r"
install -m 0755 "$tmp/unpack/130r" "$target" || die "could not install 130r to $target"
xattr -d com.apple.quarantine "$target" 2>/dev/null || true

version_line="$("$target" --version)" || die "installed 130r at $target failed to run"
echo "Installed $version_line to $target"

case ":$PATH:" in
  *":$bin_dir:"*)
    echo "PATH: $bin_dir is already on your PATH."
    ;;
  *)
    echo "PATH: $bin_dir is not on your PATH yet."
    echo "Add this line to your shell profile (for example ~/.zshrc), then open a new terminal:"
    echo "  export PATH=\"$bin_dir:\$PATH\""
    ;;
esac

echo
echo "Next steps:"
echo "  Start the game:  130r"
echo "  Check your terminal for the 3D view:  130r doctor"
