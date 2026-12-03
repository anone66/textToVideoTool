"""角色圣经与声音选角页：角色音色绑定、Fish 中文音色库浏览弹窗、合并角色与兜底音色池。"""

from __future__ import annotations

from PySide6.QtCore import Qt, Signal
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
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


class FishVoicePickerDialog(QDialog):
    """检索 Fish Audio 公共/我的中文音色库并一键选中 reference_id。"""

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self.setWindowTitle("浏览 Fish Audio 中文音色库")
        self.resize(780, 520)
        self.selected_voice: FishVoiceModel | None = None
        self._items: list[FishVoiceModel] = []

        root = QVBoxLayout(self)
        root.setContentsMargins(18, 18, 18, 18)
        root.setSpacing(12)

        bar = QHBoxLayout()
        self._query = QLineEdit()
        self._query.setPlaceholderText("输入关键词（如：旁白、御姐、少年、古风、沉稳）...")
        self._query.returnPressed.connect(self._search)
        self._scope = QComboBox()
        self._scope.addItem("公共中文音色", False)
        self._scope.addItem("我的音色", True)
        self._search_btn = M3Button("搜索音色", variant="filled", icon_name="search")
        self._search_btn.clicked.connect(self._search)
        bar.addWidget(self._query, 1)
        bar.addWidget(self._scope)
        bar.addWidget(self._search_btn)
        root.addLayout(bar)

        self._status = QLabel("点击「搜索音色」从 Fish Audio 实时拉取中文音色列表")
        self._status.setObjectName("MutedText")
        root.addWidget(self._status)

        self._table = QTableWidget(0, 4)
        self._table.setHorizontalHeaderLabels(["音色名称", "标签", "使用量", "Reference ID"])
        self._table.verticalHeader().setVisible(False)
        self._table.setSelectionBehavior(QTableWidget.SelectionBehavior.SelectRows)
        self._table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        self._table.horizontalHeader().setSectionResizeMode(0, QHeaderView.ResizeMode.Stretch)
        self._table.horizontalHeader().setSectionResizeMode(1, QHeaderView.ResizeMode.Stretch)
        self._table.setColumnWidth(2, 90)
        self._table.setColumnWidth(3, 240)
        self._table.doubleClicked.connect(self._choose_current)
        root.addWidget(self._table, 1)

        bottom = QHBoxLayout()
        bottom.addStretch()
        cancel_btn = M3Button("取消", variant="text")
        cancel_btn.clicked.connect(self.reject)
        ok_btn = M3Button("使用选中音色", variant="filled", icon_name="check")
        ok_btn.clicked.connect(self._choose_current)
        bottom.addWidget(cancel_btn)
        bottom.addWidget(ok_btn)
        root.addLayout(bottom)

        self.ctx.runtime.task_finished.connect(self._on_task_finished)
        self.ctx.runtime.task_failed.connect(self._on_task_failed)

    def _search(self) -> None:
        q = self._query.text().strip()
        self_only = bool(self._scope.currentData())
        self._status.setText("正在向 Fish Audio 查询音色...")
        self._search_btn.setEnabled(False)

        async def _job() -> tuple[int, list[FishVoiceModel]]:
            client = self.ctx.create_fish_client()
            try:
                return await client.list_models(title=q, language="zh", self_only=self_only, page_size=30)
            finally:
                await client.aclose()

        self.ctx.runtime.submit("voice_search", _job, "检索 Fish 音色库")

    def _on_task_finished(self, task_id: str, result: object) -> None:
        if task_id != "voice_search":
            return
        self._search_btn.setEnabled(True)
        total, items = result  # type: ignore[misc]
        self._items = list(items)
        self._status.setText(f"共找到 {total} 个音色，当前显示前 {len(self._items)} 个（双击即可选用）")
        self._table.setRowCount(len(self._items))
        for row, v in enumerate(self._items):
            self._table.setItem(row, 0, QTableWidgetItem(v.title))
            self._table.setItem(row, 1, QTableWidgetItem(", ".join((v.tags or [])[:4])))
            self._table.setItem(row, 2, QTableWidgetItem(f"{v.task_count:,}"))
            self._table.setItem(row, 3, QTableWidgetItem(v.id))

    def _on_task_failed(self, task_id: str, err: str) -> None:
        if task_id != "voice_search":
            return
        self._search_btn.setEnabled(True)
        self._status.setText(f"查询失败：{err}")

    def _choose_current(self) -> None:
        row = self._table.currentRow()
        if 0 <= row < len(self._items):
            self.selected_voice = self._items[row]
            self.accept()


