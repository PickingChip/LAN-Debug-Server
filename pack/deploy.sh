#!/bin/bash
# ============================================================
# LAN Debug Server  -  一键部署脚本
# ------------------------------------------------------------
# 用途：安装 lan-debug-server 单二进制、按需安装 J-Link 驱动，
#       并配置 systemd 自启动。
#
# 用法：
#   bash pack/deploy.sh
#   bash pack/deploy.sh --jlink-path /opt/SEGGER/JLink
#
# 二进制查找顺序：
#   pack/lan-debug-server
#   项目根目录/lan-debug-server
#   target/release/lan-debug-server
#   若都没有且本机有 cargo 和 Cargo.toml，则现场 cargo build --release
# ============================================================

set -euo pipefail

PACK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# 仓库布局：脚本在 pack/ 下；Release 布局：脚本、二进制、deb 在同一目录。
if [ -f "$PACK_DIR/../Cargo.toml" ]; then
    PROJECT_DIR="$(dirname "$PACK_DIR")"
else
    PROJECT_DIR="$PACK_DIR"
fi
SERVICE_NAME="lan-debug-server"
SERVICE_TEMPLATE="$PACK_DIR/${SERVICE_NAME}.service"
SERVICE_TARGET="/etc/systemd/system/${SERVICE_NAME}.service"
BIN_TARGET="/usr/local/bin/lan-debug-server"
DEFAULT_JLINK_PATH="/opt/SEGGER/JLink"
DATA_DIR="$PROJECT_DIR"

CURRENT_USER="$USER"
CURRENT_GROUP="$(id -gn)"
CURRENT_HOME="$HOME"
ARCH="$(dpkg --print-architecture 2>/dev/null || uname -m)"

case "$ARCH" in
    arm64|aarch64)    JLINK_ARCH_TAG="arm64"  ;;
    amd64|x86_64)     JLINK_ARCH_TAG="x86_64" ;;
    armhf|armv7l)     JLINK_ARCH_TAG="arm"    ;;
    i386|i686)        JLINK_ARCH_TAG="i386"   ;;
    *)                JLINK_ARCH_TAG=""       ;;
esac

GREEN=$'\033[0;32m'
YELLOW=$'\033[0;33m'
RED=$'\033[0;31m'
BOLD=$'\033[1m'
NC=$'\033[0m'

CLI_JLINK_PATH=""
JLINK_PATH=""
INSTALL_JLINK=0
JLINK_DEB=""

step()  { echo -e "\n${BOLD}${GREEN}==> $*${NC}"; }
info()  { echo "    $*"; }
warn()  { echo "${YELLOW}[WARN]${NC} $*"; }
fail()  { echo "${RED}[ERROR]${NC} $*" >&2; exit 1; }

usage() {
    cat <<EOF
用法: bash deploy.sh [--jlink-path <J-Link目录>]
      bash pack/deploy.sh [--jlink-path <J-Link目录>]

  --jlink-path   已安装的 J-Link 目录，需包含 JLinkExe、
                 JLinkRemoteServerCLExe、JLinkRTTLoggerExe
  -h, --help     显示帮助
EOF
}

resolve_binary() {
    if [ -x "$PACK_DIR/lan-debug-server" ]; then
        echo "$PACK_DIR/lan-debug-server"
    elif [ -x "$PROJECT_DIR/lan-debug-server" ]; then
        echo "$PROJECT_DIR/lan-debug-server"
    elif [ -x "$PROJECT_DIR/target/release/lan-debug-server" ]; then
        echo "$PROJECT_DIR/target/release/lan-debug-server"
    else
        echo ""
    fi
}

find_jlink_deb() {
    if [ -z "$JLINK_ARCH_TAG" ]; then
        echo ""
        return
    fi
    ls -1 "$PACK_DIR"/JLink_Linux_*_"${JLINK_ARCH_TAG}".deb 2>/dev/null | sort -V | tail -n 1 || true
}

expand_path() {
    local path="$1"
    if [[ "$path" == ~* ]]; then
        path="${path/#\~/$HOME}"
    fi
    if [ -d "$path" ]; then
        (cd "$path" && pwd)
    else
        echo "$path"
    fi
}

validate_jlink_dir() {
    local dir="$1"
    local missing=0
    if [ ! -d "$dir" ]; then
        warn "不是目录: $dir"
        return 1
    fi
    for exe in JLinkExe JLinkRemoteServerCLExe JLinkRTTLoggerExe; do
        if [ ! -f "$dir/$exe" ]; then
            warn "缺少 $dir/$exe"
            missing=1
        fi
    done
    return "$missing"
}

