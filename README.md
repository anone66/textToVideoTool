# NovelVoice Studio（有声书与漫剧工坊）v2.1

简体中文小说有声化与分镜漫剧制作跨平台桌面工具，支持 **Windows 10/11（NSIS 安装包 + 免安装便携包）** 与 **Ubuntu amd64（`.deb` 安装包）**（**Rust + Tauri v2 + React 19 Studio UI + 纯 Rust 广播级音频引擎 + WebCodecs 原生视频导出**）。

> **v2.x 核心架构**：纯 Rust 后端 + Tauri v2 桌面端，零 Python、零 Qt6、零外置 FFmpeg；Windows 便携包体积约 **6.3 MB**，解压即用，对 v1.x 全部 `data/` 用户数据 **100% 无损兼容**；Windows 安装版与 Ubuntu `.deb` 自动将用户数据持久保存在系统用户数据目录，覆盖升级 100% 保留数据。

## 核心特性（v2.1.12）

- **跨平台轻量交付（Windows 10/11 & Ubuntu amd64）**：
  - **Windows 10/11**：提供 **NSIS 安装包（自动检测并引导补装 Win10 可能缺失的 WebView2）** 与 **免安装便携 ZIP（~6.3 MB）**；
  - **Ubuntu (amd64)**：提供标准 `.deb` 安装包（适配 Ubuntu 22.04 / 24.04 / 26.04 LTS），数据独立保存于 `~/.local/share/NovelVoice/data`。
- **纯 Rust 32-bit 浮点广播级音频引擎（`novelvoice-audio`）**：
  - `symphonia` 多格式解码（MP3 / WAV / FLAC / OGG / AAC / M4A）+ `rubato` FFT Sinc 高精度重采样（完整尾部延迟刷新）；
  - 按发声动态类型（常态 / 惨叫 / 呻吟 / 耳语）自适应气口保护与对比度保持 RMS 均衡；
  - **真双遍 EBU R128 广播级响度归一（`-16.0 LUFS`）+ 滑窗 Lookahead 4x 过采样真峰值限幅（`-1.5 dBTP`）**；
  - **BGM 原地立体声无缝循环 + 25ms Lookahead 侧链自动闪避（Sidechain Ducking）**，超长章节峰值内存削减 65%+；
  - 静态链接 **LAME** MP3 编码器（分块 TPDF 抖动，192k / 320k）与 WAV，支持将 ID3v2.3 元数据与同步歌词（SYLT/USLT）合并一次落盘。
- **多协议 LLM 精细化标注与原文零改动校验**：
  - 支持 **DeepSeek / OpenAI Chat / OpenAI Responses / Anthropic Claude / Google Gemini** 等多协议接口与推理模型，启用前缀 KV-Cache 排序与 Anthropic Prompt Caching；
  - 简中编码自动识别（UTF-8 / GB18030 / GBK / UTF-16）与网文分章清洗，剥离合法控制标签后与原文 **100% 逐字一致**；
  - 专项支持惨叫/惊叫/呻吟/喘息非语言拟声演绎脚本（`tts_script`）与动态节奏停顿（`pause_after_ms`）。
- **Fish Audio 深度适配与多队列实时追踪**：
  - 严格枚举 `model` 请求头（默认免费 `s3-pro-free`，支持 `s3-pro` / `drama-3` 戏剧演绎路由与动态采样参数）；
  - RAII 自适应并发限流 + 429 指数退避 + 401/402 自动保护；单句 SHA-256 内容缓存断点续传；断网优雅暂停与恢复自动刷新代理；
  - 支持多队列并发与 **LLM / Fish 语音 / 生图三路实时请求追踪**。
- **角色立绘、全文分镜生图、精准字幕与视频导出（v2.1 新增）**：
  - 支持 **Google Gemini 多模态生图 / OpenAI Images / 皮皮智绘**，提供全身素体定妆照 + 场景连贯双参考图生图管线；
  - 采样级精确时间轴导出 `.srt` / `.lrc` 字幕、三级结构化素材包、**剪映专业版三轨草稿**；
  - 内置 **WebCodecs + `mp4-muxer` `StreamTarget` 零 FFmpeg 原生 MP4 流式视频导出**（支持字幕烧录、随时取消与原子落盘）。
- **安全边界与 Windows 原生无损更新**：
  - 严格收窄 Tauri `assetProtocol` 目录白名单与 Rust 托管二进制导出会话，统一安全 ID 防路径穿越校验；
  - 原生调用 Windows DPAPI（`CryptProtectData`）加密存储 API Key，日志全链路自动脱敏；
  - 内置 GitHub Releases 在线检查与 `.zip` 无损热更新（强制 HTTPS 与 SHA-256 校验、Zip Bomb 限额防护，严格保护 `data/` 目录）。

## 本地开发与构建

环境要求：Rust stable（1.85+）与 Node.js 22+。

```bash
# 运行全部 6 个核心 Rust Crate 单元测试与 Clippy 检查
cargo clippy --all-targets
cargo test

# 构建现代 Web 前端
cd web && npm install && npm run build && cd ..

# 打包 Ubuntu amd64 .deb 安装包（需先安装 libwebkit2gtk-4.1-dev、libgtk-3-dev、libayatana-appindicator3-dev、librsvg2-dev、patchelf）
./scripts/build-ubuntu-deb.sh

# 打包 Windows 10/11 NSIS 安装包与便携 ZIP（需在 Windows 10/11 环境执行）
pwsh -File scripts/build-windows.ps1
```

> **Ubuntu 安装与说明**：安装方式 `sudo apt install ./NovelVoice-Studio_<version>_amd64.deb`；核心音频母带、多角色配音、分镜生图、字幕与剪映草稿导出均全量支持；WebCodecs 直出 MP4 受限于 Linux WebKitGTK 编解码支持，建议使用「素材包 / 剪映草稿」导出或在 Windows 10/11 下直出 MP4。

## 架构目录

```text
├── crates/
│   ├── novelvoice-domain/     # 领域模型、分镜/字幕实体与全局配置（v1.x 兼容）
│   ├── novelvoice-infra/      # 便携路径与安全校验、DPAPI 密钥、系统代理、脱敏日志与更新器
│   ├── novelvoice-storage/    # SQLite WAL 长连接仓储（10 表）与 SHA-256 音频/图片缓存
│   ├── novelvoice-core/       # 分章清洗、规则切分、多协议 LLM 标注、分镜导演、Fish & 生图客户端
│   ├── novelvoice-audio/      # 纯 Rust 32-bit 浮点广播级音频引擎、字幕与剪映草稿导出
│   └── novelvoice-pipeline/   # 四阶段并发编排器、RAII 限流器、视觉调度器与优雅门控
├── src-tauri/                 # Tauri v2 桌面宿主层（IPC Commands / 二进制导出会话 / 事件推送）
├── web/                       # React 19 + TypeScript + Vite 6 + Tailwind CSS v4 + WebCodecs 前端
├── resources/                 # 模型/标签/画风配置、提示词模板与图标
└── docs/                      # 需求说明、设计方案与优化推进记录
```
