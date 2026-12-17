import { useState } from "react";
import {
  CheckCircle2,
  Download,
  ExternalLink,
  Globe,
  Headphones,
  KeyRound,
  Loader2,
  RefreshCw,
  Save,
  Sliders,
  Sparkles,
  Upload,
} from "lucide-react";
import { UiSelect, UiSwitch } from "@/components/ui";
import { api, openExternalUrl, pickFile } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { AppConfig, LlmApiFormat, MasteringPreset } from "@/types/models";

type SettingsTab = "llm" | "fish" | "audio" | "proxy" | "update";

function previewLlmEndpoint(baseUrl: string, apiFormat: LlmApiFormat, model: string): string {
  const base = baseUrl.trim().replace(/\/+$/, "");
  if (!base) return "";
  const afterScheme = base.replace(/^https?:\/\//i, "");
  const hasPath = afterScheme.includes("/");
  if (apiFormat === "openai_responses") {
    if (base.endsWith("/responses")) return base;
    if (base.endsWith("/chat/completions")) {
      return base.slice(0, -"/chat/completions".length) + "/responses";
    }
    return hasPath ? `${base}/responses` : `${base}/v1/responses`;
  }
  if (apiFormat === "anthropic") {
    if (base.endsWith("/messages")) return base;
    return hasPath ? `${base}/messages` : `${base}/v1/messages`;
  }
  if (apiFormat === "gemini") {
    if (base.includes(":generateContent")) return base;
    const cleanModel = (model.trim() || "{model}").replace(/^models\//, "");
    if (base.endsWith("/models")) return `${base}/${cleanModel}:generateContent`;
    return hasPath
      ? `${base}/models/${cleanModel}:generateContent`
      : `${base}/v1beta/models/${cleanModel}:generateContent`;
  }
  return base.endsWith("/chat/completions") ? base : `${base}/chat/completions`;
}

export function SettingsPage() {
  const {
    config,
    bootstrap,
    proxyRoutes,
    refreshProxyRoutes,
    saveConfig,
    availableUpdate,
    setAvailableUpdate,
    setShowUpdateDialog,
    notify,
  } = useAppStore();
  const [tab, setTab] = useState<SettingsTab>("audio");
  const [draft, setDraft] = useState<AppConfig | null>(config);
  const [llmKey, setLlmKey] = useState("");
  const [fishKey, setFishKey] = useState("");
  const [testMsg, setTestMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);

  if (!draft) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
        配置加载中...
      </div>
    );
  }

  const activeProfile =
    draft.llm_profiles.find((p) => p.id === draft.active_llm_profile_id) ??
    draft.llm_profiles[0];

  const updateProfile = (patch: Partial<typeof activeProfile>) => {
    setDraft({
      ...draft,
      llm_profiles: draft.llm_profiles.map((p) =>
        p.id === activeProfile.id ? { ...p, ...patch } : p
      ),
    });
  };

  const applyMasteringPreset = (preset: MasteringPreset) => {
    if (preset === "broadcast") {
      setDraft({
        ...draft,
        audio: {
          ...draft.audio,
          mastering_preset: preset,
          format: "mp3",
          mp3_bitrate_kbps: 192,
          trim_clip_silence: true,
          level_clip_loudness: true,
          normalize_loudness: true,
          bgm_enable_ducking: true,
        },
      });
    } else if (preset === "audiophile") {
      setDraft({
        ...draft,
        audio: {
          ...draft.audio,
          mastering_preset: preset,
          format: "mp3",
          mp3_bitrate_kbps: 320,
          trim_clip_silence: true,
          level_clip_loudness: true,
          normalize_loudness: true,
          bgm_enable_ducking: true,
        },
      });
    } else {
      setDraft({
        ...draft,
        audio: {
          ...draft.audio,
          mastering_preset: preset,
          trim_clip_silence: false,
          level_clip_loudness: false,
          normalize_loudness: false,
        },
      });
    }
  };

  const handleSaveAll = async () => {
    setBusy(true);
    try {
      await saveConfig(draft);
      if (llmKey.trim()) {
        await api.setSecret(activeProfile.secret_key_name, llmKey.trim());
        setLlmKey("");
      }
      if (fishKey.trim()) {
        await api.setSecret(draft.fish.secret_key_name, fishKey.trim());
        setFishKey("");
      }
      notify("success", "全部设置与 DPAPI 加密密钥已保存");
    } catch (err) {
      notify("error", `保存失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleTestLlm = async () => {
    setBusy(true);
    setTestMsg("正在测试 LLM 连通性...");
    try {
      await handleSaveAll();
      const [, msg] = await api.testLlmConnection();
      setTestMsg(msg);
      notify("success", msg);
    } catch (err) {
      setTestMsg(`失败：${String(err)}`);
      notify("error", String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleTestFish = async () => {
    setBusy(true);
    setTestMsg("正在测试 Fish Audio 合成连通性...");
    try {
      await handleSaveAll();
      const [, msg] = await api.testFishConnection();
      setTestMsg(msg);
      notify("success", msg);
    } catch (err) {
      setTestMsg(`失败：${String(err)}`);
      notify("error", String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCheckUpdate = async () => {
    setBusy(true);
    try {
      const info = await api.checkUpdate();
      setAvailableUpdate(info);
      if (info.has_update) {
        setShowUpdateDialog(true);
      } else {
        notify("success", `当前已是最新版本 v${info.current_version}`);
      }
    } catch (err) {
      notify("error", `检查更新失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleInstallOnlineUpdate = async () => {
    if (!availableUpdate?.download_url) {
      if (availableUpdate?.html_url) {
        await openExternalUrl(availableUpdate.html_url);
      }
      return;
    }
    setInstallingUpdate(true);
    try {
      const [, msg] = await api.downloadAndApplyUpdate(
        availableUpdate.download_url,
        availableUpdate.sha256
      );
      notify("success", msg);
    } catch (err) {
      notify("error", `在线更新失败：${String(err)}`);
    } finally {
      setInstallingUpdate(false);
    }
  };

  const handleImportUpdateZip = async () => {
    const picked = await pickFile([{ name: "便携版更新包 ZIP", extensions: ["zip"] }]);
    if (!picked) return;
    setBusy(true);
    try {
      const [, msg] = await api.applyLocalUpdateZip(picked);
      notify("success", msg);
    } catch (err) {
      notify("error", `应用更新失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const tabs: { id: SettingsTab; label: string; icon: typeof Sliders }[] = [
    { id: "audio", label: "广播级音频母带", icon: Headphones },
    { id: "llm", label: "大模型服务商", icon: Sparkles },
    { id: "fish", label: "Fish Audio 合成", icon: KeyRound },
    { id: "proxy", label: "网络代理与诊断", icon: Globe },
    { id: "update", label: "无损程序更新", icon: RefreshCw },
  ];

  return (
    <div className="grid h-full grid-cols-[220px_1fr] divide-x divide-[var(--nv-border)] overflow-hidden">
      <div className="flex flex-col p-3 space-y-1">
        {tabs.map(({ id, label, icon: Icon }) => (
          <button
            key={id}
            onClick={() => setTab(id)}
            className={`flex items-center gap-2.5 rounded-xl px-3 py-2.5 text-sm font-medium transition ${
              tab === id
                ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                : "text-[var(--nv-text-muted)] hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
            }`}
          >
            <Icon className="h-4 w-4" />
            {label}
          </button>
        ))}

        <div className="mt-auto pt-4">
          <button
            onClick={handleSaveAll}
            disabled={busy}
            className="flex w-full items-center justify-center gap-2 rounded-xl bg-[var(--nv-primary)] py-2.5 text-sm font-medium text-white shadow-sm hover:bg-[var(--nv-primary-hover)] disabled:opacity-50"
          >
            <Save className="h-4 w-4" />
            保存全部设置
          </button>
        </div>
      </div>

      <div className="overflow-y-auto p-6 space-y-6">
        {tab === "audio" && (
          <div className="max-w-2xl space-y-5">
            <div>
              <h2 className="text-base font-semibold">纯 Rust 32-bit 浮点广播级音频引擎</h2>
              <p className="mt-1 text-xs text-[var(--nv-text-muted)]">
                零外部 FFmpeg 依赖；真双遍 EBU R128 (-16.0 LUFS) + -1.5 dBTP 真峰值限幅，彻底消除单遍动态压限的底噪抽吸感。
              </p>
            </div>

            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              {(
                [
                  {
                    id: "broadcast",
                    title: "广播剧母带（推荐）",
                    desc: "气口裁剪 + 片段均衡 + 双遍 -16 LUFS + BGM 自动闪避 + MP3 192k",
                  },
                  {
                    id: "audiophile",
                    title: "发烧收藏级",
                    desc: "全套广播级母带管线 + LAME 最高质量 320kbps MP3",
                  },
                  {
                    id: "fast_pass_through",
                    title: "极速轻处理",
                    desc: "关闭重度响度处理，最快速度输出清晰人声成片",
                  },
                ] as const
              ).map((p) => {
                const active = draft.audio.mastering_preset === p.id;
                return (
                  <button
                    key={p.id}
                    onClick={() => applyMasteringPreset(p.id)}
                    className={`rounded-2xl border p-4 text-left transition ${
                      active
                        ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)]/45"
                        : "border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] hover:border-[var(--nv-primary)]/50"
                    }`}
                  >
                    <div className="flex items-center justify-between text-sm font-semibold">
                      <span>{p.title}</span>
                      {active && <CheckCircle2 className="h-4 w-4 text-[var(--nv-primary)]" />}
                    </div>
                    <p className="mt-1.5 text-xs leading-relaxed text-[var(--nv-text-muted)]">
                      {p.desc}
                    </p>
                  </button>
                );
              })}
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3.5 text-sm">
                <div>
                  <div className="font-medium">气口保护静音裁剪</div>
                  <div className="text-[11px] text-[var(--nv-text-muted)]">
                    去除首尾冗长静音并保留自然 12ms 渐入渐出
                  </div>
                </div>
                <UiSwitch
                  checked={draft.audio.trim_clip_silence}
                  onCheckedChange={(checked) =>
                    setDraft({
                      ...draft,
                      audio: { ...draft.audio, trim_clip_silence: checked },
                    })
                  }
                />
              </div>

              <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3.5 text-sm">
                <div>
                  <div className="font-medium">片段级有效语音 RMS 均衡</div>
                  <div className="text-[11px] text-[var(--nv-text-muted)]">
                    平滑不同角色与句间响度落差，避免忽大忽小
                  </div>
                </div>
                <UiSwitch
                  checked={draft.audio.level_clip_loudness}
                  onCheckedChange={(checked) =>
                    setDraft({
                      ...draft,
                      audio: { ...draft.audio, level_clip_loudness: checked },
                    })
                  }
                />
              </div>

              <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3.5 text-sm">
                <div>
                  <div className="font-medium">真双遍 EBU R128 (-16 LUFS)</div>
                  <div className="text-[11px] text-[var(--nv-text-muted)]">
                    纯线性增益归一 + -1.5 dBTP 真峰值限幅
                  </div>
                </div>
                <UiSwitch
                  checked={draft.audio.normalize_loudness}
                  onCheckedChange={(checked) =>
                    setDraft({
                      ...draft,
                      audio: { ...draft.audio, normalize_loudness: checked },
                    })
                  }
                />
              </div>

              <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3.5 text-sm">
                <div>
                  <div className="font-medium">BGM 智能侧链自动闪避</div>
                  <div className="text-[11px] text-[var(--nv-text-muted)]">
                    人声开口自动柔和压低配乐，留白时平滑回升
                  </div>
                </div>
                <UiSwitch
                  checked={draft.audio.bgm_enable_ducking}
                  onCheckedChange={(checked) =>
                    setDraft({
                      ...draft,
                      audio: { ...draft.audio, bgm_enable_ducking: checked },
                    })
                  }
                />
              </div>
            </div>
          </div>
        )}

        {tab === "llm" && (
          <div className="max-w-2xl space-y-5">
            <div>
              <h2 className="text-base font-semibold">
                大模型服务商（OpenAI Chat / Responses / Anthropic / Gemini）
              </h2>
              <p className="mt-1 text-xs text-[var(--nv-text-muted)]">
                支持 DeepSeek、OpenAI Chat、OpenAI Responses（Codex 中转）、Anthropic Claude 与 Google Gemini 原生协议；若中转站停用 /chat/completions 请选择「OpenAI Responses」。
              </p>
            </div>

            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div className="space-y-1.5 text-xs">
                <span className="block font-medium text-[var(--nv-text-muted)]">
                  快速套用服务商预设
                </span>
                <UiSelect
                  value={activeProfile.preset_id || ""}
                  onValueChange={(presetId) => {
                    const found = bootstrap?.llm_presets.find((p) => p.id === presetId);
                    if (!found) {
                      updateProfile({ preset_id: presetId });
                      return;
                    }
                    updateProfile({
                      preset_id: found.id,
                      api_format: found.api_format ?? "openai_chat",
                      base_url: found.base_url,
                      model: found.default_model,
                    });
                    notify("info", `已套用预设「${found.name}」，可按需修改地址与模型`);
                  }}
                  placeholder="选择预设（可选）..."
                  className="w-full"
                  options={(bootstrap?.llm_presets ?? []).map((p) => ({
                    value: p.id,
                    label: p.name,
                    badge:
                      p.api_format === "openai_responses"
                        ? "Responses"
                        : p.api_format === "anthropic"
                          ? "Claude"
                          : p.api_format === "gemini"
                            ? "Gemini"
                            : "OpenAI",
                  }))}
                />
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="block font-medium text-[var(--nv-text-muted)]">
                  API 调用格式（协议类型）
                </span>
                <UiSelect
                  value={activeProfile.api_format || "openai_chat"}
                  onValueChange={(v) => updateProfile({ api_format: v as LlmApiFormat })}
                  className="w-full"
                  options={[
                    {
                      value: "openai_chat",
                      label: "OpenAI Chat Completions",
                      description: "POST /chat/completions（DeepSeek / 常见兼容站）",
                    },
                    {
                      value: "openai_responses",
                      label: "OpenAI Responses API",
                      description: "POST /responses（Codex / 新版 OpenAI 中转）",
                    },
                    {
                      value: "anthropic",
                      label: "Anthropic Messages",
                      description: "POST /messages（Claude 原生协议）",
                    },
                    {
                      value: "gemini",
                      label: "Google Gemini",
                      description: "POST /models/{model}:generateContent",
                    },
                  ]}
                />
              </div>

              <label className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">API Base URL</span>
                <input
                  value={activeProfile.base_url}
                  onChange={(e) => updateProfile({ base_url: e.target.value })}
                  placeholder="例如：https://api.openai.com/v1"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">模型名称</span>
                <input
                  value={activeProfile.model}
                  onChange={(e) => updateProfile({ model: e.target.value })}
                  placeholder="例如：gpt-5-mini / claude-sonnet-4-5 / gemini-2.5-flash"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <div className="sm:col-span-2 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-3.5 py-2 text-[11px] text-[var(--nv-text-muted)]">
                实际请求端点：
                <code className="ml-1.5 font-mono text-[var(--nv-primary)] break-all">
                  POST{" "}
                  {previewLlmEndpoint(
                    activeProfile.base_url,
                    activeProfile.api_format || "openai_chat",
                    activeProfile.model
                  ) || "（请先填写 API Base URL）"}
                </code>
              </div>

              <label className="sm:col-span-2 space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  API Key（Windows DPAPI 本地加密存储；
                  {bootstrap?.secrets_status[activeProfile.secret_key_name]
                    ? "当前已保存，留空不修改"
                    : "尚未填写"}
                  ）
                </span>
                <input
                  type="password"
                  value={llmKey}
                  onChange={(e) => setLlmKey(e.target.value)}
                  placeholder="sk-... / AIza..."
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">批注并发数</span>
                <input
                  type="number"
                  min={1}
                  max={16}
                  value={activeProfile.concurrency}
                  onChange={(e) =>
                    updateProfile({ concurrency: Math.max(1, Number(e.target.value) || 1) })
                  }
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <div className="space-y-1.5 text-xs">
                <span className="block font-medium text-[var(--nv-text-muted)]">
                  推理强度（仅推理模型 / Responses 生效）
                </span>
                <UiSelect
                  value={activeProfile.reasoning_effort ?? ""}
                  onValueChange={(v) => updateProfile({ reasoning_effort: v || null })}
                  className="w-full"
                  options={[
                    { value: "", label: "默认（不指定）" },
                    { value: "low", label: "低（low · 速度优先）" },
                    { value: "medium", label: "中（medium · 均衡）" },
                    { value: "high", label: "高（high · 深度推理）" },
                  ]}
                />
              </div>
            </div>

            <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3 text-sm">
              <div>
                <div className="font-medium">启用结构化 JSON 模式</div>
                <div className="text-[11px] text-[var(--nv-text-muted)]">
                  对 OpenAI / Gemini 下发 JSON 输出约束（不支持时将自动回退，Anthropic 自动跳过）
                </div>
              </div>
              <UiSwitch
                checked={activeProfile.use_json_mode}
                onCheckedChange={(checked) => updateProfile({ use_json_mode: checked })}
              />
            </div>

            <button
              onClick={handleTestLlm}
              disabled={busy}
              className="rounded-xl border border-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-[var(--nv-primary)] transition hover:bg-[var(--nv-primary)] hover:text-white disabled:opacity-50"
            >
              保存并测试 LLM 连通性
            </button>
            {testMsg && <p className="text-xs text-[var(--nv-text-muted)]">{testMsg}</p>}
          </div>
        )}

        {tab === "fish" && (
          <div className="max-w-2xl space-y-4">
            <h2 className="text-base font-semibold">Fish Audio TTS 与免费模型护栏</h2>
            <div className="grid grid-cols-2 gap-4">
              <div className="space-y-1 text-xs">
                <span className="block font-medium text-[var(--nv-text-muted)]">默认模型</span>
                <UiSelect
                  value={draft.fish.model}
                  onValueChange={(v) =>
                    setDraft({ ...draft, fish: { ...draft.fish, model: v } })
                  }
                  className="w-full"
                  options={(
                    bootstrap?.fish_models ?? [{ id: "s3-pro-free", label: "s3-pro-free", is_free: true }]
                  ).map((m) => ({
                    value: m.id,
                    label: m.label || m.id,
                    badge: m.is_free ? "免费" : undefined,
                  }))}
                />
              </div>
              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">最大并发数</span>
                <input
                  type="number"
                  min={1}
                  max={10}
                  value={draft.fish.concurrency}
                  onChange={(e) =>
                    setDraft({
                      ...draft,
                      fish: { ...draft.fish, concurrency: Number(e.target.value) || 1 },
                    })
                  }
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm"
                />
              </label>
              <label className="col-span-2 space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  Fish Audio API Key（
                  {bootstrap?.secrets_status[draft.fish.secret_key_name]
                    ? "当前已保存，留空不修改"
                    : "尚未填写"}
                  ）
                </span>
                <input
                  type="password"
                  value={fishKey}
                  onChange={(e) => setFishKey(e.target.value)}
                  placeholder="输入 Fish Audio API Key"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm"
                />
              </label>
            </div>
            <button
              onClick={handleTestFish}
              disabled={busy}
              className="rounded-xl border border-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white"
            >
              保存并测试 Fish 合成连通性
            </button>
            {testMsg && <p className="text-xs text-[var(--nv-text-muted)]">{testMsg}</p>}
          </div>
        )}

        {tab === "proxy" && (
          <div className="max-w-2xl space-y-4">
            <div className="flex items-center justify-between">
              <h2 className="text-base font-semibold">网络代理路由（HTTP / HTTPS / SOCKS5）</h2>
              <button
                onClick={async () => {
                  await refreshProxyRoutes();
                  notify("info", "已重新读取系统代理配置");
                }}
                className="rounded-xl border border-[var(--nv-border)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)]"
              >
                重新检测系统代理
              </button>
            </div>
            {proxyRoutes && (
              <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5 text-xs space-y-1">
                <div>
                  <span className="font-medium">LLM 当前路由：</span>
                  {proxyRoutes[0].uses_proxy
                    ? `代理 ${proxyRoutes[0].effective_proxy}（${proxyRoutes[0].reason}）`
                    : `直连（${proxyRoutes[0].reason}）`}
                </div>
                <div>
                  <span className="font-medium">Fish 当前路由：</span>
                  {proxyRoutes[1].uses_proxy
                    ? `代理 ${proxyRoutes[1].effective_proxy}（${proxyRoutes[1].reason}）`
                    : `直连（${proxyRoutes[1].reason}）`}
                </div>
              </div>
            )}
            <div className="space-y-1 text-xs">
              <span className="block font-medium text-[var(--nv-text-muted)]">代理模式</span>
              <UiSelect
                value={draft.proxy.mode}
                onValueChange={(v) =>
                  setDraft({ ...draft, proxy: { ...draft.proxy, mode: v } })
                }
                className="w-full"
                options={[
                  {
                    value: "system",
                    label: "跟随系统代理",
                    description: "自动读取 Windows 系统代理与环境变量",
                  },
                  {
                    value: "none",
                    label: "强制直连",
                    description: "忽略系统代理，直接访问目标接口",
                  },
                  {
                    value: "custom",
                    label: "自定义独立代理",
                    description: "分别指定 LLM 与 Fish Audio 的代理地址",
                  },
                ]}
              />
            </div>
            <div className="grid grid-cols-2 gap-4">
              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">LLM 代理地址</span>
                <input
                  value={draft.proxy.llm_proxy}
                  onChange={(e) =>
                    setDraft({ ...draft, proxy: { ...draft.proxy, llm_proxy: e.target.value } })
                  }
                  placeholder="如 http://127.0.0.1:7890 或 socks5://..."
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm"
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">Fish Audio 代理地址</span>
                <input
                  value={draft.proxy.fish_proxy}
                  onChange={(e) =>
                    setDraft({ ...draft, proxy: { ...draft.proxy, fish_proxy: e.target.value } })
                  }
                  placeholder="如 http://127.0.0.1:7890"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm"
                />
              </label>
            </div>
          </div>
        )}

        {tab === "update" && (
          <div className="max-w-2xl space-y-4">
            <h2 className="text-base font-semibold">无损数据便携更新</h2>
            <p className="text-xs text-[var(--nv-text-muted)]">
              当前版本：v{bootstrap?.version ?? "2.0.0"} · 更新过程严格保护并排除{" "}
              <code className="rounded bg-[var(--nv-canvas)] px-1">data/</code>{" "}
              目录，所有项目库、密钥与音频缓存 100% 保留。
            </p>
            <div className="flex items-center gap-3">
              <button
                onClick={handleCheckUpdate}
                disabled={busy}
                className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)]"
              >
                <Download className="h-3.5 w-3.5" />
                检查在线新版本
              </button>
              <button
                onClick={handleImportUpdateZip}
                disabled={busy}
                className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-4 py-2 text-xs font-medium hover:border-[var(--nv-primary)]"
              >
                <Upload className="h-3.5 w-3.5" />
                导入本地 .zip 更新包
              </button>
            </div>
            {availableUpdate && (
              <div className="rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-4 text-xs space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-semibold">
                      最新版本：v{availableUpdate.latest_version}
                    </span>
                    <span
                      className={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${
                        availableUpdate.has_update
                          ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                          : "bg-emerald-500/12 text-emerald-600"
                      }`}
                    >
                      {availableUpdate.has_update ? "发现新版本" : "已是最新"}
                    </span>
                  </div>
                  <div className="flex items-center gap-2">
                    {availableUpdate.html_url && (
                      <button
                        onClick={() => void openExternalUrl(availableUpdate.html_url)}
                        className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-1.5 text-xs font-medium text-[var(--nv-text-muted)] transition hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)]"
                      >
                        <ExternalLink className="h-3.5 w-3.5" />
                        Release 页面
                      </button>
                    )}
                    {availableUpdate.has_update && (
                      <button
                        onClick={handleInstallOnlineUpdate}
                        disabled={installingUpdate}
                        className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-3.5 py-1.5 text-xs font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)] disabled:opacity-60"
                      >
                        {installingUpdate ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <Download className="h-3.5 w-3.5" />
                        )}
                        {installingUpdate ? "下载校验中..." : "一键下载并无损更新"}
                      </button>
                    )}
                  </div>
                </div>
                {availableUpdate.notes && (
                  <p className="max-h-48 overflow-y-auto rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] p-3 whitespace-pre-wrap leading-relaxed text-[var(--nv-text-muted)]">
                    {availableUpdate.notes}
                  </p>
                )}
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
