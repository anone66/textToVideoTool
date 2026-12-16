"""Windows 11 免安装便携版（Nuitka standalone）一键打包脚本。

使用方式（在 Windows 11 环境中）：
    uv sync --extra build
    uv run python build/build_win.py --ffmpeg C:\\path\\to\\ffmpeg.exe

产出：
    dist/NovelVoice/NovelVoice.exe     （解压即用目录）
    dist/NovelVoice-win64-portable.zip （便携压缩包）
"""

from __future__ import annotations

import argparse
import hashlib
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC_DIR = ROOT / "src"
if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from novelvoice import __version__ as APP_VERSION  # noqa: E402

DIST_DIR = ROOT / "dist"
BUILD_OUT = DIST_DIR / "nuitka_build"
PORTABLE_DIR = DIST_DIR / "NovelVoice"


def _win_four_part_version(version: str) -> str:
    parts = [p for p in version.lstrip("vV").split(".") if p.isdigit()]
    while len(parts) < 4:
        parts.append("0")
    return ".".join(parts[:4])


def _configure_utf8_stdio() -> None:
    """在英文区域 Windows（如 GitHub Actions cp1252）中避免打印中文触发 UnicodeEncodeError。"""
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            try:
                stream.reconfigure(encoding="utf-8", errors="replace")
            except Exception:
                pass


def build_windows_portable(ffmpeg_path: Path | None, include_zip: bool = True) -> Path:
    _configure_utf8_stdio()
    if sys.platform != "win32":
        print("[提示] 当前非 Windows 平台，Nuitka 无法交叉编译 Windows exe。请在 Windows 11 或 GitHub Actions windows-latest 上运行本脚本。")
        raise SystemExit(1)

    BUILD_OUT.mkdir(parents=True, exist_ok=True)
    if PORTABLE_DIR.exists():
        shutil.rmtree(PORTABLE_DIR)

    entry = ROOT / "src" / "novelvoice" / "main.py"
    icon_file = ROOT / "resources" / "icons" / "app_logo.ico"
    win_ver = _win_four_part_version(APP_VERSION)
    cmd = [
        sys.executable,
        "-m",
        "nuitka",
        "--standalone",
        "--windows-console-mode=disable",
        "--enable-plugin=pyside6",
        # Nuitka 默认自动包含 sensible 插件族（platforms/styles/imageformats/iconengines/tls 等），此处追加 multimedia
        "--include-qt-plugins=multimedia",
        # 显式打包 socksio，确保自定义或系统 SOCKS5 代理在便携包中可用
        "--include-package=socksio",
        # 关闭 MSVC LTO 以大幅提速并提升 clcache 命中率，同时排除未使用的测试/重型模块
        "--lto=no",
        "--nofollow-import-to=pytest,_pytest,tkinter,PySide6.QtWebEngine,PySide6.Qt3DCore",
        f"--output-dir={BUILD_OUT}",
        "--output-filename=NovelVoice.exe",
        "--company-name=NovelVoice",
        "--product-name=NovelVoice Studio",
        f"--file-version={win_ver}",
        f"--product-version={win_ver}",
        "--assume-yes-for-downloads",
    ]
    if icon_file.is_file():
        cmd.append(f"--windows-icon-from-ico={icon_file}")
    cmd.append(str(entry))
    print("执行 Nuitka 打包命令：", " ".join(cmd))
    subprocess.run(cmd, check=True, cwd=str(ROOT))

    nuitka_dist = BUILD_OUT / "main.dist"
    if not nuitka_dist.is_dir():
        dist_candidates = [p for p in BUILD_OUT.glob("*.dist") if p.is_dir()]
        if dist_candidates:
            nuitka_dist = dist_candidates[0]
        else:
            raise FileNotFoundError(f"未找到 Nuitka 输出目录：{nuitka_dist}")

    shutil.copytree(nuitka_dist, PORTABLE_DIR)

    # 复制 resources 配置文件与提示词模板
    shutil.copytree(ROOT / "resources", PORTABLE_DIR / "resources", dirs_exist_ok=True)

    # 复制便携版内置 ffmpeg.exe（优先 --ffmpeg，其次项目 tools/ffmpeg.exe，再回退 PATH）
    tools_dir = PORTABLE_DIR / "tools"
    tools_dir.mkdir(parents=True, exist_ok=True)
    local_bundled = ROOT / "tools" / "ffmpeg.exe"
    resolved_ffmpeg = (
        ffmpeg_path
        or (local_bundled if local_bundled.is_file() else None)
        or (Path(shutil.which("ffmpeg")) if shutil.which("ffmpeg") else None)
    )
    if resolved_ffmpeg and resolved_ffmpeg.is_file():
        shutil.copy2(resolved_ffmpeg, tools_dir / "ffmpeg.exe")
        print(f"已内置 FFmpeg：{resolved_ffmpeg}")
    else:
        print("[警告] 未找到 ffmpeg.exe，便携包将在运行时尝试从系统 PATH 查找 ffmpeg。")

    # 预先创建便携 data 目录与空 BGM 目录
    (PORTABLE_DIR / "data" / "bgm").mkdir(parents=True, exist_ok=True)

    if not include_zip:
        return PORTABLE_DIR

    zip_path = DIST_DIR / "NovelVoice-win64-portable.zip"
    if zip_path.exists():
        zip_path.unlink()

    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for file in PORTABLE_DIR.rglob("*"):
            if file.is_file():
                arcname = Path("NovelVoice") / file.relative_to(PORTABLE_DIR)
                zf.write(file, arcname)

    sha256_hex = hashlib.sha256(zip_path.read_bytes()).hexdigest()
    sha_file = DIST_DIR / "NovelVoice-win64-portable.zip.sha256"
    sha_file.write_text(f"{sha256_hex}  {zip_path.name}\n", encoding="utf-8")

    size_mb = zip_path.stat().st_size / (1024 * 1024)
    print(f"打包完成：{zip_path}（{size_mb:.1f} MB，v{APP_VERSION}，SHA-256: {sha256_hex}）")
    return zip_path


def main() -> None:
    _configure_utf8_stdio()
    parser = argparse.ArgumentParser(description="构建 NovelVoice Studio Windows 11 免安装便携版")
    parser.add_argument("--ffmpeg", type=Path, default=None, help="ffmpeg.exe 本地路径（可选，不填则从 PATH 查找）")
    parser.add_argument("--no-zip", action="store_true", help="只输出便携目录，不压缩 zip")
    args = parser.parse_args()
    build_windows_portable(args.ffmpeg, include_zip=not args.no_zip)


if __name__ == "__main__":
    main()
