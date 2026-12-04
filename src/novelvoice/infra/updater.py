"""无损数据便携版程序更新器（在线检查/下载 + 本地 ZIP 包离线更新）。

核心安全原则：
1. 无论在线更新还是本地 ZIP 包更新，严格保护并排除 `data/` 目录（项目库、DPAPI 密钥、
   config.json、音频缓存、本地背景音乐与日志 100% 保持原样）。
2. 防范 Zip Slip 路径穿越，并校验更新包内确实包含合法程序文件。
3. Windows 11 运行中无法覆盖正在执行的 .exe，因此采用「释放临时暂存目录 -> 启动后台
   robocopy /XD data 脚本等待进程退出 -> 替换程序文件 -> 自动重启 NovelVoice.exe」机制。
"""

from __future__ import annotations

import hashlib
import logging
import os
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

import httpx

from novelvoice.core.models import ProxySettings

logger = logging.getLogger(__name__)

_VERSION_PART_RE = re.compile(r"\d+")
_PROTECTED_TOP_DIRS = {"data"}


class UpdateError(Exception):
    """程序更新异常。"""


@dataclass
class UpdateInfo:
    current_version: str
    latest_version: str
    has_update: bool
    download_url: str = ""
    sha256: str = ""
    notes: str = ""
    html_url: str = ""


def parse_version(ver: str) -> tuple[int, ...]:
    nums = [int(x) for x in _VERSION_PART_RE.findall(ver or "")]
    return tuple(nums) if nums else (0,)


def is_newer_version(latest: str, current: str) -> bool:
    a = list(parse_version(latest))
    b = list(parse_version(current))
    width = max(len(a), len(b))
    a.extend([0] * (width - len(a)))
    b.extend([0] * (width - len(b)))
    return tuple(a) > tuple(b)


def _make_httpx_kwargs(proxy_settings: ProxySettings | None, transport: httpx.AsyncBaseTransport | None) -> dict[str, Any]:
    kwargs: dict[str, Any] = {
        "timeout": httpx.Timeout(connect=15.0, read=120.0, write=30.0, pool=15.0),
        "follow_redirects": True,
    }
    if proxy_settings is None or proxy_settings.mode == "system":
        kwargs["trust_env"] = True
    elif proxy_settings.mode == "none":
        kwargs["trust_env"] = False
    elif proxy_settings.mode == "custom":
        kwargs["trust_env"] = False
        proxy_url = (proxy_settings.fish_proxy or proxy_settings.llm_proxy or "").strip()
        if proxy_url:
            kwargs["proxy"] = proxy_url
    if transport is not None:
        kwargs["transport"] = transport
    return kwargs


async def check_remote_update(
    manifest_url: str,
    current_version: str,
    *,
    proxy_settings: ProxySettings | None = None,
    transport: httpx.AsyncBaseTransport | None = None,
) -> UpdateInfo:
    """检查远程更新清单（兼容自定义 JSON 清单与 GitHub Releases API latest）。"""
    url = manifest_url.strip()
    if not url:
        raise UpdateError("请先在设置中填写更新清单 URL（支持自定义 JSON 或 GitHub Releases API 地址）。")

    async with httpx.AsyncClient(**_make_httpx_kwargs(proxy_settings, transport)) as client:
        try:
            resp = await client.get(url, headers={"Accept": "application/json", "User-Agent": "NovelVoice-Updater"})
        except httpx.HTTPError as exc:
            raise UpdateError(f"连接更新服务器失败：{exc}") from exc

    if resp.status_code != 200:
        raise UpdateError(f"更新服务器返回错误（HTTP {resp.status_code}）：{resp.text[:200]}")

    try:
        data = resp.json()
    except Exception as exc:
        raise UpdateError(f"更新清单不是合法 JSON：{exc}") from exc

    # 兼容 GitHub Releases API 格式（tag_name + assets）
    if "tag_name" in data and "version" not in data:
        latest = str(data.get("tag_name") or "").lstrip("vV")
        download_url = ""
        for asset in data.get("assets") or []:
            if isinstance(asset, dict):
                name = str(asset.get("name") or "").lower()
                if name.endswith(".zip") and ("win" in name or "portable" in name or "novelvoice" in name):
                    download_url = str(asset.get("browser_download_url") or "")
                    break
        return UpdateInfo(
            current_version=current_version,
            latest_version=latest or current_version,
            has_update=is_newer_version(latest, current_version),
            download_url=download_url,
            notes=str(data.get("body") or "")[:1000],
            html_url=str(data.get("html_url") or ""),
        )

    # 标准自定义 JSON 清单格式
    latest = str(data.get("version") or "").lstrip("vV")
    if not latest:
        raise UpdateError("更新清单缺少 version 字段。")
    return UpdateInfo(
        current_version=current_version,
        latest_version=latest,
        has_update=is_newer_version(latest, current_version),
        download_url=str(data.get("download_url") or ""),
        sha256=str(data.get("sha256") or "").strip().lower(),
        notes=str(data.get("notes") or "")[:1000],
        html_url=str(data.get("html_url") or ""),
    )


