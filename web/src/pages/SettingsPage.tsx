import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import {
  CheckCircle2,
  Download,
  ExternalLink,
  Globe,
  Headphones,
  Image as ImageIcon,
  KeyRound,
  Loader2,
  RefreshCw,
  Save,
  Sliders,
  Sparkles,
  Subtitles,
  Upload,
} from "lucide-react";
import { UiSelect, UiSwitch } from "@/components/ui";
import { api, openExternalUrl, pickFile } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type {
  AppConfig,
  ImageApiFormat,
  ImageProfile,
  LlmApiFormat,
  MasteringPreset,
} from "@/types/models";

type SettingsTab = "llm" | "image" | "fish" | "audio" | "proxy" | "update";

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

function isPipiImageProfile(profile: ImageProfile): boolean {
  if (profile.preset_id?.toLowerCase() === "pipi_image") return true;
  if (profile.base_url?.toLowerCase().includes("pipiwangcom")) return true;
  const m = profile.model?.trim().toLowerCase() ?? "";
  return [
    "gpt-image",
    "grok-image",
    "grok-image-2k",
    "grok-image-nsfw",
    "grok-imagine",
    "grok-imagine-2k",
    "grok-imagine-nsfw",
    "image-1",
    "image-2",
    "image-2-2k",
  ].includes(m);
}

