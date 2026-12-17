//! SQLite WAL 项目仓储（8 表 100% 兼容 v1.x）与 SHA-256 单句音频缓存。

pub mod cache;
pub mod database;
pub mod repository;

pub use cache::{ClipCache, ClipCacheKeyInput, compute_clip_cache_key};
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