prompt_existing_jlink_path() {
    local input=""
    while true; do
        read -r -p "请输入已安装的 J-Link 目录: " input
        input="$(echo "$input" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')"
        if [ -z "$input" ]; then
            warn "路径不能为空。"
            continue
        fi
        input="$(expand_path "$input")"
        if validate_jlink_dir "$input"; then
            JLINK_PATH="$input"
            INSTALL_JLINK=0
            return
        fi
        warn "该目录检查未通过，请重新输入。"
    done
}

resolve_jlink_path() {
    if [ -n "$CLI_JLINK_PATH" ]; then
        CLI_JLINK_PATH="$(expand_path "$CLI_JLINK_PATH")"
        if validate_jlink_dir "$CLI_JLINK_PATH"; then
            JLINK_PATH="$CLI_JLINK_PATH"
            INSTALL_JLINK=0
            return
        fi
        fail "指定的 --jlink-path 无效: $CLI_JLINK_PATH"
    fi

    while true; do
        read -r -p "未指定 jlink-path，是否安装 J-Link 驱动? [y/N] " REPLY
        if [[ "$REPLY" =~ ^[Yy]$ ]]; then
            JLINK_DEB="$(find_jlink_deb)"
            if [ -z "$JLINK_DEB" ]; then
                available="$(ls -1 "$PACK_DIR"/JLink_Linux_*.deb 2>/dev/null | xargs -n1 basename 2>/dev/null || true)"
                available="${available:-(无)}"
                warn "当前目录找不到匹配架构 (${ARCH}${JLINK_ARCH_TAG:+ / $JLINK_ARCH_TAG}) 的 J-Link 安装包。"
                warn "现有文件: $available"
                warn "请放入对应 .deb 后重试，或选择不安装并指定已有路径。"
                continue
            fi
            INSTALL_JLINK=1
            JLINK_PATH="$DEFAULT_JLINK_PATH"
            return
        fi

        prompt_existing_jlink_path
        return
    done
}

while [ $# -gt 0 ]; do
    case "$1" in
        --jlink-path)
            [ $# -ge 2 ] || fail "--jlink-path 需要一个目录参数"
            CLI_JLINK_PATH="$2"
            shift 2
            ;;
        --jlink-path=*)
            CLI_JLINK_PATH="${1#--jlink-path=}"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            fail "未知参数: $1（使用 --help 查看用法）"
            ;;
    esac
done

if [ "$(id -u)" -eq 0 ]; then
    fail "请用普通用户执行（不要 sudo bash deploy.sh）。脚本内部会按需 sudo。"
fi

[ -f "$SERVICE_TEMPLATE" ] || fail "找不到 service 模板: $SERVICE_TEMPLATE"

SERVER_BIN="$(resolve_binary)"
if [ -z "$SERVER_BIN" ] && { [ ! -f "$PROJECT_DIR/Cargo.toml" ] || ! command -v cargo >/dev/null 2>&1; }; then
    fail "找不到 lan-debug-server 二进制。请把它放到 pack/、项目根目录或 target/release/。"
fi

resolve_jlink_path

cat <<EOF

${BOLD}LAN Debug Server  -  一键部署${NC}
--------------------------------------------
  数据目录   : $DATA_DIR
  运行用户   : $CURRENT_USER
  运行用户组 : $CURRENT_GROUP
  用户家目录 : $CURRENT_HOME
  系统架构   : $ARCH  (匹配 tag: ${JLINK_ARCH_TAG:-未知})
  JLink 路径 : $JLINK_PATH
  安装驱动   : $([ "$INSTALL_JLINK" -eq 1 ] && echo "是 ($(basename "$JLINK_DEB"))" || echo "否")
  服务二进制 : ${SERVER_BIN:-"(将尝试 cargo build --release)"}
  service    : $SERVICE_TARGET
--------------------------------------------
EOF

read -r -p "确认开始部署? [y/N] " REPLY
[[ "$REPLY" =~ ^[Yy]$ ]] || { info "已取消。"; exit 0; }

step "[1/5] 安装系统依赖"
sudo apt-get update
sudo apt-get install -y \
    libusb-1.0-0 \
    libudev1 \
    udev \
    psmisc procps

