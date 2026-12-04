# NovelVoice Studio（有声书工坊）

简体中文小说章节有声化 Windows 11 免安装桌面工具（Google Material Design 3 风格界面）。

## 核心功能（M1 / V1）

- **简体中文小说导入与智能分章**：自动识别 UTF-8 / GB18030 / GBK / UTF-16 编码，内置简体中文网文卷/章正则并支持自定义预览；自动过滤常见网文广告并转义 `[`、`<`、Markdown 等会干扰 Fish Audio 语法的字符。
- **DeepSeek 优先的 LLM 精细化标注**：
  - 默认预置 DeepSeek（`deepseek-chat` / `deepseek-reasoner`），兼顾 Context Caching 固定前缀优化与 JSON Mode 容错修复；同时兼容通义千问、Kimi、智谱 GLM、硅基流动、OpenAI、Ollama 等所有 OpenAI 兼容服务商。
  - **原文零改动保真校验**：程序先按段落、中文引号和长句完成预切分，LLM 只负责说话人识别与控制标签标注；剥离合法标签后必须与原文 100% 逐字一致，否则自动定向重试或安全降级。
- **全自动 / 审校双模式可配置**：
  - **全自动模式**：导入分章 → 角色抽取 → 批标注 → 兜底自动选角 → Fish 单句合成 → BGM 混音 → MP3 导出，一键无人值守。
  - **审校模式**：标注完成后停在虚拟滚动剧本审校页，支持修改说话人/情绪/演绎指令、查看最终 Fish 渲染文本与单句试听，确认后再合成。
- **Fish Audio 深度适配（默认 `s3-pro-free`）**：
  - 严格枚举 `model` 请求头（杜绝拼写错误导致的静默付费回退），支持 `s3-pro-free`（默认免费）、`s3-pro`、`drama-3`、`s2.1-pro`、`s2-pro`。
  - 针对 `s3-pro-free` 默认低并发（2）+ 请求间隔节流（300ms）+ 429 指数退避 + 自动禁用不支持的 `latency=low`；401/402 自动暂停队列保护。
  - 单句 SHA-256 内容缓存，中断强退后天然断点续传，修改某一句仅重合成该句。
- **背景音乐混音、循环播放列表与结构化批量导出**：支持本地 `data/bgm/` 曲目导入试听、整章固定 BGM 循环铺底（默认 -18 dB、片头淡入 2s、片尾淡出 3s）；已合并完成的章节可一键加入底部播放器进行**列表循环 / 单曲循环**播放，并支持按 **`项目 / 章节目录 / 音频文件`** 三级结构批量导出 MP3。
- **无损数据程序更新**：在「设置 → 程序更新」中支持在线清单/GitHub Releases 检查更新，或直接导入新版便携 `.zip` 更新包，严格排除 `data/` 目录，完整保留全部小说项目、DPAPI 密钥、音频缓存与本地背景音乐。
- **内置最新 Windows FFmpeg & 便携安全**：仓库 `tools/ffmpeg.exe` 已内置最新版 Windows x64 FFmpeg（静默无黑框执行）；Google Material Design 3 浅/深双主题，Windows 11 直接通过 `crypt32.dll`（DPAPI）加密 API Key，免安装、不写注册表。

## 本地运行（开发态）

需要 Python 3.12+ 与 `ffmpeg`：

```bash
uv sync --extra dev
uv run novelvoice
```

运行单元测试：

```bash
QT_QPA_PLATFORM=offscreen uv run pytest tests/ -v
```

## 构建 Windows 11 免安装便携版（双击 `NovelVoice.exe` 运行）

在 Windows 11 机器上执行：

```powershell
uv sync --extra build
uv run python build/build_win.py --ffmpeg C:\path\to\ffmpeg.exe
```

产物位于 `dist/NovelVoice-win64-portable.zip`，解压后双击 `NovelVoice\NovelVoice.exe` 即可直接运行（无需安装 Python 或 FFmpeg）。也可以直接通过仓库内置的 `.github/workflows/build-windows.yml` 在 GitHub Actions 上自动产出 Windows 11 便携包。

## 相关文档

- [软件需求说明书（V1.1 需求确认版）](docs/需求说明书.md)
- [总体设计方案](docs/总体设计方案.md)
