"""Google Workspace / Material Design 3 风格主窗口骨架与全链路交互编排。"""

from __future__ import annotations

from pathlib import Path

from PySide6.QtCore import Qt, QTimer
from PySide6.QtGui import QCloseEvent, QResizeEvent
from PySide6.QtWidgets import (
    QApplication,
    QDialog,
    QFrame,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMainWindow,
    QMessageBox,
    QProgressBar,
    QStackedWidget,
    QVBoxLayout,
    QWidget,
)

from novelvoice.app.orchestrator import ChapterRunOutcome, PipelineProgressSnapshot
from novelvoice.core.llm_client import LlmRequestEvent
from novelvoice.core.models import ChapterStatus, Segment, WorkflowMode
from novelvoice.infra.proxy import RouteStatusReport, resolve_proxy_for_target
from novelvoice.ui.context import AppContext
from novelvoice.ui.pages.bgm_page import BgmPage
from novelvoice.ui.pages.chapters_page import ChaptersPage
from novelvoice.ui.pages.home_page import HomePage
from novelvoice.ui.pages.import_dialog import NewProjectDialog
from novelvoice.ui.pages.queue_page import QueuePage
from novelvoice.ui.pages.review_page import ReviewPage
from novelvoice.ui.pages.roles_page import RolesPage
from novelvoice.ui.pages.settings_page import SettingsPage
from novelvoice.ui.theme.icons import load_app_logo_icon, render_app_logo_pixmap
from novelvoice.ui.theme.tokens import M3Tokens, build_palette, build_stylesheet, get_tokens
from novelvoice.ui.widgets.focus_guard import install_focus_guard
from novelvoice.ui.widgets.m3_widgets import (
    M3Button,
    M3Card,
    M3NavButton,
    M3Snackbar,
    MiniAudioPlayer,
    PlaylistItem,
)


