#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "==> 检查 Ubuntu amd64 构建依赖..."
MISSING_PKGS=()
pkg-config --exists webkit2gtk-4.1 || MISSING_PKGS+=("libwebkit2gtk-4.1-dev")
pkg-config --exists gtk+-3.0 || MISSING_PKGS+=("libgtk-3-dev")
pkg-config --exists ayatana-appindicator3-0.1 || MISSING_PKGS+=("libayatana-appindicator3-dev")
pkg-config --exists librsvg-2.0 || MISSING_PKGS+=("librsvg2-dev")
command -v patchelf >/dev/null 2>&1 || MISSING_PKGS+=("patchelf")
command -v dpkg-deb >/dev/null 2>&1 || MISSING_PKGS+=("dpkg")

if [ "${#MISSING_PKGS[@]}" -gt 0 ]; then
  echo "缺少构建依赖：${MISSING_PKGS[*]}"
  echo "请先执行："
  echo "  sudo apt-get update && sudo apt-get install -y ${MISSING_PKGS[*]} build-essential xdg-utils"
  exit 1
fi

echo "==> 运行核心 Rust 测试..."
cargo test -- --nocapture

echo "==> 构建 Web 前端..."
(cd web && npm ci && npm run build)

echo "==> 构建 Tauri v2 Ubuntu amd64 .deb 安装包..."
if command -v cargo-tauri >/dev/null 2>&1; then
  cargo tauri build --bundles deb
else
  npx --yes @tauri-apps/cli@2 build --bundles deb
fi

VERSION="$(node -p "require('./src-tauri/tauri.conf.json').version")"
mkdir -p dist
DEB_SRC="$(find target/release/bundle/deb -maxdepth 1 -name "*_${VERSION}_amd64.deb" -print | head -n 1)"
if [ -z "$DEB_SRC" ]; then
  DEB_SRC="$(ls -t target/release/bundle/deb/*_amd64.deb 2>/dev/null | head -n 1 || true)"
fi
if [ -z "$DEB_SRC" ]; then
  echo "错误：未在 target/release/bundle/deb 找到 *_amd64.deb"
  exit 1
fi

DEB_NAME="NovelVoice-Studio_${VERSION}_amd64.deb"
DEB_OUT="dist/${DEB_NAME}"
cp -f "$DEB_SRC" "$DEB_OUT"

echo "==> 校验 .deb 包内容..."
CONTENTS="$(dpkg-deb --contents "$DEB_OUT")"
grep -qE '(^|[[:space:]./])usr/bin/NovelVoice([[:space:]]|$)' <<< "$CONTENTS"
grep -qF 'resources/config/fish_models.json' <<< "$CONTENTS"

(cd dist && sha256sum "$DEB_NAME" > "${DEB_NAME}.sha256")
echo "完成：$DEB_OUT ($(du -h "$DEB_OUT" | cut -f1))"
cat "${DEB_OUT}.sha256"
