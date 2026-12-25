#!/bin/bash
# 生成 x86_64 / arm64 两个可独立下载的 release 压缩包。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="$ROOT/dist"
PACK="$ROOT/pack"
ZIG_BIN="${ZIG_BIN:-$HOME/.local/bin/zig}"

need_file() {
    [ -f "$1" ] || { echo "缺少文件: $1" >&2; exit 1; }
}

need_file "$PACK/deploy.sh"
need_file "$PACK/lan-debug-server.service"
need_file "$PACK/JLink_Linux_V940_x86_64.deb"
need_file "$PACK/JLink_Linux_V940_arm64.deb"

echo "==> 编译 x86_64"
(
    cd "$ROOT"
    cargo build --release
)
need_file "$ROOT/target/release/lan-debug-server"

echo "==> 编译 arm64"
if [ ! -x "$ZIG_BIN" ]; then
    echo "找不到 zig: $ZIG_BIN" >&2
    exit 1
fi
export PATH="$(dirname "$ZIG_BIN"):$PATH"
WRAPPER="$(mktemp)"
cat > "$WRAPPER" <<EOF
#!/bin/bash
exec "$ZIG_BIN" cc -target aarch64-linux-gnu "\$@"
EOF
chmod +x "$WRAPPER"
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$WRAPPER" \
    cargo build --release --target aarch64-unknown-linux-gnu
rm -f "$WRAPPER"

need_file "$ROOT/target/aarch64-unknown-linux-gnu/release/lan-debug-server"

stage_one() {
    local arch="$1"
    local bin="$2"
    local deb="$3"
    local name="lan-debug-server-${arch}"
    local dir="$DIST/$name"

    rm -rf "$dir"
    mkdir -p "$dir"
    cp "$bin" "$dir/lan-debug-server"
    cp "$PACK/deploy.sh" "$dir/deploy.sh"
    cp "$PACK/lan-debug-server.service" "$dir/lan-debug-server.service"
    cp "$deb" "$dir/"
    chmod +x "$dir/lan-debug-server" "$dir/deploy.sh"
    tar -C "$DIST" -czf "$DIST/${name}.tar.gz" "$name"
    echo "生成 $DIST/${name}.tar.gz"
}

rm -rf "$DIST"
mkdir -p "$DIST"
stage_one "x86_64" \
    "$ROOT/target/release/lan-debug-server" \
    "$PACK/JLink_Linux_V940_x86_64.deb"
stage_one "arm64" \
    "$ROOT/target/aarch64-unknown-linux-gnu/release/lan-debug-server" \
    "$PACK/JLink_Linux_V940_arm64.deb"

echo
ls -lh "$DIST"/*.tar.gz
file "$DIST/lan-debug-server-x86_64/lan-debug-server"
file "$DIST/lan-debug-server-arm64/lan-debug-server"
