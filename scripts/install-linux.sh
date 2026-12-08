#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_SRC="${REPO_ROOT}/src-tauri/target/release/zettel-quick"

if [[ "${1:-}" == "--build" ]]; then
  (cd "${REPO_ROOT}" && npx tauri build --no-bundle)
fi

if [[ ! -x "${BIN_SRC}" ]]; then
  echo "未找到已编译的二进制文件: ${BIN_SRC}" >&2
  echo "请先运行: npx tauri build --no-bundle （或执行 $0 --build）" >&2
  exit 1
fi

BIN_DIR="${HOME}/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"
APP_DIR="${DATA_DIR}/applications"
HICOLOR_DIR="${DATA_DIR}/icons/hicolor"
ICON_SCALABLE_DIR="${HICOLOR_DIR}/scalable/apps"

mkdir -p "${BIN_DIR}" "${APP_DIR}" "${ICON_SCALABLE_DIR}"

install -m 755 "${BIN_SRC}" "${BIN_DIR}/zettel-quick"
if [[ -f "${REPO_ROOT}/src-tauri/icons/icon.svg" ]]; then
  install -m 644 "${REPO_ROOT}/src-tauri/icons/icon.svg" "${ICON_SCALABLE_DIR}/com.zettelquick.capture.svg"
fi
for size in 32 48 64 128 256 512; do
  icon_src="${REPO_ROOT}/src-tauri/icons/${size}x${size}.png"
  if [[ -f "${icon_src}" ]]; then
    icon_dir="${HICOLOR_DIR}/${size}x${size}/apps"
    mkdir -p "${icon_dir}"
    install -m 644 "${icon_src}" "${icon_dir}/com.zettelquick.capture.png"
  fi
done

cat > "${APP_DIR}/com.zettelquick.capture.desktop" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=ZettelQuick
GenericName=Zettelkasten Quick Capture
Comment=零摩擦 Zettelkasten 全局速记与双链捕获工具
Exec="${BIN_DIR}/zettel-quick" --show
Icon=com.zettelquick.capture
Terminal=false
Categories=Utility;Office;TextEditor;
StartupNotify=false
StartupWMClass=zettel-quick
Actions=Toggle;

[Desktop Action Toggle]
Name=呼出 / 隐藏卡片窗
Exec="${BIN_DIR}/zettel-quick" --toggle
EOF

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "${APP_DIR}" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${HICOLOR_DIR}" >/dev/null 2>&1 || true
elif command -v gtk4-update-icon-cache >/dev/null 2>&1; then
  gtk4-update-icon-cache -f -t "${HICOLOR_DIR}" >/dev/null 2>&1 || true
fi
CACHE_DIR="${XDG_CACHE_HOME:-${HOME}/.cache}"
rm -f "${CACHE_DIR}/icon-cache.kcache" 2>/dev/null || true
if command -v kbuildsycoca6 >/dev/null 2>&1; then
  kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
  kbuildsycoca5 --noincremental >/dev/null 2>&1 || true
fi

echo "已安装 ZettelQuick 至:"
echo "  - 可执行文件: ${BIN_DIR}/zettel-quick"
echo "  - 桌面入口:   ${APP_DIR}/com.zettelquick.capture.desktop"
echo ""
echo "Wayland 快捷键提示:"
echo "  1. 启动后程序会自动尝试通过 XDG GlobalShortcuts 门户注册快捷键（支持 KDE Plasma 6 / Hyprland 等）。"
echo "  2. 也可在桌面「系统设置 → 快捷键」中新增自定义命令：${BIN_DIR}/zettel-quick --toggle"
