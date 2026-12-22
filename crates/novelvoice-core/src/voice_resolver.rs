//! 角色 → Fish Audio 音色解析与兜底音色池固定哈希分配（与 v1.x 一致）。

use novelvoice_domain::{AgeGroup, Character, Gender, VoiceAssignment, VoicePoolConfig};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::OnceLock;

fn model_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:modelId=|/m/)([0-9a-fA-F]{32})").unwrap())
}

fn model_id_hex_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b([0-9a-fA-F]{32})\b").unwrap())
}

pub fn extract_reference_id(user_input: &str) -> String {
    let s = user_input.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Some(cap) = model_url_re().captures(s) {
        return cap[1].to_ascii_lowercase();
    }
    if let Some(cap) = model_id_hex_re().captures(s) {
        return cap[1].to_ascii_lowercase();
    }
    s.to_string()
}

fn pool_key_for_character(character: &Character) -> String {
    if character.id == "system" {
        return "system".to_string();
    }
    if character.age_group == AgeGroup::Child {
        return "child".to_string();
    }
    let age = if character.age_group == AgeGroup::Teen {
        AgeGroup::Young
    } else {
        character.age_group
    };
    match character.gender {
        Gender::Male | Gender::Female => format!("{}_{}", character.gender.as_str(), age.as_str()),
        Gender::Unknown => "default".to_string(),
    }
}

fn sha256_mod(name: &str, modulus: usize) -> usize {
    let digest = Sha256::digest(name.as_bytes());
    let mut rem = 0usize;
    for &b in digest.iter() {
        rem = (rem * 256 + b as usize) % modulus;
    }
    rem
}

pub fn resolve_voice_for_character(
    character: &Character,
    assignments: &BTreeMap<String, VoiceAssignment>,
    voice_pool: &VoicePoolConfig,
) -> VoiceAssignment {
    if let Some(explicit) = assignments.get(&character.id) {
        let trimmed = explicit.reference_id.trim();
        if !trimmed.is_empty() {
            let mut out = explicit.clone();
            out.reference_id = trimmed.to_string();
            return out;
        }
    }

    if character.id == "narrator" && !voice_pool.narrator_voice_id.trim().is_empty() {
        return VoiceAssignment {
            character_id: character.id.clone(),
            reference_id: voice_pool.narrator_voice_id.trim().to_string(),
            voice_name: if voice_pool.narrator_voice_name.is_empty() {
                "默认旁白".to_string()
            } else {
                voice_pool.narrator_voice_name.clone()
            },
            is_auto_assigned: true,
            ..Default::default()
        };
    }

    let pool_key = pool_key_for_character(character);
    let get_non_empty = |k: &str| -> Vec<String> {
        voice_pool
            .pools
            .get(k)
            .map(|list| {
                list.iter()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut candidates = get_non_empty(&pool_key);
    if candidates.is_empty() && matches!(character.gender, Gender::Male | Gender::Female) {
        candidates = get_non_empty(&format!("{}_young", character.gender.as_str()));
    }
    if candidates.is_empty() {
        candidates = get_non_empty("default");
    }

    if !candidates.is_empty() {
        let idx = sha256_mod(&character.name, candidates.len());
        return VoiceAssignment {
            character_id: character.id.clone(),
            reference_id: candidates[idx].clone(),
            voice_name: format!("兜底池({pool_key})"),
            is_auto_assigned: true,
            ..Default::default()
        };
    }

    if !voice_pool.narrator_voice_id.trim().is_empty() {
        return VoiceAssignment {
            character_id: character.id.clone(),
            reference_id: voice_pool.narrator_voice_id.trim().to_string(),
            voice_name: if voice_pool.narrator_voice_name.is_empty() {
                "旁白兜底".to_string()
            } else {
                voice_pool.narrator_voice_name.clone()
            },
            is_auto_assigned: true,
            ..Default::default()
        };
    }

    VoiceAssignment {
        character_id: character.id.clone(),
        reference_id: String::new(),
        voice_name: "Fish 默认音色".to_string(),
        is_auto_assigned: true,
        ..Default::default()
    }
}
