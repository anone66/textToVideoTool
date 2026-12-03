"""密钥安全存储：Windows 11 原生 DPAPI (crypt32.dll) + 非 Windows 开发态回退。"""

from __future__ import annotations

import base64
import ctypes
import json
import logging
import os
from pathlib import Path

logger = logging.getLogger(__name__)

_DPAPI_MAGIC = b"NVDPAPI1"
_DEV_MAGIC = b"NVDEV001"


class _DataBlob(ctypes.Structure):
    _fields_ = [
        ("cbData", ctypes.c_uint32),
        ("pbData", ctypes.POINTER(ctypes.c_char)),
    ]


def _dpapi_protect(plaintext: bytes) -> bytes:
    """使用 Windows DPAPI（当前用户范围）加密字节流，无需 pywin32。"""
    crypt32 = ctypes.windll.crypt32  # type: ignore[attr-defined]
    kernel32 = ctypes.windll.kernel32  # type: ignore[attr-defined]

    buf = ctypes.create_string_buffer(plaintext, len(plaintext))
    in_blob = _DataBlob(len(plaintext), buf)
    out_blob = _DataBlob()

    # CRYPTPROTECT_UI_FORBIDDEN = 0x01
    if not crypt32.CryptProtectData(
        ctypes.byref(in_blob),
        "NovelVoiceSecrets",
        None,
        None,
        None,
        0x01,
        ctypes.byref(out_blob),
    ):
        raise OSError("Windows DPAPI CryptProtectData 调用失败")

    try:
        return ctypes.string_at(out_blob.pbData, out_blob.cbData)
    finally:
        kernel32.LocalFree(out_blob.pbData)


def _dpapi_unprotect(ciphertext: bytes) -> bytes:
    crypt32 = ctypes.windll.crypt32  # type: ignore[attr-defined]
    kernel32 = ctypes.windll.kernel32  # type: ignore[attr-defined]

    buf = ctypes.create_string_buffer(ciphertext, len(ciphertext))
    in_blob = _DataBlob(len(ciphertext), buf)
    out_blob = _DataBlob()

    if not crypt32.CryptUnprotectData(
        ctypes.byref(in_blob),
        None,
        None,
        None,
        None,
        0x01,
        ctypes.byref(out_blob),
    ):
        raise OSError("Windows DPAPI 解密失败（可能更换了电脑或 Windows 用户）")

    try:
        return ctypes.string_at(out_blob.pbData, out_blob.cbData)
    finally:
        kernel32.LocalFree(out_blob.pbData)


class SecretStore:
    """加密保存与读取 API Key，对外屏蔽平台差异。"""

    def __init__(self, secrets_file: Path) -> None:
        self.secrets_file = secrets_file
        self._cache: dict[str, str] = {}
        self.decryption_failed: bool = False
        self._load()

    def _load(self) -> None:
        if not self.secrets_file.exists():
            self._cache = {}
            return
        raw = self.secrets_file.read_bytes()
        if not raw:
            self._cache = {}
            return
        try:
            if raw.startswith(_DPAPI_MAGIC):
                if os.name != "nt":
                    raise OSError("DPAPI 加密文件仅可在 Windows 同一用户下解密")
                decrypted = _dpapi_unprotect(raw[len(_DPAPI_MAGIC) :])
                self._cache = json.loads(decrypted.decode("utf-8"))
            elif raw.startswith(_DEV_MAGIC):
                decoded = base64.b64decode(raw[len(_DEV_MAGIC) :])
                self._cache = json.loads(decoded.decode("utf-8"))
            else:
                raise ValueError("未知的密钥文件格式")
        except Exception as exc:
            logger.warning("无法解密已有密钥文件，需要重新填写 API Key: %s", exc)
            self.decryption_failed = True
            self._cache = {}

    def _save(self) -> None:
        payload = json.dumps(self._cache, ensure_ascii=False).encode("utf-8")
        self.secrets_file.parent.mkdir(parents=True, exist_ok=True)
        if os.name == "nt":
            blob = _DPAPI_MAGIC + _dpapi_protect(payload)
        else:
            blob = _DEV_MAGIC + base64.b64encode(payload)
        tmp = self.secrets_file.with_suffix(".tmp")
        tmp.write_bytes(blob)
        if os.name != "nt":
            os.chmod(tmp, 0o600)
        tmp.replace(self.secrets_file)

    def get(self, name: str) -> str:
        return self._cache.get(name, "")

    def set(self, name: str, value: str) -> None:
        cleaned = value.strip()
        if cleaned:
            self._cache[name] = cleaned
        else:
            self._cache.pop(name, None)
        self.decryption_failed = False
        self._save()

    def delete(self, name: str) -> None:
        if name in self._cache:
            del self._cache[name]
            self._save()

    def has(self, name: str) -> bool:
        return bool(self._cache.get(name))

    def all_values_for_masking(self) -> list[str]:
        return [v for v in self._cache.values() if len(v) >= 6]
