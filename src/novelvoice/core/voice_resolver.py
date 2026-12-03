"""角色 → Fish Audio 音色解析与兜底音色池固定哈希分配。"""

from __future__ import annotations

import hashlib
import re

from novelvoice.core.models import AgeGroup, Character, Gender, VoiceAssignment, VoicePoolConfig

_MODEL_ID_HEX_RE = re.compile(r"\b([0-9a-fA-F]{32})\b")
_MODEL_URL_RE = re.compile(r"(?:modelId=|/m/)([0-9a-fA-F]{32})")


def extract_reference_id(user_input: str) -> str:
    """从粘贴的 Fish Audio 网页链接或纯文本中提取 32 位十六进制 reference_id。"""
    s = user_input.strip()
    if not s:
        return ""
    m = _MODEL_URL_RE.search(s)
    if m:
        return m.group(1).lower()
    m2 = _MODEL_ID_HEX_RE.search(s)
    if m2:
        return m2.group(1).lower()
    # 允许用户填入自定义/测试 ID
    return s


def _pool_key_for_character(character: Character) -> str:
    if character.id == "system":
        return "system"
    if character.age_group == AgeGroup.CHILD:
        return "child"
    gender = character.gender
    age = character.age_group
    if age == AgeGroup.TEEN:
        age = AgeGroup.YOUNG
    if gender in (Gender.MALE, Gender.FEMALE):
        return f"{gender.value}_{age.value}"
    return "default"


def resolve_voice_for_character(
    character: Character,
    assignments: dict[str, VoiceAssignment],
    voice_pool: VoicePoolConfig,
) -> VoiceAssignment:
    """解析角色最终使用的音色配置（已绑定 > 兜底音色池确定性哈希 > 旁白兜底）。"""
    explicit = assignments.get(character.id)
    if explicit and explicit.reference_id.strip():
        return explicit

    if character.id == "narrator" and voice_pool.narrator_voice_id.strip():
        return VoiceAssignment(
            character_id=character.id,
            reference_id=voice_pool.narrator_voice_id.strip(),
            voice_name=voice_pool.narrator_voice_name or "默认旁白",
            is_auto_assigned=True,
        )

    # 按 性别+年龄段 查找兜底池
    pool_key = _pool_key_for_character(character)
    candidates = [v.strip() for v in voice_pool.pools.get(pool_key, []) if v.strip()]
    if not candidates and character.gender in (Gender.MALE, Gender.FEMALE):
        # 同性别回退到 young 池
        candidates = [v.strip() for v in voice_pool.pools.get(f"{character.gender.value}_young", []) if v.strip()]
    if not candidates:
        candidates = [v.strip() for v in voice_pool.pools.get("default", []) if v.strip()]

    if candidates:
        digest = int(hashlib.sha256(character.name.encode("utf-8")).hexdigest(), 16)
        chosen = candidates[digest % len(candidates)]
        return VoiceAssignment(
            character_id=character.id,
            reference_id=chosen,
            voice_name=f"兜底池({pool_key})",
            is_auto_assigned=True,
        )

    # 最终回退到旁白音色（若连旁白也未设，返回空字符串让 Fish 使用默认音色）
    if voice_pool.narrator_voice_id.strip():
        return VoiceAssignment(
            character_id=character.id,
            reference_id=voice_pool.narrator_voice_id.strip(),
            voice_name=voice_pool.narrator_voice_name or "旁白兜底",
            is_auto_assigned=True,
        )

    return VoiceAssignment(
        character_id=character.id,
        reference_id="",
        voice_name="Fish 默认音色",
        is_auto_assigned=True,
    )
