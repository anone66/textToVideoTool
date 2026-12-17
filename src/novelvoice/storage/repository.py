"""项目级 SQLite 数据仓储与全局项目索引。"""

from __future__ import annotations

import json
import shutil
import uuid
from pathlib import Path

from novelvoice.core.models import (
    AgeGroup,
    BgmMode,
    Book,
    Chapter,
    ChapterStatus,
    Character,
    Clip,
    ClipStatus,
    DictEntry,
    Gender,
    PolyphoneItem,
    ProjectSummary,
    Segment,
    SegmentType,
    UsageLog,
    ValidationState,
    VoiceAssignment,
    WorkflowMode,
    utc_now_iso,
)
from novelvoice.infra.paths import PortablePaths
from novelvoice.storage.database import ProjectDatabase

# 内置特殊角色（每个新建项目自动初始化）
BUILTIN_SPECIAL_CHARACTERS: list[Character] = [
    Character(
        id="narrator",
        name="旁白",
        aliases=["narrator", "叙述者"],
        gender=Gender.UNKNOWN,
        age_group=AgeGroup.YOUNG,
        personality="沉稳客观",
        speech_style="流畅自然的故事讲述者",
        importance="special",
        is_special=True,
        is_confirmed=True,
        color_hex="#1A73E8",
    ),
    Character(
        id="unknown_male",
        name="未知男声",
        aliases=["unknown_male", "男路人"],
        gender=Gender.MALE,
        age_group=AgeGroup.YOUNG,
        importance="special",
        is_special=True,
        is_confirmed=True,
        color_hex="#00897B",
    ),
    Character(
        id="unknown_female",
        name="未知女声",
        aliases=["unknown_female", "女路人"],
        gender=Gender.FEMALE,
        age_group=AgeGroup.YOUNG,
        importance="special",
        is_special=True,
        is_confirmed=True,
        color_hex="#E91E63",
    ),
    Character(
        id="unknown",
        name="未知角色",
        aliases=["unknown", "未知"],
        gender=Gender.UNKNOWN,
        age_group=AgeGroup.YOUNG,
        importance="special",
        is_special=True,
        is_confirmed=True,
        color_hex="#5F6368",
    ),
    Character(
        id="crowd",
        name="群众/众人",
        aliases=["crowd", "众人", "群众"],
        gender=Gender.UNKNOWN,
        age_group=AgeGroup.YOUNG,
        importance="special",
        is_special=True,
        is_confirmed=True,
        color_hex="#795548",
    ),
    Character(
        id="system",
        name="系统提示音",
        aliases=["system", "系统", "机械音"],
        gender=Gender.UNKNOWN,
        age_group=AgeGroup.YOUNG,
        speech_style="平稳冷淡的提示音",
        importance="special",
        is_special=True,
        is_confirmed=True,
        color_hex="#7B1FA2",
    ),
]

ROLE_PALETTE = [
    "#1967D2",
    "#188038",
    "#D93025",
    "#E37400",
    "#8430CE",
    "#007B83",
    "#C2185B",
    "#3949AB",
    "#558B2F",
    "#6D4C41",
]


def pick_role_color(name: str) -> str:
    idx = sum(ord(ch) for ch in name) % len(ROLE_PALETTE)
    return ROLE_PALETTE[idx]