step "[2/5] 准备 J-Link"
if [ "$INSTALL_JLINK" -eq 1 ]; then
    info "安装 $(basename "$JLINK_DEB") ..."
    sudo dpkg -i "$JLINK_DEB" || sudo apt-get install -y -f
    if ! validate_jlink_dir "$DEFAULT_JLINK_PATH"; then
        fail "J-Link 安装后检查失败: $DEFAULT_JLINK_PATH"
    fi
    JLINK_PATH="$DEFAULT_JLINK_PATH"
else
    info "使用已有 J-Link 目录: $JLINK_PATH"
    validate_jlink_dir "$JLINK_PATH" || fail "J-Link 路径检查失败: $JLINK_PATH"
fi

JLINK_UDEV=/etc/udev/rules.d/99-jlink.rules
if [ ! -f "$JLINK_UDEV" ]; then
    info "写入 J-Link udev 规则到 $JLINK_UDEV"
    sudo tee "$JLINK_UDEV" >/dev/null <<'RULES'
# SEGGER J-Link
SUBSYSTEM=="usb", ATTRS{idVendor}=="1366", MODE="0666", GROUP="plugdev"
RULES
    sudo udevadm control --reload-rules
    sudo udevadm trigger
fi

step "[3/5] 把 $CURRENT_USER 加入 plugdev / dialout 组"
sudo usermod -aG plugdev,dialout "$CURRENT_USER"
info "（组变更要重新登录或重启后才在交互 shell 里生效，但 systemd service 立即生效）"

step "[4/5] 安装 lan-debug-server 二进制"
if [ -z "$SERVER_BIN" ]; then
    info "未找到预编译二进制，开始 cargo build --release ..."
    (cd "$PROJECT_DIR" && cargo build --release)
    SERVER_BIN="$PROJECT_DIR/target/release/lan-debug-server"
fi
[ -x "$SERVER_BIN" ] || fail "二进制不可执行: $SERVER_BIN"
sudo install -m 0755 "$SERVER_BIN" "$BIN_TARGET"
info "已安装 $BIN_TARGET"

mkdir -p "$DATA_DIR/log"
[ -f "$DATA_DIR/port.json" ] || echo "{}" > "$DATA_DIR/port.json"

step "[5/5] 安装 systemd service"
TMP_SERVICE="$(mktemp)"
trap 'rm -f "$TMP_SERVICE"' EXIT

# 路径中可能包含 /，替换时使用 | 分隔。先替换更长的占位符。
sed \
    -e "s|__DATA_DIR__|${DATA_DIR}|g" \
    -e "s|__JLINK_PATH__|${JLINK_PATH}|g" \
    -e "s|__HOME__|${CURRENT_HOME}|g" \
    -e "s|__USER__|${CURRENT_USER}|g" \
    -e "s|__GROUP__|${CURRENT_GROUP}|g" \
    "$SERVICE_TEMPLATE" > "$TMP_SERVICE"

info "生成的 service 文件预览（关键几行）："
grep -E "^(User|Group|WorkingDirectory|Environment=\"HOME|Environment=\"JLINK_PATH|Environment=\"LD_LIBRARY_PATH|ExecStart=)" "$TMP_SERVICE" | sed 's/^/    /'

sudo install -m 0644 "$TMP_SERVICE" "$SERVICE_TARGET"
sudo systemctl daemon-reload
sudo systemctl enable "$SERVICE_NAME"
sudo systemctl restart "$SERVICE_NAME"

sleep 3
if sudo systemctl is-active --quiet "$SERVICE_NAME"; then
    info "service 状态：${GREEN}active${NC}"
else
    warn "service 不是 active 状态，检查："
    sudo systemctl status "$SERVICE_NAME" --no-pager | head -20
fi

LOCAL_IP="$(hostname -I 2>/dev/null | awk '{print $1}')"
LOCAL_IP="${LOCAL_IP:-<本机IP>}"

cat <<EOF

${GREEN}${BOLD}========== 部署完成 ==========${NC}

  Web UI         : ${BOLD}http://${LOCAL_IP}:8000${NC}
  J-Link 路径    : ${JLINK_PATH}

  常用命令：
    查看状态     : sudo systemctl status ${SERVICE_NAME}
    查看实时日志 : sudo journalctl -u ${SERVICE_NAME} -f
    重启服务     : sudo systemctl restart ${SERVICE_NAME}
    停止服务     : sudo systemctl stop ${SERVICE_NAME}
    禁用自启     : sudo systemctl disable ${SERVICE_NAME}

  下次开机会自动启动。如果浏览器打不开，先看 journalctl 排错。

EOF