class RolesPage(QWidget):
    extract_roles_requested = Signal()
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
        self._table = QTableWidget(0, 7)
        self._table.setHorizontalHeaderLabels(
            ["角色名", "性别 / 年龄", "台词数", "Fish Reference ID（支持粘贴链接）", "语速", "音量(dB)", "选角"]
        )
        self._table.verticalHeader().setVisible(False)
        self._table.setSelectionBehavior(QTableWidget.SelectionBehavior.SelectRows)
        header = self._table.horizontalHeader()
        header.setSectionResizeMode(0, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(1, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(2, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(3, QHeaderView.ResizeMode.Stretch)
        header.setSectionResizeMode(4, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(5, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(6, QHeaderView.ResizeMode.Fixed)
        self._table.setColumnWidth(0, 130)
        self._table.setColumnWidth(1, 105)
        self._table.setColumnWidth(2, 68)
        self._table.setColumnWidth(4, 86)
        self._table.setColumnWidth(5, 86)
        self._table.setColumnWidth(6, 148)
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
        # 刷新兜底池显示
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
            self._table.setRowHeight(row, 48)
            va = assignments.get(ch.id)

            name_item = QTableWidgetItem(f"● {ch.name}" + (f" ({','.join(ch.aliases[:2])})" if ch.aliases and not ch.is_special else ""))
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

            spd = QDoubleSpinBox()
            spd.setRange(0.5, 2.0)
            spd.setSingleStep(0.05)
            spd.setValue(va.speed if va else 1.0)
            self._table.setCellWidget(row, 4, spd)

            vol = QDoubleSpinBox()
            vol.setRange(-12.0, 12.0)
            vol.setSingleStep(1.0)
            vol.setValue(va.volume_db if va else 0.0)
            self._table.setCellWidget(row, 5, vol)

            act_w = QWidget()
            act_l = QHBoxLayout(act_w)
            act_l.setContentsMargins(4, 4, 4, 4)
            act_l.setSpacing(4)
            pick_btn = M3Button("音色库", variant="text")
            pick_btn.setMinimumHeight(28)
            pick_btn.apply_theme(self._tokens)
            save_btn = M3Button("保存", variant="tonal")
            save_btn.setMinimumHeight(28)
            save_btn.apply_theme(self._tokens)

            pick_btn.clicked.connect(lambda _=False, r=row, c=ch: self._open_picker_for_row(r, c))
            save_btn.clicked.connect(lambda _=False, r=row, c=ch: self._save_row_assignment(r, c))
            act_l.addWidget(pick_btn)
            act_l.addWidget(save_btn)
            self._table.setCellWidget(row, 6, act_w)

    def _open_picker_for_row(self, row: int, ch: Character) -> None:
        dlg = FishVoicePickerDialog(self.ctx, self)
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
        spd = self._table.cellWidget(row, 4)
        vol = self._table.cellWidget(row, 5)
        if not isinstance(ref_edit, QLineEdit) or not isinstance(spd, QDoubleSpinBox) or not isinstance(vol, QDoubleSpinBox):
            return
        ref_id = extract_reference_id(ref_edit.text())
        ref_edit.setText(ref_id)
        repo.save_voice_assignment(
            VoiceAssignment(
                character_id=ch.id,
                reference_id=ref_id,
                voice_name=voice_name or ch.name,
                speed=float(spd.value()),
                volume_db=float(vol.value()),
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