class ProjectRepository:
    """封装单个项目 SQLite 数据库的全部 CRUD 操作。"""

    def __init__(self, db: ProjectDatabase) -> None:
        self.db = db

    # ---------- Book ----------

    def save_book(self, book: Book) -> None:
        book.updated_at = utc_now_iso()
        with self.db.write_conn() as conn:
            conn.execute(
                """
                INSERT INTO book (
                    id, title, author, workflow_mode, llm_profile_id, fish_model,
                    bgm_mode, default_bgm_id, bgm_volume_db, export_dir,
                    schema_version, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
                    updated_at=excluded.updated_at
                """,
                (
                    book.id,
                    book.title,
                    book.author,
                    str(book.workflow_mode),
                    book.llm_profile_id,
                    book.fish_model,
                    str(book.bgm_mode),
                    book.default_bgm_id,
                    book.bgm_volume_db,
                    book.export_dir,
                    book.schema_version,
                    book.created_at,
                    book.updated_at,
                ),
            )

    def get_book(self) -> Book | None:
        with self.db.read_conn() as conn:
            row = conn.execute("SELECT * FROM book LIMIT 1").fetchone()
            if not row:
                return None
            return Book(
                id=row["id"],
                title=row["title"],
                author=row["author"],
                workflow_mode=WorkflowMode(row["workflow_mode"]),
                llm_profile_id=row["llm_profile_id"],
                fish_model=row["fish_model"],
                bgm_mode=BgmMode(row["bgm_mode"]),
                default_bgm_id=row["default_bgm_id"],
                bgm_volume_db=row["bgm_volume_db"],
                export_dir=row["export_dir"],
                schema_version=row["schema_version"],
                created_at=row["created_at"],
                updated_at=row["updated_at"],
            )

    def ensure_special_characters(self) -> None:
        for ch in BUILTIN_SPECIAL_CHARACTERS:
            self.upsert_character(ch, preserve_existing=True)

    # ---------- Chapters ----------

    def upsert_chapters(self, chapters: list[Chapter]) -> None:
        now = utc_now_iso()
        with self.db.write_conn() as conn:
            conn.executemany(
                """
                INSERT INTO chapters (
                    id, volume_name, chapter_index, title, raw_text, clean_text,
                    char_count, status, summary, bgm_mode_override, bgm_track_override,
                    export_path, error_message, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
                    error_message=excluded.error_message,
                    updated_at=excluded.updated_at
                """,
                [
                    (
                        c.id,
                        c.volume_name,
                        c.chapter_index,
                        c.title,
                        c.raw_text,
                        c.clean_text,
                        c.char_count or len(c.clean_text or c.raw_text),
                        str(c.status),
                        c.summary,
                        c.bgm_mode_override,
                        c.bgm_track_override,
                        c.export_path,
                        c.error_message,
                        now,
                    )
                    for c in chapters
                ],
            )

    def _row_to_chapter(self, row) -> Chapter:
        return Chapter(
            id=row["id"],
            volume_name=row["volume_name"],
            chapter_index=row["chapter_index"],
            title=row["title"],
            raw_text=row["raw_text"],
            clean_text=row["clean_text"],
            char_count=row["char_count"],
            status=ChapterStatus(row["status"]),
            summary=row["summary"],
            bgm_mode_override=row["bgm_mode_override"],
            bgm_track_override=row["bgm_track_override"],
            export_path=row["export_path"],
            error_message=row["error_message"],
            updated_at=row["updated_at"],
        )

    def list_chapters(self) -> list[Chapter]:
        with self.db.read_conn() as conn:
            rows = conn.execute("SELECT * FROM chapters ORDER BY chapter_index ASC").fetchall()
            return [self._row_to_chapter(r) for r in rows]

    def get_chapter(self, chapter_id: str) -> Chapter | None:
        with self.db.read_conn() as conn:
            row = conn.execute("SELECT * FROM chapters WHERE id = ?", (chapter_id,)).fetchone()
            return self._row_to_chapter(row) if row else None

    def update_chapter_status(
        self,
        chapter_id: str,
        status: ChapterStatus,
        *,
        error_message: str | None = None,
        summary: str | None = None,
        export_path: str | None = None,
    ) -> None:
        fields = ["status = ?", "updated_at = ?"]
        params: list[object] = [str(status), utc_now_iso()]
        if error_message is not None:
            fields.append("error_message = ?")
            params.append(error_message)
        if summary is not None:
            fields.append("summary = ?")
            params.append(summary)
        if export_path is not None:
            fields.append("export_path = ?")
            params.append(export_path)
        params.append(chapter_id)
        with self.db.write_conn() as conn:
            conn.execute(f"UPDATE chapters SET {', '.join(fields)} WHERE id = ?", params)

    def delete_chapter(self, chapter_id: str) -> None:
        with self.db.write_conn() as conn:
            conn.execute("DELETE FROM chapters WHERE id = ?", (chapter_id,))

    def reset_chapter_for_reprocess(self, chapter_id: str) -> tuple[list[tuple[str, str]], str]:
        """重置单个章节用于完全重新处理：清空该章片段、音频片段记录与导出路径，并回退至 RAW 状态。

        保留小说原文、章节 BGM 覆盖、项目角色表、音色分配与历史用量日志。
        返回：(仅被本章节引用的 (cache_key, file_path) 列表, 旧导出文件路径)。
        """
        now = utc_now_iso()
        with self.db.write_conn() as conn:
            ch_row = conn.execute(
                "SELECT export_path FROM chapters WHERE id = ?",
                (chapter_id,),
            ).fetchone()
            old_export_path = str(ch_row["export_path"] or "") if ch_row else ""

            clip_rows = conn.execute(
                """
                SELECT cache_key, file_path
                FROM clips
                WHERE chapter_id = ? AND cache_key != '' AND cache_key NOT LIKE 'merged:%'
                """,
                (chapter_id,),
            ).fetchall()
            candidates: list[tuple[str, str]] = [
                (str(r["cache_key"]), str(r["file_path"] or "")) for r in clip_rows
            ]

            conn.execute("DELETE FROM clips WHERE chapter_id = ?", (chapter_id,))
            conn.execute("DELETE FROM segments WHERE chapter_id = ?", (chapter_id,))
            conn.execute(
                """
                UPDATE chapters
                SET status = ?, summary = '', export_path = '', error_message = '', updated_at = ?
                WHERE id = ?
                """,
                (str(ChapterStatus.RAW), now, chapter_id),
            )

            still_used: set[str] = set()
            unique_keys = sorted({k for k, _ in candidates if k})
            # 分批查询，避免 SQLite 变量上限（999）
            for start in range(0, len(unique_keys), 400):
                batch = unique_keys[start : start + 400]
                placeholders = ",".join("?" for _ in batch)
                rows = conn.execute(
                    f"SELECT DISTINCT cache_key FROM clips WHERE cache_key IN ({placeholders})",
                    batch,
                ).fetchall()
                still_used.update(str(r["cache_key"]) for r in rows)

            unreferenced = [(k, p) for k, p in candidates if k not in still_used]
            return unreferenced, old_export_path

    # ---------- Characters ----------

    def upsert_character(self, character: Character, preserve_existing: bool = False) -> None:
        with self.db.write_conn() as conn:
            if preserve_existing:
                conn.execute(
                    """
                    INSERT OR IGNORE INTO characters (
                        id, name, aliases_json, gender, age_group, personality,
                        speech_style, importance, is_special, is_confirmed, color_hex
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        character.id,
                        character.name,
                        json.dumps(character.aliases, ensure_ascii=False),
                        str(character.gender),
                        str(character.age_group),
                        character.personality,
                        character.speech_style,
                        character.importance,
                        int(character.is_special),
                        int(character.is_confirmed),
                        character.color_hex or pick_role_color(character.name),
                    ),
                )
            else:
                conn.execute(
                    """
                    INSERT INTO characters (
                        id, name, aliases_json, gender, age_group, personality,
                        speech_style, importance, is_special, is_confirmed, color_hex
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        name=excluded.name,
                        aliases_json=excluded.aliases_json,
                        gender=excluded.gender,
                        age_group=excluded.age_group,
                        personality=excluded.personality,
                        speech_style=excluded.speech_style,
                        importance=excluded.importance,
                        is_special=excluded.is_special,
                        is_confirmed=excluded.is_confirmed,
                        color_hex=excluded.color_hex
                    """,
                    (
                        character.id,
                        character.name,
                        json.dumps(character.aliases, ensure_ascii=False),
                        str(character.gender),
                        str(character.age_group),
                        character.personality,
                        character.speech_style,
                        character.importance,
                        int(character.is_special),
                        int(character.is_confirmed),
                        character.color_hex or pick_role_color(character.name),
                    ),
                )

    def _row_to_character(self, row) -> Character:
        return Character(
            id=row["id"],
            name=row["name"],
            aliases=json.loads(row["aliases_json"] or "[]"),
            gender=Gender(row["gender"]),
            age_group=AgeGroup(row["age_group"]),
            personality=row["personality"],
            speech_style=row["speech_style"],
            importance=row["importance"],
            is_special=bool(row["is_special"]),
            is_confirmed=bool(row["is_confirmed"]),
            color_hex=row["color_hex"],
        )

    def list_characters(self) -> list[Character]:
        with self.db.read_conn() as conn:
            rows = conn.execute(
                "SELECT * FROM characters ORDER BY is_special DESC, importance ASC, name ASC"
            ).fetchall()
            return [self._row_to_character(r) for r in rows]

    def find_character_by_name_or_alias(self, label: str) -> Character | None:
        cleaned = label.strip()
        if not cleaned:
            return None
        for ch in self.list_characters():
            if ch.id == cleaned or ch.name == cleaned or cleaned in ch.aliases:
                return ch
        return None

    def merge_characters(self, source_id: str, target_id: str) -> None:
        """将 source_id 合并入 target_id，迁移全部片段并记录别名。"""
        if source_id == target_id:
            return
        with self.db.write_conn() as conn:
            src = conn.execute("SELECT * FROM characters WHERE id = ?", (source_id,)).fetchone()
            tgt = conn.execute("SELECT * FROM characters WHERE id = ?", (target_id,)).fetchone()
            if not src or not tgt or src["is_special"]:
                return
            tgt_aliases = set(json.loads(tgt["aliases_json"] or "[]"))
            src_aliases = json.loads(src["aliases_json"] or "[]")
            tgt_aliases.add(src["name"])
            tgt_aliases.update(src_aliases)
            tgt_aliases.discard(tgt["name"])
            conn.execute("UPDATE segments SET speaker_id = ? WHERE speaker_id = ?", (target_id, source_id))
            conn.execute(
                "UPDATE characters SET aliases_json = ? WHERE id = ?",
                (json.dumps(sorted(tgt_aliases), ensure_ascii=False), target_id),
            )
            conn.execute("DELETE FROM characters WHERE id = ?", (source_id,))

    def get_character_line_counts(self) -> dict[str, int]:
        with self.db.read_conn() as conn:
            rows = conn.execute("SELECT speaker_id, COUNT(*) AS cnt FROM segments GROUP BY speaker_id").fetchall()
            return {r["speaker_id"]: int(r["cnt"]) for r in rows}

    # ---------- Voice Assignments ----------

    def save_voice_assignment(self, va: VoiceAssignment) -> None:
        with self.db.write_conn() as conn:
            conn.execute(
                """
                INSERT INTO voice_assignments (
                    character_id, reference_id, voice_name, speed, volume_db,
                    default_direction, is_auto_assigned
                ) VALUES (?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(character_id) DO UPDATE SET
                    reference_id=excluded.reference_id,
                    voice_name=excluded.voice_name,
                    speed=excluded.speed,
                    volume_db=excluded.volume_db,
                    default_direction=excluded.default_direction,
                    is_auto_assigned=excluded.is_auto_assigned
                """,
                (
                    va.character_id,
                    va.reference_id,
                    va.voice_name,
                    va.speed,
                    va.volume_db,
                    va.default_direction,
                    int(va.is_auto_assigned),
                ),
            )

    def list_voice_assignments(self) -> dict[str, VoiceAssignment]:
        with self.db.read_conn() as conn:
            rows = conn.execute("SELECT * FROM voice_assignments").fetchall()
            return {
                r["character_id"]: VoiceAssignment(
                    character_id=r["character_id"],
                    reference_id=r["reference_id"],
                    voice_name=r["voice_name"],
                    speed=r["speed"],
                    volume_db=r["volume_db"],
                    default_direction=r["default_direction"],
                    is_auto_assigned=bool(r["is_auto_assigned"]),
                )
                for r in rows
            }

    # ---------- Segments ----------

    def replace_chapter_segments(self, chapter_id: str, segments: list[Segment]) -> None:
        with self.db.write_conn() as conn:
            conn.execute("DELETE FROM segments WHERE chapter_id = ?", (chapter_id,))
            conn.executemany(
                """
                INSERT INTO segments (
                    id, chapter_id, seq_order, seg_type, speaker_id, raw_text,
                    annotated_text, emotion, direction, sfx_before, pause_after_ms,
                    bgm_mood, polyphones_json, confidence, edited_by_user, validation_state
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                [
                    (
                        s.id,
                        chapter_id,
                        s.seq_order,
                        str(s.seg_type),
                        s.speaker_id,
                        s.raw_text,
                        s.annotated_text or s.raw_text,
                        s.emotion,
                        s.direction,
                        s.sfx_before,
                        s.pause_after_ms,
                        s.bgm_mood,
                        json.dumps([p.model_dump() for p in s.polyphones], ensure_ascii=False),
                        s.confidence,
                        int(s.edited_by_user),
                        str(s.validation_state),
                    )
                    for s in segments
                ],
            )

    def update_segment(self, s: Segment) -> None:
        with self.db.write_conn() as conn:
            conn.execute(
                """
                UPDATE segments SET
                    speaker_id = ?, annotated_text = ?, emotion = ?, direction = ?,
                    sfx_before = ?, pause_after_ms = ?, bgm_mood = ?,
                    polyphones_json = ?, confidence = ?, edited_by_user = ?, validation_state = ?
                WHERE id = ?
                """,
                (
                    s.speaker_id,
                    s.annotated_text,
                    s.emotion,
                    s.direction,
                    s.sfx_before,
                    s.pause_after_ms,
                    s.bgm_mood,
                    json.dumps([p.model_dump() for p in s.polyphones], ensure_ascii=False),
                    s.confidence,
                    int(s.edited_by_user),
                    str(s.validation_state),
                    s.id,
                ),
            )

    def list_segments(self, chapter_id: str) -> list[Segment]:
        with self.db.read_conn() as conn:
            rows = conn.execute(
                "SELECT * FROM segments WHERE chapter_id = ? ORDER BY seq_order ASC",
                (chapter_id,),
            ).fetchall()
            result: list[Segment] = []
            for r in rows:
                poly_raw = json.loads(r["polyphones_json"] or "[]")
                result.append(
                    Segment(
                        id=r["id"],
                        chapter_id=r["chapter_id"],
                        seq_order=r["seq_order"],
                        seg_type=SegmentType(r["seg_type"]),
                        speaker_id=r["speaker_id"],
                        raw_text=r["raw_text"],
                        annotated_text=r["annotated_text"],
                        emotion=r["emotion"],
                        direction=r["direction"],
                        sfx_before=r["sfx_before"],
                        pause_after_ms=r["pause_after_ms"],
                        bgm_mood=r["bgm_mood"],
                        polyphones=[PolyphoneItem.model_validate(p) for p in poly_raw],
                        confidence=r["confidence"],
                        edited_by_user=bool(r["edited_by_user"]),
                        validation_state=ValidationState(r["validation_state"]),
                    )
                )
            return result

    # ---------- Clips ----------

    def upsert_clips(self, clips: list[Clip]) -> None:
        now = utc_now_iso()
        with self.db.write_conn() as conn:
            conn.executemany(
                """
                INSERT INTO clips (
                    id, chapter_id, segment_id, rendered_text, reference_id, fish_model,
                    cache_key, file_path, duration_sec, utf8_bytes, status, retry_count,
                    error_message, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
                """,
                [
                    (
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
                        str(c.status),
                        c.retry_count,
                        c.error_message,
                        now,
                    )
                    for c in clips
                ],
            )

    def delete_chapter_clips(self, chapter_id: str) -> None:
        with self.db.write_conn() as conn:
            conn.execute("DELETE FROM clips WHERE chapter_id = ?", (chapter_id,))

    def list_clips(self, chapter_id: str) -> list[Clip]:
        with self.db.read_conn() as conn:
            rows = conn.execute(
                """
                SELECT c.* FROM clips c
                JOIN segments s ON c.segment_id = s.id
                WHERE c.chapter_id = ?
                ORDER BY s.seq_order ASC
                """,
                (chapter_id,),
            ).fetchall()
            return [
                Clip(
                    id=r["id"],
                    chapter_id=r["chapter_id"],
                    segment_id=r["segment_id"],
                    rendered_text=r["rendered_text"],
                    reference_id=r["reference_id"],
                    fish_model=r["fish_model"],
                    cache_key=r["cache_key"],
                    file_path=r["file_path"],
                    duration_sec=r["duration_sec"],
                    utf8_bytes=r["utf8_bytes"],
                    status=ClipStatus(r["status"]),
                    retry_count=r["retry_count"],
                    error_message=r["error_message"],
                    updated_at=r["updated_at"],
                )
                for r in rows
            ]

    def update_clip_result(
        self,
        clip_id: str,
        status: ClipStatus,
        *,
        file_path: str | None = None,
        duration_sec: float | None = None,
        retry_count: int | None = None,
        error_message: str | None = None,
    ) -> None:
        fields = ["status = ?", "updated_at = ?"]
        params: list[object] = [str(status), utc_now_iso()]
        if file_path is not None:
            fields.append("file_path = ?")
            params.append(file_path)
        if duration_sec is not None:
            fields.append("duration_sec = ?")
            params.append(duration_sec)
        if retry_count is not None:
            fields.append("retry_count = ?")
            params.append(retry_count)
        if error_message is not None:
            fields.append("error_message = ?")
            params.append(error_message)
        params.append(clip_id)
        with self.db.write_conn() as conn:
            conn.execute(f"UPDATE clips SET {', '.join(fields)} WHERE id = ?", params)

    # ---------- Dictionary & Usage ----------

    def list_dict_entries(self) -> list[DictEntry]:
        with self.db.read_conn() as conn:
            rows = conn.execute("SELECT * FROM dict_entries ORDER BY id ASC").fetchall()
            return [
                DictEntry(
                    id=r["id"],
                    key_text=r["key_text"],
                    entry_type=r["entry_type"],
                    value_text=r["value_text"],
                    note=r["note"],
                )
                for r in rows
            ]

    def upsert_dict_entry(self, entry: DictEntry) -> None:
        with self.db.write_conn() as conn:
            conn.execute(
                """
                INSERT INTO dict_entries (key_text, entry_type, value_text, note)
                VALUES (?, ?, ?, ?)
                ON CONFLICT(key_text) DO UPDATE SET
                    entry_type=excluded.entry_type,
                    value_text=excluded.value_text,
                    note=excluded.note
                """,
                (entry.key_text, entry.entry_type, entry.value_text, entry.note),
            )

    def delete_dict_entry(self, key_text: str) -> None:
        with self.db.write_conn() as conn:
            conn.execute("DELETE FROM dict_entries WHERE key_text = ?", (key_text,))

    def add_usage_log(self, log: UsageLog) -> None:
        with self.db.write_conn() as conn:
            conn.execute(
                """
                INSERT INTO usage_logs (
                    provider, model, chapter_id, input_units, cached_units,
                    output_units, estimated_cost, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    log.provider,
                    log.model,
                    log.chapter_id,
                    log.input_units,
                    log.cached_units,
                    log.output_units,
                    log.estimated_cost,
                    log.created_at,
                ),
            )

    def summarize_usage(self) -> dict[str, dict[str, float]]:
        with self.db.read_conn() as conn:
            rows = conn.execute(
                """
                SELECT provider,
                       SUM(input_units) AS in_u,
                       SUM(cached_units) AS cache_u,
                       SUM(output_units) AS out_u,
                       SUM(estimated_cost) AS cost
                FROM usage_logs
                GROUP BY provider
                """
            ).fetchall()
            return {
                r["provider"]: {
                    "input_units": float(r["in_u"] or 0),
                    "cached_units": float(r["cache_u"] or 0),
                    "output_units": float(r["out_u"] or 0),
                    "estimated_cost": float(r["cost"] or 0.0),
                }
                for r in rows
            }


class ProjectManager:
    """管理 data/projects 下的全部小说项目。"""

    def __init__(self, paths: PortablePaths) -> None:
        self.paths = paths

    def create_project(
        self,
        title: str,
        *,
        author: str = "",
        workflow_mode: WorkflowMode = WorkflowMode.AUTO,
        llm_profile_id: str = "deepseek_default",
        fish_model: str = "s3-pro-free",
        bgm_mode: BgmMode = BgmMode.OFF,
        default_bgm_id: str = "",
        bgm_volume_db: float = -18.0,
    ) -> tuple[Book, ProjectRepository]:
        project_id = f"prj_{uuid.uuid4().hex[:10]}"
        pdir = self.paths.project_dir(project_id)
        (pdir / "source").mkdir(parents=True, exist_ok=True)
        (pdir / "cache" / "clips").mkdir(parents=True, exist_ok=True)
        exports_dir = pdir / "exports"
        exports_dir.mkdir(parents=True, exist_ok=True)

        db = ProjectDatabase(pdir / "project.db")
        repo = ProjectRepository(db)
        book = Book(
            id=project_id,
            title=title.strip() or "未命名小说",
            author=author.strip(),
            workflow_mode=workflow_mode,
            llm_profile_id=llm_profile_id,
            fish_model=fish_model,
            bgm_mode=bgm_mode,
            default_bgm_id=default_bgm_id,
            bgm_volume_db=bgm_volume_db,
            export_dir=str(exports_dir),
        )
        repo.save_book(book)
        repo.ensure_special_characters()
        return book, repo

    def open_project(self, project_id: str) -> tuple[Book, ProjectRepository]:
        db_path = self.paths.project_dir(project_id) / "project.db"
        if not db_path.is_file():
            raise FileNotFoundError(f"找不到项目数据库: {db_path}")
        repo = ProjectRepository(ProjectDatabase(db_path))
        book = repo.get_book()
        if book is None:
            raise ValueError(f"项目数据损坏: {project_id}")
        repo.ensure_special_characters()
        return book, repo

    def list_projects(self) -> list[ProjectSummary]:
        summaries: list[ProjectSummary] = []
        if not self.paths.projects_dir.exists():
            return summaries
        for entry in self.paths.projects_dir.iterdir():
            db_path = entry / "project.db"
            if not entry.is_dir() or not db_path.is_file():
                continue
            try:
                repo = ProjectRepository(ProjectDatabase(db_path))
                book = repo.get_book()
                if not book:
                    continue
                chapters = repo.list_chapters()
                done_cnt = sum(1 for c in chapters if c.status == ChapterStatus.DONE)
                summaries.append(
                    ProjectSummary(
                        id=book.id,
                        title=book.title,
                        author=book.author,
                        db_path=str(db_path),
                        chapter_count=len(chapters),
                        done_count=done_cnt,
                        workflow_mode=book.workflow_mode,
                        fish_model=book.fish_model,
                        updated_at=book.updated_at,
                    )
                )
            except Exception:
                continue
        summaries.sort(key=lambda x: x.updated_at, reverse=True)
        return summaries

    def delete_project(self, project_id: str, keep_exports: bool = True) -> None:
        pdir = self.paths.project_dir(project_id)
        if not pdir.exists():
            return
        if keep_exports and (pdir / "exports").exists():
            for child in pdir.iterdir():
                if child.name == "exports":
                    continue
                if child.is_dir():
                    shutil.rmtree(child, ignore_errors=True)
                else:
                    child.unlink(missing_ok=True)
        else:
            shutil.rmtree(pdir, ignore_errors=True)
