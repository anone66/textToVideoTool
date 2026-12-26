//! 项目级 SQLite 仓储（全部 8 表 CRUD）与全局项目管理器。

use novelvoice_domain::{
    AgeGroup, BgmMode, Book, Chapter, ChapterStatus, ChapterTimeline, Character, Clip, ClipStatus,
    DictEntry, Gender, PolyphoneItem, ProjectSummary, Segment, SegmentType, ShotGranularity,
    ShotStatus, StoryboardShot, SubtitleCue, TimelineEntry, UsageLog, ValidationState,
    VoiceAssignment, WorkflowMode, utc_now_iso,
};
use novelvoice_infra::PortablePaths;
use rusqlite::{OptionalExtension, Row, params};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::str::FromStr;

use crate::database::{ProjectDatabase, StorageError};

pub const ROLE_PALETTE: &[&str] = &[
    "#1967D2", "#188038", "#D93025", "#E37400", "#8430CE",
    "#007B83", "#C2185B", "#3949AB", "#558B2F", "#6D4C41",
];

pub fn pick_role_color(name: &str) -> String {
    let sum: usize = name.chars().map(|ch| ch as usize).sum();
    ROLE_PALETTE[sum % ROLE_PALETTE.len()].to_string()
}

pub fn builtin_special_characters() -> Vec<Character> {
    vec![
        Character {
            id: "narrator".to_string(),
            name: "旁白".to_string(),
            aliases: vec!["narrator".to_string(), "叙述者".to_string()],
            gender: Gender::Unknown,
            age_group: AgeGroup::Young,
            personality: "沉稳客观".to_string(),
            speech_style: "流畅自然的故事讲述者".to_string(),
            importance: "special".to_string(),
            is_special: true,
            is_confirmed: true,
            color_hex: "#1A73E8".to_string(),
            ..Default::default()
        },
        Character {
            id: "unknown_male".to_string(),
            name: "未知男声".to_string(),
            aliases: vec!["unknown_male".to_string(), "男路人".to_string()],
            gender: Gender::Male,
            age_group: AgeGroup::Young,
            importance: "special".to_string(),
            is_special: true,
            is_confirmed: true,
            color_hex: "#00897B".to_string(),
            ..Default::default()
        },
        Character {
            id: "unknown_female".to_string(),
            name: "未知女声".to_string(),
            aliases: vec!["unknown_female".to_string(), "女路人".to_string()],
            gender: Gender::Female,
            age_group: AgeGroup::Young,
            importance: "special".to_string(),
            is_special: true,
            is_confirmed: true,
            color_hex: "#E91E63".to_string(),
            ..Default::default()
        },
        Character {
            id: "unknown".to_string(),
            name: "未知角色".to_string(),
            aliases: vec!["unknown".to_string(), "未知".to_string()],
            gender: Gender::Unknown,
            age_group: AgeGroup::Young,
            importance: "special".to_string(),
            is_special: true,
            is_confirmed: true,
            color_hex: "#5F6368".to_string(),
            ..Default::default()
        },
        Character {
            id: "crowd".to_string(),
            name: "群众/众人".to_string(),
            aliases: vec!["crowd".to_string(), "众人".to_string(), "群众".to_string()],
            gender: Gender::Unknown,
            age_group: AgeGroup::Young,
            importance: "special".to_string(),
            is_special: true,
            is_confirmed: true,
            color_hex: "#795548".to_string(),
            ..Default::default()
        },
        Character {
            id: "system".to_string(),
            name: "系统提示音".to_string(),
            aliases: vec!["system".to_string(), "系统".to_string(), "机械音".to_string()],
            gender: Gender::Unknown,
            age_group: AgeGroup::Young,
            speech_style: "平稳冷淡的提示音".to_string(),
            importance: "special".to_string(),
            is_special: true,
            is_confirmed: true,
            color_hex: "#7B1FA2".to_string(),
            ..Default::default()
        },
    ]
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct UsageSummary {
    pub input_units: f64,
    pub cached_units: f64,
    pub output_units: f64,
    pub estimated_cost: f64,
}

pub struct ProjectRepository {
    pub db: ProjectDatabase,
}

impl ProjectRepository {
    pub fn new(db: ProjectDatabase) -> Self {
        Self { db }
    }

    // ---------- Book ----------

    pub fn save_book(&self, book: &mut Book) -> Result<(), StorageError> {
        book.updated_at = utc_now_iso();
        if book.schema_version < 2 {
            book.schema_version = 2;
        }
        self.db.with_write(|conn| {
            conn.execute(
                r#"
                INSERT INTO book (
                    id, title, author, workflow_mode, llm_profile_id, fish_model,
                    bgm_mode, default_bgm_id, bgm_volume_db, export_dir,
                    enable_visual_pipeline, image_profile_id, visual_style_preset,
                    visual_style_prompt, visual_negative_prompt, aspect_ratio, shot_granularity,
                    character_sheet_mode, schema_version, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
                ON CONFLICT(id) DO UPDATE SET
                    title=excluded.title,
                    author=excluded.author,
                    workflow_mode=excluded.workflow_mode,
                    llm_profile_id=excluded.llm_profile_id,
                    fish_model=excluded.fish_model,
                    bgm_mode=excluded.bgm_mode,
                    default_bgm_id=excluded.default_bgm_id,
                    bgm_volume_db=excluded.bgm_volume_db,
                    export_dir=excluded.export_dir,
                    enable_visual_pipeline=excluded.enable_visual_pipeline,
                    image_profile_id=excluded.image_profile_id,
                    visual_style_preset=excluded.visual_style_preset,
                    visual_style_prompt=excluded.visual_style_prompt,
                    visual_negative_prompt=excluded.visual_negative_prompt,
                    aspect_ratio=excluded.aspect_ratio,
                    shot_granularity=excluded.shot_granularity,
                    character_sheet_mode=excluded.character_sheet_mode,
                    schema_version=excluded.schema_version,
                    updated_at=excluded.updated_at
                "#,
                params![
                    book.id,
                    book.title,
                    book.author,
                    book.workflow_mode.as_str(),
                    book.llm_profile_id,
                    book.fish_model,
                    book.bgm_mode.as_str(),
                    book.default_bgm_id,
                    book.bgm_volume_db,
                    book.export_dir,
                    book.enable_visual_pipeline as i32,
                    book.image_profile_id,
                    book.visual_style_preset,
                    book.visual_style_prompt,
                    book.visual_negative_prompt,
                    book.aspect_ratio,
                    book.shot_granularity.as_str(),
                    if book.character_sheet_mode.trim().is_empty() {
                        "body_base"
                    } else {
                        book.character_sheet_mode.trim()
                    },
                    book.schema_version,
                    book.created_at,
                    book.updated_at,
                ],
            )?;
            Ok(())
        })
    }

    pub fn get_book(&self) -> Result<Option<Book>, StorageError> {
        self.db.with_read(|conn| {
            conn.query_row("SELECT * FROM book LIMIT 1", [], |row| {
                let wf_str: String = row.get("workflow_mode")?;
                let bgm_str: String = row.get("bgm_mode")?;
                let gran_str: String = row
                    .get::<_, Option<String>>("shot_granularity")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "on_demand".to_string());
                Ok(Book {
                    id: row.get("id")?,
                    title: row.get("title")?,
                    author: row.get::<_, Option<String>>("author")?.unwrap_or_default(),
                    workflow_mode: WorkflowMode::from_str(&wf_str).unwrap_or_default(),
                    llm_profile_id: row.get("llm_profile_id")?,
                    fish_model: row.get("fish_model")?,
                    bgm_mode: BgmMode::from_str(&bgm_str).unwrap_or_default(),
                    default_bgm_id: row.get::<_, Option<String>>("default_bgm_id")?.unwrap_or_default(),
                    bgm_volume_db: row.get("bgm_volume_db")?,
                    export_dir: row.get::<_, Option<String>>("export_dir")?.unwrap_or_default(),
                    enable_visual_pipeline: row
                        .get::<_, Option<i32>>("enable_visual_pipeline")
                        .ok()
                        .flatten()
                        .unwrap_or(0)
                        != 0,
                    image_profile_id: row
                        .get::<_, Option<String>>("image_profile_id")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    visual_style_preset: row
                        .get::<_, Option<String>>("visual_style_preset")
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "chinese_anime".to_string()),
                    visual_style_prompt: row
                        .get::<_, Option<String>>("visual_style_prompt")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    visual_negative_prompt: row
                        .get::<_, Option<String>>("visual_negative_prompt")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    aspect_ratio: row
                        .get::<_, Option<String>>("aspect_ratio")
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "16:9".to_string()),
                    shot_granularity: ShotGranularity::from_str(&gran_str).unwrap_or_default(),
                    character_sheet_mode: row
                        .get::<_, Option<String>>("character_sheet_mode")
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "body_base".to_string()),
                    schema_version: row.get("schema_version")?,
                    created_at: row.get("created_at")?,
                    updated_at: row.get("updated_at")?,
                })
            })
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn ensure_special_characters(&self) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT OR IGNORE INTO characters (
                        id, name, aliases_json, gender, age_group, personality,
                        speech_style, importance, is_special, is_confirmed, color_hex,
                        appearance_prompt, ref_image_path, ref_image_status, ref_image_error, ref_image_locked
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                )?;
                for ch in builtin_special_characters() {
                    let aliases_json =
                        serde_json::to_string(&ch.aliases).unwrap_or_else(|_| "[]".to_string());
                    let color = if ch.color_hex.is_empty() {
                        pick_role_color(&ch.name)
                    } else {
                        ch.color_hex.clone()
                    };
                    let ref_status = if ch.ref_image_status.is_empty() {
                        "none"
                    } else {
                        ch.ref_image_status.as_str()
                    };
                    stmt.execute(params![
                        ch.id,
                        ch.name,
                        aliases_json,
                        ch.gender.as_str(),
                        ch.age_group.as_str(),
                        ch.personality,
                        ch.speech_style,
                        ch.importance,
                        ch.is_special as i32,
                        ch.is_confirmed as i32,
                        color,
                        ch.appearance_prompt,
                        ch.ref_image_path,
                        ref_status,
                        ch.ref_image_error,
                        ch.ref_image_locked as i32,
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    // ---------- Chapters ----------

    fn row_to_chapter(row: &Row<'_>) -> rusqlite::Result<Chapter> {
        let status_str: String = row.get("status")?;
        Ok(Chapter {
            id: row.get("id")?,
            volume_name: row.get::<_, Option<String>>("volume_name")?.unwrap_or_default(),
            chapter_index: row.get("chapter_index")?,
            title: row.get("title")?,
            raw_text: row.get("raw_text")?,
            clean_text: row.get("clean_text")?,
            char_count: row.get("char_count")?,
            status: ChapterStatus::from_str(&status_str).unwrap_or_default(),
            summary: row.get::<_, Option<String>>("summary")?.unwrap_or_default(),
            bgm_mode_override: row
                .get::<_, Option<String>>("bgm_mode_override")?
                .unwrap_or_default(),
            bgm_track_override: row
                .get::<_, Option<String>>("bgm_track_override")?
                .unwrap_or_default(),
            export_path: row.get::<_, Option<String>>("export_path")?.unwrap_or_default(),
            subtitle_srt_path: row
                .get::<_, Option<String>>("subtitle_srt_path")
                .ok()
                .flatten()
                .unwrap_or_default(),
            subtitle_lrc_path: row
                .get::<_, Option<String>>("subtitle_lrc_path")
                .ok()
                .flatten()
                .unwrap_or_default(),
            timeline_path: row
                .get::<_, Option<String>>("timeline_path")
                .ok()
                .flatten()
                .unwrap_or_default(),
            visual_status: row
                .get::<_, Option<String>>("visual_status")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "none".to_string()),
            error_message: row.get::<_, Option<String>>("error_message")?.unwrap_or_default(),
            updated_at: row.get("updated_at")?,
        })
    }

    pub fn upsert_chapters(&self, chapters: &[Chapter]) -> Result<(), StorageError> {
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    r#"
                    INSERT INTO chapters (
                        id, volume_name, chapter_index, title, raw_text, clean_text,
                        char_count, status, summary, bgm_mode_override, bgm_track_override,
                        export_path, subtitle_srt_path, subtitle_lrc_path, timeline_path,
                        visual_status, error_message, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                    ON CONFLICT(id) DO UPDATE SET
                        volume_name=excluded.volume_name,
                        chapter_index=excluded.chapter_index,
                        title=excluded.title,
                        raw_text=excluded.raw_text,
                        clean_text=excluded.clean_text,
                        char_count=excluded.char_count,
                        status=excluded.status,
                        summary=excluded.summary,
                        bgm_mode_override=excluded.bgm_mode_override,
                        bgm_track_override=excluded.bgm_track_override,
                        export_path=excluded.export_path,
                        subtitle_srt_path=excluded.subtitle_srt_path,
                        subtitle_lrc_path=excluded.subtitle_lrc_path,
                        timeline_path=excluded.timeline_path,
                        visual_status=excluded.visual_status,
                        error_message=excluded.error_message,
                        updated_at=excluded.updated_at
                    "#,
                )?;
                for c in chapters {
                    let count = if c.char_count > 0 {
                        c.char_count
                    } else if !c.clean_text.is_empty() {
                        c.clean_text.chars().count() as i32
                    } else {
                        c.raw_text.chars().count() as i32
                    };
                    let vis_status = if c.visual_status.is_empty() {
                        "none"
                    } else {
                        c.visual_status.as_str()
                    };
                    stmt.execute(params![
                        c.id,
                        c.volume_name,
                        c.chapter_index,
                        c.title,
                        c.raw_text,
                        c.clean_text,
                        count,
                        c.status.as_str(),
                        c.summary,
                        c.bgm_mode_override,
                        c.bgm_track_override,
                        c.export_path,
                        c.subtitle_srt_path,
                        c.subtitle_lrc_path,
                        c.timeline_path,
                        vis_status,
                        c.error_message,
                        now,
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn list_chapters(&self) -> Result<Vec<Chapter>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt =
                conn.prepare("SELECT * FROM chapters ORDER BY chapter_index ASC")?;
            let rows = stmt.query_map([], Self::row_to_chapter)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
        })
    }

    pub fn get_chapter(&self, chapter_id: &str) -> Result<Option<Chapter>, StorageError> {
        self.db.with_read(|conn| {
            conn.query_row(
                "SELECT * FROM chapters WHERE id = ?1",
                params![chapter_id],
                Self::row_to_chapter,
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn update_chapter_status(
        &self,
        chapter_id: &str,
        status: ChapterStatus,
        error_message: Option<&str>,
        summary: Option<&str>,
        export_path: Option<&str>,
    ) -> Result<(), StorageError> {
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            conn.execute(
                "UPDATE chapters
                 SET status = ?1,
                     updated_at = ?2,
                     error_message = COALESCE(?3, error_message),
                     summary = COALESCE(?4, summary),
                     export_path = COALESCE(?5, export_path)
                 WHERE id = ?6",
                params![
                    status.as_str(),
                    now,
                    error_message,
                    summary,
                    export_path,
                    chapter_id
                ],
            )?;
            Ok(())
        })
    }

    pub fn update_chapter_outputs(
        &self,
        chapter_id: &str,
        subtitle_srt_path: Option<&str>,
        subtitle_lrc_path: Option<&str>,
        timeline_path: Option<&str>,
        visual_status: Option<&str>,
    ) -> Result<(), StorageError> {
        if subtitle_srt_path.is_none()
            && subtitle_lrc_path.is_none()
            && timeline_path.is_none()
            && visual_status.is_none()
        {
            return Ok(());
        }
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            conn.execute(
                "UPDATE chapters
                 SET subtitle_srt_path = COALESCE(?1, subtitle_srt_path),
                     subtitle_lrc_path = COALESCE(?2, subtitle_lrc_path),
                     timeline_path = COALESCE(?3, timeline_path),
                     visual_status = COALESCE(?4, visual_status),
                     updated_at = ?5
                 WHERE id = ?6",
                params![
                    subtitle_srt_path,
                    subtitle_lrc_path,
                    timeline_path,
                    visual_status,
                    now,
                    chapter_id
                ],
            )?;
            Ok(())
        })
    }

    pub fn delete_chapter(&self, chapter_id: &str) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            conn.execute("DELETE FROM chapters WHERE id = ?1", params![chapter_id])?;
            Ok(())
        })
    }

    /// 轻量聚合统计章节总数、已完成章数与总字数（避免加载全部章节正文字段）。
    pub fn summarize_chapter_stats(&self) -> Result<(usize, usize, i64), StorageError> {
        self.db.with_read(|conn| {
            let (total, done, chars): (i64, i64, i64) = conn.query_row(
                "SELECT COUNT(*),
                        COALESCE(SUM(CASE WHEN status = 'done' THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(char_count), 0)
                 FROM chapters",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            Ok((total.max(0) as usize, done.max(0) as usize, chars))
        })
    }

    /// 重置单个章节用于完全重新处理：返回 (仅被本章节引用的 (cache_key, file_path), 旧导出路径)。
    pub fn reset_chapter_for_reprocess(
        &self,
        chapter_id: &str,
    ) -> Result<(Vec<(String, String)>, String), StorageError> {
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            let tx = conn.transaction()?;
            let old_export_path: String = tx
                .query_row(
                    "SELECT export_path FROM chapters WHERE id = ?1",
                    params![chapter_id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten()
                .unwrap_or_default();

            let candidates: Vec<(String, String)> = {
                let mut stmt = tx.prepare(
                    r#"
                    SELECT cache_key, file_path
                    FROM clips
                    WHERE chapter_id = ?1 AND cache_key != '' AND cache_key NOT LIKE 'merged:%'
                    "#,
                )?;
                let rows = stmt.query_map(params![chapter_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                rows.collect::<Result<Vec<_>, _>>()?
            };

            tx.execute("DELETE FROM clips WHERE chapter_id = ?1", params![chapter_id])?;
            tx.execute("DELETE FROM segments WHERE chapter_id = ?1", params![chapter_id])?;
            let _ = tx.execute(
                "DELETE FROM chapter_timelines WHERE chapter_id = ?1",
                params![chapter_id],
            );
            let _ = tx.execute(
                "DELETE FROM storyboard_shots WHERE chapter_id = ?1",
                params![chapter_id],
            );
            tx.execute(
                r#"
                UPDATE chapters
                SET status = ?1, summary = '', export_path = '',
                    subtitle_srt_path = '', subtitle_lrc_path = '', timeline_path = '',
                    visual_status = 'none', error_message = '', updated_at = ?2
                WHERE id = ?3
                "#,
                params![ChapterStatus::Raw.as_str(), now, chapter_id],
            )?;

            let mut still_used = HashSet::new();
            let unique_keys: Vec<String> = candidates
                .iter()
                .map(|(k, _)| k.clone())
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();

            for chunk in unique_keys.chunks(400) {
                let placeholders = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT DISTINCT cache_key FROM clips WHERE cache_key IN ({placeholders})"
                );
                let mut stmt = tx.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                    r.get::<_, String>(0)
                })?;
                for key in rows {
                    still_used.insert(key?);
                }
            }

            tx.commit()?;

            let unreferenced = candidates
                .into_iter()
                .filter(|(k, _)| !still_used.contains(k))
                .collect();
            Ok((unreferenced, old_export_path))
        })
    }

    // ---------- Characters ----------

    fn row_to_character(row: &Row<'_>) -> rusqlite::Result<Character> {
        let aliases_str: String = row.get::<_, Option<String>>("aliases_json")?.unwrap_or_else(|| "[]".into());
        let aliases: Vec<String> = serde_json::from_str(&aliases_str).unwrap_or_default();
        let gender_str: String = row.get("gender")?;
        let age_str: String = row.get("age_group")?;
        Ok(Character {
            id: row.get("id")?,
            name: row.get("name")?,
            aliases,
            gender: Gender::from_str(&gender_str).unwrap_or_default(),
            age_group: AgeGroup::from_str(&age_str).unwrap_or_default(),
            personality: row.get::<_, Option<String>>("personality")?.unwrap_or_default(),
            speech_style: row.get::<_, Option<String>>("speech_style")?.unwrap_or_default(),
            importance: row.get("importance")?,
            is_special: row.get::<_, i32>("is_special")? != 0,
            is_confirmed: row.get::<_, i32>("is_confirmed")? != 0,
            color_hex: row.get("color_hex")?,
            appearance_prompt: row
                .get::<_, Option<String>>("appearance_prompt")
                .ok()
                .flatten()
                .unwrap_or_default(),
            ref_image_path: row
                .get::<_, Option<String>>("ref_image_path")
                .ok()
                .flatten()
                .unwrap_or_default(),
            ref_image_status: row
                .get::<_, Option<String>>("ref_image_status")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "none".to_string()),
            ref_image_error: row
                .get::<_, Option<String>>("ref_image_error")
                .ok()
                .flatten()
                .unwrap_or_default(),
            ref_image_locked: row
                .get::<_, Option<i32>>("ref_image_locked")
                .ok()
                .flatten()
                .unwrap_or(0)
                != 0,
        })
    }

    pub fn upsert_character(
        &self,
        ch: &Character,
        preserve_existing: bool,
    ) -> Result<(), StorageError> {
        self.upsert_character_resolved(ch, preserve_existing).map(|_| ())
    }

    /// 写入或更新角色，并返回数据库中实际生效的规范 `character_id`。
    ///
    /// 关键并发保护：当多章并发 LLM 批注同时发现同名新角色（各自生成不同随机 `char_xxxx` ID）时，
    /// 若 `id` 不存在但 `name` 已命中 `UNIQUE` 约束，会自动复用已有角色的 `id` 并合并别名与空白属性，
    /// 避免后续 `segments.speaker_id` 与 `clips.segment_id` 级联触发 `FOREIGN KEY constraint failed`。
    pub fn upsert_character_resolved(
        &self,
        ch: &Character,
        preserve_existing: bool,
    ) -> Result<String, StorageError> {
        let color = if ch.color_hex.is_empty() {
            pick_role_color(&ch.name)
        } else {
            ch.color_hex.clone()
        };
        let ref_status = if ch.ref_image_status.is_empty() {
            "none"
        } else {
            ch.ref_image_status.as_str()
        };
        self.db.with_write(|conn| {
            let existing_by_id = conn
                .query_row(
                    "SELECT * FROM characters WHERE id = ?1",
                    params![ch.id],
                    Self::row_to_character,
                )
                .optional()?;

            if existing_by_id.is_some() {
                if !preserve_existing {
                    let aliases_json = serde_json::to_string(&ch.aliases)?;
                    conn.execute(
                        r#"
                        UPDATE characters SET
                            name = ?2,
                            aliases_json = ?3,
                            gender = ?4,
                            age_group = ?5,
                            personality = ?6,
                            speech_style = ?7,
                            importance = ?8,
                            is_special = ?9,
                            is_confirmed = ?10,
                            color_hex = ?11,
                            appearance_prompt = CASE
                                WHEN ?12 != '' THEN ?12
                                ELSE appearance_prompt
                            END,
                            ref_image_path = CASE
                                WHEN ?13 != '' THEN ?13
                                ELSE ref_image_path
                            END,
                            ref_image_status = CASE
                                WHEN ?14 != 'none' THEN ?14
                                ELSE ref_image_status
                            END,
                            ref_image_error = ?15,
                            ref_image_locked = ?16
                        WHERE id = ?1
                        "#,
                        params![
                            ch.id,
                            ch.name,
                            aliases_json,
                            ch.gender.as_str(),
                            ch.age_group.as_str(),
                            ch.personality,
                            ch.speech_style,
                            ch.importance,
                            ch.is_special as i32,
                            ch.is_confirmed as i32,
                            color,
                            ch.appearance_prompt,
                            ch.ref_image_path,
                            ref_status,
                            ch.ref_image_error,
                            ch.ref_image_locked as i32,
                        ],
                    )?;
                }
                return Ok(ch.id.clone());
            }

            if let Some(existing_by_name) = conn
                .query_row(
                    "SELECT * FROM characters WHERE name = ?1",
                    params![ch.name],
                    Self::row_to_character,
                )
                .optional()?
            {
                if !preserve_existing {
                    let mut aliases: HashSet<String> =
                        existing_by_name.aliases.iter().cloned().collect();
                    for a in &ch.aliases {
                        if !a.trim().is_empty() {
                            aliases.insert(a.clone());
                        }
                    }
                    aliases.remove(&existing_by_name.name);
                    let mut sorted_aliases: Vec<String> = aliases.into_iter().collect();
                    sorted_aliases.sort();
                    let aliases_json = serde_json::to_string(&sorted_aliases)?;

                    let merged_gender = if existing_by_name.gender == Gender::Unknown
                        && ch.gender != Gender::Unknown
                    {
                        ch.gender.as_str()
                    } else {
                        existing_by_name.gender.as_str()
                    };
                    let merged_personality = if existing_by_name.personality.trim().is_empty() {
                        &ch.personality
                    } else {
                        &existing_by_name.personality
                    };
                    let merged_style = if existing_by_name.speech_style.trim().is_empty() {
                        &ch.speech_style
                    } else {
                        &existing_by_name.speech_style
                    };
                    let merged_appearance = if existing_by_name.appearance_prompt.trim().is_empty()
                    {
                        &ch.appearance_prompt
                    } else {
                        &existing_by_name.appearance_prompt
                    };

                    conn.execute(
                        r#"
                        UPDATE characters SET
                            aliases_json = ?2,
                            gender = ?3,
                            personality = ?4,
                            speech_style = ?5,
                            appearance_prompt = ?6
                        WHERE id = ?1
                        "#,
                        params![
                            existing_by_name.id,
                            aliases_json,
                            merged_gender,
                            merged_personality,
                            merged_style,
                            merged_appearance,
                        ],
                    )?;
                }
                return Ok(existing_by_name.id);
            }

            let aliases_json = serde_json::to_string(&ch.aliases)?;
            conn.execute(
                r#"
                INSERT INTO characters (
                    id, name, aliases_json, gender, age_group, personality,
                    speech_style, importance, is_special, is_confirmed, color_hex,
                    appearance_prompt, ref_image_path, ref_image_status, ref_image_error, ref_image_locked
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                "#,
                params![
                    ch.id,
                    ch.name,
                    aliases_json,
                    ch.gender.as_str(),
                    ch.age_group.as_str(),
                    ch.personality,
                    ch.speech_style,
                    ch.importance,
                    ch.is_special as i32,
                    ch.is_confirmed as i32,
                    color,
                    ch.appearance_prompt,
                    ch.ref_image_path,
                    ref_status,
                    ch.ref_image_error,
                    ch.ref_image_locked as i32,
                ],
            )?;
            Ok(ch.id.clone())
        })
    }

    pub fn update_character_visual(
        &self,
        character_id: &str,
        appearance_prompt: Option<&str>,
        ref_image_path: Option<&str>,
        ref_image_status: Option<&str>,
        ref_image_error: Option<&str>,
        ref_image_locked: Option<bool>,
    ) -> Result<(), StorageError> {
        if appearance_prompt.is_none()
            && ref_image_path.is_none()
            && ref_image_status.is_none()
            && ref_image_error.is_none()
            && ref_image_locked.is_none()
        {
            return Ok(());
        }
        let locked_int = ref_image_locked.map(|b| b as i32);
        self.db.with_write(|conn| {
            conn.execute(
                "UPDATE characters
                 SET appearance_prompt = COALESCE(?1, appearance_prompt),
                     ref_image_path = COALESCE(?2, ref_image_path),
                     ref_image_status = COALESCE(?3, ref_image_status),
                     ref_image_error = COALESCE(?4, ref_image_error),
                     ref_image_locked = COALESCE(?5, ref_image_locked)
                 WHERE id = ?6",
                params![
                    appearance_prompt,
                    ref_image_path,
                    ref_image_status,
                    ref_image_error,
                    locked_int,
                    character_id
                ],
            )?;
            Ok(())
        })
    }

    pub fn get_character(&self, character_id: &str) -> Result<Option<Character>, StorageError> {
        self.db.with_read(|conn| {
            conn.query_row(
                "SELECT * FROM characters WHERE id = ?1",
                params![character_id],
                Self::row_to_character,
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn list_characters(&self) -> Result<Vec<Character>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT * FROM characters ORDER BY is_special DESC, importance ASC, name ASC",
            )?;
            let rows = stmt.query_map([], Self::row_to_character)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
        })
    }

    pub fn find_character_by_name_or_alias(
        &self,
        label: &str,
    ) -> Result<Option<Character>, StorageError> {
        let cleaned = label.trim();
        if cleaned.is_empty() {
            return Ok(None);
        }
        Ok(self
            .list_characters()?
            .into_iter()
            .find(|ch| ch.id == cleaned || ch.name == cleaned || ch.aliases.iter().any(|a| a == cleaned)))
    }

    pub fn merge_characters(&self, source_id: &str, target_id: &str) -> Result<(), StorageError> {
        if source_id == target_id {
            return Ok(());
        }
        self.db.with_write(|conn| {
            let tx = conn.transaction()?;
            let src = tx
                .query_row(
                    "SELECT * FROM characters WHERE id = ?1",
                    params![source_id],
                    Self::row_to_character,
                )
                .optional()?;
            let tgt = tx
                .query_row(
                    "SELECT * FROM characters WHERE id = ?1",
                    params![target_id],
                    Self::row_to_character,
                )
                .optional()?;
            let (Some(src), Some(tgt)) = (src, tgt) else {
                return Ok(());
            };
            if src.is_special {
                return Ok(());
            }
            let mut aliases: HashSet<String> = tgt.aliases.into_iter().collect();
            aliases.insert(src.name);
            for a in src.aliases {
                aliases.insert(a);
            }
            aliases.remove(&tgt.name);
            let mut sorted_aliases: Vec<String> = aliases.into_iter().collect();
            sorted_aliases.sort();

            tx.execute(
                "UPDATE segments SET speaker_id = ?1 WHERE speaker_id = ?2",
                params![target_id, source_id],
            )?;
            tx.execute(
                "UPDATE characters SET aliases_json = ?1 WHERE id = ?2",
                params![serde_json::to_string(&sorted_aliases)?, target_id],
            )?;
            tx.execute("DELETE FROM characters WHERE id = ?1", params![source_id])?;
            tx.commit()?;
            Ok(())
        })
    }

    pub fn get_character_line_counts(&self) -> Result<BTreeMap<String, i64>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt =
                conn.prepare("SELECT speaker_id, COUNT(*) AS cnt FROM segments GROUP BY speaker_id")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            let mut map = BTreeMap::new();
            for item in rows {
                let (k, v) = item?;
                map.insert(k, v);
            }
            Ok(map)
        })
    }

    // ---------- Voice Assignments ----------

    pub fn save_voice_assignment(&self, va: &VoiceAssignment) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            conn.execute(
                r#"
                INSERT INTO voice_assignments (
                    character_id, reference_id, voice_name, speed, volume_db,
                    default_direction, is_auto_assigned
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ON CONFLICT(character_id) DO UPDATE SET
                    reference_id=excluded.reference_id,
                    voice_name=excluded.voice_name,
                    speed=excluded.speed,
                    volume_db=excluded.volume_db,
                    default_direction=excluded.default_direction,
                    is_auto_assigned=excluded.is_auto_assigned
                "#,
                params![
                    va.character_id,
                    va.reference_id,
                    va.voice_name,
                    va.speed,
                    va.volume_db,
                    va.default_direction,
                    va.is_auto_assigned as i32,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_voice_assignments(&self) -> Result<BTreeMap<String, VoiceAssignment>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare("SELECT * FROM voice_assignments")?;
            let rows = stmt.query_map([], |r| {
                let cid: String = r.get("character_id")?;
                Ok((
                    cid.clone(),
                    VoiceAssignment {
                        character_id: cid,
                        reference_id: r.get("reference_id")?,
                        voice_name: r.get::<_, Option<String>>("voice_name")?.unwrap_or_default(),
                        speed: r.get("speed")?,
                        volume_db: r.get("volume_db")?,
                        default_direction: r
                            .get::<_, Option<String>>("default_direction")?
                            .unwrap_or_default(),
                        is_auto_assigned: r.get::<_, i32>("is_auto_assigned")? != 0,
                    },
                ))
            })?;
            let mut map = BTreeMap::new();
            for item in rows {
                let (k, v) = item?;
                map.insert(k, v);
            }
            Ok(map)
        })
    }

    // ---------- Segments ----------

    pub fn replace_chapter_segments(
        &self,
        chapter_id: &str,
        segments: &[Segment],
    ) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            let tx = conn.transaction()?;
            let mut valid_speakers: HashSet<String> = {
                let mut stmt = tx.prepare("SELECT id FROM characters")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                rows.filter_map(Result::ok).collect()
            };
            if !valid_speakers.contains("narrator") {
                tx.execute(
                    r#"
                    INSERT OR IGNORE INTO characters (
                        id, name, aliases_json, gender, age_group, personality,
                        speech_style, importance, is_special, is_confirmed, color_hex
                    ) VALUES ('narrator', '旁白', '["叙述者"]', 'unknown', 'middle', '客观沉稳', '流畅自然', 'major', 1, 1, '#5F6368')
                    "#,
                    [],
                )?;
                valid_speakers.insert("narrator".to_string());
            }

            tx.execute("DELETE FROM segments WHERE chapter_id = ?1", params![chapter_id])?;
            {
                let mut stmt = tx.prepare(
                    r#"
                    INSERT INTO segments (
                        id, chapter_id, seq_order, seg_type, speaker_id, raw_text,
                        annotated_text, tts_script, vocal_intensity, emotion, direction,
                        sfx_before, pause_after_ms, bgm_mood, polyphones_json, confidence,
                        edited_by_user, validation_state
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                    "#,
                )?;
                for s in segments {
                    let safe_speaker_id = if valid_speakers.contains(&s.speaker_id) {
                        s.speaker_id.as_str()
                    } else {
                        tracing::warn!(
                            "章节 {} 片段 {} 引用了不存在的角色 ID '{}'，已自动回退到 narrator 以保护外键完整性",
                            chapter_id,
                            s.id,
                            s.speaker_id
                        );
                        "narrator"
                    };
                    let annot = if s.annotated_text.is_empty() {
                        &s.raw_text
                    } else {
                        &s.annotated_text
                    };
                    let poly = serde_json::to_string(&s.polyphones)?;
                    stmt.execute(params![
                        s.id,
                        chapter_id,
                        s.seq_order,
                        s.seg_type.as_str(),
                        safe_speaker_id,
                        s.raw_text,
                        annot,
                        s.tts_script,
                        s.vocal_intensity,
                        s.emotion,
                        s.direction,
                        s.sfx_before,
                        s.pause_after_ms,
                        s.bgm_mood,
                        poly,
                        s.confidence,
                        s.edited_by_user as i32,
                        s.validation_state.as_str(),
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn update_segment(&self, s: &Segment) -> Result<(), StorageError> {
        let poly = serde_json::to_string(&s.polyphones)?;
        self.db.with_write(|conn| {
            conn.execute(
                r#"
                UPDATE segments SET
                    speaker_id = ?1, annotated_text = ?2, tts_script = ?3, vocal_intensity = ?4,
                    emotion = ?5, direction = ?6, sfx_before = ?7, pause_after_ms = ?8,
                    bgm_mood = ?9, polyphones_json = ?10, confidence = ?11,
                    edited_by_user = ?12, validation_state = ?13
                WHERE id = ?14
                "#,
                params![
                    s.speaker_id,
                    s.annotated_text,
                    s.tts_script,
                    s.vocal_intensity,
                    s.emotion,
                    s.direction,
                    s.sfx_before,
                    s.pause_after_ms,
                    s.bgm_mood,
                    poly,
                    s.confidence,
                    s.edited_by_user as i32,
                    s.validation_state.as_str(),
                    s.id,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_segments(&self, chapter_id: &str) -> Result<Vec<Segment>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT * FROM segments WHERE chapter_id = ?1 ORDER BY seq_order ASC",
            )?;
            let rows = stmt.query_map(params![chapter_id], |r| {
                let st: String = r.get("seg_type")?;
                let vs: String = r.get("validation_state")?;
                let poly_str: String = r
                    .get::<_, Option<String>>("polyphones_json")?
                    .unwrap_or_else(|| "[]".into());
                let polyphones: Vec<PolyphoneItem> =
                    serde_json::from_str(&poly_str).unwrap_or_default();
                Ok(Segment {
                    id: r.get("id")?,
                    chapter_id: r.get("chapter_id")?,
                    seq_order: r.get("seq_order")?,
                    seg_type: SegmentType::from_str(&st).unwrap_or_default(),
                    speaker_id: r.get("speaker_id")?,
                    raw_text: r.get("raw_text")?,
                    annotated_text: r.get("annotated_text")?,
                    tts_script: r
                        .get::<_, Option<String>>("tts_script")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    vocal_intensity: r
                        .get::<_, Option<String>>("vocal_intensity")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    emotion: r.get::<_, Option<String>>("emotion")?.unwrap_or_default(),
                    direction: r.get::<_, Option<String>>("direction")?.unwrap_or_default(),
                    sfx_before: r.get::<_, Option<String>>("sfx_before")?.unwrap_or_default(),
                    pause_after_ms: r.get("pause_after_ms")?,
                    bgm_mood: r.get::<_, Option<String>>("bgm_mood")?.unwrap_or_default(),
                    polyphones,
                    confidence: r.get("confidence")?,
                    edited_by_user: r.get::<_, i32>("edited_by_user")? != 0,
                    validation_state: ValidationState::from_str(&vs).unwrap_or_default(),
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
        })
    }

    // ---------- Clips ----------

    pub fn upsert_clips(&self, clips: &[Clip]) -> Result<(), StorageError> {
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    r#"
                    INSERT INTO clips (
                        id, chapter_id, segment_id, rendered_text, reference_id, fish_model,
                        cache_key, file_path, duration_sec, utf8_bytes, status, retry_count,
                        error_message, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                    ON CONFLICT(id) DO UPDATE SET
                        rendered_text=excluded.rendered_text,
                        reference_id=excluded.reference_id,
                        fish_model=excluded.fish_model,
                        cache_key=excluded.cache_key,
                        file_path=excluded.file_path,
                        duration_sec=excluded.duration_sec,
                        utf8_bytes=excluded.utf8_bytes,
                        status=excluded.status,
                        retry_count=excluded.retry_count,
                        error_message=excluded.error_message,
                        updated_at=excluded.updated_at
                    "#,
                )?;
                for c in clips {
                    stmt.execute(params![
                        c.id,
                        c.chapter_id,
                        c.segment_id,
                        c.rendered_text,
                        c.reference_id,
                        c.fish_model,
                        c.cache_key,
                        c.file_path,
                        c.duration_sec,
                        c.utf8_bytes,
                        c.status.as_str(),
                        c.retry_count,
                        c.error_message,
                        now,
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn delete_chapter_clips(&self, chapter_id: &str) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            conn.execute("DELETE FROM clips WHERE chapter_id = ?1", params![chapter_id])?;
            Ok(())
        })
    }

    pub fn list_clips(&self, chapter_id: &str) -> Result<Vec<Clip>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT c.* FROM clips c
                JOIN segments s ON c.segment_id = s.id
                WHERE c.chapter_id = ?1
                ORDER BY s.seq_order ASC
                "#,
            )?;
            let rows = stmt.query_map(params![chapter_id], |r| {
                let status_str: String = r.get("status")?;
                Ok(Clip {
                    id: r.get("id")?,
                    chapter_id: r.get("chapter_id")?,
                    segment_id: r.get("segment_id")?,
                    rendered_text: r.get("rendered_text")?,
                    reference_id: r.get("reference_id")?,
                    fish_model: r.get("fish_model")?,
                    cache_key: r.get("cache_key")?,
                    file_path: r.get::<_, Option<String>>("file_path")?.unwrap_or_default(),
                    duration_sec: r.get::<_, Option<f64>>("duration_sec")?.unwrap_or(0.0),
                    utf8_bytes: r.get("utf8_bytes")?,
                    status: ClipStatus::from_str(&status_str).unwrap_or_default(),
                    retry_count: r.get("retry_count")?,
                    error_message: r.get::<_, Option<String>>("error_message")?.unwrap_or_default(),
                    updated_at: r.get("updated_at")?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
        })
    }

    pub fn update_clip_result(
        &self,
        clip_id: &str,
        status: ClipStatus,
        file_path: Option<&str>,
        duration_sec: Option<f64>,
        retry_count: Option<i32>,
        error_message: Option<&str>,
    ) -> Result<(), StorageError> {
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            conn.execute(
                "UPDATE clips
                 SET status = ?1,
                     updated_at = ?2,
                     file_path = COALESCE(?3, file_path),
                     duration_sec = COALESCE(?4, duration_sec),
                     retry_count = COALESCE(?5, retry_count),
                     error_message = COALESCE(?6, error_message)
                 WHERE id = ?7",
                params![
                    status.as_str(),
                    now,
                    file_path,
                    duration_sec,
                    retry_count,
                    error_message,
                    clip_id
                ],
            )?;
            Ok(())
        })
    }

    // ---------- Dictionary & Usage ----------

    pub fn list_dict_entries(&self) -> Result<Vec<DictEntry>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare("SELECT * FROM dict_entries ORDER BY id ASC")?;
            let rows = stmt.query_map([], |r| {
                Ok(DictEntry {
                    id: Some(r.get("id")?),
                    key_text: r.get("key_text")?,
                    entry_type: r.get("entry_type")?,
                    value_text: r.get("value_text")?,
                    note: r.get::<_, Option<String>>("note")?.unwrap_or_default(),
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
        })
    }

    pub fn upsert_dict_entry(&self, entry: &DictEntry) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            conn.execute(
                r#"
                INSERT INTO dict_entries (key_text, entry_type, value_text, note)
                VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT(key_text) DO UPDATE SET
                    entry_type=excluded.entry_type,
                    value_text=excluded.value_text,
                    note=excluded.note
                "#,
                params![entry.key_text, entry.entry_type, entry.value_text, entry.note],
            )?;
            Ok(())
        })
    }

    pub fn delete_dict_entry(&self, key_text: &str) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            conn.execute("DELETE FROM dict_entries WHERE key_text = ?1", params![key_text])?;
            Ok(())
        })
    }

    pub fn add_usage_log(&self, log: &UsageLog) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            conn.execute(
                r#"
                INSERT INTO usage_logs (
                    provider, model, chapter_id, input_units, cached_units,
                    output_units, estimated_cost, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                "#,
                params![
                    log.provider,
                    log.model,
                    log.chapter_id,
                    log.input_units,
                    log.cached_units,
                    log.output_units,
                    log.estimated_cost,
                    log.created_at,
                ],
            )?;
            Ok(())
        })
    }

    pub fn summarize_usage(&self) -> Result<BTreeMap<String, UsageSummary>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT provider,
                       SUM(input_units) AS in_u,
                       SUM(cached_units) AS cache_u,
                       SUM(output_units) AS out_u,
                       SUM(estimated_cost) AS cost
                FROM usage_logs
                GROUP BY provider
                "#,
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    UsageSummary {
                        input_units: r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                        cached_units: r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                        output_units: r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                        estimated_cost: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                    },
                ))
            })?;
            let mut map = BTreeMap::new();
            for item in rows {
                let (k, v) = item?;
                map.insert(k, v);
            }
            Ok(map)
        })
    }

    /// 汇总整本书的 LLM Token 与 Fish 语音字符/字节累计消耗（兼容旧版未记录 output_units 字符数的历史日志）。
    pub fn summarize_book_totals(&self) -> Result<(i64, i64, i64, i64, i64, i64), StorageError> {
        self.db.with_read(|conn| {
            let (llm_in, llm_cache, llm_out): (i64, i64, i64) = conn.query_row(
                r#"
                SELECT
                    COALESCE(SUM(input_units), 0),
                    COALESCE(SUM(cached_units), 0),
                    COALESCE(SUM(output_units), 0)
                FROM usage_logs
                WHERE provider = 'llm'
                "#,
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let (fish_bytes, fish_chars): (i64, i64) = conn.query_row(
                r#"
                SELECT
                    COALESCE(SUM(input_units), 0),
                    COALESCE(SUM(CASE WHEN output_units > 0 THEN output_units ELSE CAST(input_units / 3 AS INTEGER) END), 0)
                FROM usage_logs
                WHERE provider = 'fish'
                "#,
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Ok((
                llm_in,
                llm_cache,
                llm_out,
                llm_in + llm_out,
                fish_chars,
                fish_bytes,
            ))
        })
    }

    // ---------- Chapter Timelines ----------

    pub fn save_chapter_timeline(&self, timeline: &ChapterTimeline) -> Result<(), StorageError> {
        let entries_json = serde_json::to_string(&timeline.entries)?;
        let cues_json = serde_json::to_string(&timeline.cues)?;
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            conn.execute(
                r#"
                INSERT INTO chapter_timelines (
                    chapter_id, duration_ms, entries_json, cues_json, audio_signature, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(chapter_id) DO UPDATE SET
                    duration_ms=excluded.duration_ms,
                    entries_json=excluded.entries_json,
                    cues_json=excluded.cues_json,
                    audio_signature=excluded.audio_signature,
                    updated_at=excluded.updated_at
                "#,
                params![
                    timeline.chapter_id,
                    timeline.duration_ms as i64,
                    entries_json,
                    cues_json,
                    timeline.audio_signature,
                    now,
                ],
            )?;
            Ok(())
        })
    }

    pub fn get_chapter_timeline(
        &self,
        chapter_id: &str,
    ) -> Result<Option<ChapterTimeline>, StorageError> {
        self.db.with_read(|conn| {
            let res = conn.query_row(
                "SELECT * FROM chapter_timelines WHERE chapter_id = ?1",
                params![chapter_id],
                |r| {
                    let entries_str: String = r
                        .get::<_, Option<String>>("entries_json")?
                        .unwrap_or_else(|| "[]".into());
                    let cues_str: String = r
                        .get::<_, Option<String>>("cues_json")?
                        .unwrap_or_else(|| "[]".into());
                    let entries: Vec<TimelineEntry> =
                        serde_json::from_str(&entries_str).unwrap_or_default();
                    let cues: Vec<SubtitleCue> =
                        serde_json::from_str(&cues_str).unwrap_or_default();
                    Ok(ChapterTimeline {
                        chapter_id: r.get("chapter_id")?,
                        duration_ms: r.get::<_, i64>("duration_ms")?.max(0) as u64,
                        entries,
                        cues,
                        audio_signature: r
                            .get::<_, Option<String>>("audio_signature")?
                            .unwrap_or_default(),
                        updated_at: r.get("updated_at")?,
                    })
                },
            );
            match res {
                Ok(v) => Ok(Some(v)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                    if msg.contains("no such table") =>
                {
                    Ok(None)
                }
                Err(e) => Err(StorageError::from(e)),
            }
        })
    }

    // ---------- Storyboard Shots ----------

    fn row_to_shot(r: &Row<'_>) -> rusqlite::Result<StoryboardShot> {
        let seg_str: String = r
            .get::<_, Option<String>>("segment_ids_json")?
            .unwrap_or_else(|| "[]".into());
        let char_str: String = r
            .get::<_, Option<String>>("character_ids_json")?
            .unwrap_or_else(|| "[]".into());
        let status_str: String = r.get("status")?;
        Ok(StoryboardShot {
            id: r.get("id")?,
            chapter_id: r.get("chapter_id")?,
            shot_index: r.get("shot_index")?,
            scene_id: r
                .get::<_, Option<String>>("scene_id")?
                .unwrap_or_else(|| "sc_001".into()),
            segment_ids: serde_json::from_str(&seg_str).unwrap_or_default(),
            start_ms: r.get::<_, i64>("start_ms")?.max(0) as u64,
            end_ms: r.get::<_, i64>("end_ms")?.max(0) as u64,
            location: r.get::<_, Option<String>>("location")?.unwrap_or_default(),
            time_weather: r
                .get::<_, Option<String>>("time_weather")?
                .unwrap_or_default(),
            shot_type: r.get::<_, Option<String>>("shot_type")?.unwrap_or_default(),
            character_ids: serde_json::from_str(&char_str).unwrap_or_default(),
            visual_prompt: r
                .get::<_, Option<String>>("visual_prompt")?
                .unwrap_or_default(),
            use_prev_scene_ref: r.get::<_, i32>("use_prev_scene_ref")? != 0,
            image_path: r
                .get::<_, Option<String>>("image_path")?
                .unwrap_or_default(),
            cache_key: r.get::<_, Option<String>>("cache_key")?.unwrap_or_default(),
            status: ShotStatus::from_str(&status_str).unwrap_or_default(),
            error_message: r
                .get::<_, Option<String>>("error_message")?
                .unwrap_or_default(),
            edited_by_user: r.get::<_, i32>("edited_by_user")? != 0,
            updated_at: r.get("updated_at")?,
        })
    }

    pub fn replace_chapter_shots(
        &self,
        chapter_id: &str,
        shots: &[StoryboardShot],
    ) -> Result<(), StorageError> {
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM storyboard_shots WHERE chapter_id = ?1",
                params![chapter_id],
            )?;
            {
                let mut stmt = tx.prepare(
                    r#"
                    INSERT INTO storyboard_shots (
                        id, chapter_id, shot_index, scene_id, segment_ids_json,
                        start_ms, end_ms, location, time_weather, shot_type,
                        character_ids_json, visual_prompt, use_prev_scene_ref,
                        image_path, cache_key, status, error_message, edited_by_user, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
                    "#,
                )?;
                for s in shots {
                    let seg_json = serde_json::to_string(&s.segment_ids)?;
                    let char_json = serde_json::to_string(&s.character_ids)?;
                    stmt.execute(params![
                        s.id,
                        chapter_id,
                        s.shot_index,
                        s.scene_id,
                        seg_json,
                        s.start_ms as i64,
                        s.end_ms as i64,
                        s.location,
                        s.time_weather,
                        s.shot_type,
                        char_json,
                        s.visual_prompt,
                        s.use_prev_scene_ref as i32,
                        s.image_path,
                        s.cache_key,
                        s.status.as_str(),
                        s.error_message,
                        s.edited_by_user as i32,
                        now,
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn upsert_shot(&self, s: &StoryboardShot) -> Result<(), StorageError> {
        let now = utc_now_iso();
        let seg_json = serde_json::to_string(&s.segment_ids)?;
        let char_json = serde_json::to_string(&s.character_ids)?;
        self.db.with_write(|conn| {
            conn.execute(
                r#"
                INSERT INTO storyboard_shots (
                    id, chapter_id, shot_index, scene_id, segment_ids_json,
                    start_ms, end_ms, location, time_weather, shot_type,
                    character_ids_json, visual_prompt, use_prev_scene_ref,
                    image_path, cache_key, status, error_message, edited_by_user, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
                ON CONFLICT(id) DO UPDATE SET
                    shot_index=excluded.shot_index,
                    scene_id=excluded.scene_id,
                    segment_ids_json=excluded.segment_ids_json,
                    start_ms=excluded.start_ms,
                    end_ms=excluded.end_ms,
                    location=excluded.location,
                    time_weather=excluded.time_weather,
                    shot_type=excluded.shot_type,
                    character_ids_json=excluded.character_ids_json,
                    visual_prompt=excluded.visual_prompt,
                    use_prev_scene_ref=excluded.use_prev_scene_ref,
                    image_path=excluded.image_path,
                    cache_key=excluded.cache_key,
                    status=excluded.status,
                    error_message=excluded.error_message,
                    edited_by_user=excluded.edited_by_user,
                    updated_at=excluded.updated_at
                "#,
                params![
                    s.id,
                    s.chapter_id,
                    s.shot_index,
                    s.scene_id,
                    seg_json,
                    s.start_ms as i64,
                    s.end_ms as i64,
                    s.location,
                    s.time_weather,
                    s.shot_type,
                    char_json,
                    s.visual_prompt,
                    s.use_prev_scene_ref as i32,
                    s.image_path,
                    s.cache_key,
                    s.status.as_str(),
                    s.error_message,
                    s.edited_by_user as i32,
                    now,
                ],
            )?;
            Ok(())
        })
    }

    pub fn update_shot_result(
        &self,
        shot_id: &str,
        status: ShotStatus,
        image_path: Option<&str>,
        cache_key: Option<&str>,
        error_message: Option<&str>,
    ) -> Result<(), StorageError> {
        let now = utc_now_iso();
        self.db.with_write(|conn| {
            conn.execute(
                "UPDATE storyboard_shots
                 SET status = ?1,
                     updated_at = ?2,
                     image_path = COALESCE(?3, image_path),
                     cache_key = COALESCE(?4, cache_key),
                     error_message = COALESCE(?5, error_message)
                 WHERE id = ?6",
                params![
                    status.as_str(),
                    now,
                    image_path,
                    cache_key,
                    error_message,
                    shot_id
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_chapter_shots(&self, chapter_id: &str) -> Result<Vec<StoryboardShot>, StorageError> {
        self.db.with_read(|conn| {
            let mut stmt = match conn.prepare(
                "SELECT * FROM storyboard_shots WHERE chapter_id = ?1 ORDER BY shot_index ASC",
            ) {
                Ok(s) => s,
                Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                    if msg.contains("no such table") =>
                {
                    return Ok(Vec::new());
                }
                Err(e) => return Err(StorageError::from(e)),
            };
            let rows = stmt.query_map(params![chapter_id], Self::row_to_shot)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StorageError::from)
        })
    }

    pub fn get_shot(&self, shot_id: &str) -> Result<Option<StoryboardShot>, StorageError> {
        self.db.with_read(|conn| {
            let res = conn.query_row(
                "SELECT * FROM storyboard_shots WHERE id = ?1",
                params![shot_id],
                Self::row_to_shot,
            );
            match res {
                Ok(v) => Ok(Some(v)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                    if msg.contains("no such table") =>
                {
                    Ok(None)
                }
                Err(e) => Err(StorageError::from(e)),
            }
        })
    }

    pub fn delete_chapter_shots(&self, chapter_id: &str) -> Result<(), StorageError> {
        self.db.with_write(|conn| {
            let _ = conn.execute(
                "DELETE FROM storyboard_shots WHERE chapter_id = ?1",
                params![chapter_id],
            );
            Ok(())
        })
    }
}

pub struct ProjectManager {
    pub paths: PortablePaths,
}

impl ProjectManager {
    pub fn new(paths: PortablePaths) -> Self {
        Self { paths }
    }

    pub fn create_project(
        &self,
        title: &str,
        author: &str,
        workflow_mode: WorkflowMode,
        llm_profile_id: &str,
        fish_model: &str,
        bgm_mode: BgmMode,
        default_bgm_id: &str,
        bgm_volume_db: f64,
    ) -> Result<(Book, ProjectRepository), StorageError> {
        let raw_hex = uuid::Uuid::new_v4().simple().to_string();
        let project_id = format!("prj_{}", &raw_hex[..10]);
        let pdir = self
            .paths
            .safe_project_dir(&project_id)
            .map_err(StorageError::Message)?;
        fs::create_dir_all(pdir.join("source"))?;
        fs::create_dir_all(pdir.join("cache").join("clips"))?;
        let exports_dir = pdir.join("exports");
        fs::create_dir_all(&exports_dir)?;

        let db = ProjectDatabase::open(pdir.join("project.db"))?;
        let repo = ProjectRepository::new(db);
        let mut book = Book {
            id: project_id,
            title: if title.trim().is_empty() {
                "未命名小说".to_string()
            } else {
                title.trim().to_string()
            },
            author: author.trim().to_string(),
            workflow_mode,
            llm_profile_id: llm_profile_id.to_string(),
            fish_model: fish_model.to_string(),
            bgm_mode,
            default_bgm_id: default_bgm_id.to_string(),
            bgm_volume_db,
            export_dir: exports_dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        repo.save_book(&mut book)?;
        repo.ensure_special_characters()?;
        Ok((book, repo))
    }

    pub fn open_project(&self, project_id: &str) -> Result<(Book, ProjectRepository), StorageError> {
        let pdir = self
            .paths
            .safe_project_dir(project_id)
            .map_err(StorageError::Message)?;
        let db_path = pdir.join("project.db");
        if !db_path.is_file() {
            return Err(StorageError::Message(format!(
                "找不到项目数据库: {}",
                db_path.display()
            )));
        }
        let repo = ProjectRepository::new(ProjectDatabase::open(&db_path)?);
        let book = repo
            .get_book()?
            .ok_or_else(|| StorageError::Message(format!("项目数据损坏: {project_id}")))?;
        repo.ensure_special_characters()?;
        Ok((book, repo))
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectSummary>, StorageError> {
        let mut summaries = Vec::new();
        let projects_dir = self.paths.projects_dir();
        if !projects_dir.is_dir() {
            return Ok(summaries);
        }
        for entry in fs::read_dir(&projects_dir)?.flatten() {
            let p = entry.path();
            let db_path = p.join("project.db");
            if !p.is_dir() || !db_path.is_file() {
                continue;
            }
            if let Ok(summary) = Self::read_project_summary(&db_path) {
                summaries.push(summary);
            }
        }
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(summaries)
    }

    fn read_project_summary(db_path: &Path) -> Result<ProjectSummary, StorageError> {
        let repo = ProjectRepository::new(ProjectDatabase::open_readonly(db_path)?);
        let book = repo
            .get_book()?
            .ok_or_else(|| StorageError::Message("无 book 记录".to_string()))?;
        let (chapter_count, done_count, total_chars) = repo.summarize_chapter_stats()?;
        let (
            llm_prompt_tokens,
            llm_cached_tokens,
            llm_completion_tokens,
            llm_total_tokens,
            fish_chars,
            fish_utf8_bytes,
        ) = repo.summarize_book_totals().unwrap_or((0, 0, 0, 0, 0, 0));
        Ok(ProjectSummary {
            id: book.id,
            title: book.title,
            author: book.author,
            db_path: db_path.to_string_lossy().to_string(),
            chapter_count,
            done_count,
            total_chars,
            llm_prompt_tokens,
            llm_cached_tokens,
            llm_completion_tokens,
            llm_total_tokens,
            fish_chars,
            fish_utf8_bytes,
            workflow_mode: book.workflow_mode,
            fish_model: book.fish_model,
            updated_at: book.updated_at,
        })
    }

    pub fn delete_project(&self, project_id: &str, keep_exports: bool) -> Result<(), StorageError> {
        let pdir = self
            .paths
            .safe_project_dir(project_id)
            .map_err(StorageError::Message)?;
        if !pdir.exists() {
            return Ok(());
        }
        if keep_exports && pdir.join("exports").exists() {
            for entry in fs::read_dir(&pdir)?.flatten() {
                if entry.file_name() == "exports" {
                    continue;
                }
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(p);
                } else {
                    let _ = fs::remove_file(p);
                }
            }
        } else {
            let _ = fs::remove_dir_all(pdir);
        }
        Ok(())
    }
}
