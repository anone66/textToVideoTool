"""SQLite WAL 数据库初始化与线程安全连接管理。"""

from __future__ import annotations

import sqlite3
import threading
from contextlib import contextmanager
from pathlib import Path
from typing import Iterator

SCHEMA_SQL = """
CREATE TABLE IF NOT EXISTS book (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    author          TEXT DEFAULT '',
    workflow_mode   TEXT NOT NULL DEFAULT 'auto',
    llm_profile_id  TEXT NOT NULL DEFAULT 'deepseek_default',
    fish_model      TEXT NOT NULL DEFAULT 's3-pro-free',
    bgm_mode        TEXT NOT NULL DEFAULT 'off',
    default_bgm_id  TEXT DEFAULT '',
    bgm_volume_db   REAL NOT NULL DEFAULT -18.0,
    export_dir      TEXT DEFAULT '',
    schema_version  INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chapters (
    id                 TEXT PRIMARY KEY,
    volume_name        TEXT DEFAULT '',
    chapter_index      INTEGER NOT NULL,
    title              TEXT NOT NULL,
    raw_text           TEXT NOT NULL,
    clean_text         TEXT NOT NULL,
    char_count         INTEGER NOT NULL DEFAULT 0,
    status             TEXT NOT NULL DEFAULT 'raw',
    summary            TEXT DEFAULT '',
    bgm_mode_override  TEXT DEFAULT '',
    bgm_track_override TEXT DEFAULT '',
    export_path        TEXT DEFAULT '',
    error_message      TEXT DEFAULT '',
    updated_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chapters_order ON chapters(chapter_index);

CREATE TABLE IF NOT EXISTS characters (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    aliases_json    TEXT NOT NULL DEFAULT '[]',
    gender          TEXT NOT NULL DEFAULT 'unknown',
    age_group       TEXT NOT NULL DEFAULT 'young',
    personality     TEXT DEFAULT '',
    speech_style    TEXT DEFAULT '',
    importance      TEXT NOT NULL DEFAULT 'minor',
    is_special      INTEGER NOT NULL DEFAULT 0,
    is_confirmed    INTEGER NOT NULL DEFAULT 1,
    color_hex       TEXT NOT NULL DEFAULT '#1A73E8'
);

CREATE TABLE IF NOT EXISTS voice_assignments (
    character_id      TEXT PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    reference_id      TEXT NOT NULL,
    voice_name        TEXT DEFAULT '',
    speed             REAL NOT NULL DEFAULT 1.0,
    volume_db         REAL NOT NULL DEFAULT 0.0,
    default_direction TEXT DEFAULT '',
    is_auto_assigned  INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS segments (
    id               TEXT PRIMARY KEY,
    chapter_id       TEXT NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    seq_order        INTEGER NOT NULL,
    seg_type         TEXT NOT NULL,
    speaker_id       TEXT NOT NULL REFERENCES characters(id),
    raw_text         TEXT NOT NULL,
    annotated_text   TEXT NOT NULL,
    emotion          TEXT DEFAULT '',
    direction        TEXT DEFAULT '',
    sfx_before       TEXT DEFAULT '',
    pause_after_ms   INTEGER NOT NULL DEFAULT 250,
    bgm_mood         TEXT DEFAULT '',
    polyphones_json  TEXT NOT NULL DEFAULT '[]',
    confidence       REAL NOT NULL DEFAULT 1.0,
    edited_by_user   INTEGER NOT NULL DEFAULT 0,
    validation_state TEXT NOT NULL DEFAULT 'ok'
);
CREATE INDEX IF NOT EXISTS idx_segments_chapter ON segments(chapter_id, seq_order);

CREATE TABLE IF NOT EXISTS clips (
    id              TEXT PRIMARY KEY,
    chapter_id      TEXT NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    segment_id      TEXT NOT NULL REFERENCES segments(id) ON DELETE CASCADE,
    rendered_text   TEXT NOT NULL,
    reference_id    TEXT NOT NULL,
    fish_model      TEXT NOT NULL,
    cache_key       TEXT NOT NULL,
    file_path       TEXT DEFAULT '',
    duration_sec    REAL DEFAULT 0.0,
    utf8_bytes      INTEGER NOT NULL DEFAULT 0,
    status          TEXT NOT NULL DEFAULT 'pending',
    retry_count     INTEGER NOT NULL DEFAULT 0,
    error_message   TEXT DEFAULT '',
    updated_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_clips_chapter_status ON clips(chapter_id, status);

CREATE TABLE IF NOT EXISTS dict_entries (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    key_text        TEXT NOT NULL UNIQUE,
    entry_type      TEXT NOT NULL DEFAULT 'phoneme',
    value_text      TEXT NOT NULL,
    note            TEXT DEFAULT ''
);

CREATE TABLE IF NOT EXISTS usage_logs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    provider        TEXT NOT NULL,
    model           TEXT NOT NULL,
    chapter_id      TEXT DEFAULT '',
    input_units     INTEGER NOT NULL DEFAULT 0,
    cached_units    INTEGER NOT NULL DEFAULT 0,
    output_units    INTEGER NOT NULL DEFAULT 0,
    estimated_cost  REAL NOT NULL DEFAULT 0.0,
    created_at      TEXT NOT NULL
);
"""


class ProjectDatabase:
    """管理单个项目的 SQLite WAL 数据库连接，支持多线程安全读写。"""

    def __init__(self, db_path: Path) -> None:
        self.db_path = db_path
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._write_lock = threading.RLock()
        self._init_schema()

    def _connect(self) -> sqlite3.Connection:
        conn = sqlite3.connect(str(self.db_path), timeout=15.0)
        conn.row_factory = sqlite3.Row
        conn.execute("PRAGMA journal_mode = WAL;")
        conn.execute("PRAGMA foreign_keys = ON;")
        conn.execute("PRAGMA busy_timeout = 5000;")
        return conn

    def _init_schema(self) -> None:
        with self.write_conn() as conn:
            conn.executescript(SCHEMA_SQL)

    @contextmanager
    def read_conn(self) -> Iterator[sqlite3.Connection]:
        conn = self._connect()
        try:
            yield conn
        finally:
            conn.close()

    @contextmanager
    def write_conn(self) -> Iterator[sqlite3.Connection]:
        with self._write_lock:
            conn = self._connect()
            try:
                yield conn
                conn.commit()
            except Exception:
                conn.rollback()
                raise
            finally:
                conn.close()
