"""Phase 1 测试：便携路径、密钥存储、脱敏日志、配置加载、SQLite 仓储与音频缓存。"""

from __future__ import annotations

import logging
from pathlib import Path

from novelvoice.core.models import (
    Chapter,
    ChapterStatus,
    Character,
    Gender,
    Segment,
    SegmentType,
    VoiceAssignment,
    WorkflowMode,
)
from novelvoice.infra.config import ConfigStore, ResourceCatalog
from novelvoice.infra.logging_setup import mask_sensitive_text, setup_logging
from novelvoice.infra.paths import resolve_paths
from novelvoice.infra.secrets import SecretStore
from novelvoice.storage.cache import ClipCache, compute_clip_cache_key
from novelvoice.storage.repository import ProjectManager


def test_paths_and_resource_catalog(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    assert paths.data_dir.is_dir()
    assert paths.bgm_dir.is_dir()
    catalog = ResourceCatalog(paths)
    assert "s3-pro-free" in catalog.valid_fish_model_ids()
    assert "s1" not in catalog.valid_fish_model_ids()
    free_info = catalog.get_fish_model_info("s3-pro-free")
    assert "low" not in free_info["allowed_latencies"]
    assert catalog.is_reasoning_model("deepseek-reasoner")
    assert not catalog.is_reasoning_model("deepseek-chat")
    assert "原文零改动" in catalog.load_prompt("segment_annotate")


def test_secret_store_and_log_masking(tmp_path: Path) -> None:
    store = SecretStore(tmp_path / "secrets.bin")
    store.set("deepseek_key", "sk-1234567890abcdef")
    store.set("fish_key", "fish_secret_987654321")

    reloaded = SecretStore(tmp_path / "secrets.bin")
    assert reloaded.get("deepseek_key") == "sk-1234567890abcdef"
    assert reloaded.get("fish_key") == "fish_secret_987654321"

    # 确保磁盘文件中不直接以明文存放（至少经过封装/加密）
    raw_bytes = (tmp_path / "secrets.bin").read_bytes()
    assert b"sk-1234567890abcdef" not in raw_bytes

    logger = setup_logging(tmp_path / "logs", secret_provider=reloaded.all_values_for_masking, level=logging.INFO)
    logger.info("Authorization: Bearer fish_secret_987654321 key=sk-1234567890abcdef")
    for h in logger.handlers:
        h.flush()
    log_text = (tmp_path / "logs" / "novelvoice.log").read_text(encoding="utf-8")
    assert "fish_secret_987654321" not in log_text
    assert "sk-1234567890abcdef" not in log_text
    assert "***REDACTED***" in mask_sensitive_text("Bearer abcdef123456")


def test_config_and_project_repository(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    cfg_store = ConfigStore(paths)
    cfg = cfg_store.load_config()
    assert cfg.fish.model == "s3-pro-free"
    assert cfg.get_active_llm_profile().base_url == "https://api.deepseek.com"

    pm = ProjectManager(paths)
    book, repo = pm.create_project("雪中悍刀行测试", author="测试作者", workflow_mode=WorkflowMode.AUTO)
    assert book.fish_model == "s3-pro-free"
    assert len(repo.list_characters()) >= 6

    repo.upsert_chapters(
        [
            Chapter(
                id="c0001",
                chapter_index=1,
                title="第一章 初入江湖",
                raw_text="风雪夜归人。",
                clean_text="风雪夜归人。",
                char_count=6,
            )
        ]
    )
    ch1 = repo.get_chapter("c0001")
    assert ch1 is not None and ch1.status == ChapterStatus.RAW

    # 新增角色与合并
    repo.upsert_character(Character(id="char_a", name="徐凤年", gender=Gender.MALE))
    repo.upsert_character(Character(id="char_b", name="世子殿下", gender=Gender.MALE))
    repo.replace_chapter_segments(
        "c0001",
        [
            Segment(
                id="c0001-p001-s01",
                chapter_id="c0001",
                seq_order=1,
                seg_type=SegmentType.DIALOGUE,
                speaker_id="char_b",
                raw_text="走吧。",
                annotated_text="走吧。",
            )
        ],
    )
    repo.merge_characters("char_b", "char_a")
    segs = repo.list_segments("c0001")
    assert segs[0].speaker_id == "char_a"
    merged = repo.find_character_by_name_or_alias("世子殿下")
    assert merged is not None and merged.id == "char_a"

    repo.save_voice_assignment(VoiceAssignment(character_id="char_a", reference_id="ref_123", voice_name="青年男"))
    assert repo.list_voice_assignments()["char_a"].reference_id == "ref_123"

    summaries = pm.list_projects()
    assert len(summaries) == 1 and summaries[0].chapter_count == 1


def test_clip_cache(tmp_path: Path) -> None:
    cache = ClipCache(tmp_path / "clips")
    k1 = compute_clip_cache_key(
        rendered_text="你好世界",
        reference_id="ref1",
        fish_model="s3-pro-free",
        speed=1.0,
        volume_db=0.0,
        latency="normal",
        normalize=True,
        audio_format="mp3",
        mp3_bitrate=192,
        sample_rate=44100,
    )
    k2 = compute_clip_cache_key(
        rendered_text="你好世界！",
        reference_id="ref1",
        fish_model="s3-pro-free",
        speed=1.0,
        volume_db=0.0,
        latency="normal",
        normalize=True,
        audio_format="mp3",
        mp3_bitrate=192,
        sample_rate=44100,
    )
    assert k1 != k2
    assert cache.get(k1) is None
    saved = cache.put_bytes(k1, b"ID3fakeaudio")
    assert saved.is_file()
    assert cache.get(k1) == saved
    assert cache.total_size_bytes() == len(b"ID3fakeaudio")
