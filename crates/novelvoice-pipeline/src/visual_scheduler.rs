//! 角色定妆照补齐与分镜双参考图生图调度器（跨场景并发 + 同场景串联、SHA-256 缓存复用、最简失败跳过）。

use novelvoice_core::{
    ImageCallMeta, ImageClient, ImageErrorKind, ImageGenRequest, ReferenceImageInput,
    TaskControlGate, build_character_sheet_prompt,
};
use novelvoice_domain::{
    Book, Chapter, Character, ShotStatus, StoryboardShot, UsageLog,
};
use novelvoice_infra::ResourceCatalog;
use novelvoice_storage::{
    ImageCache, ImageCacheKeyInput, ProjectRepository, compute_image_cache_key, hash_file_sha256,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Semaphore;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VisualSummary {
    pub total_shots: usize,
    pub done_shots: usize,
    pub cached_hits: usize,
    pub failed_shots: usize,
    pub auto_sheets_generated: usize,
    pub halted_kind: String, // auth | insufficient_balance | cancelled | paused
    pub halted_reason: String,
}

pub type VisualProgressHook = Arc<dyn Fn(usize, usize) + Send + Sync>;

pub struct VisualScheduler {
    pub repo: Arc<ProjectRepository>,
    pub image_cache: ImageCache,
    pub catalog: ResourceCatalog,
    pub image_client: Arc<ImageClient>,
    pub project_dir: PathBuf,
}

impl VisualScheduler {
    pub fn new(
        repo: Arc<ProjectRepository>,
        image_cache: ImageCache,
        catalog: ResourceCatalog,
        image_client: Arc<ImageClient>,
        project_dir: PathBuf,
    ) -> Self {
        Self {
            repo,
            image_cache,
            catalog,
            image_client,
            project_dir,
        }
    }

    fn character_asset_dir(&self) -> PathBuf {
        self.project_dir.join("assets").join("characters")
    }

    fn chapter_storyboard_dir(&self, chapter_id: &str) -> PathBuf {
        self.project_dir
            .join("assets")
            .join("storyboards")
            .join(chapter_id)
    }

    /// 为单个角色生成并保存固定定妆照。
    pub async fn generate_character_sheet(
        &self,
        book: &Book,
        character: &Character,
        force: bool,
        control_gate: Option<Arc<TaskControlGate>>,
    ) -> Result<Character, String> {
        if !force && character.ref_image_locked && !character.ref_image_path.is_empty()
            && Path::new(&character.ref_image_path).is_file() {
                return Ok(character.clone());
            }
        if let Some(gate) = &control_gate
            && !gate.wait_if_paused("").await {
                return Err("任务已中止".to_string());
            }

        let _ = self.repo.update_character_visual(
            &character.id,
            None,
            None,
            Some("generating"),
            Some(""),
            None,
        );

        let (prompt, negative_prompt) = build_character_sheet_prompt(&self.catalog, book, character);
        let style_prompt = self
            .catalog
            .resolve_visual_style_prompt(&book.visual_style_preset, &book.visual_style_prompt);

        let cache_key = compute_image_cache_key(&ImageCacheKeyInput {
            api_format: self.image_client.profile.api_format.as_str(),
            model: &self.image_client.profile.model,
            aspect_ratio: "3:4",
            quality: &self.image_client.profile.quality,
            visual_style_prompt: &style_prompt,
            negative_prompt: &negative_prompt,
            prompt: &prompt,
            reference_hashes: &[],
        });

        let cached = if force {
            None
        } else {
            self.image_cache.get_any_ext(&cache_key)
        };

        let saved_path = if let Some(cp) = cached {
            let ext = cp.extension().and_then(|e| e.to_str()).unwrap_or("png");
            let dir = self.character_asset_dir();
            let _ = fs::create_dir_all(&dir);
            let dst = dir.join(format!("{}.{ext}", character.id));
            fs::copy(&cp, &dst).map_err(|e| format!("复制定妆照缓存失败：{e}"))?;
            dst
        } else {
            let req = ImageGenRequest {
                prompt,
                negative_prompt,
                aspect_ratio: "3:4".to_string(),
                reference_images: Vec::new(),
                meta: ImageCallMeta {
                    step_label: format!("角色定妆照 · {}", character.name),
                    character_id: character.id.clone(),
                    ..Default::default()
                },
            };
            let _inflight = control_gate
                .as_ref()
                .map(|g| g.track_image_inflight(""));
            let res = if let Some(gate) = &control_gate {
                tokio::select! {
                    _ = gate.wait_cancelled("") => {
                        let _ = self.repo.update_character_visual(
                            &character.id, None, None, Some("none"), Some("任务已中止"), None
                        );
                        return Err("任务已中止".to_string());
                    }
                    r = self.image_client.generate(&req) => r
                }
            } else {
                self.image_client.generate(&req).await
            };
            drop(_inflight);

            match res {
                Ok(img) => {
                    let _ = self.image_cache.put_bytes(&cache_key, &img.bytes, &img.ext);
                    let dir = self.character_asset_dir();
                    fs::create_dir_all(&dir).map_err(|e| format!("创建定妆照目录失败：{e}"))?;
                    let dst = dir.join(format!("{}.{}", character.id, img.ext));
                    let tmp = novelvoice_infra::unique_temp_path(&dst, "sheet");
                    fs::write(&tmp, &img.bytes).map_err(|e| format!("保存定妆照失败：{e}"))?;
                    novelvoice_infra::replace_file_atomic(&tmp, &dst)
                        .map_err(|e| format!("保存定妆照失败：{e}"))?;
                    let _ = self.repo.add_usage_log(&UsageLog {
                        provider: "image".to_string(),
                        model: img.model,
                        input_units: 1,
                        output_units: img.bytes.len() as i64,
                        ..Default::default()
                    });
                    dst
                }
                Err(err) => {
                    let msg = err.to_string();
                    let _ = self.repo.update_character_visual(
                        &character.id,
                        None,
                        None,
                        Some("failed"),
                        Some(&msg),
                        None,
                    );
                    return Err(msg);
                }
            }
        };

        let path_str = saved_path.to_string_lossy().to_string();
        self.repo
            .update_character_visual(
                &character.id,
                None,
                Some(&path_str),
                Some("done"),
                Some(""),
                None,
            )
            .map_err(|e| e.to_string())?;

        let mut updated = character.clone();
        updated.ref_image_path = path_str;
        updated.ref_image_status = "done".to_string();
        updated.ref_image_error.clear();
        Ok(updated)
    }

    /// 扫描章节分镜中涉及的非特殊主配角，为缺少定妆照的角色自动补齐。
    pub async fn ensure_missing_sheets_for_shots(
        self: &Arc<Self>,
        book: &Book,
        shots: &[StoryboardShot],
        control_gate: Option<Arc<TaskControlGate>>,
    ) -> usize {
        let Ok(chars) = self.repo.list_characters() else {
            return 0;
        };
        let mut needed: HashSet<String> = HashSet::new();
        for s in shots {
            for cid in &s.character_ids {
                needed.insert(cid.clone());
            }
        }
        let missing: Vec<Character> = chars
            .into_iter()
            .filter(|ch| {
                !ch.is_special
                    && needed.contains(&ch.id)
                    && ch.importance != "minor"
                    && (ch.ref_image_path.is_empty() || !Path::new(&ch.ref_image_path).is_file())
            })
            .collect();
        if missing.is_empty() {
            return 0;
        }
        let sem = Arc::new(Semaphore::new(
            self.image_client.profile.concurrency.max(1),
        ));
        let mut handles = Vec::with_capacity(missing.len());
        for ch in missing {
            let sched = Arc::clone(self);
            let book_c = book.clone();
            let gate_c = control_gate.clone();
            let sem_c = Arc::clone(&sem);
            handles.push(tokio::spawn(async move {
                let Ok(_permit) = sem_c.acquire_owned().await else {
                    return false;
                };
                if gate_c.as_ref().is_some_and(|g| g.is_global_cancelled()) {
                    return false;
                }
                sched
                    .generate_character_sheet(&book_c, &ch, false, gate_c)
                    .await
                    .is_ok()
            }));
        }
        let mut count = 0usize;
        for h in handles {
            if matches!(h.await, Ok(true)) {
                count += 1;
            }
        }
        count
    }

    fn build_shot_prompt_and_refs(
        &self,
        book: &Book,
        shot: &StoryboardShot,
        chars_by_id: &HashMap<String, Character>,
        prev_scene_ref: Option<&Path>,
    ) -> (String, String, Vec<ReferenceImageInput>, Vec<(String, String)>) {
        let style = self
            .catalog
            .resolve_visual_style_prompt(&book.visual_style_preset, &book.visual_style_prompt);

        let is_body_base = !book
            .character_sheet_mode
            .trim()
            .eq_ignore_ascii_case("costumed");
        let mut refs: Vec<ReferenceImageInput> = Vec::new();
        let mut ref_hashes: Vec<(String, String)> = Vec::new();
        let mut char_notes: Vec<String> = Vec::new();
        let mut has_body_base_char_ref = false;

        for cid in shot.character_ids.iter().take(3) {
            if let Some(ch) = chars_by_id.get(cid) {
                if ch.is_special {
                    continue;
                }
                if !ch.appearance_prompt.trim().is_empty() {
                    char_notes.push(format!("{}（{}）", ch.name, ch.appearance_prompt.trim()));
                } else {
                    char_notes.push(ch.name.clone());
                }
                if !ch.ref_image_path.is_empty() {
                    let p = PathBuf::from(&ch.ref_image_path);
                    if p.is_file()
                        && let Ok(h) = hash_file_sha256(&p) {
                            let label = if is_body_base {
                                has_body_base_char_ref = true;
                                format!("character_body:{}", ch.name)
                            } else {
                                format!("character:{}", ch.name)
                            };
                            refs.push(ReferenceImageInput {
                                label: label.clone(),
                                path: p,
                            });
                            ref_hashes.push((label, h));
                        }
                }
            }
        }

        if shot.use_prev_scene_ref
            && let Some(prev_p) = prev_scene_ref
                && prev_p.is_file()
                    && let Ok(h) = hash_file_sha256(prev_p) {
                        refs.push(ReferenceImageInput {
                            label: "scene_prev".to_string(),
                            path: prev_p.to_path_buf(),
                        });
                        ref_hashes.push(("scene_prev".to_string(), h));
                    }

        // 将最关键的「核心画面内容」置顶（紧跟画风），避免被冗长元信息稀释生图模型注意力
        let mut prompt_parts = vec![
            format!("画风：{style}"),
            format!("核心画面：{}", shot.visual_prompt.trim()),
        ];
        if !shot.shot_type.trim().is_empty() {
            prompt_parts.push(format!("镜头景别：{}", shot.shot_type.trim()));
        }
        if !shot.location.trim().is_empty() || !shot.time_weather.trim().is_empty() {
            prompt_parts.push(format!(
                "场景环境：{} {}",
                shot.location.trim(),
                shot.time_weather.trim()
            ));
        }
        if !char_notes.is_empty() {
            prompt_parts.push(format!("出场人物外貌锚点：{}", char_notes.join("；")));
        }
        if has_body_base_char_ref {
            prompt_parts.push("参考图说明：角色参考图仅用于锁定五官相貌、发型与身高胖瘦体态；画面中的衣着状态、动作姿态与互动完全按「核心画面」如实绘制，不要保留参考图里的素色打底服。".to_string());
        }
        prompt_parts.push("画面内不要出现任何字幕、对话框、文字或水印。".to_string());

        (
            prompt_parts.join("\n"),
            book.visual_negative_prompt.trim().to_string(),
            refs,
            ref_hashes,
        )
    }

    /// 生成或重绘单个分镜镜头（支持 SHA-256 缓存复用）。
    #[allow(clippy::too_many_arguments)]
    pub async fn generate_single_shot(
        &self,
        book: &Book,
        chapter: &Chapter,
        shot: &StoryboardShot,
        prev_scene_ref: Option<&Path>,
        force: bool,
        control_gate: Option<Arc<TaskControlGate>>,
    ) -> Result<(StoryboardShot, bool), (String, Option<ImageErrorKind>)> {
        let chars_by_id: HashMap<String, Character> = self
            .repo
            .list_characters()
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.id.clone(), c))
            .collect();

        let (prompt, negative_prompt, refs, ref_hashes) =
            self.build_shot_prompt_and_refs(book, shot, &chars_by_id, prev_scene_ref);
        let style = self
            .catalog
            .resolve_visual_style_prompt(&book.visual_style_preset, &book.visual_style_prompt);
        let cache_key = compute_image_cache_key(&ImageCacheKeyInput {
            api_format: self.image_client.profile.api_format.as_str(),
            model: &self.image_client.profile.model,
            aspect_ratio: &book.aspect_ratio,
            quality: &self.image_client.profile.quality,
            visual_style_prompt: &style,
            negative_prompt: &negative_prompt,
            prompt: &prompt,
            reference_hashes: &ref_hashes,
        });

        let _ = self.repo.update_shot_result(
            &shot.id,
            ShotStatus::Running,
            None,
            Some(&cache_key),
            Some(""),
        );

        let cached = if force {
            None
        } else {
            self.image_cache.get_any_ext(&cache_key)
        };

        let out_dir = self.chapter_storyboard_dir(&chapter.id);
        let _ = fs::create_dir_all(&out_dir);

        if let Some(cp) = cached {
            let ext = cp.extension().and_then(|e| e.to_str()).unwrap_or("png");
            let dst = out_dir.join(format!("shot_{:04}.{ext}", shot.shot_index + 1));
            if let Err(e) = fs::copy(&cp, &dst) {
                let msg = format!("复制分镜缓存图失败：{e}");
                let _ = self.repo.update_shot_result(
                    &shot.id,
                    ShotStatus::Failed,
                    None,
                    Some(&cache_key),
                    Some(&msg),
                );
                return Err((msg, None));
            }
            let p_str = dst.to_string_lossy().to_string();
            let _ = self.repo.update_shot_result(
                &shot.id,
                ShotStatus::Done,
                Some(&p_str),
                Some(&cache_key),
                Some(""),
            );
            let mut updated = shot.clone();
            updated.image_path = p_str;
            updated.cache_key = cache_key;
            updated.status = ShotStatus::Done;
            updated.error_message.clear();
            return Ok((updated, true));
        }

        let req = ImageGenRequest {
            prompt,
            negative_prompt,
            aspect_ratio: book.aspect_ratio.clone(),
            reference_images: refs,
            meta: ImageCallMeta {
                step_label: format!(
                    "第{}章 分镜 #{:02}（{}）",
                    chapter.chapter_index,
                    shot.shot_index + 1,
                    shot.scene_id
                ),
                chapter_id: chapter.id.clone(),
                shot_id: shot.id.clone(),
                ..Default::default()
            },
        };

        let _inflight = control_gate
            .as_ref()
            .map(|g| g.track_image_inflight(&chapter.id));
        let res = if let Some(gate) = &control_gate {
            tokio::select! {
                _ = gate.wait_cancelled(&chapter.id) => {
                    let _ = self.repo.update_shot_result(
                        &shot.id, ShotStatus::Pending, None, Some(&cache_key), Some("任务已中止")
                    );
                    return Err(("任务已中止".to_string(), None));
                }
                r = self.image_client.generate(&req) => r
            }
        } else {
            self.image_client.generate(&req).await
        };
        drop(_inflight);

        match res {
            Ok(img) => {
                let _ = self.image_cache.put_bytes(&cache_key, &img.bytes, &img.ext);
                let dst = out_dir.join(format!("shot_{:04}.{}", shot.shot_index + 1, img.ext));
                let tmp = novelvoice_infra::unique_temp_path(&dst, "shot");
                if let Err(e) = fs::write(&tmp, &img.bytes)
                    .and_then(|_| novelvoice_infra::replace_file_atomic(&tmp, &dst))
                {
                    let msg = format!("写入分镜图失败：{e}");
                    let _ = self.repo.update_shot_result(
                        &shot.id,
                        ShotStatus::Failed,
                        None,
                        Some(&cache_key),
                        Some(&msg),
                    );
                    return Err((msg, None));
                }
                let _ = self.repo.add_usage_log(&UsageLog {
                    provider: "image".to_string(),
                    model: img.model,
                    chapter_id: chapter.id.clone(),
                    input_units: 1,
                    output_units: img.bytes.len() as i64,
                    ..Default::default()
                });
                let p_str = dst.to_string_lossy().to_string();
                let _ = self.repo.update_shot_result(
                    &shot.id,
                    ShotStatus::Done,
                    Some(&p_str),
                    Some(&cache_key),
                    Some(""),
                );
                let mut updated = shot.clone();
                updated.image_path = p_str;
                updated.cache_key = cache_key;
                updated.status = ShotStatus::Done;
                updated.error_message.clear();
                Ok((updated, false))
            }
            Err(err) => {
                let kind = err.kind;
                let msg = err.to_string();
                let _ = self.repo.update_shot_result(
                    &shot.id,
                    ShotStatus::Failed,
                    None,
                    Some(&cache_key),
                    Some(&msg),
                );
                Err((msg, Some(kind)))
            }
        }
    }

    /// 跨场景并发 + 同场景串联执行全章分镜出图；单镜失败记录错误并跳过（最简透明策略）。
    pub async fn generate_chapter_visuals(
        self: Arc<Self>,
        book: Book,
        chapter: Chapter,
        shots: Vec<StoryboardShot>,
        control_gate: Arc<TaskControlGate>,
        bypass_cache: bool,
        on_progress: Option<VisualProgressHook>,
    ) -> VisualSummary {
        let total = shots.len();
        if total == 0 {
            let _ = self
                .repo
                .update_chapter_outputs(&chapter.id, None, None, None, Some("done"));
            return VisualSummary::default();
        }

        let _ = self
            .repo
            .update_chapter_outputs(&chapter.id, None, None, None, Some("generating"));

        // 1. 出图前自动补齐缺失的主/配角定妆照
        let auto_sheets = self
            .ensure_missing_sheets_for_shots(&book, &shots, Some(Arc::clone(&control_gate)))
            .await;

        // 2. 按连续 scene_id 分组：不同场景并发，同场景内串联传递最近一张成功图
        let mut scene_groups: Vec<Vec<StoryboardShot>> = Vec::new();
        for shot in shots {
            if let Some(last_group) = scene_groups.last_mut()
                && last_group[0].scene_id == shot.scene_id
            {
                last_group.push(shot);
                continue;
            }
            scene_groups.push(vec![shot]);
        }

        let sem = Arc::new(Semaphore::new(
            self.image_client.profile.concurrency.max(1),
        ));
        let done_counter = Arc::new(AtomicUsize::new(0));
        let cached_counter = Arc::new(AtomicUsize::new(0));
        let failed_counter = Arc::new(AtomicUsize::new(0));
        let completed_counter = Arc::new(AtomicUsize::new(0));
        let halt_state: Arc<parking_lot::Mutex<Option<(String, String)>>> =
            Arc::new(parking_lot::Mutex::new(None));

        let mut handles = Vec::with_capacity(scene_groups.len());
        for group in scene_groups {
            let sched = Arc::clone(&self);
            let book_c = book.clone();
            let ch_c = chapter.clone();
            let gate = Arc::clone(&control_gate);
            let sem_c = Arc::clone(&sem);
            let done_c = Arc::clone(&done_counter);
            let cached_c = Arc::clone(&cached_counter);
            let failed_c = Arc::clone(&failed_counter);
            let comp_c = Arc::clone(&completed_counter);
            let halt_c = Arc::clone(&halt_state);
            let cb_c = on_progress.clone();

            handles.push(tokio::spawn(async move {
                let mut last_ok_img: Option<PathBuf> = None;

                for shot in group {
                    if !gate.wait_if_paused(&ch_c.id).await {
                        let mut h = halt_c.lock();
                        if h.is_none() {
                            *h = Some(("cancelled".into(), "任务已中止".into()));
                        }
                        break;
                    }
                    if halt_c.lock().is_some() {
                        break;
                    }

                    // 若非强制重绘且已有有效成图，直接计为命中复用并更新同场景参考图
                    if !bypass_cache
                        && shot.status == ShotStatus::Done
                        && !shot.image_path.is_empty()
                        && Path::new(&shot.image_path).is_file()
                    {
                        last_ok_img = Some(PathBuf::from(&shot.image_path));
                        done_c.fetch_add(1, Ordering::SeqCst);
                        cached_c.fetch_add(1, Ordering::SeqCst);
                        let now_comp = comp_c.fetch_add(1, Ordering::SeqCst) + 1;
                        if let Some(cb) = &cb_c {
                            cb(now_comp, total);
                        }
                        continue;
                    }

                    let permit = tokio::select! {
                        _ = gate.wait_cancelled(&ch_c.id) => None,
                        p = sem_c.acquire() => p.ok(),
                    };
                    let Some(_permit) = permit else {
                        break;
                    };

                    let res = sched
                        .generate_single_shot(
                            &book_c,
                            &ch_c,
                            &shot,
                            last_ok_img.as_deref(),
                            bypass_cache,
                            Some(Arc::clone(&gate)),
                        )
                        .await;
                    drop(_permit);

                    match res {
                        Ok((updated, was_cached)) => {
                            last_ok_img = Some(PathBuf::from(&updated.image_path));
                            done_c.fetch_add(1, Ordering::SeqCst);
                            if was_cached {
                                cached_c.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        Err((msg, kind)) => {
                            failed_c.fetch_add(1, Ordering::SeqCst);
                            // 仅在 401/402 账户级错误时停机，其余（含安全拦截）记录跳过不中断
                            if matches!(
                                kind,
                                Some(ImageErrorKind::Auth | ImageErrorKind::InsufficientBalance)
                            ) {
                                let k = if kind == Some(ImageErrorKind::Auth) {
                                    "auth"
                                } else {
                                    "insufficient_balance"
                                };
                                *halt_c.lock() = Some((k.into(), msg.clone()));
                                gate.request_pause_all_with_reason(msg);
                                break;
                            }
                        }
                    }

                    let now_comp = comp_c.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(cb) = &cb_c {
                        cb(now_comp, total);
                    }
                }
            }));
        }

        for h in handles {
            let _ = h.await;
        }

        let done_shots = done_counter.load(Ordering::SeqCst);
        let cached_hits = cached_counter.load(Ordering::SeqCst);
        let failed_shots = failed_counter.load(Ordering::SeqCst);
        let (halted_kind, halted_reason) = halt_state
            .lock()
            .clone()
            .unwrap_or_default();

        let vis_status = if !halted_kind.is_empty() && done_shots < total {
            "partial"
        } else if failed_shots == 0 && done_shots == total {
            "done"
        } else if done_shots > 0 {
            "partial"
        } else {
            "failed"
        };
        let _ = self
            .repo
            .update_chapter_outputs(&chapter.id, None, None, None, Some(vis_status));

        VisualSummary {
            total_shots: total,
            done_shots,
            cached_hits,
            failed_shots,
            auto_sheets_generated: auto_sheets,
            halted_kind,
            halted_reason,
        }
    }
}