async def download_update_package(
    download_url: str,
    dest_zip: Path,
    *,
    expected_sha256: str = "",
    proxy_settings: ProxySettings | None = None,
    on_progress: Callable[[int, int], None] | None = None,
    transport: httpx.AsyncBaseTransport | None = None,
) -> Path:
    """下载便携版更新 ZIP 包并可选校验 SHA-256。"""
    dest_zip.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = dest_zip.with_suffix(".zip.part")
    hasher = hashlib.sha256()

    async with httpx.AsyncClient(**_make_httpx_kwargs(proxy_settings, transport)) as client:
        try:
            async with client.stream("GET", download_url, headers={"User-Agent": "NovelVoice-Updater"}) as resp:
                if resp.status_code != 200:
                    raise UpdateError(f"下载更新包失败（HTTP {resp.status_code}）")
                total = int(resp.headers.get("Content-Length") or 0)
                downloaded = 0
                with tmp_path.open("wb") as fp:
                    async for chunk in resp.aiter_bytes(chunk_size=65536):
                        if not chunk:
                            continue
                        fp.write(chunk)
                        hasher.update(chunk)
                        downloaded += len(chunk)
                        if on_progress:
                            on_progress(downloaded, total)
        except httpx.HTTPError as exc:
            tmp_path.unlink(missing_ok=True)
            raise UpdateError(f"下载更新包网络中断：{exc}") from exc

    if expected_sha256:
        actual = hasher.hexdigest().lower()
        if actual != expected_sha256.lower():
            tmp_path.unlink(missing_ok=True)
            raise UpdateError(f"更新包 SHA-256 校验失败（期望 {expected_sha256[:12]}...，实际 {actual[:12]}...）")

    tmp_path.replace(dest_zip)
    return dest_zip


def stage_update_zip(zip_path: Path, staging_dir: Path) -> Path:
    """安全解压更新 ZIP 到暂存目录，剥离可能的 `data/`，并校验程序主体存在。"""
    if not zip_path.is_file():
        raise UpdateError(f"找不到更新包：{zip_path}")

    if staging_dir.exists():
        shutil.rmtree(staging_dir, ignore_errors=True)
    staging_dir.mkdir(parents=True, exist_ok=True)

    resolved_stage = staging_dir.resolve()
    try:
        with zipfile.ZipFile(zip_path, "r") as zf:
            for member in zf.infolist():
                # 防止 Zip Slip 路径穿越攻击
                target = (resolved_stage / member.filename).resolve()
                if not str(target).startswith(str(resolved_stage)):
                    raise UpdateError(f"更新包包含非法路径：{member.filename}")
                if member.is_dir():
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with zf.open(member, "r") as src, target.open("wb") as dst:
                        shutil.copyfileobj(src, dst)
    except zipfile.BadZipFile as exc:
        raise UpdateError("所选文件不是有效的 ZIP 更新压缩包。") from exc

    # 自动剥离单层外包目录（例如 NovelVoice/NovelVoice.exe -> NovelVoice/）
    entries = [p for p in resolved_stage.iterdir() if p.name != "__MACOSX"]
    content_root = entries[0] if len(entries) == 1 and entries[0].is_dir() else resolved_stage

    # 验证更新包有效性（必须包含 NovelVoice.exe 或源码包结构）
    has_exe = (content_root / "NovelVoice.exe").is_file()
    has_src = (content_root / "src" / "novelvoice").is_dir() or (content_root / "resources").is_dir()
    if not (has_exe or has_src):
        raise UpdateError("更新包结构无效：未找到 NovelVoice.exe 或程序资源目录，已终止更新以保护现有安装。")

    # 双重保险：提前删除暂存目录里的任何 data/，确保绝对不会覆盖用户数据
    for protected in _PROTECTED_TOP_DIRS:
        p_dir = content_root / protected
        if p_dir.exists():
            shutil.rmtree(p_dir, ignore_errors=True)

    return content_root


