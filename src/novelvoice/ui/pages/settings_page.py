"""Chrome 风格居中单列设置页：工作流模式、DeepSeek/LLM、Fish Audio、音频导出、代理与浅/深主题。"""

from __future__ import annotations

import os
from pathlib import Path

from PySide6.QtCore import Qt, QUrl, Signal
from PySide6.QtGui import QDesktopServices
from PySide6.QtWidgets import (
    QCheckBox,
    QComboBox,
    QDoubleSpinBox,
    QFileDialog,
    QFormLayout,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMessageBox,
    QPlainTextEdit,
    QScrollArea,
    QSpinBox,
    QVBoxLayout,
    QWidget,
)

from novelvoice import __version__
from novelvoice.core.audio_engine import default_ffmpeg_threads
from novelvoice.core.models import ProxySettings, WorkflowMode
from novelvoice.infra.proxy import (
    inspect_system_proxies,
    normalize_proxy_url,
    probe_proxy_endpoint,
    resolve_proxy_for_target,
)
from novelvoice.infra.updater import (
    DEFAULT_RELEASES_PAGE_URL,
    DEFAULT_UPDATE_MANIFEST_URL,
    UpdateInfo,
    apply_local_zip_update,
    check_remote_update,
    download_update_package,
)
from novelvoice.ui.context import AppContext
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