function previewImageEndpoint(
  baseUrl: string,
  apiFormat: ImageApiFormat,
  model: string,
  hasRefs: boolean
): string {
  const base = baseUrl.trim().replace(/\/+$/, "");
  if (!base) return "";
  const afterScheme = base.replace(/^https?:\/\//i, "");
  const hasPath = afterScheme.includes("/");
  if (apiFormat === "gemini_image") {
    if (base.includes(":generateContent")) return base;
    const cleanModel = (model.trim() || "{model}").replace(/^models\//, "");
    if (base.endsWith("/models")) return `${base}/${cleanModel}:generateContent`;
    return hasPath
      ? `${base}/models/${cleanModel}:generateContent`
      : `${base}/v1beta/models/${cleanModel}:generateContent`;
  }
  if (apiFormat === "openai_images") {
    const suffix = hasRefs ? "/images/edits" : "/images/generations";
    if (base.endsWith("/images/generations") || base.endsWith("/images/edits")) {
      return base.replace(/\/images\/(generations|edits)$/, suffix);
    }
    return hasPath ? `${base}${suffix}` : `${base}/v1${suffix}`;
  }
  return base;
}

export function SettingsPage() {
  const {
    config,
    bootstrap,
    proxyRoutes,
    refreshProxyRoutes,
    saveConfig,
    markSecretConfigured,
    availableUpdate,
    setAvailableUpdate,
    setShowUpdateDialog,
    notify,
  } = useAppStore(
    useShallow((s) => ({
      config: s.config,
      bootstrap: s.bootstrap,
      proxyRoutes: s.proxyRoutes,
      refreshProxyRoutes: s.refreshProxyRoutes,
      saveConfig: s.saveConfig,
      markSecretConfigured: s.markSecretConfigured,
      availableUpdate: s.availableUpdate,
      setAvailableUpdate: s.setAvailableUpdate,
      setShowUpdateDialog: s.setShowUpdateDialog,
      notify: s.notify,
    }))
  );
  const [tab, setTab] = useState<SettingsTab>("audio");
  const [draft, setDraft] = useState<AppConfig | null>(config);
  const [llmConcurrencyInput, setLlmConcurrencyInput] = useState<string>("");
  const [fishTimeoutInput, setFishTimeoutInput] = useState<string>("180");
  const [llmKey, setLlmKey] = useState("");
  const [imageKey, setImageKey] = useState("");
  const [fishKey, setFishKey] = useState("");
  const [testMsg, setTestMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);

  // 当全局 config 异步初始化完成，或外部页面修改了 theme / voice_pool 时同步到草稿，避免保存设置时意外回滚
  useEffect(() => {
    if (!config) return;
    setDraft((prev) => {
      if (!prev) return config;
      return {
        ...prev,
        theme: config.theme,
        voice_pool: config.voice_pool,
      };
    });
  }, [config]);

  useEffect(() => {
    setTestMsg("");
  }, [tab]);

  const draftActiveProfile = draft
    ? (draft.llm_profiles.find((p) => p.id === draft.active_llm_profile_id) ??
      draft.llm_profiles[0])
    : undefined;

  useEffect(() => {
    if (draftActiveProfile) {
      setLlmConcurrencyInput(String(Math.max(1, draftActiveProfile.concurrency || 1)));
    }
  }, [draftActiveProfile?.id, draftActiveProfile?.concurrency]);

  useEffect(() => {
    if (draft) {
      const sec = Math.max(10, Math.min(1800, Math.floor(draft.fish.timeout_sec ?? 180) || 180));
      setFishTimeoutInput(String(sec));
    }
  }, [draft?.fish.timeout_sec]);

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

  const defaultImageProfile: ImageProfile = {
    id: "gemini_image_default",
    name: "Google Gemini 多模态生图",
    preset_id: "gemini_image",
    api_format: "gemini_image",
    base_url: "https://generativelanguage.googleapis.com/v1beta",
    model: "gemini-2.5-flash-image",
    secret_key_name: "image_gemini_default",
    timeout_sec: 120,
    max_retries: 2,
    concurrency: 2,
    output_format: "png",
    quality: "",
    extra_headers: {},
  };

  const activeImageProfile =
    draft.image_profiles?.find((p) => p.id === draft.active_image_profile_id) ??
    draft.image_profiles?.[0] ??
    defaultImageProfile;

  const updateImageProfile = (patch: Partial<ImageProfile>) => {
    const existing = draft.image_profiles?.length ? draft.image_profiles : [defaultImageProfile];
    setDraft({
      ...draft,
      active_image_profile_id: activeImageProfile.id,
      image_profiles: existing.map((p) =>
        p.id === activeImageProfile.id ? { ...p, ...patch } : p
      ),
    });
  };

  const subtitleCfg = draft.subtitle ?? {
    export_srt: true,
    export_lrc: false,
    embed_mp3_lyrics: false,
    include_speaker_prefix: false,
    max_chars_per_cue: 20,
    min_cue_duration_ms: 450,
    disable_merge_for_exact_timing: false,
  };

  const updateSubtitle = (patch: Partial<typeof subtitleCfg>) => {
    setDraft({
      ...draft,
      subtitle: { ...subtitleCfg, ...patch },
    });
  };

  const updateProfile = (patch: Partial<typeof activeProfile>) => {
    setDraft({
      ...draft,
      active_llm_profile_id: activeProfile.id,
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

  const persistAllSettings = async () => {
    const parsedConc = Math.floor(Number(llmConcurrencyInput));
    const clampedConc =
      Number.isFinite(parsedConc) && parsedConc >= 1
        ? Math.min(64, parsedConc)
        : Math.max(1, Math.min(64, activeProfile.concurrency || 1));
    setLlmConcurrencyInput(String(clampedConc));
    const parsedFishTimeout = Math.floor(Number(fishTimeoutInput));
    const clampedFishTimeout =
      Number.isFinite(parsedFishTimeout) && parsedFishTimeout >= 10
        ? Math.min(1800, parsedFishTimeout)
        : Math.max(10, Math.min(1800, Math.floor(draft.fish.timeout_sec ?? 180) || 180));
    setFishTimeoutInput(String(clampedFishTimeout));
    const normalizedDraft: AppConfig = {
      ...draft,
      active_llm_profile_id: activeProfile.id,
      llm_profiles: draft.llm_profiles.map((p) =>
        p.id === activeProfile.id ? { ...p, concurrency: clampedConc } : p
      ),
      fish: {
        ...draft.fish,
        timeout_sec: clampedFishTimeout,
      },
    };
    setDraft(normalizedDraft);
    await saveConfig(normalizedDraft);
    if (llmKey.trim()) {
      const has = await api.setSecret(activeProfile.secret_key_name, llmKey.trim());
      markSecretConfigured(activeProfile.secret_key_name, has);
      setLlmKey("");
    }
    if (imageKey.trim()) {
      const has = await api.setSecret(activeImageProfile.secret_key_name, imageKey.trim());
      markSecretConfigured(activeImageProfile.secret_key_name, has);
      setImageKey("");
    }
    if (fishKey.trim()) {
      const has = await api.setSecret(draft.fish.secret_key_name, fishKey.trim());
      markSecretConfigured(draft.fish.secret_key_name, has);
      setFishKey("");
    }
  };

  const handleSaveAll = async () => {
    setBusy(true);
    try {
      await persistAllSettings();
      notify(
        "success",
        bootstrap?.platform === "linux"
          ? "全部设置与本地密钥已保存"
          : "全部设置与 DPAPI 加密密钥已保存"
      );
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
      await persistAllSettings();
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
      await persistAllSettings();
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

  const handleTestImage = async () => {
    setBusy(true);
    setTestMsg("正在测试生图 API 连通性（会生成 1 张极简测试图）...");
    try {
      await persistAllSettings();
      const [ok, msg] = await api.testImageConnection(activeImageProfile.id);
      setTestMsg(msg);
      notify(ok ? "success" : "error", msg);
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

  const isLinux = bootstrap?.platform === "linux";
  const isPortable = bootstrap?.is_portable_mode ?? true;
  const secretStorageLabel = isLinux ? "本机 0600 权限私有文件存储" : "Windows DPAPI 本地加密存储";
  const canAutoApplyUpdate =
    availableUpdate?.can_auto_apply ?? (isPortable && !isLinux);

  const handleInstallOnlineUpdate = async () => {
    if (!canAutoApplyUpdate) {
      const targetUrl = availableUpdate?.download_url || availableUpdate?.html_url;
      if (targetUrl) {
        await openExternalUrl(targetUrl);
      }
      return;
    }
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
    { id: "audio", label: "音频母带与字幕", icon: Headphones },
    { id: "llm", label: "文本大模型服务商", icon: Sparkles },
    { id: "image", label: "生图模型（分镜/角色）", icon: ImageIcon },
    { id: "fish", label: "Fish Audio 合成", icon: KeyRound },
    { id: "proxy", label: "网络代理与诊断", icon: Globe },
    { id: "update", label: "常规、托盘与更新", icon: RefreshCw },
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

            {(() => {
              const detectedCores =
                typeof navigator !== "undefined" && navigator.hardwareConcurrency
                  ? navigator.hardwareConcurrency
                  : 4;
              const autoExportConc =
                detectedCores <= 2
                  ? 1
                  : Math.min(6, Math.max(2, Math.floor(detectedCores / 2)));
              const configuredConc = draft.audio.export_concurrency ?? 0;
              const isAutoConc = configuredConc <= 0;
              return (
                <div className="rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3.5 space-y-2.5">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div>
                      <div className="text-sm font-medium">多章节母带并行数</div>
                      <div className="text-[11px] text-[var(--nv-text-muted)]">
                        同时进行 EBU R128 响度母带与 MP3 编码的章节数；本机检测到 {detectedCores}{" "}
                        逻辑核心，自动模式将并行 {autoExportConc} 章。
                      </div>
                    </div>
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() =>
                          setDraft({
                            ...draft,
                            audio: { ...draft.audio, export_concurrency: 0 },
                          })
                        }
                        className={`rounded-lg border px-2.5 py-1 text-xs font-medium transition ${
                          isAutoConc
                            ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                            : "border-[var(--nv-border)] bg-[var(--nv-canvas)] text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                        }`}
                      >
                        自动（{autoExportConc} 章）
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          setDraft({
                            ...draft,
                            audio: {
                              ...draft.audio,
                              export_concurrency: isAutoConc ? autoExportConc : configuredConc,
                            },
                          })
                        }
                        className={`rounded-lg border px-2.5 py-1 text-xs font-medium transition ${
                          !isAutoConc
                            ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                            : "border-[var(--nv-border)] bg-[var(--nv-canvas)] text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                        }`}
                      >
                        手动设置
                      </button>
                      {!isAutoConc && (
                        <input
                          type="number"
                          min={1}
                          max={16}
                          value={configuredConc}
                          onChange={(e) => {
                            const val = Math.max(1, Math.min(16, Number(e.target.value) || 1));
                            setDraft({
                              ...draft,
                              audio: { ...draft.audio, export_concurrency: val },
                            });
                          }}
                          className="w-16 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-2 py-1 text-center text-xs tabular-nums"
                        />
                      )}
                    </div>
                  </div>
                  <div className="text-[11px] text-[var(--nv-text-muted)]">
                    提示：单章 10 分钟立体声浮点母带约占用 200 MB 内存；并行数越高导出越快，但长章节建议控制在 2–6 章以内。
                  </div>
                </div>
              );
            })()}

            {/* 音频字幕导出配置 */}
            <div className="pt-3 border-t border-[var(--nv-border)] space-y-3">
              <div className="flex items-center gap-2">
                <Subtitles className="h-4 w-4 text-[var(--nv-primary)]" />
                <h3 className="text-sm font-semibold">精准音频字幕导出（采样级时间轴）</h3>
              </div>
              <p className="text-xs text-[var(--nv-text-muted)]">
                导出音频时自动基于采样游标采集时间轴，无需事后语音识别即可精准生成 .srt / .lrc 字幕与剪映字幕轨。
              </p>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3 text-sm">
                  <div>
                    <div className="font-medium">同步导出 .srt 字幕（推荐）</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      剪映 / PR / 视频播放器通用标准字幕格式
                    </div>
                  </div>
                  <UiSwitch
                    checked={subtitleCfg.export_srt}
                    onCheckedChange={(checked) => updateSubtitle({ export_srt: checked })}
                  />
                </div>

                <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3 text-sm">
                  <div>
                    <div className="font-medium">同步导出 .lrc 滚动歌词</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      听书播放器与音乐播放器同步滚动字幕
                    </div>
                  </div>
                  <UiSwitch
                    checked={subtitleCfg.export_lrc}
                    onCheckedChange={(checked) => updateSubtitle({ export_lrc: checked })}
                  />
                </div>

                <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3 text-sm">
                  <div>
                    <div className="font-medium">MP3 内嵌 ID3 歌词标签</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      同时写入 SYLT 同步帧与 USLT LRC 文本
                    </div>
                  </div>
                  <UiSwitch
                    checked={subtitleCfg.embed_mp3_lyrics}
                    onCheckedChange={(checked) => updateSubtitle({ embed_mp3_lyrics: checked })}
                  />
                </div>

                <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3 text-sm">
                  <div>
                    <div className="font-medium">对白显示「角色名：」前缀</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      默认纯原文；开启后仅在角色对白首屏加前缀
                    </div>
                  </div>
                  <UiSwitch
                    checked={subtitleCfg.include_speaker_prefix}
                    onCheckedChange={(checked) =>
                      updateSubtitle({ include_speaker_prefix: checked })
                    }
                  />
                </div>

                <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3 text-sm">
                  <div>
                    <div className="font-medium">启用字幕时关闭短句合并</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      关闭后每句独立合成（毫秒绝对精确，但 Fish 请求略增）
                    </div>
                  </div>
                  <UiSwitch
                    checked={subtitleCfg.disable_merge_for_exact_timing}
                    onCheckedChange={(checked) =>
                      updateSubtitle({ disable_merge_for_exact_timing: checked })
                    }
                  />
                </div>

                <label className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3 text-sm">
                  <div>
                    <div className="font-medium">单屏最大字数（超长按标点分屏）</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      建议 16~24 字，避免视频字幕过长换行
                    </div>
                  </div>
                  <input
                    type="number"
                    min={8}
                    max={60}
                    value={subtitleCfg.max_chars_per_cue}
                    onChange={(e) =>
                      updateSubtitle({
                        max_chars_per_cue: Math.max(8, Number(e.target.value) || 20),
                      })
                    }
                    className="w-16 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-2 py-1 text-center text-xs tabular-nums"
                  />
                </label>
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
                  API Key（{secretStorageLabel}；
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
                <span className="font-medium text-[var(--nv-text-muted)]">
                  LLM 并发数（1~64，保存后实时生效）
                </span>
                <input
                  type="number"
                  min={1}
                  max={64}
                  value={llmConcurrencyInput}
                  onChange={(e) => {
                    const raw = e.target.value;
                    setLlmConcurrencyInput(raw);
                    if (raw.trim() === "") return;
                    const parsed = Math.floor(Number(raw));
                    if (Number.isFinite(parsed) && parsed >= 1) {
                      updateProfile({ concurrency: Math.min(64, parsed) });
                    }
                  }}
                  onBlur={() => {
                    const parsed = Math.floor(Number(llmConcurrencyInput));
                    const clamped =
                      Number.isFinite(parsed) && parsed >= 1 ? Math.min(64, parsed) : 1;
                    setLlmConcurrencyInput(String(clamped));
                    if (clamped !== activeProfile.concurrency) {
                      updateProfile({ concurrency: clamped });
                    }
                  }}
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

        {tab === "image" && (() => {
          const isPipi = isPipiImageProfile(activeImageProfile);
          const modelLower = activeImageProfile.model.trim().toLowerCase();
          const isPipiNsfw =
            isPipi &&
            (modelLower === "grok-image-nsfw" ||
              modelLower === "grok-imagine-nsfw" ||
              modelLower.endsWith("-nsfw"));
          const isPipiGrokFlex =
            isPipi &&
            !isPipiNsfw &&
            ["grok-image", "grok-imagine", "image-2", "grok"].includes(modelLower);
          const isPipi2k =
            isPipi &&
            (["grok-image-2k", "grok-imagine-2k", "image-2-2k"].includes(modelLower) ||
              (isPipiGrokFlex && activeImageProfile.quality?.toLowerCase() === "2k"));
          const currentPreset = bootstrap?.image_presets?.find(
            (p) => p.id === activeImageProfile.preset_id
          );
          const genEndpoint = previewImageEndpoint(
            activeImageProfile.base_url,
            activeImageProfile.api_format || "gemini_image",
            activeImageProfile.model,
            false
          );
          const editEndpoint = previewImageEndpoint(
            activeImageProfile.base_url,
            activeImageProfile.api_format || "gemini_image",
            activeImageProfile.model,
            true
          );

          return (
          <div className="max-w-2xl space-y-5">
            <div>
              <h2 className="text-base font-semibold">
                生图模型服务商（支持多参考图保持角色与场景一致）
              </h2>
              <p className="mt-1 text-xs text-[var(--nv-text-muted)]">
                原生支持 Google Gemini 多模态生图、皮皮智绘（GPT-Image / Grok-Image，含 502/504 任务轮询防重扣与参考图上限适配）以及 OpenAI Images 兼容接口，并预留国内豆包 Seedream / 通义万相协议扩展。
              </p>
            </div>

            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div className="space-y-1.5 text-xs">
                <span className="block font-medium text-[var(--nv-text-muted)]">
                  快速套用生图预设
                </span>
                <UiSelect
                  value={activeImageProfile.preset_id || ""}
                  onValueChange={(presetId) => {
                    const found = bootstrap?.image_presets?.find((p) => p.id === presetId);
                    if (!found) {
                      updateImageProfile({ preset_id: presetId });
                      return;
                    }
                    updateImageProfile({
                      preset_id: found.id,
                      name: found.name,
                      api_format: found.api_format,
                      base_url: found.base_url,
                      model: found.default_model,
                      quality: found.id === "pipi_image" ? "" : activeImageProfile.quality,
                      timeout_sec:
                        found.id === "pipi_image"
                          ? Math.max(activeImageProfile.timeout_sec, 300)
                          : activeImageProfile.timeout_sec,
                    });
                    notify("info", `已套用生图预设「${found.name}」`);
                  }}
                  placeholder="选择预设..."
                  className="w-full"
                  options={(bootstrap?.image_presets ?? []).map((p) => ({
                    value: p.id,
                    label: p.name,
                    badge:
                      p.id === "pipi_image"
                        ? "皮皮智绘"
                        : p.api_format === "gemini_image"
                          ? "Gemini"
                          : p.api_format === "openai_images"
                            ? "OpenAI"
                            : "预留",
                  }))}
                />
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="block font-medium text-[var(--nv-text-muted)]">
                  生图协议类型
                </span>
                <UiSelect
                  value={activeImageProfile.api_format || "gemini_image"}
                  onValueChange={(v) =>
                    updateImageProfile({ api_format: v as ImageApiFormat })
                  }
                  className="w-full"
                  options={[
                    {
                      value: "gemini_image",
                      label: "Google Gemini 多模态生图",
                      description: "原生多参考图 inlineData + aspectRatio",
                    },
                    {
                      value: "openai_images",
                      label: "OpenAI Images 兼容（含皮皮智绘）",
                      description: "文生图 /images/generations，多参考图 /images/edits",
                    },
                    {
                      value: "doubao_seedream",
                      label: "火山引擎豆包 Seedream（预留）",
                      description: "协议预留位",
                    },
                    {
                      value: "dashscope_wanx",
                      label: "阿里通义万相 Wanx（预留）",
                      description: "协议预留位",
                    },
                  ]}
                />
              </div>

              <label className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">API Base URL</span>
                <input
                  value={activeImageProfile.base_url}
                  onChange={(e) => updateImageProfile({ base_url: e.target.value })}
                  placeholder="https://api.pipiwangcom.com/v1"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">生图模型名称</span>
                <input
                  value={activeImageProfile.model}
                  onChange={(e) => updateImageProfile({ model: e.target.value })}
                  placeholder="gpt-image / grok-image / gemini-2.5-flash-image"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              {currentPreset && currentPreset.models.length > 0 && (
                <div className="sm:col-span-2 flex flex-wrap items-center gap-1.5 text-[11px]">
                  <span className="text-[var(--nv-text-muted)]">快捷切换模型：</span>
                  {currentPreset.models.map((m) => {
                    const active = activeImageProfile.model.trim().toLowerCase() === m.toLowerCase();
                    return (
                      <button
                        key={m}
                        type="button"
                        onClick={() => updateImageProfile({ model: m })}
                        className={`rounded-lg border px-2 py-0.5 font-mono transition ${
                          active
                            ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                            : "border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)]/50 hover:text-[var(--nv-text)]"
                        }`}
                      >
                        {m}
                      </button>
                    );
                  })}
                </div>
              )}

              {isPipiGrokFlex && (
                <div className="sm:col-span-2 space-y-1.5 text-xs">
                  <span className="block font-medium text-[var(--nv-text-muted)]">
                    Grok 清晰度（resolution）
                  </span>
                  <UiSelect
                    value={activeImageProfile.quality?.toLowerCase() === "2k" ? "2k" : "1k"}
                    onValueChange={(v) => updateImageProfile({ quality: v })}
                    className="w-full"
                    options={[
                      {
                        value: "1k",
                        label: "1K 标准清晰度（默认）",
                        description: "最多支持 4 张参考图（3 角色定妆照 + 1 上一镜头）",
                      },
                      {
                        value: "2k",
                        label: "2K 高清（resolution: 2k）",
                        description: "最多支持 3 张参考图（超出将自动裁切至 3 张）",
                      },
                    ]}
                  />
                </div>
              )}

              <div className="sm:col-span-2 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-3.5 py-2 text-[11px] text-[var(--nv-text-muted)] space-y-1">
                <div>
                  实际请求端点：
                  <code className="ml-1.5 font-mono text-[var(--nv-primary)] break-all">
                    POST {genEndpoint || "（请先填写 API Base URL）"}
                  </code>
                </div>
                {activeImageProfile.api_format === "openai_images" && !isPipiNsfw && (
                  <div>
                    带参考图编辑：
                    <code className="ml-1.5 font-mono text-[var(--nv-primary)] break-all">
                      POST {editEndpoint || "（请先填写 API Base URL）"}
                    </code>
                    {isPipi && (
                      <span className="ml-2 text-[var(--nv-text-muted)]">
                        （最多 {isPipi2k ? 3 : 4} 张参考图；502/504 超时自动查询任务状态防重扣）
                      </span>
                    )}
                  </div>
                )}
                {isPipiNsfw && (
                  <div className="text-amber-600 dark:text-amber-400">
                    提示：当前为皮皮智绘 NSFW 模型（仅支持 1K 纯文生图），生成分镜时将自动省略参考图并仅使用文字外貌描述，避免触发 400 报错。
                  </div>
                )}
              </div>

              <label className="sm:col-span-2 space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  生图 API Key（{secretStorageLabel}；
                  {bootstrap?.secrets_status[activeImageProfile.secret_key_name]
                    ? "当前已保存，留空不修改"
                    : "尚未填写"}
                  ）
                </span>
                <input
                  type="password"
                  value={imageKey}
                  onChange={(e) => setImageKey(e.target.value)}
                  placeholder="AIza... / sk-..."
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">生图并发数（跨场景）</span>
                <input
                  type="number"
                  min={1}
                  max={8}
                  value={activeImageProfile.concurrency}
                  onChange={(e) =>
                    updateImageProfile({
                      concurrency: Math.max(1, Number(e.target.value) || 1),
                    })
                  }
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">单图超时（秒）</span>
                <input
                  type="number"
                  min={30}
                  max={1800}
                  value={activeImageProfile.timeout_sec}
                  onChange={(e) =>
                    updateImageProfile({
                      timeout_sec: Math.max(30, Math.min(1800, Number(e.target.value) || 120)),
                    })
                  }
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>
            </div>

            <button
              onClick={handleTestImage}
              disabled={busy}
              className="rounded-xl border border-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-[var(--nv-primary)] transition hover:bg-[var(--nv-primary)] hover:text-white disabled:opacity-50"
            >
              保存并测试生图连通性
            </button>
            {testMsg && <p className="text-xs text-[var(--nv-text-muted)]">{testMsg}</p>}
          </div>
          );
        })()}

        {tab === "fish" && (
          <div className="max-w-2xl space-y-4">
            <h2 className="text-base font-semibold">Fish Audio TTS 与免费模型护栏</h2>
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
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
              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  单句超时（秒，10~1800）
                </span>
                <input
                  type="number"
                  min={10}
                  max={1800}
                  value={fishTimeoutInput}
                  onChange={(e) => {
                    const raw = e.target.value;
                    setFishTimeoutInput(raw);
                    if (raw.trim() === "") return;
                    const parsed = Math.floor(Number(raw));
                    if (Number.isFinite(parsed) && parsed >= 10) {
                      setDraft({
                        ...draft,
                        fish: { ...draft.fish, timeout_sec: Math.min(1800, parsed) },
                      });
                    }
                  }}
                  onBlur={() => {
                    const parsed = Math.floor(Number(fishTimeoutInput));
                    const clamped =
                      Number.isFinite(parsed) && parsed >= 10 ? Math.min(1800, parsed) : 180;
                    setFishTimeoutInput(String(clamped));
                    if (clamped !== (draft.fish.timeout_sec ?? 180)) {
                      setDraft({
                        ...draft,
                        fish: { ...draft.fish, timeout_sec: clamped },
                      });
                    }
                  }}
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm"
                />
              </label>
              <label className="sm:col-span-3 space-y-1 text-xs">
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

            <div className="space-y-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-4">
              <div className="text-xs font-semibold">叫喊 / 呻吟 / 喘息发声表现力增强</div>
              <div className="flex items-center justify-between gap-4">
                <div className="space-y-0.5">
                  <div className="text-xs font-medium">高表现力发声动态增强（推荐开启）</div>
                  <div className="text-[11px] text-[var(--nv-text-muted)]">
                    对惨叫、呻吟、喘息片段自动提高采样温度、关闭文本规整、跳过角色平稳默认指令，并把短喊与紧邻同角色台词合并合成。
                  </div>
                </div>
                <UiSwitch
                  checked={draft.fish.expressive_vocalization_boost ?? true}
                  onCheckedChange={(checked) =>
                    setDraft({
                      ...draft,
                      fish: { ...draft.fish, expressive_vocalization_boost: checked },
                    })
                  }
                />
              </div>
              <div className="flex items-center justify-between gap-4 border-t border-[var(--nv-border)] pt-3">
                <div className="space-y-0.5">
                  <div className="text-xs font-medium">高张力发声片段按需路由至 Drama 3（付费演绎模型）</div>
                  <div className="text-[11px] text-[var(--nv-text-muted)]">
                    关闭时全书严格使用默认模型；开启后仅叫喊/呻吟类极少数片段自动切换至 drama-3 提升戏剧张力，其余片段不变。
                  </div>
                </div>
                <UiSwitch
                  checked={draft.fish.route_vocalization_to_drama ?? false}
                  onCheckedChange={(checked) =>
                    setDraft({
                      ...draft,
                      fish: { ...draft.fish, route_vocalization_to_drama: checked },
                    })
                  }
                />
              </div>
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
                    description: "自动读取系统代理（Windows 注册表 / 环境变量 HTTP_PROXY）",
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
              <label className="col-span-2 space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  生图 API 独立代理地址（选填，留空自动复用上方 LLM 代理）
                </span>
                <input
                  value={draft.proxy.image_proxy ?? ""}
                  onChange={(e) =>
                    setDraft({ ...draft, proxy: { ...draft.proxy, image_proxy: e.target.value } })
                  }
                  placeholder="留空则跟随 LLM 代理，如 http://127.0.0.1:7890"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm"
                />
              </label>
            </div>
          </div>
        )}

        {tab === "update" && (
          <div className="max-w-2xl space-y-6">
            <div className="space-y-3">
              <h2 className="text-base font-semibold">窗口与系统托盘行为</h2>
              <p className="text-xs text-[var(--nv-text-muted)]">
                隐藏到系统托盘后，LLM 批注、Fish 语音合成、母带导出与分镜生图队列会在后台持续运行；单击托盘图标可恢复窗口，右键托盘图标可彻底退出。
              </p>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3.5 text-sm">
                  <div>
                    <div className="font-medium">点击关闭按钮（×）隐藏到托盘</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      默认开启；关闭窗口不中断后台任务，需退出请右键托盘菜单
                    </div>
                  </div>
                  <UiSwitch
                    checked={draft.close_to_tray ?? true}
                    onCheckedChange={(checked) =>
                      setDraft({ ...draft, close_to_tray: checked })
                    }
                  />
                </div>
                <div className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-4 py-3.5 text-sm">
                  <div>
                    <div className="font-medium">点击最小化按钮（—）隐藏到托盘</div>
                    <div className="text-[11px] text-[var(--nv-text-muted)]">
                      开启后最小化时同时隐藏任务栏图标，仅保留右下角托盘图标
                    </div>
                  </div>
                  <UiSwitch
                    checked={draft.minimize_to_tray ?? false}
                    onCheckedChange={(checked) =>
                      setDraft({ ...draft, minimize_to_tray: checked })
                    }
                  />
                </div>
              </div>
              <div className="flex items-center gap-3">
                <button
                  type="button"
                  onClick={() =>
                    void api.hideToTray().catch((err) => notify("warning", String(err)))
                  }
                  className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3.5 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)]"
                >
                  立即最小化到托盘
                </button>
                <button
                  type="button"
                  onClick={() => void api.quitApp()}
                  className="inline-flex items-center gap-1.5 rounded-xl border border-red-500/35 px-3.5 py-1.5 text-xs font-medium text-red-500 hover:bg-red-500/10"
                >
                  彻底退出程序
                </button>
              </div>
            </div>

            <div className="border-t border-[var(--nv-border)] pt-5 space-y-4">
              <h2 className="text-base font-semibold">
                {isPortable && !isLinux ? "无损数据便携更新" : "软件版本检查与升级"}
              </h2>
            <p className="text-xs text-[var(--nv-text-muted)]">
              当前版本：v{bootstrap?.version ?? "2.0.0"} ·{" "}
              {isPortable && !isLinux ? (
                <>
                  更新过程严格保护并排除{" "}
                  <code className="rounded bg-[var(--nv-canvas)] px-1">data/</code>{" "}
                  目录，所有项目库、密钥与音频缓存 100% 保留。
                </>
              ) : isLinux ? (
                <>
                  Ubuntu (.deb) 安装模式 · 数据保存在{" "}
                  <code className="rounded bg-[var(--nv-canvas)] px-1">
                    {bootstrap?.data_dir ?? "~/.local/share/NovelVoice/data"}
                  </code>
                  ，下载新版 .deb 覆盖安装不会影响用户数据。
                </>
              ) : (
                <>
                  系统安装模式 · 数据保存在{" "}
                  <code className="rounded bg-[var(--nv-canvas)] px-1">
                    {bootstrap?.data_dir ?? "%LOCALAPPDATA%\\NovelVoice\\data"}
                  </code>
                  ，下载新版安装程序覆盖安装不会影响用户数据。
                </>
              )}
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
              {isPortable && !isLinux && (
                <button
                  onClick={handleImportUpdateZip}
                  disabled={busy}
                  className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-4 py-2 text-xs font-medium hover:border-[var(--nv-primary)]"
                >
                  <Upload className="h-3.5 w-3.5" />
                  导入本地 .zip 更新包
                </button>
              )}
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
                        {canAutoApplyUpdate
                          ? installingUpdate
                            ? "下载校验中..."
                            : "一键下载并无损更新"
                          : availableUpdate.download_url
                            ? isLinux
                              ? "下载新版 .deb 安装包"
                              : "下载新版安装程序"
                            : "前往 Release 页面"}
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
          </div>
        )}
      </div>
    </div>
  );
}
