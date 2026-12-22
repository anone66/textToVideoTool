//! SQLite WAL 数据库初始化与多线程安全连接管理（8 表 Schema 与 v1.x 100% 兼容）。

use parking_lot::Mutex;
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

pub const SCHEMA_SQL: &str = r#"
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
    tts_script       TEXT DEFAULT '',
    vocal_intensity  TEXT DEFAULT '',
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

CREATE TABLE IF NOT EXISTS chapter_timelines (
    chapter_id       TEXT PRIMARY KEY REFERENCES chapters(id) ON DELETE CASCADE,
    duration_ms      INTEGER NOT NULL DEFAULT 0,
    entries_json     TEXT NOT NULL DEFAULT '[]',
    cues_json        TEXT NOT NULL DEFAULT '[]',
    audio_signature  TEXT DEFAULT '',
    updated_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS storyboard_shots (
    id                 TEXT PRIMARY KEY,
    chapter_id         TEXT NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    shot_index         INTEGER NOT NULL,
    scene_id           TEXT NOT NULL DEFAULT 'sc_001',
    segment_ids_json   TEXT NOT NULL DEFAULT '[]',
    start_ms           INTEGER NOT NULL DEFAULT 0,
    end_ms             INTEGER NOT NULL DEFAULT 0,
    location           TEXT DEFAULT '',
    time_weather       TEXT DEFAULT '',
    shot_type          TEXT DEFAULT '',
    character_ids_json TEXT NOT NULL DEFAULT '[]',
    visual_prompt      TEXT NOT NULL DEFAULT '',
    use_prev_scene_ref INTEGER NOT NULL DEFAULT 1,
    image_path         TEXT DEFAULT '',
    cache_key          TEXT DEFAULT '',
    status             TEXT NOT NULL DEFAULT 'pending',
    error_message      TEXT DEFAULT '',
    edited_by_user     INTEGER NOT NULL DEFAULT 0,
    updated_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_shots_chapter_order ON storyboard_shots(chapter_id, shot_index);
CREATE INDEX IF NOT EXISTS idx_clips_cache_key ON clips(cache_key);
CREATE INDEX IF NOT EXISTS idx_clips_segment_id ON clips(segment_id);
CREATE INDEX IF NOT EXISTS idx_segments_speaker ON segments(speaker_id);
CREATE INDEX IF NOT EXISTS idx_usage_logs_provider ON usage_logs(provider);
"#;

const CURRENT_DB_USER_VERSION: i32 = 4;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Message(String),
}

pub struct ProjectDatabase {
    pub db_path: PathBuf,
    writer: Option<Mutex<Connection>>,
    reader: Mutex<Connection>,
}

impl ProjectDatabase {
    fn open_writer_conn(db_path: &Path) -> Result<Connection, StorageError> {
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(Duration::from_secs(15))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -16000;",
        )?;
        Ok(conn)
    }

    fn open_reader_conn(db_path: &Path) -> Result<Connection, StorageError> {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(15))?;
        let _ = conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA cache_size = -8000;");
        Ok(conn)
    }

    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let db_path = db_path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut writer_conn = Self::open_writer_conn(&db_path)?;
        Self::init_schema_if_needed(&mut writer_conn)?;
        let reader_conn =
            Self::open_reader_conn(&db_path).or_else(|_| Self::open_writer_conn(&db_path))?;
        Ok(Self {
            db_path,
            writer: Some(Mutex::new(writer_conn)),
            reader: Mutex::new(reader_conn),
        })
    }

    pub fn open_readonly(db_path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let db_path = db_path.as_ref().to_path_buf();
        if !db_path.is_file() {
            return Err(StorageError::Message(format!(
                "找不到项目数据库: {}",
                db_path.display()
            )));
        }
        let reader_conn = Self::open_reader_conn(&db_path)?;
        Ok(Self {
            db_path,
            writer: None,
            reader: Mutex::new(reader_conn),
        })
    }

    fn init_schema_if_needed(conn: &mut Connection) -> Result<(), StorageError> {
        let current_ver: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if current_ver >= CURRENT_DB_USER_VERSION {
            return Ok(());
        }
        conn.execute_batch(SCHEMA_SQL)?;
        Self::run_migrations(conn)?;
        conn.execute_batch(&format!("PRAGMA user_version = {CURRENT_DB_USER_VERSION};"))?;
        Ok(())
    }

    fn ensure_column(
        conn: &Connection,
        table: &str,
        column: &str,
        definition: &str,
    ) -> Result<(), StorageError> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let exists = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name.eq_ignore_ascii_case(column));
        if !exists {
            conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                [],
            )?;
        }
        Ok(())
    }

    fn run_migrations(conn: &mut Connection) -> Result<(), StorageError> {
        // Book v2 visual columns
        for (col, def) in [
            ("enable_visual_pipeline", "INTEGER NOT NULL DEFAULT 0"),
            ("image_profile_id", "TEXT DEFAULT ''"),
            ("visual_style_preset", "TEXT NOT NULL DEFAULT 'chinese_anime'"),
            ("visual_style_prompt", "TEXT DEFAULT ''"),
            ("visual_negative_prompt", "TEXT DEFAULT ''"),
            ("aspect_ratio", "TEXT NOT NULL DEFAULT '16:9'"),
            ("shot_granularity", "TEXT NOT NULL DEFAULT 'on_demand'"),
            ("character_sheet_mode", "TEXT NOT NULL DEFAULT 'body_base'"),
        ] {
            Self::ensure_column(conn, "book", col, def)?;
        }

        // Chapters v2 subtitle & visual columns
        for (col, def) in [
            ("subtitle_srt_path", "TEXT DEFAULT ''"),
            ("subtitle_lrc_path", "TEXT DEFAULT ''"),
            ("timeline_path", "TEXT DEFAULT ''"),
            ("visual_status", "TEXT NOT NULL DEFAULT 'none'"),
        ] {
            Self::ensure_column(conn, "chapters", col, def)?;
        }

        // Characters v2 appearance & character sheet columns
        for (col, def) in [
            ("appearance_prompt", "TEXT DEFAULT ''"),
            ("ref_image_path", "TEXT DEFAULT ''"),
            ("ref_image_status", "TEXT NOT NULL DEFAULT 'none'"),
            ("ref_image_error", "TEXT DEFAULT ''"),
            ("ref_image_locked", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            Self::ensure_column(conn, "characters", col, def)?;
        }

        // Segments v2.1 expressive vocalization columns (叫喊/呻吟演绎脚本与发声动态强度)
        for (col, def) in [
            ("tts_script", "TEXT DEFAULT ''"),
            ("vocal_intensity", "TEXT DEFAULT ''"),
        ] {
            Self::ensure_column(conn, "segments", col, def)?;
        }

        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_clips_cache_key ON clips(cache_key);
             CREATE INDEX IF NOT EXISTS idx_clips_segment_id ON clips(segment_id);
             CREATE INDEX IF NOT EXISTS idx_segments_speaker ON segments(speaker_id);
             CREATE INDEX IF NOT EXISTS idx_usage_logs_provider ON usage_logs(provider);",
        )?;
        let _ = conn.execute("UPDATE book SET schema_version = 2 WHERE schema_version < 2", []);
        Ok(())
    }

    pub fn with_read<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&Connection) -> Result<T, StorageError>,
    {
        let conn = self.reader.lock();
        f(&conn)
    }

    pub fn with_write<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&mut Connection) -> Result<T, StorageError>,
    {
        if let Some(writer) = &self.writer {
            let mut conn = writer.lock();
            f(&mut conn)
        } else {
            let mut conn = Self::open_writer_conn(&self.db_path)?;
            f(&mut conn)
        }
    }
}
