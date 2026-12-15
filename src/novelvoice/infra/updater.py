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
_SHA256_RE = re.compile(r"\b([0-9a-fA-F]{64})\b")
_GITHUB_WEB_RE = re.compile(
    r"^https?://(?:www\.)?github\.com/([^/\s]+)/([^/\s]+?)(?:\.git)?(?:/releases(?:/(latest)|/tag/([^/\s?#]+))?)?/?(?:[?#].*)?$",
    re.IGNORECASE,
)
_PROTECTED_TOP_DIRS = {"data"}

DEFAULT_GITHUB_REPO = "anone66/textToVideoTool"
DEFAULT_UPDATE_MANIFEST_URL = f"https://api.github.com/repos/{DEFAULT_GITHUB_REPO}/releases/latest"
DEFAULT_RELEASES_PAGE_URL = f"https://github.com/{DEFAULT_GITHUB_REPO}/releases"


class UpdateError(Exception):
    """程序更新异常。"""


def normalize_update_url(manifest_url: str | None) -> str:
    """规范化更新清单地址：留空自动指向官方固定 GitHub 仓库，兼容直接粘贴 Releases 网页地址。"""
    url = (manifest_url or "").strip()
    if not url:
        return DEFAULT_UPDATE_MANIFEST_URL
    match = _GITHUB_WEB_RE.match(url)
    if match:
        owner, repo, _latest, tag = match.groups()
        if tag:
            return f"https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}"
        return f"https://api.github.com/repos/{owner}/{repo}/releases/latest"
    return url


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
    manifest_url: str = "",
    current_version: str = "0.0.0",
    *,
    proxy_settings: ProxySettings | None = None,
    transport: httpx.AsyncBaseTransport | None = None,
) -> UpdateInfo:
    """检查远程更新清单（默认固定官方 GitHub Releases，兼容 Releases 网页地址与自定义 JSON 清单）。"""
    url = normalize_update_url(manifest_url)
    headers = {
        "Accept": "application/vnd.github+json, application/json",
        "User-Agent": "NovelVoice-Updater",
    }

    async with httpx.AsyncClient(**_make_httpx_kwargs(proxy_settings, transport)) as client:
        try:
            resp = await client.get(url, headers=headers)
        except httpx.HTTPError as exc:
            raise UpdateError(f"连接更新服务器失败：{exc}") from exc

        # 若 /releases/latest 返回 404（例如仅有预发布版），回退查询最新一条 release
        if resp.status_code == 404 and url.rstrip("/").endswith("/releases/latest"):
            fallback_url = url.rstrip("/")[: -len("/latest")] + "?per_page=1"
            try:
                fb_resp = await client.get(fallback_url, headers=headers)
                if fb_resp.status_code == 200:
                    fb_data = fb_resp.json()
                    if isinstance(fb_data, list) and fb_data:
                        resp = fb_resp
                        data = fb_data[0]
                    else:
                        raise UpdateError("官方仓库暂未发布任何 Release 版本。")
                else:
                    raise UpdateError("官方仓库暂未发布正式 Release 版本，请稍后再试或导入本地更新包。")
            except UpdateError:
                raise
            except Exception as exc:
                raise UpdateError(f"查询 GitHub Releases 失败：{exc}") from exc
        else:
            if resp.status_code == 403:
                raise UpdateError("GitHub API 请求达到频率限制（HTTP 403），请稍后再试或从 Releases 页面下载便携包手动更新。")
            if resp.status_code != 200:
                raise UpdateError(f"更新服务器返回错误（HTTP {resp.status_code}）：{resp.text[:200]}")

            try:
                data = resp.json()
            except Exception as exc:
                raise UpdateError(f"更新清单不是合法 JSON：{exc}") from exc

            if isinstance(data, list):
                if not data:
                    raise UpdateError("更新清单为空，未找到可下载的发布版本。")
                data = data[0]

        if not isinstance(data, dict):
            raise UpdateError("更新清单格式无效：根节点必须是 JSON 对象。")

        # 兼容 GitHub Releases API 格式（tag_name + assets）
        if "tag_name" in data and "version" not in data:
            latest = str(data.get("tag_name") or "").lstrip("vV")
            download_url = ""
            selected_zip_name = ""
            fallback_zip_url = ""
            fallback_zip_name = ""
            sha_asset_url = ""
            assets = [a for a in (data.get("assets") or []) if isinstance(a, dict)]
            for asset in assets:
                raw_name = str(asset.get("name") or "")
                name = raw_name.lower()
                dl_url = str(asset.get("browser_download_url") or "")
                if not dl_url:
                    continue
                if name.endswith(".zip"):
                    if not fallback_zip_url:
                        fallback_zip_url = dl_url
                        fallback_zip_name = raw_name
                    if "win" in name or "portable" in name or "novelvoice" in name:
                        download_url = dl_url
                        selected_zip_name = raw_name
                        break
            if not download_url and fallback_zip_url:
                download_url = fallback_zip_url
                selected_zip_name = fallback_zip_name

            # 若存在配套 .sha256 校验文件，自动拉取用于下载完整性校验
            if selected_zip_name:
                target_sha_name = f"{selected_zip_name}.sha256".lower()
                for asset in assets:
                    if str(asset.get("name") or "").lower() == target_sha_name:
                        sha_asset_url = str(asset.get("browser_download_url") or "")
                        break
            sha256_hex = ""
            if sha_asset_url:
                try:
                    sha_resp = await client.get(sha_asset_url, headers={"User-Agent": "NovelVoice-Updater"})
                    if sha_resp.status_code == 200:
                        m = _SHA256_RE.search(sha_resp.text)
                        if m:
                            sha256_hex = m.group(1).lower()
                except Exception:
                    logger.debug("拉取远程 SHA-256 校验文件失败，跳过预校验")

            return UpdateInfo(
                current_version=current_version,
                latest_version=latest or current_version,
                has_update=is_newer_version(latest, current_version),
                download_url=download_url,
                sha256=sha256_hex,
                notes=str(data.get("body") or "")[:1000],
                html_url=str(data.get("html_url") or DEFAULT_RELEASES_PAGE_URL),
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


def _is_valid_program_root(root: Path) -> bool:
    return (
        (root / "NovelVoice.exe").is_file()
        or (root / "src" / "novelvoice").is_dir()
        or (root / "resources").is_dir()
    )


def _find_nested_update_zip(root: Path) -> Path | None:
    """查找 GitHub Actions Artifact 等双层压缩包内的实际更新 ZIP。"""
    candidates = [p for p in root.rglob("*.zip") if p.is_file() and "__MACOSX" not in p.parts]
    if not candidates:
        return None
    candidates.sort(
        key=lambda p: (
            0 if any(k in p.name.lower() for k in ("novelvoice", "portable", "win")) else 1,
            len(p.parts),
            p.name.lower(),
        )
    )
    return candidates[0]


def _verify_companion_sha256(zip_file: Path) -> None:
    """若同目录下存在配套 .sha256 文件，自动校验内层 ZIP 完整性。"""
    sha_file = zip_file.parent / f"{zip_file.name}.sha256"
    if not sha_file.is_file():
        return
    text = sha_file.read_text(encoding="utf-8", errors="ignore")
    m = _SHA256_RE.search(text)
    if not m:
        return
    expected = m.group(1).lower()
    hasher = hashlib.sha256()
    with zip_file.open("rb") as fp:
        for chunk in iter(lambda: fp.read(65536), b""):
            hasher.update(chunk)
    actual = hasher.hexdigest().lower()
    if actual != expected:
        raise UpdateError(f"更新包内层压缩包 SHA-256 校验失败（期望 {expected[:12]}...，实际 {actual[:12]}...）")


def stage_update_zip(zip_path: Path, staging_dir: Path, *, _depth: int = 0) -> Path:
    """安全解压更新 ZIP 到暂存目录（兼容 GitHub Actions 双层 Artifact ZIP），剥离 `data/` 并校验程序主体存在。"""
    if _depth > 2:
        raise UpdateError("更新包嵌套压缩层级过深，请确认所选 ZIP 文件为有效更新包。")
    if not zip_path.is_file():
        raise UpdateError(f"找不到更新包：{zip_path}")

    if staging_dir.exists():
        shutil.rmtree(staging_dir, ignore_errors=True)
    staging_dir.mkdir(parents=True, exist_ok=True)

    resolved_stage = staging_dir.resolve()
    try:
        with zipfile.ZipFile(zip_path, "r") as zf:
            for member in zf.infolist():
                normalized_name = member.filename.replace("\\", "/")
                if not normalized_name or normalized_name.startswith("/"):
                    raise UpdateError(f"更新包包含非法路径：{member.filename}")
                # 防止 Zip Slip 路径穿越攻击
                target = (resolved_stage / normalized_name).resolve()
                if not target.is_relative_to(resolved_stage):
                    raise UpdateError(f"更新包包含非法路径：{member.filename}")
                if member.is_dir() or normalized_name.endswith("/"):
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with zf.open(member, "r") as src, target.open("wb") as dst:
                        shutil.copyfileobj(src, dst)
    except zipfile.BadZipFile as exc:
        raise UpdateError("所选文件不是有效的 ZIP 更新压缩包。") from exc

    # 自动剥离多层单目录外包（例如 NovelVoice/NovelVoice.exe -> NovelVoice/）
    content_root = resolved_stage
    for _ in range(4):
        if _is_valid_program_root(content_root):
            break
        entries = [p for p in content_root.iterdir() if p.name != "__MACOSX"]
        if len(entries) == 1 and entries[0].is_dir():
            content_root = entries[0]
        else:
            break

    # 兼容 GitHub Actions Artifact 双层压缩包（外层 ZIP 内含 NovelVoice-win64-portable.zip + .sha256）
    if not _is_valid_program_root(content_root):
        nested_zip = _find_nested_update_zip(content_root)
        if nested_zip is not None:
            _verify_companion_sha256(nested_zip)
            inner_stage = resolved_stage / f"_inner_stage_{_depth + 1}"
            return stage_update_zip(nested_zip, inner_stage, _depth=_depth + 1)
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
    cleanup_dir: Path | None = None,
) -> Path:
    """生成并启动 Windows 后台无损更新脚本：等待主进程退出 -> robocopy /XD data -> 重启。"""
    pid = current_pid or os.getpid()
    script_path = Path(tempfile.gettempdir()) / f"novelvoice_update_{pid}.bat"
    exe_path = app_root / "NovelVoice.exe"
    if cleanup_dir is not None:
        stage_parent = cleanup_dir
    else:
        stage_parent = (
            staged_root.parent
            if staged_root.parent.resolve() != Path(tempfile.gettempdir()).resolve()
            else staged_root
        )

    src_arg = str(staged_root).rstrip("\\")
    dst_arg = str(app_root).rstrip("\\")
    cleanup_arg = str(stage_parent).rstrip("\\")

    lines = [
        "@echo off",
        "chcp 65001 >nul",
        f"set PID={pid}",
        ":waitloop",
        'tasklist /FI "PID eq %PID%" /NH 2>NUL | find /I "%PID%" >NUL',
        "if not errorlevel 1 (",
        "  ping -n 2 127.0.0.1 >NUL",
        "  goto waitloop",
        ")",
        "ping -n 2 127.0.0.1 >NUL",
        f'robocopy "{src_arg}" "{dst_arg}" /E /XD data /R:5 /W:1 >NUL',
        f'rmdir /S /Q "{cleanup_arg}" 2>NUL',
    ]
    if relaunch_exe and exe_path.name:
        lines.append(f'if exist "{exe_path}" start "" "{exe_path}"')
    lines.append('del "%~f0" 2>NUL')

    script_path.write_text("\r\n".join(lines) + "\r\n", encoding="utf-8")

    if sys.platform == "win32" and execute:
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000) | getattr(
            subprocess, "CREATE_NEW_PROCESS_GROUP", 0x00000200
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
    try:
        staged_root = stage_update_zip(zip_path, stage_dir)
    except Exception:
        shutil.rmtree(stage_dir, ignore_errors=True)
        raise

    if sys.platform == "win32" and not force_in_place:
        launch_windows_deferred_update(
            staged_root,
            app_root,
            relaunch_exe=relaunch_exe,
            cleanup_dir=stage_dir,
        )
        return True, "更新包已校验并准备就绪！程序将立即关闭，在保留全部 data/ 数据的前提下自动替换程序文件并重新启动。"

    # 非 Windows 环境（或开发/测试态）直接就地应用，严格跳过 data/
    try:
        items = apply_staged_update_in_place(staged_root, app_root)
    finally:
        shutil.rmtree(stage_dir, ignore_errors=True)
    return False, f"已完成无损更新（已更新 {len(items)} 项程序文件，data/ 数据未受影响），重新启动软件后生效。"