def apply_staged_update_in_place(staged_root: Path, app_root: Path) -> list[str]:
    """直接就地替换非 data/ 的程序文件（用于非锁文件平台及单元测试验证）。"""
    updated_items: list[str] = []
    app_root.mkdir(parents=True, exist_ok=True)
    for item in staged_root.iterdir():
        if item.name.lower() in _PROTECTED_TOP_DIRS:
            continue
        dst = app_root / item.name
        if item.is_dir():
            shutil.copytree(item, dst, dirs_exist_ok=True)
        else:
            shutil.copy2(item, dst)
        updated_items.append(item.name)
    return updated_items


def launch_windows_deferred_update(
    staged_root: Path,
    app_root: Path,
    *,
    current_pid: int | None = None,
    relaunch_exe: bool = True,
    execute: bool = True,
) -> Path:
    """生成并启动 Windows 后台无损更新脚本：等待主进程退出 -> robocopy /XD data -> 重启。"""
    pid = current_pid or os.getpid()
    script_path = Path(tempfile.gettempdir()) / f"novelvoice_update_{pid}.bat"
    exe_path = app_root / "NovelVoice.exe"
    stage_parent = (
        staged_root.parent
        if staged_root.parent.resolve() != Path(tempfile.gettempdir()).resolve()
        else staged_root
    )

    lines = [
        "@echo off",
        "chcp 65001 >nul",
        f"set PID={pid}",
        ":waitloop",
        'tasklist /FI "PID eq %PID%" 2>NUL | find /I "%PID%" >NUL',
        "if not errorlevel 1 (",
        "  ping -n 2 127.0.0.1 >NUL",
        "  goto waitloop",
        ")",
        f'robocopy "{staged_root}" "{app_root}" /E /XD data /R:3 /W:1 >NUL',
        f'rmdir /S /Q "{stage_parent}" 2>NUL',
    ]
    if relaunch_exe and exe_path.name:
        lines.append(f'if exist "{exe_path}" start "" "{exe_path}"')
    lines.append('del "%~f0" 2>NUL')

    script_path.write_text("\r\n".join(lines) + "\r\n", encoding="utf-8")

    if sys.platform == "win32" and execute:
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000) | getattr(
            subprocess, "DETACHED_PROCESS", 0x00000008
        )
        subprocess.Popen(
            ["cmd.exe", "/c", str(script_path)],
            creationflags=creationflags,
            close_fds=True,
        )
    return script_path


def apply_local_zip_update(
    zip_path: Path,
    app_root: Path,
    *,
    relaunch_exe: bool = True,
    force_in_place: bool = False,
) -> tuple[bool, str]:
    """应用本地便携 ZIP 更新包，返回 (是否需要退出重启程序, 提示文案)。"""
    stage_dir = Path(tempfile.mkdtemp(prefix="nv_update_stage_"))
    staged_root = stage_update_zip(zip_path, stage_dir)

    if sys.platform == "win32" and not force_in_place:
        launch_windows_deferred_update(staged_root, app_root, relaunch_exe=relaunch_exe)
        return True, "更新包已校验并准备就绪！程序将立即关闭，在保留全部 data/ 数据的前提下自动替换程序文件并重新启动。"

    # 非 Windows 环境（或开发/测试态）直接就地应用，严格跳过 data/
    items = apply_staged_update_in_place(staged_root, app_root)
    shutil.rmtree(stage_dir, ignore_errors=True)
    return False, f"已完成无损更新（已更新 {len(items)} 项程序文件，data/ 数据未受影响），重新启动软件后生效。"
