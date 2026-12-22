//! SQLite WAL 项目仓储（8 表 100% 兼容 v1.x）与 SHA-256 单句音频缓存。

pub mod cache;
pub mod database;
pub mod repository;

pub use cache::{
    ClipCache, ClipCacheKeyInput, ImageCache, ImageCacheKeyInput, compute_clip_cache_key,
    compute_image_cache_key, hash_file_sha256,
};
pub use database::{ProjectDatabase, SCHEMA_SQL, StorageError};
pub use repository::{
    ProjectManager, ProjectRepository, ROLE_PALETTE, UsageSummary, builtin_special_characters,
    pick_role_color,
};

#[cfg(test)]
mod tests {
    use super::*;
    use novelvoice_domain::{BgmMode, Chapter, ChapterStatus, Segment, SegmentType, WorkflowMode};
    use novelvoice_infra::{ConfigStore, PortablePaths, ResourceCatalog};
    use std::path::PathBuf;

    #[test]
    fn full_crud_and_reset_chapter_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = PortablePaths::resolve(Some(tmp.path()), Some(&tmp.path().join("data")));
        let mgr = ProjectManager::new(paths);

        let (book, repo) = mgr
            .create_project(
                "雪中悍刀行测试",
                "作者",
                WorkflowMode::Auto,
                "deepseek_default",
                "s3-pro-free",
                BgmMode::Off,
                "",
                -18.0,
            )
            .unwrap();
        assert_eq!(book.title, "雪中悍刀行测试");
        assert_eq!(repo.list_characters().unwrap().len(), 6);

        let ch = Chapter {
            id: "c0001".to_string(),
            chapter_index: 1,
            title: "第一章 测试".to_string(),
            raw_text: "测试正文".to_string(),
            clean_text: "测试正文".to_string(),
            char_count: 4,
            status: ChapterStatus::Raw,
            ..Default::default()
        };
        repo.upsert_chapters(&[ch]).unwrap();
        assert_eq!(repo.list_chapters().unwrap().len(), 1);

        let seg = Segment {
            id: "c0001-p001-s01".to_string(),
            chapter_id: "c0001".to_string(),
            seq_order: 1,
            seg_type: SegmentType::Narration,
            speaker_id: "narrator".to_string(),
            raw_text: "测试正文".to_string(),
            annotated_text: "测试正文".to_string(),
            ..Default::default()
        };
        repo.replace_chapter_segments("c0001", &[seg]).unwrap();
        assert_eq!(repo.list_segments("c0001").unwrap().len(), 1);