class MainWindow(QMainWindow):
    """仿 Google Workspace / NotebookLM 风格的桌面主窗口。"""

    def __init__(self, ctx: AppContext, *, show_disclaimer: bool = True) -> None:
        super().__init__()
        self.ctx = ctx
        self._tokens: M3Tokens = get_tokens(ctx.config.theme)
        self.setWindowTitle("NovelVoice Studio · 有声书工坊")
        icons_dir = ctx.paths.resources_dir / "icons"
        app_icon = load_app_logo_icon(icons_dir)
        self.setWindowIcon(app_icon)
        app_inst = QApplication.instance()
        if isinstance(app_inst, QApplication):
            app_inst.setWindowIcon(app_icon)
        self.setMinimumSize(1180, 720)
        self.resize(1360, 820)

        root_widget = QWidget()
        root_widget.setObjectName("CentralRoot")
        self.setCentralWidget(root_widget)
        outer = QVBoxLayout(root_widget)
        outer.setContentsMargins(14, 10, 14, 14)
        outer.setSpacing(10)

        # ---------- 顶栏（56px Google Workspace 风格） ----------
        top_bar = QWidget()
        top_bar.setObjectName("TopBar")
        top_bar.setFixedHeight(52)
        top_lay = QHBoxLayout(top_bar)
        top_lay.setContentsMargins(6, 4, 6, 4)
        top_lay.setSpacing(14)

        brand_wrap = QHBoxLayout()
        brand_wrap.setSpacing(10)
        self._logo_lbl = QLabel()
        self._logo_lbl.setFixedSize(30, 30)
        brand_text = QLabel("NovelVoice")
        brand_text.setStyleSheet("font-size: 18px; font-weight: 600;")
        brand_wrap.addWidget(self._logo_lbl)
        brand_wrap.addWidget(brand_text)
        brand_box = QWidget()
        brand_box.setFixedWidth(212)
        brand_box.setLayout(brand_wrap)

        self._search_edit = QLineEdit()
        self._search_edit.setObjectName("GlobalSearch")
        self._search_edit.setPlaceholderText("搜索章节标题或卷名...")
        self._search_edit.setFixedHeight(40)
        self._search_edit.setMaximumWidth(520)
        self._search_edit.textChanged.connect(self._on_search_changed)

        self._project_pill = QLabel("未打开项目")
        self._project_pill.setObjectName("MutedText")

        self._proxy_pill_btn = M3Button("代理状态", variant="outlined", compact=True)
        self._proxy_pill_btn.setToolTip("查看或检查 LLM / Fish 代理设置")
        self._proxy_pill_btn.clicked.connect(lambda: self.navigate_to("settings"))

        self._theme_btn = M3Button("", variant="icon", icon_name="dark_mode")
        self._theme_btn.setToolTip("切换浅色 / 深色主题")
        self._theme_btn.setFixedSize(38, 38)
        self._theme_btn.clicked.connect(self._toggle_theme)

        top_lay.addWidget(brand_box)
        top_lay.addWidget(self._search_edit, 1)
        top_lay.addStretch()
        top_lay.addWidget(self._proxy_pill_btn)
        top_lay.addWidget(self._project_pill)
        top_lay.addWidget(self._theme_btn)
        outer.addWidget(top_bar)

        # ---------- 主体区：左侧导航抽屉 + 右侧大圆角纯白工作区 ----------
        body = QHBoxLayout()
        body.setSpacing(14)

        nav_rail = QWidget()
        nav_rail.setObjectName("NavRail")
        nav_rail.setFixedWidth(220)
        nav_lay = QVBoxLayout(nav_rail)
        nav_lay.setContentsMargins(4, 4, 4, 4)
        nav_lay.setSpacing(6)

        self._fab_new = M3Button("新建小说项目", variant="tonal", icon_name="add")
        self._fab_new.setMinimumHeight(48)
        self._fab_new.clicked.connect(self._open_new_project_wizard)
        nav_lay.addWidget(self._fab_new)
        nav_lay.addSpacing(8)

        self._nav_buttons: dict[str, M3NavButton] = {}
        nav_defs = [
            ("home", "首页", "home"),
            ("chapters", "章节管理", "book"),
            ("roles", "角色与选角", "people"),
            ("review", "剧本审校", "edit_note"),
            ("bgm", "背景音乐", "music_note"),
            ("queue", "合成队列", "queue"),
            ("settings", "设置", "settings"),
        ]
        for key, label, icon in nav_defs:
            btn = M3NavButton(label, icon)
            btn.clicked.connect(lambda _=False, k=key: self.navigate_to(k))
            nav_lay.addWidget(btn)
            self._nav_buttons[key] = btn
            if key == "queue":
                nav_lay.addSpacing(6)

        nav_lay.addStretch()

        # 左下角迷你队列状态卡
        self._mini_queue_card = M3Card(padding=12)
        self._mini_q_lbl = QLabel("队列空闲")
        self._mini_q_lbl.setObjectName("MutedText")
        self._mini_q_bar = QProgressBar()
        self._mini_q_bar.setTextVisible(False)
        self._mini_q_bar.setRange(0, 100)
        self._mini_q_bar.setValue(0)
        self._mini_queue_card.body_layout.setSpacing(6)
        self._mini_queue_card.body_layout.addWidget(self._mini_q_lbl)
        self._mini_queue_card.body_layout.addWidget(self._mini_q_bar)
        nav_lay.addWidget(self._mini_queue_card)
        body.addWidget(nav_rail)

        # 右侧圆角工作区卡片
        workspace = QFrame()
        workspace.setObjectName("WorkspaceContainer")
        ws_lay = QVBoxLayout(workspace)
        ws_lay.setContentsMargins(0, 0, 0, 0)
        ws_lay.setSpacing(0)

        self._stack = QStackedWidget()
        self.home_page = HomePage(ctx)
        self.chapters_page = ChaptersPage(ctx)
        self.roles_page = RolesPage(ctx)
        self.review_page = ReviewPage(ctx)
        self.bgm_page = BgmPage(ctx)
        self.queue_page = QueuePage(ctx)
        self.settings_page = SettingsPage(ctx)

        self._pages = {
            "home": self.home_page,
            "chapters": self.chapters_page,
            "roles": self.roles_page,
            "review": self.review_page,
            "bgm": self.bgm_page,
            "queue": self.queue_page,
            "settings": self.settings_page,
        }
        for p in self._pages.values():
            self._stack.addWidget(p)

        ws_lay.addWidget(self._stack, 1)

        self.audio_player = MiniAudioPlayer()
        player_wrap = QHBoxLayout()
        player_wrap.setContentsMargins(16, 0, 16, 12)
        player_wrap.addWidget(self.audio_player)
        ws_lay.addLayout(player_wrap)

        body.addWidget(workspace, 1)
        outer.addLayout(body, 1)

        # 底部悬浮 Snackbar
        self._snackbar = M3Snackbar(self)

        self._wire_signals()
        self._last_route_reports: dict[str, RouteStatusReport] = {}
        self.apply_theme(ctx.config.theme)
        self._refresh_proxy_pill()
        self.navigate_to("home")

        app = QApplication.instance()
        if isinstance(app, QApplication):
            install_focus_guard(app)
        # 避免启动时顶栏搜索框自动抢占焦点
        self.setFocus()

        if show_disclaimer and not ctx.config.disclaimer_accepted:
            QTimer.singleShot(250, self._show_first_launch_disclaimer)

    def _wire_signals(self) -> None:
        self.home_page.new_project_requested.connect(self._open_new_project_wizard)
        self.home_page.open_project_requested.connect(self._open_project)
        self.home_page.go_settings_requested.connect(lambda: self.navigate_to("settings"))

        self.chapters_page.run_chapters_requested.connect(self._run_chapters)
        self.chapters_page.reprocess_chapters_requested.connect(self._reprocess_chapters)
        self.chapters_page.open_review_requested.connect(self._open_chapter_review)
        self.chapters_page.play_audio_requested.connect(self.audio_player.play_file)
        self.chapters_page.enqueue_playlist_requested.connect(self._enqueue_playlist)
        self.chapters_page.notify_requested.connect(self.show_toast)
        self.chapters_page.mode_changed.connect(lambda m: self.show_toast(f"已切换为{'全自动模式' if m == 'auto' else '审校后合成模式'}"))

        self.roles_page.extract_roles_requested.connect(self._extract_roles)
        self.roles_page.preview_voice_requested.connect(self._preview_role_voice)
        self.roles_page.notify_requested.connect(self.show_toast)

        self.review_page.preview_segment_requested.connect(self._preview_segment)
        self.review_page.synthesize_chapter_requested.connect(self._synthesize_single_chapter)
        self.review_page.reprocess_chapter_requested.connect(lambda cid: self._reprocess_chapters([cid]))
        self.review_page.notify_requested.connect(self.show_toast)

        self.bgm_page.play_audio_requested.connect(self.audio_player.play_file)
        self.bgm_page.notify_requested.connect(self.show_toast)

        self.queue_page.pause_requested.connect(self._pause_queue)
        self.queue_page.resume_requested.connect(self._resume_queue)
        self.queue_page.cancel_requested.connect(self._cancel_queue)
        self.queue_page.force_cancel_requested.connect(self._force_cancel_queue)
        self.queue_page.chapter_pause_requested.connect(self._pause_chapter)
        self.queue_page.chapter_resume_requested.connect(self._resume_chapter)
        self.queue_page.chapter_cancel_requested.connect(self._cancel_chapter)
        self.queue_page.chapter_retry_requested.connect(self._retry_chapter)
        self.queue_page.chapter_reprocess_requested.connect(lambda cid: self._reprocess_chapters([cid]))

        self.settings_page.theme_changed.connect(self.apply_theme)
        self.settings_page.settings_saved.connect(self._refresh_all_pages)
        self.settings_page.notify_requested.connect(self.show_toast)
        self.settings_page.restart_for_update_requested.connect(self.close)

        # 后台异步运行时信号
        rt = self.ctx.runtime
        rt.task_started.connect(self._on_task_started)
        rt.task_finished.connect(self._on_task_finished)
        rt.task_failed.connect(self._on_task_failed)
        rt.status_message.connect(self._on_status_message)
        rt.clip_progress.connect(self._on_clip_progress)
        rt.pipeline_progress.connect(self._on_pipeline_progress)
        rt.rate_limit_notice.connect(self._on_rate_limit_notice)
        rt.llm_request_event.connect(self._on_llm_request_event)
        rt.network_route_event.connect(self._on_network_route_event)

    def apply_theme(self, theme_name: str) -> None:
        self._tokens = get_tokens(theme_name)
        icons_dir = self.ctx.paths.resources_dir / "icons"
        app = QApplication.instance()
        if isinstance(app, QApplication):
            # 强制同步 Qt ColorScheme 与完整 QPalette，彻底杜绝 Windows 11 系统暗色模式渗漏到亮色主题
            try:
                scheme = Qt.ColorScheme.Dark if theme_name == "dark" else Qt.ColorScheme.Light
                app.styleHints().setColorScheme(scheme)
            except Exception:
                pass
            app.setPalette(build_palette(self._tokens))
            app.setStyleSheet(build_stylesheet(self._tokens, icons_dir))

        self._logo_lbl.setPixmap(render_app_logo_pixmap(icons_dir, 30))
        self._theme_btn._icon_name = "light_mode" if theme_name == "dark" else "dark_mode"
        self._theme_btn.apply_theme(self._tokens)
        self._proxy_pill_btn.apply_theme(self._tokens)
        self._fab_new.apply_theme(self._tokens)
        for btn in self._nav_buttons.values():
            btn.apply_theme(self._tokens)
        self.audio_player.apply_theme(self._tokens)
        for page in self._pages.values():
            if hasattr(page, "apply_theme"):
                page.apply_theme(self._tokens)  # type: ignore[attr-defined]

    def _toggle_theme(self) -> None:
        next_theme = "dark" if self._tokens.name == "light" else "light"
        self.ctx.config.theme = next_theme  # type: ignore[assignment]
        self.ctx.save_config()
        self.apply_theme(next_theme)
        self.settings_page.load_from_config()

    def navigate_to(self, page_key: str) -> None:
        if page_key not in self._pages:
            return
        for k, btn in self._nav_buttons.items():
            btn.set_active(k == page_key)
        page = self._pages[page_key]
        self._stack.setCurrentWidget(page)
        if page_key == "home":
            self.home_page.refresh()
        elif page_key == "chapters":
            self.chapters_page.refresh()
        elif page_key == "roles":
            self.roles_page.refresh()
        elif page_key == "review":
            self.review_page.refresh()
        elif page_key == "bgm":
            self.bgm_page.refresh()
        elif page_key == "queue":
            self.queue_page.refresh_usage()
            self.queue_page.refresh_proxy_status()

    def show_toast(self, message: str) -> None:
        self._snackbar.show_message(message)
        self._position_snackbar()

    def _position_snackbar(self) -> None:
        if self._snackbar.isVisible():
            x = (self.width() - self._snackbar.width()) // 2
            y = self.height() - self._snackbar.height() - 22
            self._snackbar.move(max(16, x), max(16, y))

    def resizeEvent(self, event: QResizeEvent) -> None:
        super().resizeEvent(event)
        self._position_snackbar()

    def _on_search_changed(self, text: str) -> None:
        self.chapters_page.set_search_filter(text)

    def _open_new_project_wizard(self) -> None:
        dlg = NewProjectDialog(self.ctx, self)
        if dlg.exec() == QDialog.DialogCode.Accepted and dlg.created_project_id:
            self._open_project(dlg.created_project_id)
            self.show_toast("小说项目创建成功！")

    def _open_project(self, project_id: str) -> None:
        try:
            book, _ = self.ctx.open_project(project_id)
        except Exception as exc:
            QMessageBox.warning(self, "打开项目失败", str(exc))
            return
        self._project_pill.setText(f"当前项目：{book.title}")
        self._refresh_all_pages()
        self.navigate_to("chapters")

    def _refresh_all_pages(self) -> None:
        self.home_page.refresh()
        self.chapters_page.refresh()
        self.roles_page.refresh()
        self.bgm_page.refresh()
        self.queue_page.refresh_usage()
        self.queue_page.refresh_proxy_status()
        self._refresh_proxy_pill()

    def _refresh_proxy_pill(self) -> None:
        cfg = self.ctx.config
        profile = cfg.get_active_llm_profile()
        r_llm = resolve_proxy_for_target(cfg.proxy, "llm", profile.base_url)
        r_fish = resolve_proxy_for_target(cfg.proxy, "fish", cfg.fish.base_url)

        def _tag(target: str, uses_proxy: bool, cfg_proxy: str) -> str:
            rep = self._last_route_reports.get(target)
            valid = rep if (rep and rep.mode == cfg.proxy.mode and rep.proxy_url == cfg_proxy) else None
            if uses_proxy:
                mark = "✓" if (valid and valid.verified_via_proxy is True and valid.ok) else ""
                return f"代理{mark}"
            return "直连"

        llm_tag = _tag("llm", r_llm.uses_proxy, r_llm.display_proxy)
        fish_tag = _tag("fish", r_fish.uses_proxy, r_fish.display_proxy)
        self._proxy_pill_btn.setText(f"LLM:{llm_tag} | Fish:{fish_tag}")

        tip_lines = [
            f"代理模式：{cfg.proxy.mode}",
            f"LLM 路由：{r_llm.detail_label()}",
            f"Fish 路由：{r_fish.detail_label()}",
        ]
        for key, label in (("llm", "LLM 最近实连"), ("fish", "Fish 最近实连")):
            rep = self._last_route_reports.get(key)
            if rep and rep.peer_addr:
                tip_lines.append(f"{label}：{rep.peer_addr}（{rep.detail}）")
        if r_llm.warning or r_fish.warning:
            tip_lines.append(f"提醒：{r_llm.warning or r_fish.warning}")
        tip_lines.append("点击前往「设置」查看或诊断代理")
        self._proxy_pill_btn.setToolTip("\n".join(tip_lines))

    def _on_llm_request_event(self, ev: object) -> None:
        if isinstance(ev, LlmRequestEvent):
            self.queue_page.on_llm_request_event(ev)

    def _on_network_route_event(self, rep: object) -> None:
        if isinstance(rep, RouteStatusReport):
            self._last_route_reports[rep.target] = rep
            self.queue_page.on_network_route_event(rep)
            self._refresh_proxy_pill()

    def _open_chapter_review(self, chapter_id: str) -> None:
        self.review_page.open_chapter(chapter_id)
        self.navigate_to("review")

    # ---------- 后台流水线触发 ----------

    def _ensure_keys_ready(self, *, need_llm: bool, need_fish: bool) -> bool:
        if need_llm:
            p = self.ctx.config.get_active_llm_profile()
            if not self.ctx.secrets.has(p.secret_key_name) and "127.0.0.1" not in p.base_url:
                QMessageBox.warning(self, "缺少 LLM API Key", "请先在「设置」页填写 DeepSeek（或对应 LLM）的 API Key。")
                self.navigate_to("settings")
                return False
        if need_fish:
            if not self.ctx.secrets.has(self.ctx.config.fish.secret_key_name):
                QMessageBox.warning(self, "缺少 Fish Audio Key", "请先在「设置」页填写 Fish Audio API Key。")
                self.navigate_to("settings")
                return False
        return True

    def _enqueue_playlist(self, items: list[PlaylistItem], replace: bool) -> None:
        added = self.audio_player.enqueue_tracks(items, play_immediately=True, replace=replace)
        total = len(self.audio_player.playlist)
        if replace:
            self.show_toast(f"已载入 {total} 个已完成章节至播放列表（列表循环）")
        elif added > 0:
            self.show_toast(f"已加入播放列表（当前共 {total} 首，列表循环）")
        else:
            self.show_toast(f"该章节已在播放列表中（共 {total} 首）")

    def _run_chapters(self, chapter_ids: list[str], *, force_reprocess: bool = False) -> None:
        book = self.ctx.current_book
        if not book:
            return
        if self.queue_page._is_queue_live:
            self.show_toast("当前队列正在运行中，请先等待结束或中止后再启动新任务")
            return
        need_fish = book.workflow_mode == WorkflowMode.AUTO
        if not self._ensure_keys_ready(need_llm=True, need_fish=need_fish):
            return
        # 释放可能正在播放的 MP3 文件句柄，避免 Windows 重新导出时文件占用报错
        self.audio_player.stop_and_hide()

        # 付费模型批量合成前给出费用预估确认（完全重新处理已在前置确认弹窗中说明费用）
        if not force_reprocess:
            model_info = self.ctx.catalog.get_fish_model_info(book.fish_model)
            if need_fish and not model_info.get("is_free", False) and self.ctx.current_repo:
                chs = [c for c in self.ctx.current_repo.list_chapters() if c.id in set(chapter_ids)]
                est_bytes = sum(c.char_count * 3 for c in chs)
                est_usd = (est_bytes / 1_000_000.0) * float(model_info.get("price_per_m_bytes_usd", 0.0))
                if est_usd >= self.ctx.config.fish.budget_confirm_usd or len(chs) >= 10:
                    ans = QMessageBox.question(
                        self,
                        "付费模型费用确认",
                        f"即将使用付费模型 {book.fish_model} 处理 {len(chs)} 章，估算约 {est_bytes:,} UTF-8 字节（约 ${est_usd:.2f} USD）。\n确认继续吗？",
                    )
                    if ans != QMessageBox.StandardButton.Yes:
                        return

        self.navigate_to("queue")

        async def _job() -> list[ChapterRunOutcome]:
            orch = self.ctx.create_orchestrator(need_llm=True, need_fish=True)
            try:
                return await orch.run_chapters(
                    book,
                    chapter_ids,
                    force_reprocess=force_reprocess,
                    on_progress=lambda m: self.ctx.runtime.status_message.emit(m),
                    on_clip_progress=lambda d, t, desc: self.ctx.runtime.clip_progress.emit(d, t, desc),
                    on_rate_limit=lambda m: self.ctx.runtime.rate_limit_notice.emit(m),
                    on_pipeline_progress=lambda snap: self.ctx.runtime.pipeline_progress.emit(snap),
                )
            finally:
                if orch.llm_client:
                    await orch.llm_client.aclose()
                if orch.fish_client:
                    await orch.fish_client.aclose()

        if force_reprocess:
            label = (
                f"完全重新处理 {self._chapter_display_name(chapter_ids[0])}"
                if len(chapter_ids) == 1
                else f"完全重新处理 {len(chapter_ids)} 个章节"
            )
        else:
            label = f"批量处理 {len(chapter_ids)} 个章节"
        self.ctx.runtime.submit("run_chapters", _job, label)

    def _reprocess_chapters(self, chapter_ids: list[str]) -> None:
        book = self.ctx.current_book
        repo = self.ctx.current_repo
        if not book or not repo:
            return
        if self.queue_page._is_queue_live:
            self.show_toast("当前队列正在运行中，请先等待结束或中止后再重新处理")
            return
        unique_ids = list(dict.fromkeys(chapter_ids))
        id_set = set(unique_ids)
        targets = [c for c in repo.list_chapters() if c.id in id_set]
        if not targets:
            return

        need_fish = book.workflow_mode == WorkflowMode.AUTO
        if not self._ensure_keys_ready(need_llm=True, need_fish=need_fish):
            return

        done_cnt = sum(1 for c in targets if c.status == ChapterStatus.DONE)
        if len(targets) == 1:
            ch = targets[0]
            target_desc = f"章节「{ch.chapter_index:03d} {ch.title}」"
        else:
            target_desc = f"选中的 {len(targets)} 个章节（其中已完成 {done_cnt} 章）"

        mode_hint = (
            "按当前最新参数从头执行：重新切分 → 重新 LLM 批注 → 重新合成语音 → 重新混音导出"
            if need_fish
            else "按当前最新参数重新切分并执行 LLM 批注，完成后等待人工审校"
        )
        lines = [
            f"确认要对{target_desc}执行「完全重新处理」吗？",
            "",
            "将会执行以下操作：",
            "1. 清空所选章节已有的分句、LLM 情感标注与章节摘要（保留项目角色表与音色选角）；",
            "2. 清理这些章节独占的旧音频片段缓存及旧导出音频文件；",
            f"3. {mode_hint}。",
        ]
        model_info = self.ctx.catalog.get_fish_model_info(book.fish_model)
        if need_fish and not model_info.get("is_free", False):
            est_bytes = sum(c.char_count * 3 for c in targets)
            est_usd = (est_bytes / 1_000_000.0) * float(model_info.get("price_per_m_bytes_usd", 0.0))
            lines.append(
                f"\n费用提示：当前为付费模型 {book.fish_model}，完全重跑将重新计费（约 {est_bytes:,} 字节，估算 ${est_usd:.2f} USD）。"
            )

        ans = QMessageBox.question(
            self,
            "确认完全重新处理",
            "\n".join(lines),
            QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
            QMessageBox.StandardButton.No,
        )
        if ans != QMessageBox.StandardButton.Yes:
            return

        self.queue_page.append_log(f"用户确认完全重新处理：{target_desc}（清空旧标注与音频缓存，从头生成）")
        self._run_chapters([c.id for c in targets], force_reprocess=True)

    def _extract_roles(self) -> None:
        if not self.ctx.current_book or not self._ensure_keys_ready(need_llm=True, need_fish=False):
            return

        async def _job() -> int:
            orch = self.ctx.create_orchestrator(need_llm=True, need_fish=False)
            try:
                return await orch.extract_initial_roles()
            finally:
                if orch.llm_client:
                    await orch.llm_client.aclose()

        self.ctx.runtime.submit("extract_roles", _job, "DeepSeek 抽取角色圣经")

    def _preview_role_voice(self, reference_id: str, role_name: str, speed: float, volume_db: float) -> None:
        if not self._ensure_keys_ready(need_llm=False, need_fish=True):
            return
        import hashlib

        text = f"你好，我是{role_name}。这是一段角色音色试听，希望能呈现出贴合人物性格的语气。"
        self.show_toast(f"正在生成「{role_name}」音色试听...")
        samples_dir = self.ctx.voice_samples_dir

        async def _job() -> tuple[str, str]:
            client = self.ctx.create_fish_client()
            try:
                h = hashlib.sha256(f"{reference_id}|{speed:.2f}|{volume_db:.1f}|{text}".encode("utf-8")).hexdigest()[:16]
                dest = samples_dir / f"role_{h}.mp3"
                if not (dest.is_file() and dest.stat().st_size > 200):
                    audio_bytes = await client.synthesize(
                        text=text,
                        reference_id=reference_id,
                        model_id="s3-pro-free",
                        speed=speed,
                        volume_db=volume_db,
                        audio_format="mp3",
                        latency="normal",
                    )
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(audio_bytes)
                return str(dest), f"角色试听 · {role_name}"
            finally:
                await client.aclose()

        self.ctx.runtime.submit("preview_seg", _job, f"试听角色 {role_name}")

    def _preview_segment(self, seg: Segment, bypass_cache: bool) -> None:
        book = self.ctx.current_book
        if not book or not self._ensure_keys_ready(need_llm=False, need_fish=True):
            return
        self.show_toast("正在合成单句试听...")

        async def _job() -> tuple[str, str]:
            orch = self.ctx.create_orchestrator(need_llm=False, need_fish=True)
            assert orch.scheduler is not None
            try:
                path = await orch.scheduler.preview_single_segment(book, seg, bypass_cache=bypass_cache)
                return str(path), f"单句试听 · {seg.id}"
            finally:
                if orch.fish_client:
                    await orch.fish_client.aclose()

        self.ctx.runtime.submit("preview_seg", _job, f"试听 {seg.id}")

    def _synthesize_single_chapter(self, chapter_id: str) -> None:
        book = self.ctx.current_book
        repo = self.ctx.current_repo
        if not book or not repo or not self._ensure_keys_ready(need_llm=False, need_fish=True):
            return
        ch = repo.get_chapter(chapter_id)
        if not ch:
            return
        self.audio_player.stop_and_hide()
        self.navigate_to("queue")

        async def _job() -> ChapterRunOutcome:
            orch = self.ctx.create_orchestrator(need_llm=False, need_fish=True)
            try:
                return await orch.synthesize_and_export_chapter(
                    book,
                    ch,
                    on_progress=lambda m: self.ctx.runtime.status_message.emit(m),
                    on_clip_progress=lambda d, t, desc: self.ctx.runtime.clip_progress.emit(d, t, desc),
                    on_rate_limit=lambda m: self.ctx.runtime.rate_limit_notice.emit(m),
                    on_pipeline_progress=lambda snap: self.ctx.runtime.pipeline_progress.emit(snap),
                )
            finally:
                if orch.fish_client:
                    await orch.fish_client.aclose()

        self.ctx.runtime.submit("synth_one", _job, f"合成导出 {ch.title}")

    def _chapter_display_name(self, chapter_id: str) -> str:
        repo = self.ctx.current_repo
        if repo is not None:
            ch = repo.get_chapter(chapter_id)
            if ch is not None:
                return f"{ch.chapter_index:03d} {ch.title}"
        return chapter_id

    def _pause_queue(self) -> None:
        orch = self.ctx.active_orchestrator
        if orch is not None:
            orch.pause_all()
            self.queue_page.append_log("已请求暂停队列（等待当前在途请求结束后立即暂停）")
            self.show_toast("将在当前请求结束后暂停队列")

    def _resume_queue(self) -> None:
        orch = self.ctx.active_orchestrator
        if orch is not None:
            orch.resume_all()
            self.queue_page.append_log("已恢复队列继续执行")
            self.show_toast("已恢复队列")

    def _cancel_queue(self) -> None:
        orch = self.ctx.active_orchestrator
        if orch is not None:
            orch.cancel_all()
            self.queue_page.append_log("已请求中止队列（当前在途请求完成后立即停止，已生成内容自动保留缓存）")
            self.show_toast("正在等待当前请求结束后中止队列")
        else:
            self._force_cancel_queue()

    def _force_cancel_queue(self) -> None:
        orch = self.ctx.active_orchestrator
        if orch is not None:
            orch.cancel_all()
            if orch.scheduler:
                orch.scheduler.cancel()
        self.ctx.runtime.cancel_task("run_chapters")
        self.ctx.runtime.cancel_task("synth_one")
        self.queue_page.append_log("已强制中断后台队列任务")
        self.show_toast("已强制中断任务")

    def _pause_chapter(self, chapter_id: str) -> None:
        orch = self.ctx.active_orchestrator
        if orch is not None:
            orch.pause_chapter(chapter_id)
            name = self._chapter_display_name(chapter_id)
            self.queue_page.append_log(f"已请求暂停章节「{name}」（当前在途请求结束后立即暂停）")
            self.show_toast(f"将在当前请求结束后暂停：{name}")

    def _resume_chapter(self, chapter_id: str) -> None:
        orch = self.ctx.active_orchestrator
        if orch is not None:
            orch.resume_chapter(chapter_id)
            name = self._chapter_display_name(chapter_id)
            self.queue_page.append_log(f"已恢复章节「{name}」继续执行")
            self.show_toast(f"已恢复章节：{name}")

    def _cancel_chapter(self, chapter_id: str) -> None:
        orch = self.ctx.active_orchestrator
        if orch is not None:
            orch.cancel_chapter(chapter_id)
            name = self._chapter_display_name(chapter_id)
            self.queue_page.append_log(f"已请求中止章节「{name}」（当前在途请求完成后停止，其他章节不受影响）")
            self.show_toast(f"将在当前请求结束后中止：{name}")

    def _retry_chapter(self, chapter_id: str) -> None:
        if self.queue_page._is_queue_live:
            self.show_toast("请先等待当前队列结束后再单独重试该章节")
            return
        name = self._chapter_display_name(chapter_id)
        self.queue_page.append_log(f"开始重新执行章节「{name}」（已缓存片段自动跳过）")
        self._run_chapters([chapter_id])

    # ---------- 后台任务信号回调 ----------

    def _on_task_started(self, task_id: str, label: str) -> None:
        if task_id in ("run_chapters", "synth_one", "extract_roles"):
            self.queue_page.set_running_state(label, True, "info")
            self.queue_page.append_log(f"开始：{label}")
            self._mini_q_lbl.setText(label[:18])

    def _on_status_message(self, msg: str) -> None:
        self.queue_page.append_log(msg)
        self._mini_q_lbl.setText(msg[:18])

    def _on_clip_progress(self, done: int, total: int, desc: str) -> None:
        self.queue_page.set_clip_progress(done, total, desc)

    def _on_pipeline_progress(self, snap: object) -> None:
        if not isinstance(snap, PipelineProgressSnapshot):
            return
        self.queue_page.apply_pipeline_snapshot(snap)
        self._mini_q_bar.setRange(0, 100)
        self._mini_q_bar.setValue(snap.overall_percent)
        self._mini_q_lbl.setText(f"总进度 {snap.overall_percent}% · 完成 {snap.done_chapters}/{snap.total_chapters}章")

    def _on_rate_limit_notice(self, msg: str) -> None:
        self.queue_page.append_log(f"[限流保护] {msg}")
        self.show_toast("Fish 免费层限流，已自动降并发退避等待")

    def _on_task_finished(self, task_id: str, result: object) -> None:
        if task_id == "preview_seg":
            audio_path, title = result  # type: ignore[misc]
            self.audio_player.play_file(audio_path, title)
            self.show_toast("单句试听已就绪")
            return
        if task_id == "extract_roles":
            count = int(result)  # type: ignore[arg-type]
            self.roles_page.refresh()
            self.queue_page.set_running_state("空闲", False, "success")
            self.show_toast(f"角色抽取完成，新增 {count} 个角色")
            return
        if task_id in ("run_chapters", "synth_one"):
            self.ctx.active_orchestrator = None
            if task_id == "synth_one" and isinstance(result, ChapterRunOutcome):
                is_cancelled = result.status.value == "paused"
                self.queue_page.set_running_state(
                    "任务已中止" if is_cancelled else "任务已完成",
                    False,
                    "neutral" if is_cancelled else "success",
                )
                self._mini_q_lbl.setText("已中止" if is_cancelled else "队列完成")
                self._refresh_all_pages()
                self.queue_page.append_log(f"结束：{result.message}")
                self.show_toast(result.message)
            elif isinstance(result, list):
                done_n = sum(1 for r in result if r.status.value == "done")
                ann_n = sum(1 for r in result if r.status.value == "annotated")
                paused_n = sum(1 for r in result if r.status.value == "paused")
                fail_n = sum(1 for r in result if r.status.value == "failed")
                all_stopped = done_n == 0 and ann_n == 0 and paused_n > 0
                self.queue_page.set_running_state(
                    "队列已中止" if all_stopped else "任务已完成",
                    False,
                    "neutral" if all_stopped else "success",
                )
                self._mini_q_lbl.setText("已中止" if all_stopped else "队列完成")
                self._refresh_all_pages()
                self.queue_page.append_log(
                    f"批量执行结束：完成 {done_n} 章 · 待审校 {ann_n} 章 · 已中止 {paused_n} 章 · 失败 {fail_n} 章"
                )
                self.show_toast(f"处理结束（完成 {done_n} / 待审校 {ann_n} / 中止 {paused_n}）")
            else:
                self.queue_page.set_running_state("任务已完成", False, "success")
                self._mini_q_lbl.setText("队列完成")
                self._refresh_all_pages()

    def _on_task_failed(self, task_id: str, err: str) -> None:
        if task_id in ("test_llm", "test_fish", "diagnose_proxy", "voice_search", "voice_audition", "check_update", "download_update"):
            return
        if task_id in ("run_chapters", "synth_one"):
            self.ctx.active_orchestrator = None
        self.queue_page.set_running_state("任务异常中止", False, "error")
        self.queue_page.append_log(f"[错误] {err}")
        self._mini_q_lbl.setText("发生异常")
        self._refresh_all_pages()
        QMessageBox.warning(self, "执行失败", err)

    def _show_first_launch_disclaimer(self) -> None:
        msg = (
            "欢迎使用 NovelVoice Studio！\n\n"
            "使用前请知悉：\n"
            "1. 本工具仅在本地运行，不收集任何个人数据；API Key 通过 Windows DPAPI 加密保存。\n"
            "2. 请确保您对导入的小说文本及本地背景音乐拥有合法使用权，并遵守 DeepSeek 与 Fish Audio 服务条款。\n"
            "3. 默认语音模型为免费的 s3-pro-free（受合理使用限流约束）；如需高速大批量生产，可在设置页切换付费模型。"
        )
        QMessageBox.information(self, "使用须知", msg)
        self.ctx.config.disclaimer_accepted = True
        self.ctx.save_config()

    def closeEvent(self, event: QCloseEvent) -> None:
        self.queue_page._llm_tick_timer.stop()
        self.audio_player.stop_and_hide()
        self.ctx.shutdown()
        super().closeEvent(event)
