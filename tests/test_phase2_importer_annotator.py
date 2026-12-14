"""Phase 2 测试：简中导入分章、清洗转义、预切分、DeepSeek 客户端与原文零改动保真校验。"""

from __future__ import annotations

import json
from pathlib import Path

import httpx
import pytest

from novelvoice.core.annotator import NovelAnnotator, validate_verbatim
from novelvoice.core.importer import clean_novel_text, detect_and_decode, import_txt_file, split_chapters
from novelvoice.core.llm_client import LlmClient, extract_and_repair_json
from novelvoice.core.models import Chapter, LlmProfile, SegmentType, ValidationState
from novelvoice.core.segmenter import segment_chapter
from novelvoice.infra.config import ResourceCatalog
from novelvoice.infra.paths import resolve_paths
from novelvoice.storage.repository import BUILTIN_SPECIAL_CHARACTERS


def test_gbk_decode_and_chapter_split(tmp_path: Path) -> None:
    sample = (
        "第一卷 风起青萍\n"
        "第一章 初见\n"
        "  夜色很深，[系统提示]突然响起，**叮**的一声。\n"
        "本章未完，请点击下一页继续阅读\n"
        "“你是谁？”林雪轻声问道，“为何深夜来此？”\n"
        "***\n"
        "他沉默片刻，答道：“过路人罢了。”\n"
        "第二章 离别\n"
        "次日清晨，雨已经停了。\n"
    )
    txt_file = tmp_path / "novel_gbk.txt"
    txt_file.write_bytes(sample.encode("gb18030"))

    enc, drafts = import_txt_file(
        txt_file,
        ad_patterns=["本章未完.*请点击下一页"],
    )
    assert enc == "gb18030"
    assert len(drafts) == 2
    assert drafts[0].volume_name == "第一卷 风起青萍"
    assert drafts[0].title == "第一章 初见"
    # 冲突符号转义与广告过滤生效
    assert "[" not in drafts[0].clean_text
    assert "【系统提示】" in drafts[0].clean_text
    assert "**叮**" not in drafts[0].clean_text
    assert "叮的一声" in drafts[0].clean_text
    assert "***" in drafts[0].clean_text  # 场景分隔符保留供 segmenter 识别
    assert "请点击下一页" not in drafts[0].clean_text
    assert drafts[1].title == "第二章 离别"


def test_segmenter_quotes_and_long_text() -> None:
    text = (
        "夜色渐深。\n"
        "他冷冷地看着对方：“你以为这样就能赢吗？”她笑了笑，“试试不就知道了。”\n"
        "***\n"
        + ("这是一段非常长的旁白句子用来测试切分能力。" * 15)
    )
    segs = segment_chapter("c0001", text, chapter_title="第一章 夜色", include_title=True, max_segment_chars=100)
    assert segs[0].seg_type == SegmentType.TITLE
    dialogues = [s for s in segs if s.seg_type == SegmentType.DIALOGUE]
    assert len(dialogues) == 2
    assert dialogues[0].raw_text == "“你以为这样就能赢吗？”"
    assert dialogues[1].raw_text == "“试试不就知道了。”"
    breaks = [s for s in segs if s.seg_type == SegmentType.SCENE_BREAK]
    assert len(breaks) == 1 and breaks[0].pause_after_ms == 1500
    # 所有长段落都被安全拆到 <= 100 字
    for s in segs:
        assert len(s.raw_text) <= 100


def test_json_repair_and_verbatim_validator(tmp_path: Path) -> None:
    repaired = extract_and_repair_json('```json\n{"segments": [{"id": "1", "text": "你好"\n```')
    assert repaired["segments"][0]["id"] == "1"

    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)

    # 合法白名单标签通过
    cleaned, state, err = validate_verbatim("你又来做什么？", "你又来<emphasis>做什么</emphasis>？", catalog)
    assert state == ValidationState.OK and not err
    assert cleaned == "你又来<emphasis>做什么</emphasis>？"

    # 非白名单标签自动剔除但原文一致 -> REPAIRED
    cleaned2, state2, _ = validate_verbatim("你又来做什么？", "<badtag>你又来</badtag>做什么？", catalog)
    assert state2 == ValidationState.REPAIRED
    assert cleaned2 == "你又来做什么？"

    # 篡改原文 -> ERROR
    _, state3, err3 = validate_verbatim("你又来做什么？", "你又来干什么？", catalog)
    assert state3 == ValidationState.ERROR and "原文不一致" in err3


