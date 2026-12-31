//! 三阶段并发流式编排器、全局 AdaptiveRateLimiter、两级优雅任务控制门控与实时进度快照。

pub mod control;
pub mod orchestrator;
pub mod rate_limiter;
pub mod scheduler;
pub mod tray_summary;
pub mod visual_scheduler;

pub use control::{
    ConcurrencyLimiter, ConcurrencyPermit, InflightGuard, InflightKind, TaskControlGate,
};
pub use orchestrator::{
    ChapterRunOutcome, ChapterStageProgress, PipelineOrchestrator, PipelineProgressSnapshot,
    QueueRunMeta, SnapshotHook,
};
pub use rate_limiter::AdaptiveRateLimiter;
pub use scheduler::{PreparedChapterClips, SynthesisScheduler, SynthesisSummary};
pub use tray_summary::{
    BackgroundJobKind, BackgroundJobRecord, PopoverPositionInput, TrayProgressSummary,
    TrayQueueInput, TrayStageProgress, TrayTaskProgress, aggregate_tray_progress,
    compute_popover_position, format_linux_tray_menu_lines, format_tray_tooltip,
};
pub use visual_scheduler::{VisualProgressHook, VisualScheduler, VisualSummary};

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn control_gate_graceful_pause_resume_and_cancel() {
        let gate = TaskControlGate::new(None);
        assert_eq!(gate.queue_control_state(), "running");

        gate.request_pause_chapter("c0001");
        assert!(gate.is_paused("c0001"));
        assert!(!gate.is_paused("c0002"));

        let g2 = gate.clone();
        let waiter = tokio::spawn(async move { g2.wait_if_paused("c0001").await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());

        gate.request_resume_chapter("c0001");
        assert!(waiter.await.unwrap());

        gate.request_cancel_all();
        assert!(!gate.wait_if_paused("c0002").await);
    }

    #[tokio::test]
    async fn control_gate_tracks_llm_fish_inflight_and_wakes_cancel_immediately() {
        let gate = TaskControlGate::new(None);
        {
            let _llm = gate.track_llm_inflight("c1");
            let _fish = gate.track_fish_inflight("c1");
            assert_eq!(gate.llm_inflight(), 1);
            assert_eq!(gate.fish_inflight(), 1);
            assert_eq!(gate.global_inflight(), 2);
            gate.request_pause_all();
            assert_eq!(gate.queue_control_state(), "pausing");
        }
        assert_eq!(gate.global_inflight(), 0);
        assert_eq!(gate.queue_control_state(), "paused");

        let g2 = gate.clone();
        let cancel_waiter = tokio::spawn(async move {
            g2.wait_cancelled("c1").await;
            true
        });
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        assert!(!cancel_waiter.is_finished());

        gate.request_cancel_chapter("c1");
        assert!(cancel_waiter.await.unwrap());
        assert_eq!(gate.chapter_control_state("c1"), "cancelled");
        assert_eq!(gate.chapter_control_state("c2"), "paused");
    }

    #[tokio::test]
    async fn adaptive_rate_limiter_backs_off_and_recovers() {
        let limiter = AdaptiveRateLimiter::new(2, 10);
        limiter.acquire().await;
        limiter.release().await;
        limiter.report_success().await;
        assert_eq!(limiter.consecutive_rate_limits().await, 0);

        let backoff = limiter.report_rate_limit(0).await;
        assert!(backoff.as_millis() >= 2000);
        assert_eq!(limiter.consecutive_rate_limits().await, 1);
    }

    #[tokio::test]
    async fn adaptive_rate_limiter_concurrent_permits_never_deadlock_or_exceed_cap() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let limiter = Arc::new(AdaptiveRateLimiter::new(3, 0));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..24 {
            let lim = Arc::clone(&limiter);
            let act = Arc::clone(&active);
            let pk = Arc::clone(&peak);
            handles.push(tokio::spawn(async move {
                let _permit = lim.acquire_permit().await;
                let cur = act.fetch_add(1, Ordering::SeqCst) + 1;
                pk.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                act.fetch_sub(1, Ordering::SeqCst);
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert!(peak.load(Ordering::SeqCst) <= 3);
    }

    #[tokio::test]
    async fn shared_llm_limiter_caps_multi_queue_annotation_and_flushes_inflight_snapshots() {
        use novelvoice_core::LlmClient;
        use novelvoice_domain::{
            AppConfig, BgmMode, Chapter, ChapterStatus, Character, LlmProfile, ProxySettings,
            WorkflowMode,
        };
        use novelvoice_infra::{PortablePaths, ResourceCatalog};
        use novelvoice_storage::{ClipCache, ProjectManager};
        use std::path::PathBuf;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let active_http = Arc::new(AtomicUsize::new(0));
        let peak_http = Arc::new(AtomicUsize::new(0));
        let act_srv = Arc::clone(&active_http);
        let pk_srv = Arc::clone(&peak_http);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let act = Arc::clone(&act_srv);
                let pk = Arc::clone(&pk_srv);
                tokio::spawn(async move {
                    let cur = act.fetch_add(1, Ordering::SeqCst) + 1;
                    pk.fetch_max(cur, Ordering::SeqCst);

                    // 读取完整 HTTP 请求（解析 Content-Length）
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut expected_total: Option<usize> = None;
                    loop {
                        let n = socket.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if expected_total.is_none()
                            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            let header_str = String::from_utf8_lossy(&buf[..pos]);
                            let cl = header_str
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(pos + 4 + cl);
                        }
                        if let Some(need) = expected_total
                            && buf.len() >= need
                        {
                            break;
                        }
                    }

                    // 故意延迟 120ms，使尾帧刷新定时器（50ms）必定能捕获到满并发 llm_inflight
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

                    let req_str = String::from_utf8_lossy(&buf);
                    let body_json = req_str
                        .split_once("\r\n\r\n")
                        .map(|(_, b)| b)
                        .unwrap_or("");
                    let req_val: serde_json::Value =
                        serde_json::from_str(body_json).unwrap_or_default();
                    let user_text = req_val["messages"][1]["content"]
                        .as_str()
                        .unwrap_or("");
                    let pending_json = user_text
                        .split("【待标注片段】\n")
                        .nth(1)
                        .unwrap_or("[]");
                    let pending_items: Vec<serde_json::Value> =
                        serde_json::from_str(pending_json).unwrap_or_default();

                    let out_segs: Vec<serde_json::Value> = pending_items
                        .iter()
                        .map(|item| {
                            serde_json::json!({
                                "id": item["id"],
                                "speaker": "narrator",
                                "annotated": item["text"],
                                "emotion": "",
                                "direction": "",
                                "sfx_before": "",
                                "bgm_mood": "",
                                "confidence": 0.95
                            })
                        })
                        .collect();
                    let content_str = serde_json::json!({
                        "summary": "测试摘要",
                        "segments": out_segs,
                        "new_characters": []
                    })
                    .to_string();
                    let resp_body = serde_json::json!({
                        "model": "mock-llm",
                        "choices": [{ "message": { "content": content_str } }],
                        "usage": { "prompt_tokens": 10, "completion_tokens": 10 }
                    })
                    .to_string();

                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                    act.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let tmp_dir = std::env::temp_dir().join(format!(
            "nv_llm_conc_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let paths = PortablePaths::resolve_with_resource_dir(
            Some(&tmp_dir),
            Some(&tmp_dir.join("data")),
            Some(&workspace_root.join("resources")),
        );
        let catalog = ResourceCatalog::load(paths.clone()).unwrap();
        let mgr = ProjectManager::new(paths.clone());

        let (book, repo) = mgr
            .create_project(
                "并发验证小说",
                "作者",
                WorkflowMode::Review,
                "deepseek_default",
                "s3-pro-free",
                BgmMode::Off,
                "",
                -18.0,
            )
            .unwrap();
        let repo = Arc::new(repo);
        // 预先插入一个非特殊角色，跳过 Step 0 角色抽取，直接压测多队列并发批注
        repo.upsert_character(
            &Character {
                id: "char_hero".to_string(),
                name: "主角".to_string(),
                is_special: false,
                ..Default::default()
            },
            false,
        )
        .unwrap();

        let mut chapters = Vec::new();
        for idx in 1..=6 {
            let text = format!("第{idx}章正文内容。");
            chapters.push(Chapter {
                id: format!("c{idx:04}"),
                chapter_index: idx,
                title: format!("第{idx}章"),
                raw_text: text.clone(),
                clean_text: text,
                char_count: 8,
                status: ChapterStatus::Raw,
                ..Default::default()
            });
        }
        repo.upsert_chapters(&chapters).unwrap();

        let profile = LlmProfile {
            base_url: format!("http://{addr}/v1"),
            model: "mock-llm".to_string(),
            concurrency: 2,
            ..Default::default()
        };
        let proxy = ProxySettings {
            mode: "none".to_string(),
            ..Default::default()
        };
        let llm_client = Arc::new(
            LlmClient::new(profile, String::new(), catalog.clone(), proxy, None, None).unwrap(),
        );
        let shared_limiter = ConcurrencyLimiter::new(2);

        let build_orch = || {
            Arc::new(PipelineOrchestrator {
                repo: Arc::clone(&repo),
                clip_cache: ClipCache::open(tmp_dir.join("clips")),
                catalog: catalog.clone(),
                config: AppConfig::default(),
                bgm_tracks: Vec::new(),
                llm_client: Some(Arc::clone(&llm_client)),
                llm_limiter: Some(Arc::clone(&shared_limiter)),
                fish_client: None,
                image_client: None,
                image_client_error: None,
                image_cache: None,
                project_dir: Some(tmp_dir.clone()),
            })
        };

        let max_seen_inflight = Arc::new(AtomicUsize::new(0));
        let seen_concurrency = Arc::new(AtomicUsize::new(0));
        let mk_hook = |max_inf: Arc<AtomicUsize>, seen_conc: Arc<AtomicUsize>| -> SnapshotHook {
            Arc::new(move |snap| {
                max_inf.fetch_max(snap.llm_inflight, Ordering::SeqCst);
                seen_conc.fetch_max(snap.llm_concurrency, Ordering::SeqCst);
            })
        };

        let o1 = build_orch();
        let o2 = build_orch();
        let g1 = TaskControlGate::new(None);
        let g2 = TaskControlGate::new(None);
        let h1 = mk_hook(Arc::clone(&max_seen_inflight), Arc::clone(&seen_concurrency));
        let h2 = mk_hook(Arc::clone(&max_seen_inflight), Arc::clone(&seen_concurrency));

        let (r1, r2) = tokio::join!(
            o1.run_chapters(
                book.clone(),
                vec!["c0001".into(), "c0002".into(), "c0003".into()],
                WorkflowMode::Review,
                true,
                false,
                g1,
                QueueRunMeta {
                    queue_id: "q1".into(),
                    label: "队列1".into(),
                    ..Default::default()
                },
                Some(h1),
            ),
            o2.run_chapters(
                book.clone(),
                vec!["c0004".into(), "c0005".into(), "c0006".into()],
                WorkflowMode::Review,
                true,
                false,
                g2,
                QueueRunMeta {
                    queue_id: "q2".into(),
                    label: "队列2".into(),
                    ..Default::default()
                },
                Some(h2),
            ),
        );

        let out1 = r1.expect("queue 1 ok");
        let out2 = r2.expect("queue 2 ok");
        assert_eq!(out1.len(), 3);
        assert_eq!(out2.len(), 3);
        assert!(out1.iter().all(|o| o.status == ChapterStatus::Annotated));
        assert!(out2.iter().all(|o| o.status == ChapterStatus::Annotated));

        // 核心断言 1：两队列共 6 章并行，实际打到 LLM 服务端的峰值并发严格等于共享上限 2
        assert_eq!(
            peak_http.load(Ordering::SeqCst),
            2,
            "共享限流器应严格控制跨队列峰值并发为 2"
        );
        // 核心断言 2：快照必须正确上报并发上限 2，且尾帧刷新让 UI 观察到真实在途请求（> 0）
        assert_eq!(seen_concurrency.load(Ordering::SeqCst), 2);
        assert!(
            max_seen_inflight.load(Ordering::SeqCst) >= 1,
            "尾帧刷新应确保快照捕获到在途 LLM 请求"
        );

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
