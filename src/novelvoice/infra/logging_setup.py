"""脱敏日志初始化（按天滚动，保留 14 天，自动屏蔽 API Key / Bearer Token）。"""

from __future__ import annotations

import logging
import re
from logging.handlers import TimedRotatingFileHandler
from pathlib import Path
from typing import Callable

_SECRET_PATTERNS = [
    re.compile(r"(Bearer\s+)[A-Za-z0-9._\-]{6,}", re.IGNORECASE),
    re.compile(r"(sk-[A-Za-z0-9_\-]{8,})"),
    re.compile(r'("api_key"\s*:\s*")[^"]+(")', re.IGNORECASE),
    re.compile(r"(Authorization['\"]?\s*[:=]\s*['\"]?Bearer\s+)[^\s'\"]+", re.IGNORECASE),
]


def mask_sensitive_text(text: str, explicit_secrets: list[str] | None = None) -> str:
    masked = text
    if explicit_secrets:
        for secret in explicit_secrets:
            if secret and len(secret) >= 6:
                masked = masked.replace(secret, "***REDACTED***")
    masked = _SECRET_PATTERNS[0].sub(r"\1***REDACTED***", masked)
    masked = _SECRET_PATTERNS[1].sub("sk-***REDACTED***", masked)
    masked = _SECRET_PATTERNS[2].sub(r"\1***REDACTED***\2", masked)
    masked = _SECRET_PATTERNS[3].sub(r"\1***REDACTED***", masked)
    return masked


class SensitiveDataFilter(logging.Filter):
    def __init__(self, secret_provider: Callable[[], list[str]] | None = None) -> None:
        super().__init__()
        self._secret_provider = secret_provider

    def filter(self, record: logging.LogRecord) -> bool:
        secrets = self._secret_provider() if self._secret_provider else []
        try:
            rendered = record.getMessage()
        except Exception:
            rendered = str(record.msg)
        record.msg = mask_sensitive_text(rendered, secrets)
        record.args = ()
        return True


def setup_logging(
    logs_dir: Path,
    secret_provider: Callable[[], list[str]] | None = None,
    level: int = logging.INFO,
) -> logging.Logger:
    logs_dir.mkdir(parents=True, exist_ok=True)
    log_file = logs_dir / "novelvoice.log"

    root = logging.getLogger("novelvoice")
    root.setLevel(level)
    root.handlers.clear()
    root.propagate = False

    formatter = logging.Formatter(
        fmt="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
        datefmt="%Y-%m-%d %H:%M:%S",
    )
    mask_filter = SensitiveDataFilter(secret_provider)

    file_handler = TimedRotatingFileHandler(
        filename=str(log_file),
        when="midnight",
        interval=1,
        backupCount=14,
        encoding="utf-8",
    )
    file_handler.setFormatter(formatter)
    file_handler.addFilter(mask_filter)
    root.addHandler(file_handler)

    console_handler = logging.StreamHandler()
    console_handler.setFormatter(formatter)
    console_handler.addFilter(mask_filter)
    root.addHandler(console_handler)

    return root