class SettingsPage(QWidget):
    theme_changed = Signal(str)
    settings_saved = Signal()
    notify_requested = Signal(str)
    restart_for_update_requested = Signal()

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS

        outer = QVBoxLayout(self)
        outer.setContentsMargins(0, 0, 0, 0)

        scroll = QScrollArea()
        scroll.setWidgetResizable(True)
        scroll.viewport().setAutoFillBackground(False)
        scroll_host = QWidget()
        scroll_host.setAutoFillBackground(False)
        scroll_host.setObjectName("ScrollCanvas")
        center_row = QHBoxLayout(scroll_host)
        center_row.setContentsMargins(24, 20, 24, 28)

        col = QVBoxLayout()
        col.setSpacing(16)
        col_wrap = QWidget()
        col_wrap.setMaximumWidth(780)
        col_wrap.setLayout(col)

        center_row.addStretch()
        center_row.addWidget(col_wrap, 1)
        center_row.addStretch()

        # 顶栏
        head = QHBoxLayout()
        title = QLabel("设置")
        title.setObjectName("PageTitle")
        self._save_btn = M3Button("保存全部设置", variant="filled", icon_name="check")
        self._save_btn.clicked.connect(self._save_all)
        head.addWidget(title)
        head.addStretch()
        head.addWidget(self._save_btn)
        col.addLayout(head)

        # 1. 工作流与外观卡
        general_card = M3Card(padding=18)
        g_title = QLabel("工作流与界面外观")
        g_title.setObjectName("SectionTitle")
        general_card.body_layout.addWidget(g_title)
        g_form = QFormLayout()
        g_form.setSpacing(10)

        self._wf_combo = QComboBox()
        self._wf_combo.addItem("全自动模式（导入后一键完成标注、选角、合成与混音导出）", WorkflowMode.AUTO.value)
        self._wf_combo.addItem("审校模式（LLM 标注后停在剧本页等待人工确认再合成）", WorkflowMode.REVIEW.value)

        self._theme_combo = QComboBox()
        self._theme_combo.addItem("浅色主题（Google Material 3 默认）", "light")
        self._theme_combo.addItem("深色主题（Material 3 Dark）", "dark")

        self._density_combo = QComboBox()
        self._density_combo.addItem("低（仅关键转折加情绪）", "low")
        self._density_combo.addItem("中（推荐默认：旁白平稳、台词适度演绎）", "medium")
        self._density_combo.addItem("高（精细刻画情绪、停顿与重音）", "high")

        g_form.addRow("默认工作流模式：", self._wf_combo)
        g_form.addRow("界面主题：", self._theme_combo)
        g_form.addRow("LLM 标注密度：", self._density_combo)
        general_card.body_layout.addLayout(g_form)
        col.addWidget(general_card)

        # 2. DeepSeek / LLM 配置卡
        llm_card = M3Card(padding=18)
        llm_head = QHBoxLayout()
        llm_t = QLabel("文本标注大模型（默认 DeepSeek，兼容 OpenAI 协议）")
        llm_t.setObjectName("SectionTitle")
        self._test_llm_btn = M3Button("测试连接", variant="outlined")
        self._test_llm_btn.clicked.connect(self._test_llm)
        llm_head.addWidget(llm_t)
        llm_head.addStretch()
        llm_head.addWidget(self._test_llm_btn)
        llm_card.body_layout.addLayout(llm_head)

        llm_form = QFormLayout()
        llm_form.setSpacing(10)
        self._preset_combo = QComboBox()
        for preset in ctx.catalog.llm_presets:
            self._preset_combo.addItem(preset["name"], preset["id"])
        self._preset_combo.currentIndexChanged.connect(self._on_preset_changed)

        self._llm_base_edit = QLineEdit()
        self._llm_model_combo = QComboBox()
        self._llm_model_combo.setEditable(True)
        self._llm_key_edit = QLineEdit()
        self._llm_key_edit.setEchoMode(QLineEdit.EchoMode.Password)
        self._llm_key_edit.setPlaceholderText("输入 DeepSeek 或对应服务商 API Key（DPAPI 加密保存）")
        self._llm_temp_spin = QDoubleSpinBox()
        self._llm_temp_spin.setRange(0.0, 1.5)
        self._llm_temp_spin.setSingleStep(0.1)
        self._llm_conc_spin = QSpinBox()
        self._llm_conc_spin.setRange(1, 100)
        self._llm_conc_spin.setSuffix(" 路并发")
        self._llm_conc_spin.setToolTip(
            "严格控制多章节/多块文本批注的最大并发大模型请求数；建议 3~10，过高可能触发服务商限流。"
        )
        self._llm_reasoning_combo = QComboBox()
        self._llm_reasoning_combo.addItem("不指定（留空，跟随模型默认）", "")
        self._llm_reasoning_combo.addItem("none（关闭思考）", "none")
        self._llm_reasoning_combo.addItem("minimal（极低）", "minimal")
        self._llm_reasoning_combo.addItem("low（低）", "low")
        self._llm_reasoning_combo.addItem("medium（中）", "medium")
        self._llm_reasoning_combo.addItem("high（高）", "high")
        self._llm_reasoning_combo.addItem("xhigh（极高）", "xhigh")
        self._llm_reasoning_combo.setToolTip(
            "可选参数，对应 OpenAI 兼容协议的 reasoning_effort；选择「不指定」时请求体不携带该字段。"
        )
        self._llm_json_cb = QCheckBox("启用 JSON Mode（推荐，DeepSeek 支持）")

        llm_form.addRow("服务商预设：", self._preset_combo)
        llm_form.addRow("API Base URL：", self._llm_base_edit)
        llm_form.addRow("模型名称：", self._llm_model_combo)
        llm_form.addRow("API Key：", self._llm_key_edit)
        llm_form.addRow("Temperature：", self._llm_temp_spin)
        llm_form.addRow("并发批注请求数：", self._llm_conc_spin)
        llm_form.addRow("思考强度（可选）：", self._llm_reasoning_combo)
        llm_form.addRow("", self._llm_json_cb)
        llm_card.body_layout.addLayout(llm_form)
        self._llm_test_chip = M3Chip("未测试", "neutral")
        llm_card.body_layout.addWidget(self._llm_test_chip, 0, Qt.AlignmentFlag.AlignLeft)
        col.addWidget(llm_card)

        # 3. Fish Audio 配置卡
        fish_card = M3Card(padding=18)
        fish_head = QHBoxLayout()
        fish_t = QLabel("Fish Audio 音频模型配置")
        fish_t.setObjectName("SectionTitle")
        self._test_fish_btn = M3Button("测试连接", variant="outlined")
        self._test_fish_btn.clicked.connect(self._test_fish)
        fish_head.addWidget(fish_t)
        fish_head.addStretch()
        fish_head.addWidget(self._test_fish_btn)
        fish_card.body_layout.addLayout(fish_head)

        fish_form = QFormLayout()
        fish_form.setSpacing(10)
        self._fish_key_edit = QLineEdit()
        self._fish_key_edit.setEchoMode(QLineEdit.EchoMode.Password)
        self._fish_key_edit.setPlaceholderText("输入 Fish Audio API Key（DPAPI 加密保存）")

        self._fish_model_combo = QComboBox()
        for m in ctx.catalog.fish_models:
            self._fish_model_combo.addItem(m["label"], m["id"])
        self._fish_model_combo.currentIndexChanged.connect(self._on_fish_model_changed)

        self._fish_latency_combo = QComboBox()
        self._fish_conc_spin = QSpinBox()
        self._fish_conc_spin.setRange(1, 100)
        self._fish_conc_spin.setSuffix(" 路并发")
        self._fish_conc_spin.setToolTip(
            "严格按此值控制 Fish Audio 语音生成的最大并发请求数；若触发 429 限流会自动临时降并发退避并恢复。"
        )
        self._fish_interval_spin = QSpinBox()
        self._fish_interval_spin.setRange(0, 5000)
        self._fish_interval_spin.setSuffix(" ms")
        self._fish_temp_spin = QDoubleSpinBox()
        self._fish_temp_spin.setRange(0.10, 1.00)
        self._fish_temp_spin.setSingleStep(0.05)
        self._fish_temp_spin.setDecimals(2)
        self._fish_temp_spin.setToolTip(
            "控制 Fish Audio 语音生成的随机性；越低（如 0.55~0.65）句间音色、语调与情绪越稳定连贯，过高容易忽高忽低。"
        )
        self._merge_narration_cb = QCheckBox("合并相邻同角色连续语句一次合成（推荐，大幅提升情感连贯度）")
        self._merge_narration_cb.setToolTip(
            "将同一说话人相邻且情绪兼容的多个短句合并后由 Fish 一次性连续演绎，天然保持呼吸、语调起伏与情感递进。"
        )
        self._merge_max_chars_spin = QSpinBox()
        self._merge_max_chars_spin.setRange(120, 600)
        self._merge_max_chars_spin.setSingleStep(40)
        self._merge_max_chars_spin.setSuffix(" 字")
        self._merge_max_chars_spin.setToolTip("单次连续合并合成的最大字数上限，推荐 260~360 字。")
        self._carry_emotion_cb = QCheckBox("启用场景情绪延续（旁白自动承接当前场景氛围，防止情绪断层）")
        self._read_title_cb = QCheckBox("每章开头用旁白朗读章节标题")
        self._qg_cb = QCheckBox("启用 quality-guard 质量守护（实验性）")

        fish_form.addRow("Fish API Key：", self._fish_key_edit)
        fish_form.addRow("TTS 模型（严选枚举）：", self._fish_model_combo)
        fish_form.addRow("延迟模式：", self._fish_latency_combo)
        fish_form.addRow("并发请求数：", self._fish_conc_spin)
        fish_form.addRow("最小请求间隔：", self._fish_interval_spin)
        fish_form.addRow("情感/声线稳定度：", self._fish_temp_spin)
        fish_form.addRow("连续合句字数上限：", self._merge_max_chars_spin)
        fish_form.addRow("", self._merge_narration_cb)
        fish_form.addRow("", self._carry_emotion_cb)
        fish_form.addRow("", self._read_title_cb)
        fish_form.addRow("", self._qg_cb)
        fish_card.body_layout.addLayout(fish_form)
        self._fish_test_chip = M3Chip("未测试", "neutral")
        fish_card.body_layout.addWidget(self._fish_test_chip, 0, Qt.AlignmentFlag.AlignLeft)
        col.addWidget(fish_card)

        # 4. 音频导出与网络代理卡
        net_card = M3Card(padding=18)
        net_t = QLabel("音频导出与网络代理")
        net_t.setObjectName("SectionTitle")
        net_card.body_layout.addWidget(net_t)
        net_form = QFormLayout()
        net_form.setSpacing(10)

        self._export_fmt_combo = QComboBox()
        self._export_fmt_combo.addItems(["mp3", "wav", "opus"])
        total_threads = max(1, os.cpu_count() or 4)
        default_threads = default_ffmpeg_threads(total_threads)
        self._ffmpeg_threads_spin = QSpinBox()
        self._ffmpeg_threads_spin.setRange(0, total_threads)
        self._ffmpeg_threads_spin.setSpecialValueText(f"自动（默认 3/4，当前 {default_threads}/{total_threads} 线程）")
        self._ffmpeg_threads_spin.setSuffix(f" / {total_threads} 线程")
        self._ffmpeg_threads_spin.setToolTip(
            "控制 FFmpeg 线程预算与多章并发导出进程上限；设为 0 时自动使用 CPU 总逻辑线程数的 3/4。"
        )
        self._ffmpeg_low_prio_cb = QCheckBox("FFmpeg 后台低优先级运行（满载导出时防前台应用卡顿）")
        self._trim_silence_cb = QCheckBox("温和裁剪片段首尾死寂空白并平滑微淡入淡出（保留尾音与呼吸，推荐）")
        self._level_clip_loudness_cb = QCheckBox("片段级温和响度均衡（自动拉平不同角色/情绪间异常忽大忽小的音量，推荐）")
        self._loudnorm_cb = QCheckBox("导出前对整章人声执行 EBU R128 响度归一（-16 LUFS，略增导出耗时）")

        self._pause_sentence_spin = QSpinBox()
        self._pause_sentence_spin.setRange(100, 1500)
        self._pause_sentence_spin.setSingleStep(50)
        self._pause_sentence_spin.setSuffix(" ms")
        self._pause_sentence_spin.setToolTip("同段落句末停顿下限，推荐 300~450 ms。")

        self._pause_switch_spin = QSpinBox()
        self._pause_switch_spin.setRange(150, 2000)
        self._pause_switch_spin.setSingleStep(50)
        self._pause_switch_spin.setSuffix(" ms")
        self._pause_switch_spin.setToolTip("旁白与对白、或不同角色切换时的停顿下限，推荐 450~600 ms。")

        self._pause_para_spin = QSpinBox()
        self._pause_para_spin.setRange(250, 3000)
        self._pause_para_spin.setSingleStep(50)
        self._pause_para_spin.setSuffix(" ms")
        self._pause_para_spin.setToolTip("段落与段落之间的呼吸停顿下限，推荐 700~900 ms；调大后重新导出即可立即生效。")

        self._proxy_mode_combo = QComboBox()
        self._proxy_mode_combo.addItem("跟随系统代理", "system")
        self._proxy_mode_combo.addItem("直连（不使用代理）", "none")
        self._proxy_mode_combo.addItem("自定义代理", "custom")
        self._proxy_mode_combo.currentIndexChanged.connect(self._refresh_proxy_preview)

        self._llm_proxy_edit = QLineEdit()
        self._llm_proxy_edit.setPlaceholderText("例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7891（填写后自动切换自定义模式）")
        self._llm_proxy_edit.textEdited.connect(self._on_custom_proxy_edited)
        self._llm_proxy_edit.textChanged.connect(self._refresh_proxy_preview)

        self._fish_proxy_edit = QLineEdit()
        self._fish_proxy_edit.setPlaceholderText("例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7891（填写后自动切换自定义模式）")
        self._fish_proxy_edit.textEdited.connect(self._on_custom_proxy_edited)
        self._fish_proxy_edit.textChanged.connect(self._refresh_proxy_preview)
        self._llm_base_edit.textChanged.connect(self._refresh_proxy_preview)

        net_form.addRow("导出音频格式：", self._export_fmt_combo)
        net_form.addRow("句间停顿下限：", self._pause_sentence_spin)
        net_form.addRow("换人/旁白切换停顿：", self._pause_switch_spin)
        net_form.addRow("段落间停顿下限：", self._pause_para_spin)
        net_form.addRow("FFmpeg CPU 线程上限：", self._ffmpeg_threads_spin)
        net_form.addRow("", self._ffmpeg_low_prio_cb)
        net_form.addRow("", self._trim_silence_cb)
        net_form.addRow("", self._level_clip_loudness_cb)
        net_form.addRow("", self._loudnorm_cb)
        net_form.addRow("代理模式：", self._proxy_mode_combo)
        net_form.addRow("LLM 自定义代理：", self._llm_proxy_edit)
        net_form.addRow("Fish 自定义代理：", self._fish_proxy_edit)
        net_card.body_layout.addLayout(net_form)

        # 代理实时生效预览与诊断区
        proxy_preview_row = QHBoxLayout()
        proxy_preview_row.setSpacing(8)
        self._llm_proxy_preview_chip = M3Chip("LLM 路由：解析中", "neutral")
        self._fish_proxy_preview_chip = M3Chip("Fish 路由：解析中", "neutral")
        proxy_preview_row.addWidget(self._llm_proxy_preview_chip)
        proxy_preview_row.addWidget(self._fish_proxy_preview_chip)
        proxy_preview_row.addStretch()
        net_card.body_layout.addLayout(proxy_preview_row)

        self._proxy_warn_lbl = QLabel("")
        self._proxy_warn_lbl.setObjectName("MutedText")
        self._proxy_warn_lbl.setWordWrap(True)
        self._proxy_warn_lbl.setVisible(False)
        net_card.body_layout.addWidget(self._proxy_warn_lbl)

        proxy_diag_row = QHBoxLayout()
        proxy_diag_row.setSpacing(8)
        self._diagnose_proxy_btn = M3Button("检查代理生效情况", variant="tonal", icon_name="search")
        self._diagnose_proxy_btn.setToolTip("检查系统代理、测试代理端口 TCP 握手，并实发探测请求验证 LLM 与 Fish 实际 TCP 对端地址")
        self._diagnose_proxy_btn.clicked.connect(self._diagnose_proxy)
        self._proxy_diag_chip = M3Chip("点击可一键验证代理是否真正生效", "neutral")
        proxy_diag_row.addWidget(self._diagnose_proxy_btn)
        proxy_diag_row.addWidget(self._proxy_diag_chip)
        proxy_diag_row.addStretch()
        net_card.body_layout.addLayout(proxy_diag_row)

        self._proxy_diag_output = QPlainTextEdit()
        self._proxy_diag_output.setReadOnly(True)
        self._proxy_diag_output.setMinimumHeight(115)
        self._proxy_diag_output.setMaximumHeight(180)
        self._proxy_diag_output.setVisible(False)
        net_card.body_layout.addWidget(self._proxy_diag_output)
        col.addWidget(net_card)

        # 5. 软件更新卡（无损保留 data/ 目录）
        upd_card = M3Card(padding=18)
        upd_head = QHBoxLayout()
        upd_t = QLabel("程序更新（无损保留全部本地数据）")
        upd_t.setObjectName("SectionTitle")
        self._ver_chip = M3Chip(f"当前版本 v{__version__}", "info")
        upd_head.addWidget(upd_t)
        upd_head.addWidget(self._ver_chip)
        upd_head.addStretch()
        upd_card.body_layout.addLayout(upd_head)

        upd_note = QLabel(
            "更新过程严格排除 data/ 目录，您的项目数据库、DPAPI 加密密钥、配置文件、单句音频缓存及本地背景音乐均不会被覆盖或删除。"
            "本地导入同时支持 GitHub Releases 便携包与 GitHub Actions 构建产物双层 ZIP。"
        )
        upd_note.setObjectName("MutedText")
        upd_note.setWordWrap(True)
        upd_card.body_layout.addWidget(upd_note)

        source_row = QHBoxLayout()
        source_row.setSpacing(8)
        self._update_source_lbl = QLabel(f"官方发布源：{DEFAULT_RELEASES_PAGE_URL}")
        self._update_source_lbl.setObjectName("MutedText")
        self._update_source_lbl.setTextInteractionFlags(Qt.TextInteractionFlag.TextSelectableByMouse)
        self._open_releases_btn = M3Button("打开 Releases 页面", variant="text", compact=True)
        self._open_releases_btn.clicked.connect(
            lambda: QDesktopServices.openUrl(QUrl(DEFAULT_RELEASES_PAGE_URL))
        )
        source_row.addWidget(self._update_source_lbl, 1)
        source_row.addWidget(self._open_releases_btn)
        upd_card.body_layout.addLayout(source_row)

        upd_btns = QHBoxLayout()
        self._check_upd_btn = M3Button("检查在线更新", variant="outlined", icon_name="system_update")
        self._check_upd_btn.clicked.connect(self._check_online_update)
        self._local_upd_btn = M3Button("从本地 ZIP 更新包更新", variant="tonal", icon_name="folder_open")
        self._local_upd_btn.clicked.connect(self._apply_local_zip)
        self._upd_status_chip = M3Chip("随时可一键检查或导入新版便携包", "neutral")
        upd_btns.addWidget(self._check_upd_btn)
        upd_btns.addWidget(self._local_upd_btn)
        upd_btns.addWidget(self._upd_status_chip)
        upd_btns.addStretch()
        upd_card.body_layout.addLayout(upd_btns)
        col.addWidget(upd_card)

        scroll.setWidget(scroll_host)
        outer.addWidget(scroll)

        self.ctx.runtime.task_finished.connect(self._on_test_finished)
        self.ctx.runtime.task_failed.connect(self._on_test_failed)
        self.load_from_config()

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (
            self._save_btn,
            self._test_llm_btn,
            self._test_fish_btn,
            self._llm_test_chip,
            self._fish_test_chip,
            self._llm_proxy_preview_chip,
            self._fish_proxy_preview_chip,
            self._diagnose_proxy_btn,
            self._proxy_diag_chip,
            self._ver_chip,
            self._open_releases_btn,
            self._check_upd_btn,
            self._local_upd_btn,
            self._upd_status_chip,
        ):
            w.apply_theme(tokens)

    def load_from_config(self) -> None:
        cfg = self.ctx.config
        self._wf_combo.setCurrentIndex(max(0, self._wf_combo.findData(cfg.default_workflow_mode.value)))
        self._theme_combo.setCurrentIndex(max(0, self._theme_combo.findData(cfg.theme)))
        self._density_combo.setCurrentIndex(max(0, self._density_combo.findData(cfg.annotation.density)))

        profile = cfg.get_active_llm_profile()
        self._preset_combo.blockSignals(True)
        self._preset_combo.setCurrentIndex(max(0, self._preset_combo.findData(profile.preset_id)))
        self._preset_combo.blockSignals(False)
        self._llm_base_edit.setText(profile.base_url)
        self._populate_preset_models(profile.preset_id, profile.model)
        self._llm_key_edit.setText(self.ctx.secrets.get(profile.secret_key_name))
        self._llm_temp_spin.setValue(profile.temperature)
        self._llm_conc_spin.setValue(max(1, min(self._llm_conc_spin.maximum(), int(profile.concurrency))))
        effort_val = (profile.reasoning_effort or "").strip()
        effort_idx = self._llm_reasoning_combo.findData(effort_val)
        if effort_idx < 0 and effort_val:
            self._llm_reasoning_combo.addItem(f"{effort_val}（自定义）", effort_val)
            effort_idx = self._llm_reasoning_combo.findData(effort_val)
        self._llm_reasoning_combo.setCurrentIndex(max(0, effort_idx))
        self._llm_json_cb.setChecked(profile.use_json_mode)

        self._fish_key_edit.setText(self.ctx.secrets.get(cfg.fish.secret_key_name))
        self._fish_model_combo.blockSignals(True)
        self._fish_model_combo.setCurrentIndex(max(0, self._fish_model_combo.findData(cfg.fish.model)))
        self._fish_model_combo.blockSignals(False)
        self._refresh_latency_options(cfg.fish.model, cfg.fish.latency)
        self._fish_conc_spin.setValue(max(1, min(self._fish_conc_spin.maximum(), int(cfg.fish.concurrency))))
        self._fish_interval_spin.setValue(cfg.fish.min_interval_ms)
        self._fish_temp_spin.setValue(max(0.10, min(1.00, float(cfg.fish.temperature))))
        self._merge_max_chars_spin.setValue(max(120, min(600, int(cfg.fish.merge_max_chars))))
        self._merge_narration_cb.setChecked(bool(cfg.fish.merge_short_narration))
        self._carry_emotion_cb.setChecked(bool(cfg.fish.carry_scene_emotion))
        self._read_title_cb.setChecked(cfg.fish.read_chapter_title)
        self._qg_cb.setChecked(cfg.fish.quality_guard)

        self._export_fmt_combo.setCurrentText(cfg.audio.format)
        self._pause_sentence_spin.setValue(max(100, min(1500, int(cfg.audio.pause_sentence_ms))))
        self._pause_switch_spin.setValue(max(150, min(2000, int(cfg.audio.pause_speaker_switch_ms))))
        self._pause_para_spin.setValue(max(250, min(3000, int(cfg.audio.pause_paragraph_ms))))
        self._ffmpeg_threads_spin.setValue(max(0, min(self._ffmpeg_threads_spin.maximum(), cfg.audio.ffmpeg_max_threads)))
        self._ffmpeg_low_prio_cb.setChecked(cfg.audio.ffmpeg_low_priority)
        self._trim_silence_cb.setChecked(bool(cfg.audio.trim_clip_silence))
        self._level_clip_loudness_cb.setChecked(bool(cfg.audio.level_clip_loudness))
        self._loudnorm_cb.setChecked(cfg.audio.normalize_loudness)
        self._proxy_mode_combo.blockSignals(True)
        self._proxy_mode_combo.setCurrentIndex(max(0, self._proxy_mode_combo.findData(cfg.proxy.mode)))
        self._proxy_mode_combo.blockSignals(False)
        self._llm_proxy_edit.setText(cfg.proxy.llm_proxy)
        self._fish_proxy_edit.setText(cfg.proxy.fish_proxy)
        self._refresh_proxy_preview()

    def _current_draft_proxy_settings(self) -> ProxySettings:
        return ProxySettings(
            mode=str(self._proxy_mode_combo.currentData() or "system"),  # type: ignore[arg-type]
            llm_proxy=self._llm_proxy_edit.text().strip(),
            fish_proxy=self._fish_proxy_edit.text().strip(),
        )

    def _on_custom_proxy_edited(self, text: str) -> None:
        if text.strip() and str(self._proxy_mode_combo.currentData() or "system") != "custom":
            custom_idx = self._proxy_mode_combo.findData("custom")
            if custom_idx >= 0:
                self._proxy_mode_combo.setCurrentIndex(custom_idx)

    def _refresh_proxy_preview(self) -> None:
        ps = self._current_draft_proxy_settings()
        llm_base = self._llm_base_edit.text().strip() or self.ctx.config.get_active_llm_profile().base_url
        fish_base = self.ctx.config.fish.base_url
        r_llm = resolve_proxy_for_target(ps, "llm", llm_base)
        r_fish = resolve_proxy_for_target(ps, "fish", fish_base)

        llm_kind = "error" if r_llm.source == "invalid_custom" else ("info" if r_llm.uses_proxy else "neutral")
        fish_kind = "error" if r_fish.source == "invalid_custom" else ("info" if r_fish.uses_proxy else "neutral")
        self._llm_proxy_preview_chip.set_chip(f"LLM：{r_llm.detail_label()}", llm_kind)  # type: ignore[arg-type]
        self._fish_proxy_preview_chip.set_chip(f"Fish：{r_fish.detail_label()}", fish_kind)  # type: ignore[arg-type]

        warns: list[str] = []
        if r_llm.warning:
            warns.append(f"LLM：{r_llm.warning}")
        if r_fish.warning and r_fish.warning != r_llm.warning:
            warns.append(f"Fish：{r_fish.warning}")
        if warns:
            self._proxy_warn_lbl.setText("注意：" + "；".join(warns))
            self._proxy_warn_lbl.setVisible(True)
        else:
            self._proxy_warn_lbl.setText("")
            self._proxy_warn_lbl.setVisible(False)

    def _populate_preset_models(self, preset_id: str, selected_model: str) -> None:
        self._llm_model_combo.clear()
        for preset in self.ctx.catalog.llm_presets:
            if preset["id"] == preset_id:
                for m in preset.get("models", []):
                    self._llm_model_combo.addItem(m)
                break
        self._llm_model_combo.setCurrentText(selected_model)

    def _on_preset_changed(self, _idx: int) -> None:
        pid = str(self._preset_combo.currentData() or "deepseek")
        for preset in self.ctx.catalog.llm_presets:
            if preset["id"] == pid:
                self._llm_base_edit.setText(preset["base_url"])
                self._populate_preset_models(pid, preset["default_model"])
                break

    def _refresh_latency_options(self, model_id: str, preferred_latency: str) -> None:
        info = self.ctx.catalog.get_fish_model_info(model_id)
        allowed = info.get("allowed_latencies", ["normal", "balanced"])
        self._fish_latency_combo.clear()
        labels = {
            "normal": "normal（最稳定，有声书推荐）",
            "balanced": "balanced（均衡速度与质量）",
            "low": "low（最低延迟，仅付费 s3-pro 支持）",
        }
        for lat in allowed:
            self._fish_latency_combo.addItem(labels.get(lat, lat), lat)
        idx = self._fish_latency_combo.findData(preferred_latency)
        self._fish_latency_combo.setCurrentIndex(max(0, idx))

    def _on_fish_model_changed(self, _idx: int) -> None:
        model_id = str(self._fish_model_combo.currentData() or "s3-pro-free")
        info = self.ctx.catalog.get_fish_model_info(model_id)
        self._refresh_latency_options(model_id, self.ctx.config.fish.latency)
        self._fish_conc_spin.setValue(int(info.get("default_concurrency", 2)))
        self._fish_interval_spin.setValue(int(info.get("default_min_interval_ms", 300)))

    def _save_all(self) -> None:
        cfg = self.ctx.config
        cfg.default_workflow_mode = WorkflowMode(self._wf_combo.currentData())
        new_theme = str(self._theme_combo.currentData() or "light")
        theme_changed = new_theme != cfg.theme
        cfg.theme = new_theme  # type: ignore[assignment]
        cfg.annotation.density = str(self._density_combo.currentData() or "medium")  # type: ignore[assignment]

        profile = cfg.get_active_llm_profile()
        profile.preset_id = str(self._preset_combo.currentData() or "deepseek")
        profile.base_url = self._llm_base_edit.text().strip() or "https://api.deepseek.com"
        profile.model = self._llm_model_combo.currentText().strip() or "deepseek-chat"
        profile.temperature = float(self._llm_temp_spin.value())
        profile.concurrency = int(self._llm_conc_spin.value())
        effort_data = str(self._llm_reasoning_combo.currentData() or "").strip()
        profile.reasoning_effort = effort_data or None
        profile.use_json_mode = self._llm_json_cb.isChecked()
        self.ctx.secrets.set(profile.secret_key_name, self._llm_key_edit.text())

        cfg.fish.model = str(self._fish_model_combo.currentData() or "s3-pro-free")
        cfg.fish.latency = str(self._fish_latency_combo.currentData() or "normal")  # type: ignore[assignment]
        cfg.fish.concurrency = int(self._fish_conc_spin.value())
        cfg.fish.min_interval_ms = int(self._fish_interval_spin.value())
        cfg.fish.temperature = round(float(self._fish_temp_spin.value()), 2)
        cfg.fish.merge_max_chars = int(self._merge_max_chars_spin.value())
        cfg.fish.merge_short_narration = self._merge_narration_cb.isChecked()
        cfg.fish.carry_scene_emotion = self._carry_emotion_cb.isChecked()
        cfg.fish.read_chapter_title = self._read_title_cb.isChecked()
        cfg.fish.quality_guard = self._qg_cb.isChecked()
        self.ctx.secrets.set(cfg.fish.secret_key_name, self._fish_key_edit.text())

        # 若已打开项目，也同步更新项目的 Fish 模型选择
        if self.ctx.current_book and self.ctx.current_repo:
            self.ctx.current_book.fish_model = cfg.fish.model
            self.ctx.current_repo.save_book(self.ctx.current_book)

        cfg.audio.format = self._export_fmt_combo.currentText()  # type: ignore[assignment]
        cfg.audio.pause_sentence_ms = int(self._pause_sentence_spin.value())
        cfg.audio.pause_speaker_switch_ms = int(self._pause_switch_spin.value())
        cfg.audio.pause_paragraph_ms = int(self._pause_para_spin.value())
        cfg.audio.ffmpeg_max_threads = int(self._ffmpeg_threads_spin.value())
        cfg.audio.ffmpeg_low_priority = self._ffmpeg_low_prio_cb.isChecked()
        cfg.audio.trim_clip_silence = self._trim_silence_cb.isChecked()
        cfg.audio.level_clip_loudness = self._level_clip_loudness_cb.isChecked()
        cfg.audio.normalize_loudness = self._loudnorm_cb.isChecked()
        cfg.proxy.mode = str(self._proxy_mode_combo.currentData() or "system")  # type: ignore[assignment]
        raw_llm_proxy = self._llm_proxy_edit.text().strip()
        raw_fish_proxy = self._fish_proxy_edit.text().strip()
        try:
            norm_llm = normalize_proxy_url(raw_llm_proxy) if raw_llm_proxy else ""
        except ValueError:
            norm_llm = raw_llm_proxy
        try:
            norm_fish = normalize_proxy_url(raw_fish_proxy) if raw_fish_proxy else ""
        except ValueError:
            norm_fish = raw_fish_proxy
        cfg.proxy.llm_proxy = norm_llm
        cfg.proxy.fish_proxy = norm_fish
        if norm_llm != self._llm_proxy_edit.text():
            self._llm_proxy_edit.setText(norm_llm)
        if norm_fish != self._fish_proxy_edit.text():
            self._fish_proxy_edit.setText(norm_fish)
        cfg.update_manifest_url = DEFAULT_UPDATE_MANIFEST_URL

        self.ctx.save_config()
        self._refresh_proxy_preview()
        if theme_changed:
            self.theme_changed.emit(new_theme)
        self.settings_saved.emit()
        self.notify_requested.emit("全部设置已安全保存")

    def _test_llm(self) -> None:
        self._save_all()
        self._llm_test_chip.set_chip("测试连接中...", "info")
        self._test_llm_btn.setEnabled(False)

        async def _job() -> tuple[bool, str, int]:
            c = self.ctx.create_llm_client()
            try:
                return await c.test_connection()
            finally:
                await c.aclose()

        self.ctx.runtime.submit("test_llm", _job, "测试 LLM 连接")

    def _test_fish(self) -> None:
        self._save_all()
        self._fish_test_chip.set_chip("测试连接中...", "info")
        self._test_fish_btn.setEnabled(False)

        async def _job() -> tuple[bool, str, int]:
            c = self.ctx.create_fish_client()
            try:
                return await c.test_connection()
            finally:
                await c.aclose()

        self.ctx.runtime.submit("test_fish", _job, "测试 Fish Audio 连接")

    def _diagnose_proxy(self) -> None:
        self._save_all()
        self._proxy_diag_chip.set_chip("正在诊断代理路由与端口...", "info")
        self._diagnose_proxy_btn.setEnabled(False)

        async def _job() -> tuple[bool, str, str]:
            import httpx
            from novelvoice.infra.proxy import RequestTraceCollector, apply_proxy_to_httpx_kwargs, inspect_client_proxy_for_url

            cfg = self.ctx.config
            ps = cfg.proxy
            profile = cfg.get_active_llm_profile()
            llm_url = f"{profile.base_url.rstrip('/')}/chat/completions"
            fish_url = f"{cfg.fish.base_url.rstrip('/')}/model"
            sys_proxies = inspect_system_proxies()

            lines: list[str] = []
            mode_names = {"system": "跟随系统代理", "none": "直连（不使用代理）", "custom": "自定义代理"}
            lines.append(f"【代理配置】模式：{mode_names.get(ps.mode, ps.mode)}（{ps.mode}）")
            if sys_proxies:
                lines.append("【系统代理】检测到：" + "，".join(f"{k}={v}" for k, v in sys_proxies.items()))
            else:
                lines.append("【系统代理】未检测到环境变量或系统设置代理")

            all_ok = True
            summary_parts: list[str] = []

            async def _probe_target(label: str, target_key: str, target_url: str) -> None:
                nonlocal all_ok
                resolved = resolve_proxy_for_target(ps, target_key, target_url)  # type: ignore[arg-type]
                lines.append("")
                lines.append(f"【{label}】目标：{target_url}")
                lines.append(f"  解析路由：{resolved.detail_label()}")
                if resolved.warning:
                    lines.append(f"  配置提醒：{resolved.warning}")
                if resolved.source == "invalid_custom":
                    all_ok = False
                    summary_parts.append(f"{label} 格式错误")
                    return

                if resolved.uses_proxy and resolved.effective_proxy:
                    tcp = await probe_proxy_endpoint(resolved.effective_proxy)
                    lines.append(f"  代理端口检查：{'通过' if tcp.reachable else '失败'} — {tcp.message}")
                    if not tcp.reachable:
                        all_ok = False
                        summary_parts.append(f"{label} 代理不可达")
                        return

                kwargs: dict[str, object] = {
                    "timeout": httpx.Timeout(connect=10.0, read=10.0, write=10.0, pool=10.0),
                }
                apply_proxy_to_httpx_kwargs(kwargs, resolved)
                async with httpx.AsyncClient(**kwargs) as client:  # type: ignore[arg-type]
                    t_proxy, t_proxy_str = inspect_client_proxy_for_url(client, target_url)
                    collector = RequestTraceCollector(resolved, transport_uses_proxy=t_proxy)
                    try:
                        resp = await client.get(target_url, extensions={"trace": collector.trace})
                        collector.capture_from_response(resp)
                        peer = collector.resolved_peer_display() or "未知"
                        verified = collector.verified_via_proxy()
                        route_verdict = (
                            "已验证走代理"
                            if verified is True
                            else ("已验证直连" if verified is False else "未能识别对端")
                        )
                        lines.append(
                            f"  实发探测：收到 HTTP {resp.status_code} · 实连对端 {peer} · 判定：{route_verdict}"
                            + (f"（httpx 池：{t_proxy_str}）" if t_proxy_str else "")
                        )
                        summary_parts.append(f"{label} {route_verdict}")
                    except httpx.HTTPError as exc:
                        peer = collector.resolved_peer_display()
                        lines.append(
                            f"  实发探测失败：{exc}"
                            + (f"（尝试连接对端 {peer}）" if peer else "")
                        )
                        all_ok = False
                        summary_parts.append(f"{label} 探测失败")

            await _probe_target("LLM", "llm", llm_url)
            await _probe_target("Fish", "fish", fish_url)
            return all_ok, " · ".join(summary_parts), "\n".join(lines)

        self.ctx.runtime.submit("diagnose_proxy", _job, "检查代理生效情况")

    def _check_online_update(self) -> None:
        self._save_all()
        self._upd_status_chip.set_chip("正在检查新版本...", "info")
        self._check_upd_btn.setEnabled(False)

        async def _job() -> UpdateInfo:
            return await check_remote_update(
                DEFAULT_UPDATE_MANIFEST_URL,
                __version__,
                proxy_settings=self.ctx.config.proxy,
            )

        self.ctx.runtime.submit("check_update", _job, "检查在线更新")

    def _download_and_apply_update(self, info: UpdateInfo) -> None:
        if not info.download_url:
            QMessageBox.information(self, "发现新版本", f"发现新版本 v{info.latest_version}，但清单未提供直链下载地址。")
            return
        self._upd_status_chip.set_chip(f"正在下载 v{info.latest_version}...", "info")
        self._check_upd_btn.setEnabled(False)
        dest_zip = self.ctx.paths.data_dir / "updates" / f"NovelVoice-{info.latest_version}.zip"

        async def _job() -> Path:
            return await download_update_package(
                info.download_url,
                dest_zip,
                expected_sha256=info.sha256,
                proxy_settings=self.ctx.config.proxy,
            )

        self.ctx.runtime.submit("download_update", _job, f"下载更新包 v{info.latest_version}")

    def _apply_local_zip(self) -> None:
        zip_str, _ = QFileDialog.getOpenFileName(
            self,
            "选择新版便携更新包（保留 data/ 全部数据）",
            "",
            "便携更新包 (*.zip)",
        )
        if not zip_str:
            return
        self._run_zip_install(Path(zip_str))

    def _run_zip_install(self, zip_path: Path) -> None:
        reply = QMessageBox.question(
            self,
            "确认执行无损更新",
            f"即将使用以下更新包更新程序文件：\n{zip_path.name}\n\n"
            "您的 data/ 目录（小说项目、API 密钥、音频缓存、背景音乐）将被完整保留。\n确认继续吗？",
            QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
        )
        if reply != QMessageBox.StandardButton.Yes:
            return
        try:
            needs_exit, msg = apply_local_zip_update(zip_path, self.ctx.paths.app_root)
        except Exception as exc:
            self._upd_status_chip.set_chip("更新失败", "error")
            QMessageBox.warning(self, "更新失败", str(exc))
            return

        self._upd_status_chip.set_chip("更新已就绪", "success")
        QMessageBox.information(self, "程序更新", msg)
        if needs_exit:
            self.restart_for_update_requested.emit()

    def _on_test_finished(self, task_id: str, result: object) -> None:
        if task_id == "test_llm":
            self._test_llm_btn.setEnabled(True)
            ok, msg, _ = result  # type: ignore[misc]
            self._llm_test_chip.set_chip(msg, "success" if ok else "error")
            self._llm_test_chip.setToolTip(msg)
        elif task_id == "test_fish":
            self._test_fish_btn.setEnabled(True)
            ok, msg, _ = result  # type: ignore[misc]
            self._fish_test_chip.set_chip(msg, "success" if ok else "error")
            self._fish_test_chip.setToolTip(msg)
        elif task_id == "diagnose_proxy":
            self._diagnose_proxy_btn.setEnabled(True)
            ok, summary, report = result  # type: ignore[misc]
            self._proxy_diag_chip.set_chip(summary or ("诊断完成" if ok else "存在异常"), "success" if ok else "warning")
            self._proxy_diag_chip.setToolTip(report)
            self._proxy_diag_output.setPlainText(report)
            self._proxy_diag_output.setVisible(True)
        elif task_id == "check_update":
            self._check_upd_btn.setEnabled(True)
            info = result
            assert isinstance(info, UpdateInfo)
            if not info.has_update:
                self._upd_status_chip.set_chip(f"已是最新版 (v{info.current_version})", "success")
                self.notify_requested.emit("当前已是最新版本")
            else:
                self._upd_status_chip.set_chip(f"发现新版本 v{info.latest_version}", "warning")
                ans = QMessageBox.question(
                    self,
                    f"发现新版本 v{info.latest_version}",
                    f"当前版本：v{info.current_version}\n最新版本：v{info.latest_version}\n\n"
                    f"更新说明：\n{info.notes or '（无详细说明）'}\n\n是否立即下载并无损更新（保留全部 data/ 数据）？",
                    QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
                )
                if ans == QMessageBox.StandardButton.Yes:
                    self._download_and_apply_update(info)
        elif task_id == "download_update":
            self._check_upd_btn.setEnabled(True)
            zip_path = result
            assert isinstance(zip_path, Path)
            self._run_zip_install(zip_path)

    def _on_test_failed(self, task_id: str, err: str) -> None:
        if task_id == "test_llm":
            self._test_llm_btn.setEnabled(True)
            self._llm_test_chip.set_chip(f"测试失败：{err}", "error")
        elif task_id == "test_fish":
            self._test_fish_btn.setEnabled(True)
            self._fish_test_chip.set_chip(f"测试失败：{err}", "error")
        elif task_id == "diagnose_proxy":
            self._diagnose_proxy_btn.setEnabled(True)
            self._proxy_diag_chip.set_chip(f"诊断异常：{err[:40]}", "error")
            self._proxy_diag_output.setPlainText(err)
            self._proxy_diag_output.setVisible(True)
        elif task_id in ("check_update", "download_update"):
            self._check_upd_btn.setEnabled(True)
            self._upd_status_chip.set_chip(f"更新失败：{err[:40]}", "error")
            QMessageBox.warning(self, "检查/下载更新失败", err)