@pytest.mark.asyncio
async def test_annotator_with_mock_deepseek_and_retry(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)

    chapter = Chapter(
        id="c0001",
        chapter_index=1,
        title="第一章 夜雨",
        raw_text="雨落了下来。\n“别走！”林晚喊道。",
        clean_text="雨落了下来。\n“别走！”林晚喊道。",
        char_count=16,
    )
    segs = segment_chapter(chapter.id, chapter.clean_text)

    call_count = 0

    def handler(request: httpx.Request) -> httpx.Response:
        nonlocal call_count
        call_count += 1
        body = json.loads(request.content.decode("utf-8"))
        # 验证 DeepSeek json_object 模式被正确发送
        assert body["response_format"] == {"type": "json_object"}
        assert body["model"] == "deepseek-chat"

        if call_count == 1:
            # 第一次故意篡改第 2 句原文，触发自动重试校验！
            resp_json = {
                "segments": [
                    {
                        "id": segs[0].id,
                        "speaker": "narrator",
                        "emotion": "calm",
                        "direction": "",
                        "sfx_before": "",
                        "annotated": segs[0].raw_text,
                        "pause_after_ms": 500,
                        "bgm_mood": "sad",
                        "confidence": 0.98,
                    },
                    {
                        "id": segs[1].id,
                        "speaker": "林晚",
                        "emotion": "anxious",
                        "direction": "急切挽留",
                        "sfx_before": "",
                        "annotated": "“不要走！”",  # 故意改动“别”->“不要”
                        "pause_after_ms": 300,
                        "bgm_mood": "",
                        "confidence": 0.95,
                    },
                    {
                        "id": segs[2].id,
                        "speaker": "narrator",
                        "emotion": "",
                        "direction": "",
                        "sfx_before": "",
                        "annotated": segs[2].raw_text,
                        "pause_after_ms": 400,
                        "bgm_mood": "",
                        "confidence": 0.99,
                    },
                ],
                "new_characters": [
                    {"name": "林晚", "gender": "female", "age_group": "young", "personality": "温柔坚定"}
                ],
                "summary": "雨夜林晚挽留主角。",
            }
        else:
            # 第二次定向重试，只发来了未通过校验的那 1 句，这次严格保持原文
            resp_json = {
                "segments": [
                    {
                        "id": segs[1].id,
                        "speaker": "林晚",
                        "emotion": "anxious",
                        "direction": "急切挽留",
                        "sfx_before": "gasping",
                        "annotated": "“<forceful>别走</forceful>！”",
                        "pause_after_ms": 300,
                        "bgm_mood": "",
                        "confidence": 0.96,
                    }
                ],
                "new_characters": [
                    {"name": "林晚", "gender": "female", "age_group": "young"}
                ],
                "summary": "",
            }

        return httpx.Response(
            200,
            json={
                "model": "deepseek-chat",
                "choices": [{"message": {"content": json.dumps(resp_json, ensure_ascii=False)}}],
                "usage": {"prompt_tokens": 300, "completion_tokens": 120, "prompt_cache_hit_tokens": 200},
            },
        )

    client = LlmClient(
        profile=LlmProfile(),
        api_key="sk-test-key",
        catalog=catalog,
        transport=httpx.MockTransport(handler),
    )
    annotator = NovelAnnotator(catalog)
    result = await annotator.annotate_chapter(chapter, segs, BUILTIN_SPECIAL_CHARACTERS, client)
    await client.aclose()

    assert call_count == 2
    assert len(result.new_characters) == 1
    assert result.new_characters[0].name == "林晚"
    assert result.segments[1].annotated_text == "“<forceful>别走</forceful>！”"
    assert result.segments[1].validation_state == ValidationState.OK
    assert result.segments[1].speaker_id == result.new_characters[0].id
    assert result.segments[0].bgm_mood == "sad"
    assert result.usage_logs[0].cached_units == 200


@pytest.mark.asyncio
async def test_llm_optional_reasoning_effort_payload(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)

    # 1. 模型字段：默认 None，空白字符串归一化为 None，非空字符串去除首尾空格
    assert LlmProfile().reasoning_effort is None
    assert LlmProfile(reasoning_effort="   ").reasoning_effort is None
    assert LlmProfile(reasoning_effort=" high ").reasoning_effort == "high"

    captured_payloads: list[dict[str, object]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        body = json.loads(request.content.decode("utf-8"))
        captured_payloads.append(body)
        return httpx.Response(
            200,
            json={
                "model": body["model"],
                "choices": [{"message": {"content": '{"ok": true}'}}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5},
            },
        )

    # 2. 未设置 reasoning_effort 时，请求体绝对不应携带该字段
    c_none = LlmClient(
        profile=LlmProfile(reasoning_effort=None),
        api_key="sk-test",
        catalog=catalog,
        transport=httpx.MockTransport(handler),
    )
    await c_none.chat([{"role": "user", "content": "hi"}])
    assert "reasoning_effort" not in captured_payloads[-1]

    # 单次调用可按需覆盖传入 reasoning_effort
    await c_none.chat([{"role": "user", "content": "hi"}], reasoning_effort="low")
    assert captured_payloads[-1]["reasoning_effort"] == "low"
    await c_none.aclose()

    # 3. Profile 配置了 reasoning_effort 时，自动随请求发送，且 test_connection 放宽 max_tokens
    c_high = LlmClient(
        profile=LlmProfile(reasoning_effort="high"),
        api_key="sk-test",
        catalog=catalog,
        transport=httpx.MockTransport(handler),
    )
    ok, _, _ = await c_high.test_connection()
    assert ok
    assert captured_payloads[-1]["reasoning_effort"] == "high"
    assert int(captured_payloads[-1]["max_tokens"]) >= 1024  # type: ignore[arg-type]

    # 单次传入空字符串可显式关闭该字段
    await c_high.chat([{"role": "user", "content": "hi"}], reasoning_effort="")
    assert "reasoning_effort" not in captured_payloads[-1]
    await c_high.aclose()
