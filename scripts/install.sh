#!/bin/sh
set -eu

repo="aitoroses/telar"
version="${TELAR_VERSION:-latest}"
dir="${TELAR_INSTALL_DIR:-$HOME/.local/bin}"

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target="aarch64-apple-darwin" ;;
  Linux-x86_64 | Linux-amd64) target="x86_64-unknown-linux-musl" ;;
  Linux-aarch64 | Linux-arm64) target="aarch64-unknown-linux-musl" ;;
  *)
    echo "telar: no release binary for $(uname -s) $(uname -m)" >&2
    exit 1
    ;;
esac

if [ "$version" = latest ]; then
  base="https://github.com/$repo/releases/latest/download"
else
  base="https://github.com/$repo/releases/download/$version"
fi

asset="telar-$target.tar.gz"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

curl -fsSL "$base/$asset" -o "$work/$asset"
curl -fsSL "$base/$asset.sha256" -o "$work/$asset.sha256"
expected="$(cut -d ' ' -f 1 "$work/$asset.sha256")"
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$work/$asset" | cut -d ' ' -f 1)"
else
  actual="$(shasum -a 256 "$work/$asset" | cut -d ' ' -f 1)"
fi
if [ "$expected" != "$actual" ]; then
  echo "telar: $asset does not match its sha256" >&2
  exit 1
fi

tar -xzf "$work/$asset" -C "$work"
mkdir -p "$dir"
install -m 755 "$work/telar" "$dir/telar"
echo "installed $("$dir/telar" --version) to $dir/telar"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "add $dir to your PATH" ;;
esac
