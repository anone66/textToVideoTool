"""角色圣经与声音选角页：5 分钟缓存音色库浏览、官方示例/合成试听、合并角色与兜底音色池。"""

from __future__ import annotations

import hashlib
from pathlib import Path

from PySide6.QtCore import Qt, QUrl, Signal
from PySide6.QtMultimedia import QAudioOutput, QMediaPlayer
from PySide6.QtWidgets import (
    QComboBox,
    QDialog,
    QDoubleSpinBox,
    QFormLayout,
    QHBoxLayout,
    QHeaderView,
    QInputDialog,
    QLabel,
    QLineEdit,
    QMessageBox,
    QTableWidget,
    QTableWidgetItem,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.fish_client import FishVoiceModel
from novelvoice.core.models import Character, VoiceAssignment
from novelvoice.core.voice_resolver import extract_reference_id
from novelvoice.ui.context import AppContext
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card

DEFAULT_VOICE_PREVIEW_TEXT = "你好，我是你的有声书配音演员，希望我的声音能带你走进这个精彩的故事。"


class FishVoicePickerDialog(QDialog):
    """检索 Fish Audio 公共/我的中文音色库（带 5 分钟本地缓存与即点即听）。"""

    def __init__(
        self,
        ctx: AppContext,
        tokens: M3Tokens = LIGHT_TOKENS,
        preview_hint_text: str = "",
        parent: QWidget | None = None,
    ) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = tokens
        self.setWindowTitle("Fish Audio 中文音色库（已开启 5 分钟缓存与试听）")
        self.resize(880, 580)
        self.selected_voice: FishVoiceModel | None = None
        self._items: list[FishVoiceModel] = []
        self._last_query_meta: tuple[str, bool] = ("", False)

        # 内置轻量试听播放器
        self._audio_out = QAudioOutput(self)
        self._audio_out.setVolume(0.9)
        self._player = QMediaPlayer(self)
        self._player.setAudioOutput(self._audio_out)

        root = QVBoxLayout(self)
        root.setContentsMargins(18, 18, 18, 18)
        root.setSpacing(12)

        # 第一行：搜索栏 + 范围 + 搜索/刷新
        bar = QHBoxLayout()
        self._query = QLineEdit()
        self._query.setPlaceholderText("输入关键词（留空显示热门中文音色；支持：旁白、御姐、少年、古风、沉稳）...")
        self._query.returnPressed.connect(lambda: self._search(force_refresh=False))
        self._scope = QComboBox()
        self._scope.addItem("公共中文音色", False)
        self._scope.addItem("我的音色", True)
        self._scope.currentIndexChanged.connect(lambda _=0: self._search(force_refresh=False))

        self._search_btn = M3Button("搜索音色", variant="filled", icon_name="search")
        self._search_btn.apply_theme(tokens)
        self._search_btn.clicked.connect(lambda: self._search(force_refresh=False))

        self._refresh_btn = M3Button("强制刷新", variant="outlined", icon_name="refresh")
        self._refresh_btn.setToolTip("忽略 5 分钟缓存，立即从 Fish Audio 拉取最新列表")
        self._refresh_btn.apply_theme(tokens)
        self._refresh_btn.clicked.connect(lambda: self._search(force_refresh=True))

        bar.addWidget(self._query, 1)
        bar.addWidget(self._scope)
        bar.addWidget(self._search_btn)
        bar.addWidget(self._refresh_btn)
        root.addLayout(bar)

        # 第二行：自定义试听台词
        sample_bar = QHBoxLayout()
        sample_lbl = QLabel("试听台词：")
        self._preview_edit = QLineEdit(preview_hint_text.strip() or DEFAULT_VOICE_PREVIEW_TEXT)
        self._preview_edit.setPlaceholderText("输入任意中文句子用于合成试听...")
        self._stop_btn = M3Button("停止试听", variant="text", icon_name="stop", compact=True)
        self._stop_btn.apply_theme(tokens)
        self._stop_btn.clicked.connect(self._stop_preview)
        sample_bar.addWidget(sample_lbl)
        sample_bar.addWidget(self._preview_edit, 1)
        sample_bar.addWidget(self._stop_btn)
        root.addLayout(sample_bar)

        self._status = QLabel("正在加载中文音色库...")
        self._status.setObjectName("MutedText")
        root.addWidget(self._status)

        self._table = QTableWidget(0, 5)
        self._table.setHorizontalHeaderLabels(["音色名称", "标签", "使用量", "Reference ID", "试听"])
        self._table.verticalHeader().setVisible(False)
        self._table.setSelectionBehavior(QTableWidget.SelectionBehavior.SelectRows)
        self._table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        h = self._table.horizontalHeader()
        h.setSectionResizeMode(0, QHeaderView.ResizeMode.Stretch)
        h.setSectionResizeMode(1, QHeaderView.ResizeMode.Stretch)
        h.setSectionResizeMode(2, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(3, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(4, QHeaderView.ResizeMode.Fixed)
        self._table.setColumnWidth(2, 86)
        self._table.setColumnWidth(3, 210)
        self._table.setColumnWidth(4, 152)
        self._table.doubleClicked.connect(self._choose_current)
        root.addWidget(self._table, 1)

        bottom = QHBoxLayout()
        self._playing_lbl = QLabel("")
        self._playing_lbl.setObjectName("MutedText")
        bottom.addWidget(self._playing_lbl, 1)

        cancel_btn = M3Button("取消", variant="text")
        cancel_btn.apply_theme(tokens)
        cancel_btn.clicked.connect(self.reject)

        ok_btn = M3Button("使用选中音色", variant="filled", icon_name="check")
        ok_btn.apply_theme(tokens)
        ok_btn.clicked.connect(self._choose_current)

        bottom.addWidget(cancel_btn)
        bottom.addWidget(ok_btn)
        root.addLayout(bottom)

        self.ctx.runtime.task_finished.connect(self._on_task_finished)
        self.ctx.runtime.task_failed.connect(self._on_task_failed)
        self.finished.connect(self._cleanup)

        # 打开弹窗立即自动加载（命中 5 分钟缓存则 0ms 秒开）
        self._search(force_refresh=False)

    def _cleanup(self) -> None:
        self._stop_preview()
        try:
            self.ctx.runtime.task_finished.disconnect(self._on_task_finished)
            self.ctx.runtime.task_failed.disconnect(self._on_task_failed)
        except RuntimeError:
            pass

    def _stop_preview(self) -> None:
        self._player.stop()
        self._player.setSource(QUrl())
        self._playing_lbl.setText("")

    def _search(self, *, force_refresh: bool = False) -> None:
        q = self._query.text().strip()
        self_only = bool(self._scope.currentData())
        self._last_query_meta = (q, self_only)

        if not force_refresh:
            cached = self.ctx.voice_library_cache.get(q, language="zh", self_only=self_only)
            if cached is not None:
                total, items, remain = cached
                mins = int(remain // 60)
                secs = int(remain % 60)
                self._populate_table(
                    total,
                    items,
                    f"已命中 5 分钟本地缓存（剩余 {mins} 分 {secs:02d} 秒，无需重复搜索；共 {total} 个音色）",
                )
                return

        self._status.setText("正在向 Fish Audio 查询中文音色...")
        self._search_btn.setEnabled(False)
        self._refresh_btn.setEnabled(False)

        async def _job() -> tuple[int, list[FishVoiceModel]]:
            client = self.ctx.create_fish_client()
            try:
                return await client.list_models(title=q, language="zh", self_only=self_only, page_size=30)
            finally:
                await client.aclose()

        self.ctx.runtime.submit("voice_search", _job, "检索 Fish 音色库")

    def _populate_table(self, total: int, items: list[FishVoiceModel], status_text: str) -> None:
        self._items = list(items)
        self._status.setText(status_text)
        self._table.setRowCount(len(self._items))
        for row, v in enumerate(self._items):
            self._table.setRowHeight(row, 48)
            self._table.setItem(row, 0, QTableWidgetItem(v.title))
            self._table.setItem(row, 1, QTableWidgetItem(", ".join((v.tags or [])[:4])))
            cnt_it = QTableWidgetItem(f"{v.task_count:,}")
            cnt_it.setTextAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
            self._table.setItem(row, 2, cnt_it)
            self._table.setItem(row, 3, QTableWidgetItem(v.id))

            act = QWidget()
            al = QHBoxLayout(act)
            al.setContentsMargins(4, 4, 4, 4)
            al.setSpacing(6)

            sample_btn = M3Button("示例", variant="outlined", icon_name="play", compact=True)
            sample_btn.setToolTip("播放官方示例音频（不消耗额度）" if v.sample_audio_url else "无官方示例，自动合成试听")
            sample_btn.apply_theme(self._tokens)
            sample_btn.clicked.connect(lambda _=False, voice=v: self._audition_voice(voice, use_tts=not bool(voice.sample_audio_url)))

            tts_btn = M3Button("试听句", variant="tonal", compact=True)
            tts_btn.setToolTip("使用上方自定义台词通过 s3-pro-free 实时合成试听")
            tts_btn.apply_theme(self._tokens)
            tts_btn.clicked.connect(lambda _=False, voice=v: self._audition_voice(voice, use_tts=True))

            al.addWidget(sample_btn)
            al.addWidget(tts_btn)
            al.addStretch()
            self._table.setCellWidget(row, 4, act)

    def _audition_voice(self, voice: FishVoiceModel, *, use_tts: bool) -> None:
        preview_text = self._preview_edit.text().strip() or DEFAULT_VOICE_PREVIEW_TEXT
        self._playing_lbl.setText(
            f"正在准备「{voice.title}」的{'合成试听' if use_tts else '官方示例'}..."
        )
        samples_dir = self.ctx.voice_samples_dir

        async def _job() -> tuple[str, str]:
            client = self.ctx.create_fish_client()
            try:
                if not use_tts and voice.sample_audio_url:
                    dest = samples_dir / f"sample_{voice.id}.mp3"
                    path = await client.download_sample_audio(voice.sample_audio_url, dest)
                    return str(path), f"官方示例 · {voice.title}"

                h = hashlib.sha256(f"{voice.id}|{preview_text}".encode("utf-8")).hexdigest()[:16]
                dest = samples_dir / f"tts_{voice.id}_{h}.mp3"
                if not (dest.is_file() and dest.stat().st_size > 200):
                    audio_bytes = await client.synthesize(
                        text=preview_text,
                        reference_id=voice.id,
                        model_id="s3-pro-free",
                        audio_format="mp3",
                        latency="normal",
                    )
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(audio_bytes)
                return str(dest), f"台词试听 · {voice.title}"
            finally:
                await client.aclose()

        self.ctx.runtime.submit("voice_audition", _job, f"试听音色 {voice.title}")

    def _on_task_finished(self, task_id: str, result: object) -> None:
        if task_id == "voice_search":
            self._search_btn.setEnabled(True)
            self._refresh_btn.setEnabled(True)
            total, items = result  # type: ignore[misc]
            q, self_only = self._last_query_meta
            self.ctx.voice_library_cache.put(q, language="zh", self_only=self_only, total=int(total), items=list(items))
            self._populate_table(
                int(total),
                list(items),
                f"已从 Fish Audio 获取并缓存 5 分钟（共 {total} 个，当前展示前 {len(items)} 个；双击即可选用）",
            )
        elif task_id == "voice_audition":
            audio_path, label = result  # type: ignore[misc]
            p = Path(audio_path)
            if p.is_file():
                self._playing_lbl.setText(f"▶ 正在播放：{label}")
                self._player.setSource(QUrl.fromLocalFile(str(p.resolve())))
                self._player.play()

    def _on_task_failed(self, task_id: str, err: str) -> None:
        if task_id == "voice_search":
            self._search_btn.setEnabled(True)
            self._refresh_btn.setEnabled(True)
            self._status.setText(f"查询失败：{err}")
        elif task_id == "voice_audition":
            self._playing_lbl.setText(f"试听失败：{err}")

    def _choose_current(self) -> None:
        row = self._table.currentRow()
        if 0 <= row < len(self._items):
            self.selected_voice = self._items[row]
            self.accept()


class RolesPage(QWidget):
    extract_roles_requested = Signal()
    preview_voice_requested = Signal(str, str, float, float)  # reference_id, label, speed, volume_db
    notify_requested = Signal(str)

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS
        self._characters: list[Character] = []

        root = QVBoxLayout(self)
        root.setContentsMargins(24, 20, 24, 20)
        root.setSpacing(14)

        head = QHBoxLayout()
        t_box = QVBoxLayout()
        title = QLabel("角色圣经与声音选角")
        title.setObjectName("PageTitle")
        sub = QLabel("为主要角色绑定专属 Fish Audio 音色；未手动绑定的龙套将由下方「兜底音色池」按性别年龄自动固定分配")
        sub.setObjectName("MutedText")
        t_box.addWidget(title)
        t_box.addWidget(sub)
        head.addLayout(t_box)
        head.addStretch()

        self._extract_btn = M3Button("用 DeepSeek 抽取角色", variant="tonal", icon_name="auto_awesome")
        self._extract_btn.clicked.connect(self.extract_roles_requested.emit)
        self._merge_btn = M3Button("合并选中角色", variant="outlined")
        self._merge_btn.clicked.connect(self._merge_selected_character)
        head.addWidget(self._merge_btn)
        head.addWidget(self._extract_btn)
        root.addLayout(head)

        # 角色表格卡
        role_card = M3Card(padding=14)
        self._table = QTableWidget(0, 8)
        self._table.setHorizontalHeaderLabels(
            ["角色名", "性别 / 年龄", "台词数", "Fish Reference ID（支持粘贴链接）", "默认表演基调", "语速", "音量(dB)", "选角"]
        )
        self._table.verticalHeader().setVisible(False)
        self._table.setSelectionBehavior(QTableWidget.SelectionBehavior.SelectRows)
        header = self._table.horizontalHeader()
        header.setSectionResizeMode(0, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(1, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(2, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(3, QHeaderView.ResizeMode.Stretch)
        header.setSectionResizeMode(4, QHeaderView.ResizeMode.Interactive)
        header.setSectionResizeMode(5, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(6, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(7, QHeaderView.ResizeMode.Fixed)
        self._table.setColumnWidth(0, 120)
        self._table.setColumnWidth(1, 96)
        self._table.setColumnWidth(2, 56)
        self._table.setColumnWidth(4, 150)
        self._table.setColumnWidth(5, 80)
        self._table.setColumnWidth(6, 80)
        self._table.setColumnWidth(7, 206)
        role_card.body_layout.addWidget(self._table)
        root.addWidget(role_card, 3)

        # 全局兜底音色池卡片
        pool_card = M3Card(subtle=True, padding=16)
        pool_head = QHBoxLayout()
        pool_title = QLabel("全局兜底音色池（全自动模式关键配置，多个 ID 用逗号分隔）")
        pool_title.setObjectName("SectionTitle")
        self._save_pool_btn = M3Button("保存兜底池", variant="filled", icon_name="check")
        self._save_pool_btn.clicked.connect(self._save_voice_pool)
        pool_head.addWidget(pool_title)
        pool_head.addStretch()
        pool_head.addWidget(self._save_pool_btn)
        pool_card.body_layout.addLayout(pool_head)

        pool_form = QFormLayout()
        pool_form.setSpacing(8)
        self._narrator_pool_edit = QLineEdit()
        self._narrator_pool_edit.setPlaceholderText("默认旁白 reference_id 或 Fish 链接")
        self._male_pool_edit = QLineEdit()
        self._male_pool_edit.setPlaceholderText("青年男声备选 ID 列表，逗号分隔")
        self._female_pool_edit = QLineEdit()
        self._female_pool_edit.setPlaceholderText("青年女声备选 ID 列表，逗号分隔")
        self._elder_pool_edit = QLineEdit()
        self._elder_pool_edit.setPlaceholderText("中老年备选 ID 列表，逗号分隔")
        pool_form.addRow("默认旁白音色：", self._narrator_pool_edit)
        pool_form.addRow("男声兜底池：", self._male_pool_edit)
        pool_form.addRow("女声兜底池：", self._female_pool_edit)
        pool_form.addRow("长者兜底池：", self._elder_pool_edit)
        pool_card.body_layout.addLayout(pool_form)
        root.addWidget(pool_card, 1)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for b in (self._extract_btn, self._merge_btn, self._save_pool_btn):
            b.apply_theme(tokens)
        self.refresh()

    def refresh(self) -> None:
        vp = self.ctx.config.voice_pool
        self._narrator_pool_edit.setText(vp.narrator_voice_id)
        self._male_pool_edit.setText(", ".join(vp.pools.get("male_young", [])))
        self._female_pool_edit.setText(", ".join(vp.pools.get("female_young", [])))
        self._elder_pool_edit.setText(", ".join(vp.pools.get("male_elder", [])))

        repo = self.ctx.current_repo
        if not repo:
            self._table.setRowCount(0)
            return

        self._characters = repo.list_characters()
        assignments = repo.list_voice_assignments()
        line_counts = repo.get_character_line_counts()

        self._table.setRowCount(len(self._characters))
        for row, ch in enumerate(self._characters):
            self._table.setRowHeight(row, 52)
            va = assignments.get(ch.id)

            name_item = QTableWidgetItem(
                f"● {ch.name}" + (f" ({','.join(ch.aliases[:2])})" if ch.aliases and not ch.is_special else "")
            )
            name_item.setFlags(name_item.flags() & ~Qt.ItemFlag.ItemIsEditable)
            self._table.setItem(row, 0, name_item)

            ga_item = QTableWidgetItem(f"{ch.gender.value} / {ch.age_group.value}")
            ga_item.setFlags(ga_item.flags() & ~Qt.ItemFlag.ItemIsEditable)
            self._table.setItem(row, 1, ga_item)

            cnt_item = QTableWidgetItem(str(line_counts.get(ch.id, 0)))
            cnt_item.setTextAlignment(Qt.AlignmentFlag.AlignCenter)
            cnt_item.setFlags(cnt_item.flags() & ~Qt.ItemFlag.ItemIsEditable)
            self._table.setItem(row, 2, cnt_item)

            ref_edit = QLineEdit(va.reference_id if va else "")
            ref_edit.setPlaceholderText("留空则自动使用兜底音色池")
            self._table.setCellWidget(row, 3, ref_edit)

            dir_edit = QLineEdit(va.default_direction if va else "")
            dir_edit.setPlaceholderText("如：温和沉稳讲述" if ch.id == "narrator" else "可选固定语气基调")
            self._table.setCellWidget(row, 4, dir_edit)

            spd = QDoubleSpinBox()
            spd.setRange(0.5, 2.0)
            spd.setSingleStep(0.05)
            spd.setValue(va.speed if va else 1.0)
            self._table.setCellWidget(row, 5, spd)

            vol = QDoubleSpinBox()
            vol.setRange(-12.0, 12.0)
            vol.setSingleStep(1.0)
            vol.setValue(va.volume_db if va else 0.0)
            self._table.setCellWidget(row, 6, vol)

            act_w = QWidget()
            act_l = QHBoxLayout(act_w)
            act_l.setContentsMargins(4, 4, 4, 4)
            act_l.setSpacing(6)

            audition_btn = M3Button("试听", variant="outlined", compact=True)
            audition_btn.setToolTip("使用当前行音色、语速和音量即时试听")
            audition_btn.apply_theme(self._tokens)

            pick_btn = M3Button("音色库", variant="text", compact=True)
            pick_btn.apply_theme(self._tokens)

            save_btn = M3Button("保存", variant="tonal", compact=True)
            save_btn.apply_theme(self._tokens)

            audition_btn.clicked.connect(lambda _=False, r=row, c=ch: self._audition_row(r, c))
            pick_btn.clicked.connect(lambda _=False, r=row, c=ch: self._open_picker_for_row(r, c))
            save_btn.clicked.connect(lambda _=False, r=row, c=ch: self._save_row_assignment(r, c))

            act_l.addWidget(audition_btn)
            act_l.addWidget(pick_btn)
            act_l.addWidget(save_btn)
            act_l.addStretch()
            self._table.setCellWidget(row, 7, act_w)

    def _audition_row(self, row: int, ch: Character) -> None:
        ref_edit = self._table.cellWidget(row, 3)
        spd = self._table.cellWidget(row, 5)
        vol = self._table.cellWidget(row, 6)
        if not isinstance(ref_edit, QLineEdit) or not isinstance(spd, QDoubleSpinBox) or not isinstance(vol, QDoubleSpinBox):
            return
        ref_id = extract_reference_id(ref_edit.text())
        if not ref_id and ch.id == "narrator":
            ref_id = self.ctx.config.voice_pool.narrator_voice_id.strip()
        self.preview_voice_requested.emit(ref_id, ch.name, float(spd.value()), float(vol.value()))

    def _open_picker_for_row(self, row: int, ch: Character) -> None:
        dlg = FishVoicePickerDialog(self.ctx, tokens=self._tokens, parent=self)
        if dlg.exec() == QDialog.DialogCode.Accepted and dlg.selected_voice:
            ref_edit = self._table.cellWidget(row, 3)
            if isinstance(ref_edit, QLineEdit):
                ref_edit.setText(dlg.selected_voice.id)
            self._save_row_assignment(row, ch, voice_name=dlg.selected_voice.title)

    def _save_row_assignment(self, row: int, ch: Character, voice_name: str = "") -> None:
        repo = self.ctx.current_repo
        if not repo:
            return
        ref_edit = self._table.cellWidget(row, 3)
        dir_edit = self._table.cellWidget(row, 4)
        spd = self._table.cellWidget(row, 5)
        vol = self._table.cellWidget(row, 6)
        if not isinstance(ref_edit, QLineEdit) or not isinstance(spd, QDoubleSpinBox) or not isinstance(vol, QDoubleSpinBox):
            return
        ref_id = extract_reference_id(ref_edit.text())
        ref_edit.setText(ref_id)
        default_dir = dir_edit.text().strip() if isinstance(dir_edit, QLineEdit) else ""
        repo.save_voice_assignment(
            VoiceAssignment(
                character_id=ch.id,
                reference_id=ref_id,
                voice_name=voice_name or ch.name,
                speed=float(spd.value()),
                volume_db=float(vol.value()),
                default_direction=default_dir,
                is_auto_assigned=False,
            )
        )
        self.notify_requested.emit(f"已保存「{ch.name}」的音色配置")

    def _save_voice_pool(self) -> None:
        vp = self.ctx.config.voice_pool
        vp.narrator_voice_id = extract_reference_id(self._narrator_pool_edit.text())
        vp.pools["male_young"] = [extract_reference_id(x) for x in self._male_pool_edit.text().split(",") if x.strip()]
        vp.pools["female_young"] = [extract_reference_id(x) for x in self._female_pool_edit.text().split(",") if x.strip()]
        elder_list = [extract_reference_id(x) for x in self._elder_pool_edit.text().split(",") if x.strip()]
        vp.pools["male_elder"] = elder_list
        vp.pools["female_elder"] = elder_list
        self.ctx.save_config()
        self.notify_requested.emit("全局兜底音色池已保存")

    def _merge_selected_character(self) -> None:
        repo = self.ctx.current_repo
        row = self._table.currentRow()
        if not repo or row < 0 or row >= len(self._characters):
            return
        src = self._characters[row]
        if src.is_special:
            QMessageBox.information(self, "无法合并", "内置特殊角色不能被合并删除。")
            return
        targets = [c for c in self._characters if c.id != src.id]
        names = [c.name for c in targets]
        chosen_name, ok = QInputDialog.getItem(
            self,
            "合并角色",
            f"将「{src.name}」的所有台词合并到哪个角色？",
            names,
            0,
            False,
        )
        if ok and chosen_name:
            tgt = next(c for c in targets if c.name == chosen_name)
            repo.merge_characters(src.id, tgt.id)
            self.refresh()
            self.notify_requested.emit(f"已将「{src.name}」合并至「{tgt.name}」")