        let (unref, _) = repo.reset_chapter_for_reprocess("c0001").unwrap();
        assert!(unref.is_empty());
        assert!(repo.list_segments("c0001").unwrap().is_empty());
        assert_eq!(
            repo.get_chapter("c0001").unwrap().unwrap().status,
            ChapterStatus::Raw
        );
    }

    #[test]
    fn timeline_storyboard_crud_and_image_cache_key_invalidation() {
        use novelvoice_domain::{
            ChapterTimeline, ShotStatus, StoryboardShot, SubtitleCue, TimelineEntry,
        };
        let tmp = tempfile::tempdir().unwrap();
        let paths = PortablePaths::resolve(Some(tmp.path()), Some(&tmp.path().join("data")));
        let mgr = ProjectManager::new(paths);

        let (_book, repo) = mgr
            .create_project(
                "分镜存储测试",
                "作者",
                WorkflowMode::Auto,
                "deepseek_default",
                "s3-pro-free",
                BgmMode::Off,
                "",
                -18.0,
            )
            .unwrap();
        let ch = Chapter {
            id: "c0001".to_string(),
            chapter_index: 1,
            title: "第一章".to_string(),
            raw_text: "雨夜破庙。".to_string(),
            clean_text: "雨夜破庙。".to_string(),
            ..Default::default()
        };
        repo.upsert_chapters(&[ch]).unwrap();

        let tl = ChapterTimeline {
            chapter_id: "c0001".to_string(),
            duration_ms: 4200,
            entries: vec![TimelineEntry {
                segment_id: "c0001-p001-s01".to_string(),
                seq_order: 1,
                speaker_id: "narrator".to_string(),
                speaker_name: "旁白".to_string(),
                seg_type: SegmentType::Narration,
                raw_text: "雨夜破庙。".to_string(),
                start_ms: 500,
                end_ms: 3500,
                is_estimated_within_merge: false,
            }],
            cues: vec![SubtitleCue {
                index: 1,
                segment_id: "c0001-p001-s01".to_string(),
                speaker_id: "narrator".to_string(),
                speaker_name: "旁白".to_string(),
                start_ms: 500,
                end_ms: 3500,
                text: "雨夜破庙。".to_string(),
            }],
            audio_signature: "sig_1".to_string(),
            ..Default::default()
        };
        repo.save_chapter_timeline(&tl).unwrap();
        let loaded_tl = repo.get_chapter_timeline("c0001").unwrap().unwrap();
        assert_eq!(loaded_tl.duration_ms, 4200);
        assert_eq!(loaded_tl.cues.len(), 1);

        let shot = StoryboardShot {
            id: "shot_c0001_0000".to_string(),
            chapter_id: "c0001".to_string(),
            shot_index: 0,
            scene_id: "sc_001".to_string(),
            segment_ids: vec!["c0001-p001-s01".to_string()],
            start_ms: 0,
            end_ms: 4200,
            location: "破庙".to_string(),
            visual_prompt: "雨夜破庙大殿".to_string(),
            status: ShotStatus::Pending,
            ..Default::default()
        };
        repo.replace_chapter_shots("c0001", &[shot]).unwrap();
        repo.update_shot_result(
            "shot_c0001_0000",
            ShotStatus::Done,
            Some("/tmp/a.png"),
            Some("ck1"),
            Some(""),
        )
        .unwrap();
        let loaded_shots = repo.list_chapter_shots("c0001").unwrap();
        assert_eq!(loaded_shots.len(), 1);
        assert_eq!(loaded_shots[0].status, ShotStatus::Done);
        assert_eq!(loaded_shots[0].image_path, "/tmp/a.png");

        // 验证参考图哈希变更导致缓存键失效
        let k1 = compute_image_cache_key(&ImageCacheKeyInput {
            api_format: "gemini_image",
            model: "gemini-2.5-flash-image",
            aspect_ratio: "16:9",
            quality: "",
            visual_style_prompt: "国风厚涂",
            negative_prompt: "",
            prompt: "林风立于门前",
            reference_hashes: &[("character:林风".to_string(), "hash_v1".to_string())],
        });
        let k2 = compute_image_cache_key(&ImageCacheKeyInput {
            api_format: "gemini_image",
            model: "gemini-2.5-flash-image",
            aspect_ratio: "16:9",
            quality: "",
            visual_style_prompt: "国风厚涂",
            negative_prompt: "",
            prompt: "林风立于门前",
            reference_hashes: &[("character:林风".to_string(), "hash_v2".to_string())],
        });
        assert_ne!(k1, k2);

        let img_cache = ImageCache::open(tmp.path().join("img_cache"));
        let saved = img_cache.put_bytes(&k1, b"fakepng", "png").unwrap();
        assert!(saved.is_file());
        assert_eq!(img_cache.get_any_ext(&k1), Some(saved));

        // 验证轻量聚合统计与新增索引生效
        let (total_ch, done_ch, total_chars) = repo.summarize_chapter_stats().unwrap();
        assert_eq!(total_ch, 1);
        assert_eq!(done_ch, 0);
        assert_eq!(total_chars, 5);
    }

    #[test]
    fn reads_real_v1_workspace_data_and_resources_seamlessly() {
        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();

        // 验证真实 resources/ 加载
        let paths = PortablePaths::resolve(Some(&workspace_root), Some(&workspace_root.join("data")));
        let catalog = ResourceCatalog::load(paths.clone()).expect("应成功加载 resources/");
        assert!(catalog.valid_fish_model_ids().contains("s3-pro-free"));
        assert!(!catalog.emotions().is_empty());
        assert!(!catalog.load_prompt("segment_annotate").unwrap().is_empty());

        // 验证真实 data/config.json 读取
        if paths.config_file().is_file() {
            let store = ConfigStore::new(paths.clone());
            let cfg = store.load_config();
            assert!(!cfg.active_llm_profile_id.is_empty());
            assert!(!cfg.fish.model.is_empty());
        }

        // 只读验证真实 data/projects 下已有 v1 SQLite 项目读取
        let mgr = ProjectManager::new(paths);
        let projects = mgr.list_projects().expect("应能无损列出 v1 项目");
        for p in &projects {
            let repo = ProjectRepository::new(ProjectDatabase::open_readonly(&p.db_path).unwrap());
            let book = repo.get_book().unwrap().expect("book 应存在");
            assert_eq!(book.id, p.id);
            let chapters = repo.list_chapters().unwrap();
            assert_eq!(chapters.len(), p.chapter_count);
            let _chars = repo.list_characters().unwrap();
            if let Some(first_ch) = chapters.first() {
                let _segs = repo.list_segments(&first_ch.id).unwrap();
                let _clips = repo.list_clips(&first_ch.id).unwrap();
            }
        }
    }
}
