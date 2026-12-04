"""便携目录探测、资源定位与 FFmpeg 路径解析。"""

from __future__ import annotations

import os
import shutil
import sys
from dataclasses import dataclass
from pathlib import Path


def _is_writable_dir(path: Path) -> bool:
    try:
        path.mkdir(parents=True, exist_ok=True)
        probe = path / ".write_probe"
        probe.write_text("ok", encoding="utf-8")
        probe.unlink(missing_ok=True)
        return True
    except OSError:
        return False


def _detect_app_root() -> Path:
    """定位程序根目录（兼容 Nuitka/PyInstaller 打包态与源码开发态）。"""
    if getattr(sys, "frozen", False) or "__compiled__" in globals():
        return Path(sys.executable).resolve().parent
    # 源码模式：src/novelvoice/infra/paths.py -> 上溯 4 层到仓库根
    return Path(__file__).resolve().parents[3]


@dataclass(frozen=True)
class PortablePaths:
    app_root: Path
    resources_dir: Path
    data_dir: Path
    is_portable_mode: bool

    @property
    def config_file(self) -> Path:
        return self.data_dir / "config.json"

    @property
    def secrets_file(self) -> Path:
        return self.data_dir / "secrets.bin"

    @property
    def voices_file(self) -> Path:
        return self.data_dir / "voices.json"

    @property
    def global_dict_file(self) -> Path:
        return self.data_dir / "global_dict.json"

    @property
    def bgm_dir(self) -> Path:
        return self.data_dir / "bgm"

    @property
    def bgm_index_file(self) -> Path:
        return self.bgm_dir / "bgm_index.json"

    @property
    def prompts_dir(self) -> Path:
        return self.data_dir / "prompts"

    @property
    def logs_dir(self) -> Path:
        return self.data_dir / "logs"

    @property
    def projects_dir(self) -> Path:
        return self.data_dir / "projects"

    def project_dir(self, project_id: str) -> Path:
        return self.projects_dir / project_id

    def ensure_dirs(self) -> None:
        for d in (
            self.data_dir,
            self.bgm_dir,
            self.prompts_dir,
            self.logs_dir,
            self.projects_dir,
        ):
            d.mkdir(parents=True, exist_ok=True)

    def resolve_ffmpeg(self) -> str | None:
        """优先查找当前平台匹配的内置 tools/ffmpeg(.exe)，否则回退到系统 PATH。"""
        if sys.platform == "win32":
            cand = self.app_root / "tools" / "ffmpeg.exe"
            if cand.is_file():
                return str(cand)
        else:
            cand = self.app_root / "tools" / "ffmpeg"
            if cand.is_file():
                return str(cand)
        return shutil.which("ffmpeg")

    def resolve_ffprobe(self) -> str | None:
        if sys.platform == "win32":
            cand = self.app_root / "tools" / "ffprobe.exe"
            if cand.is_file():
                return str(cand)
        else:
            cand = self.app_root / "tools" / "ffprobe"
            if cand.is_file():
                return str(cand)
        return shutil.which("ffprobe")


def resolve_paths(base_dir: Path | None = None, force_data_dir: Path | None = None) -> PortablePaths:
    app_root = (base_dir or _detect_app_root()).resolve()
    resources_dir = app_root / "resources"

    if force_data_dir is not None:
        data_dir = force_data_dir.resolve()
        data_dir.mkdir(parents=True, exist_ok=True)
        paths = PortablePaths(app_root=app_root, resources_dir=resources_dir, data_dir=data_dir, is_portable_mode=True)
        paths.ensure_dirs()
        return paths

    portable_data = app_root / "data"
    if _is_writable_dir(portable_data):
        paths = PortablePaths(
            app_root=app_root,
            resources_dir=resources_dir,
            data_dir=portable_data,
            is_portable_mode=True,
        )
    else:
        if os.name == "nt":
            fallback_root = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local"))
        else:
            fallback_root = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share"))
        fallback_data = fallback_root / "NovelVoice" / "data"
        paths = PortablePaths(
            app_root=app_root,
            resources_dir=resources_dir,
            data_dir=fallback_data,
            is_portable_mode=False,
        )

    paths.ensure_dirs()
    return paths
