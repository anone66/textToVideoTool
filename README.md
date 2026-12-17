# NovelVoice Studio（有声书工坊）v2.0

简体中文小说章节有声化 Windows 11 免安装桌面工具（**Rust + Tauri v2 + 现代 Studio Web UI + 纯 Rust 广播级音频引擎**）。

> **v2.0.0 重构亮点**：从 Python + PySide6 + 外置 106 MB FFmpeg 全量重构为纯 Rust 后端与 Tauri v2 桌面端，便携安装包体积从 **110 MB 缩减至 ~6.3 MB（-94%）**，秒级冷启动，全内存 32-bit 浮点双遍母带音质升级，并对 v1.x 全部 `data/` 用户数据 **100% 无损兼容**。

## 核心特性（v2.0.0）

- **极致轻量便携（~6.3 MB）**：Windows 11 复用系统自带 WebView2，零 Python、零 Qt6、零外置 FFmpeg；不写注册表，解压即用，直接复用原有 `data/` 目录。
- **纯 Rust 32-bit 浮点广播级音频引擎（`novelvoice-audio`）**：
  - `symphonia` 多格式解码（MP3 / WAV / FLAC / OGG / AAC / M4A）+ `rubato` FFT Sinc 高精度重采样；
  - 气口保护首尾静音裁剪 + 12ms 余弦防咔哒淡入淡出 + 片段级有效语音 RMS 温和均衡；
  - **真双遍 EBU R128 广播级响度归一（`-16.0 LUFS`）+ 4x 过采样真峰值限幅（`-1.5 dBTP`）**，杜绝单遍动态压限的底噪抽吸感；
  - **BGM 立体声无缝循环 + Lookahead 侧链自动闪避（Sidechain Ducking）**；
  - 静态链接权威 **LAME** MP3 编码器（192k / 320k）与 TPDF 抖动 WAV，内置 ID3v2.3 标签写入与三级结构化批量导出。
- **DeepSeek 优先的 LLM 精细化标注与原文零改动校验**：
  - 支持 DeepSeek 及所有 OpenAI 兼容服务商，兼顾 Context Caching 固定前缀、JSON 截断修复与推理模型兼容；
  - 简中编码自动识别（UTF-8 / GB18030 / GBK / UTF-16）与网文分章清洗，剥离合法控制标签后与原文 **100% 逐字一致**。
- **Fish Audio 深度适配与双实时请求追踪**：
  - 严格枚举 `model` 请求头（默认免费 `s3-pro-free`），内置自适应并发限流与 429 指数退避、401/402 自动保护；
  - 单句 SHA-256 内容缓存天然断点续传；断网或代理中断自动优雅暂停，恢复后自动刷新系统代理并一键续传；
  - 合成队列页内置 **Fish 语音请求 / LLM 批注请求双实时追踪列表** 与清晰单一状态机控制栏。
- **角色圣经、全局兜底音色池与虚拟滚动剧本审校**：
  - 支持 Fish 中文音色市场检索与即时试听，以及按性别/年龄划分的全局兜底音色池；
  - 万句级虚拟滚动审校流，支持内联调整说话人/情绪/中文演绎指令/停顿、Fish 渲染文本预览与单句即点即听；
  - 底部悬浮音频播放器 Dock 支持单句试听、整章列表循环/单曲循环与 0.8x~2.0x 倍速播放。
- **Windows 原生安全与无损更新**：
  - 自动读取 Windows 注册表与环境变量系统代理（支持 HTTP / HTTPS / SOCKS5）；
  - 原生调用 Windows DPAPI（`CryptProtectData`）本地加密 API Key，与 v1.x `data/secrets.bin` 字节级兼容；
  - 内置 GitHub Releases 在线检查与本地 `.zip` 无损热更新（严格保护并排除 `data/` 目录）。

## 本地开发与构建

环境要求：Rust stable（1.85+）与 Node.js 22+。

```bash
# 运行全部 6 个核心 Rust Crate 单元测试
cargo test

# 构建现代 Web 前端
cd web && npm install && npm run build && cd ..

# 构建 Windows 11 便携可执行文件（需在 Windows 11 环境）
cargo build --release --manifest-path src-tauri/Cargo.toml --bin NovelVoice --features custom-protocol
```

## 架构目录

```text
├── crates/
│   ├── novelvoice-domain/     # 领域模型与全局配置（v1.x 兼容）
│   ├── novelvoice-infra/      # 便携路径、Windows DPAPI、注册表系统代理、日志与无损更新器
│   ├── novelvoice-storage/    # SQLite WAL 8 表仓储与 SHA-256 片段缓存
│   ├── novelvoice-core/       # 简中分章清洗、规则切分、LLM 标注校验、Fish 渲染与客户端
│   ├── novelvoice-audio/      # 纯 Rust 32-bit 浮点广播级音频引擎
│   └── novelvoice-pipeline/   # 三阶段并发编排器、限流器与优雅任务门控
├── src-tauri/                 # Tauri v2 桌面宿主层（IPC Commands / Events）
├── web/                       # React 19 + TypeScript + Vite 6 + Tailwind CSS v4 前端
└── resources/                 # 模型/标签白名单配置、提示词模板与图标
```
