import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import {
  Image as ImageIcon,
  Layers,
  Loader2,
  Lock,
  Play,
  RefreshCw,
  Save,
  Search,
  ShieldCheck,
  Sparkles,
  Star,
  Unlock,
  Upload,
  UserCheck,
  Users,
  Volume2,
} from "lucide-react";
import { UiSlider } from "@/components/ui";
import { api, pickFile, toAssetUrl } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type {
  AuditionVoicePayload,
  Character,
  FishVoiceModel,
  VoiceAssignment,
} from "@/types/models";

function extractRefId(raw: string): string {
  const s = raw.trim();
  if (!s) return "";
  const urlMatch = s.match(/(?:modelId=|\/m\/)([0-9a-fA-F]{32})/);
  if (urlMatch) return urlMatch[1].toLowerCase();
  const hexMatch = s.match(/\b([0-9a-fA-F]{32})\b/);
  if (hexMatch) return hexMatch[1].toLowerCase();
  return s;
}

function parseIdList(csv: string): string[] {
  return csv
    .split(/[,，\n]+/)
    .map(extractRefId)
    .filter(Boolean);
}

export function RolesPage() {
  const { activeProject, bootstrap, config, saveConfig, refreshActiveProject, playSingle, notify } =
    useAppStore(
      useShallow((s) => ({
        activeProject: s.activeProject,
        bootstrap: s.bootstrap,
        config: s.config,
        saveConfig: s.saveConfig,
        refreshActiveProject: s.refreshActiveProject,
        playSingle: s.playSingle,
        notify: s.notify,
      }))
    );

  const activeFishModel =
    activeProject?.book.fish_model || config?.fish.model || "s3-pro-free";
  const activeFishModelInfo = bootstrap?.fish_models.find((m) => m.id === activeFishModel);
  const supportsCustomProsody =
    activeFishModelInfo?.supports_custom_prosody ??
    !(activeFishModelInfo?.is_free || activeFishModel.endsWith("-free"));

  const [viewTab, setViewTab] = useState<"roles" | "pool">("roles");
  const [selectedId, setSelectedId] = useState<string>("narrator");
  const [searchTerm, setSearchTerm] = useState("");
  const [marketVoices, setMarketVoices] = useState<FishVoiceModel[]>([]);
  const [searching, setSearching] = useState(false);
  const [previewText, setPreviewText] = useState("");
  const [auditioningKey, setAuditioningKey] = useState<string | null>(null);

  // 单角色绑定表单
  const [refIdInput, setRefIdInput] = useState("");
  const [voiceNameInput, setVoiceNameInput] = useState("");
  const [speedInput, setSpeedInput] = useState(1.0);
  const [dirInput, setDirInput] = useState("");
  const [appearanceInput, setAppearanceInput] = useState("");
  const [sheetBusyId, setSheetBusyId] = useState<string | null>(null);
  const [batchVisualBusy, setBatchVisualBusy] = useState(false);
  const [imgBust, setImgBust] = useState(0);

  // 全局兜底音色池表单
  const [narratorVoiceId, setNarratorVoiceId] = useState("");
  const [defaultPool, setDefaultPool] = useState("");
  const [maleYoungPool, setMaleYoungPool] = useState("");
  const [maleMiddlePool, setMaleMiddlePool] = useState("");
  const [femaleYoungPool, setFemaleYoungPool] = useState("");
  const [femaleMiddlePool, setFemaleMiddlePool] = useState("");
  const [elderPool, setElderPool] = useState("");
  const [childPool, setChildPool] = useState("");
  const [systemPool, setSystemPool] = useState("");

  useEffect(() => {
    const vp = config?.voice_pool;
    if (!vp) return;
    setNarratorVoiceId(vp.narrator_voice_id || "");
    setDefaultPool((vp.pools?.default ?? []).join(", "));
    setMaleYoungPool((vp.pools?.male_young ?? []).join(", "));
    setMaleMiddlePool((vp.pools?.male_middle ?? []).join(", "));
    setFemaleYoungPool((vp.pools?.female_young ?? []).join(", "));
    setFemaleMiddlePool((vp.pools?.female_middle ?? []).join(", "));
    setElderPool((vp.pools?.male_elder ?? []).join(", "));
    setChildPool((vp.pools?.child ?? []).join(", "));
    setSystemPool((vp.pools?.system ?? []).join(", "));
  }, [config]);

  const chars = activeProject?.characters ?? [];
  const assignments = activeProject?.voice_assignments ?? {};
  const lineCounts = activeProject?.character_line_counts ?? {};
  const currentChar: Character | undefined =
    chars.find((c) => c.id === selectedId) ?? chars[0];

  useEffect(() => {
    if (!currentChar) return;
    const va = assignments[currentChar.id];
    setRefIdInput(va?.reference_id ?? "");
    setVoiceNameInput(va?.voice_name ?? "");
    setSpeedInput(va?.speed ?? 1.0);
    setDirInput(va?.default_direction ?? "");
    setAppearanceInput(currentChar.appearance_prompt ?? "");
  }, [currentChar?.id, currentChar?.appearance_prompt, activeProject?.book.updated_at]);

  const handleSaveAssignment = async () => {
    if (!currentChar) return;
    const va: VoiceAssignment = {
      character_id: currentChar.id,
      reference_id: extractRefId(refIdInput),
      voice_name: voiceNameInput.trim(),
      speed: speedInput,
      volume_db: 0,
      default_direction: dirInput.trim(),
      is_auto_assigned: false,
    };
    try {
      await api.saveVoiceAssignment(va);
      if (appearanceInput.trim() !== (currentChar.appearance_prompt ?? "").trim()) {
        await api.saveCharacter({
          ...currentChar,
          appearance_prompt: appearanceInput.trim(),
        });
      }
      await refreshActiveProject();
      notify("success", `已保存「${currentChar.name}」的配音与外观设定`);
    } catch (err) {
      notify("error", `保存失败：${String(err)}`);
    }
  };

  const handleSaveAppearanceOnly = async () => {
    if (!currentChar) return;
    try {
      await api.saveCharacter({
        ...currentChar,
        appearance_prompt: appearanceInput.trim(),
      });
      await refreshActiveProject();
      notify("success", `已保存「${currentChar.name}」的外貌设定`);
    } catch (err) {
      notify("error", `保存外貌失败：${String(err)}`);
    }
  };

  const handleGenerateSheet = async (force: boolean) => {
    if (!currentChar) return;
    setSheetBusyId(currentChar.id);
    try {
      if (appearanceInput.trim() !== (currentChar.appearance_prompt ?? "").trim()) {
        await api.saveCharacter({
          ...currentChar,
          appearance_prompt: appearanceInput.trim(),
        });
      }
      await api.generateCharacterSheet(currentChar.id, force);
      setImgBust((v) => v + 1);
      await refreshActiveProject();
      notify("success", `已生成「${currentChar.name}」的固定角色定妆照`);
    } catch (err) {
      notify("error", `生成定妆照失败：${String(err)}`);
    } finally {
      setSheetBusyId(null);
    }
  };

  const handleUploadSheet = async () => {
    if (!currentChar) return;
    const picked = await pickFile([
      { name: "角色定妆照图片", extensions: ["png", "jpg", "jpeg", "webp"] },
    ]);
    if (!picked) return;
    setSheetBusyId(currentChar.id);
    try {
      await api.uploadCharacterRefImage(currentChar.id, picked);
      setImgBust((v) => v + 1);
      await refreshActiveProject();
      notify("success", `已上传并锁定「${currentChar.name}」的固定参考图`);
    } catch (err) {
      notify("error", `上传参考图失败：${String(err)}`);
    } finally {
      setSheetBusyId(null);
    }
  };

  const handleToggleLockSheet = async () => {
    if (!currentChar) return;
    try {
      await api.saveCharacter({
        ...currentChar,
        ref_image_locked: !currentChar.ref_image_locked,
      });
      await refreshActiveProject();
    } catch (err) {
      notify("error", `切换锁定状态失败：${String(err)}`);
    }
  };

  const handleExtractAppearances = async () => {
    setBatchVisualBusy(true);
    try {
      const count = await api.extractMissingAppearances();
      await refreshActiveProject();
      notify(
        "success",
        count > 0 ? `已为 ${count} 个角色自动补全外貌与服饰设定` : "所有具名角色均已有外貌设定"
      );
    } catch (err) {
      notify("error", `补全外貌设定失败：${String(err)}`);
    } finally {
      setBatchVisualBusy(false);
    }
  };

  const handleBatchSheets = async () => {
    setBatchVisualBusy(true);
    try {
      const res = await api.batchGenerateCharacterSheets(false);
      setImgBust((v) => v + 1);
      await refreshActiveProject();
      if (res.total === 0) {
        notify("info", "所有主要/配角均已有定妆照或已锁定");
      } else if (res.failed > 0) {
        notify(
          "warning",
          `批量生成定妆照完成：成功 ${res.succeeded}/${res.total}，失败 ${res.failed}`
        );
      } else {
        notify("success", `已批量生成 ${res.succeeded} 张角色固定定妆照`);
      }
    } catch (err) {
      notify("error", `批量生成定妆照失败：${String(err)}`);
    } finally {
      setBatchVisualBusy(false);
    }
  };

  const handleSaveVoicePool = async () => {
    if (!config) return;
    const elderList = parseIdList(elderPool);
    const existingFemaleElder = config.voice_pool.pools?.female_elder ?? [];
    const existingMaleElder = config.voice_pool.pools?.male_elder ?? [];
    // 若用户曾为 female_elder 单独配置过不同音色，保留独立项不被覆盖
    const preserveFemaleElder =
      existingFemaleElder.length > 0 &&
      existingFemaleElder.join(",") !== existingMaleElder.join(",");
    const nextConfig = {
      ...config,
      voice_pool: {
        ...config.voice_pool,
        narrator_voice_id: extractRefId(narratorVoiceId),
        pools: {
          ...config.voice_pool.pools,
          default: parseIdList(defaultPool),
          male_young: parseIdList(maleYoungPool),
          male_middle: parseIdList(maleMiddlePool),
          male_elder: elderList,
          female_young: parseIdList(femaleYoungPool),
          female_middle: parseIdList(femaleMiddlePool),
          female_elder: preserveFemaleElder ? existingFemaleElder : elderList,
          child: parseIdList(childPool),
          system: parseIdList(systemPool),
        },
      },
    };
    try {
      await saveConfig(nextConfig);
      notify("success", "全局兜底音色池已保存，未单独绑定的角色将按性别年龄自动匹配兜底音色");
    } catch {
      // saveConfig 内部已提示并回滚
    }
  };

  const appendToCsv = (current: string, id: string) => {
    const existing = parseIdList(current);
    if (existing.includes(id)) return current;
    return [...existing, id].join(", ");
  };

  const handleSearchVoices = async () => {
    setSearching(true);
    try {
      const list = await api.searchFishVoices({
        title: searchTerm,
        tag: "",
        language: "zh",
        pageNumber: 1,
      });
      setMarketVoices(list);
    } catch (err) {
      notify("error", `搜索 Fish 音色库失败：${String(err)}`);
    } finally {
      setSearching(false);
    }
  };

  const runAudition = async (busyKey: string, payload: AuditionVoicePayload) => {
    setAuditioningKey(busyKey);
    try {
      const res = await api.auditionVoice(payload);
      playSingle({
        id: `${busyKey}-${Date.now()}`,
        title: res.title,
        subtitle: res.subtitle,
        path: res.path,
      });
    } catch (err) {
      notify("error", `试听失败：${String(err)}`);
    } finally {
      setAuditioningKey(null);
    }
  };

  const handleAuditionCurrentChar = () => {
    if (!currentChar) return;
    void runAudition(`char:${currentChar.id}`, {
      mode: "tts",
      character_id: currentChar.id,
      reference_id: refIdInput.trim() || null,
      speed: speedInput,
      direction: dirInput.trim() || null,
      voice_name: voiceNameInput.trim() || currentChar.name,
      text: previewText.trim() || null,
    });
  };

  const handleAuditionCharRow = (ch: Character) => {
    const va = assignments[ch.id];
    void runAudition(`char:${ch.id}`, {
      mode: "tts",
      character_id: ch.id,
      reference_id: va?.reference_id || null,
      speed: va?.speed ?? 1.0,
      direction: va?.default_direction || null,
      voice_name: ch.name,
      text: previewText.trim() || null,
    });
  };

  const handleAuditionPoolField = (label: string, rawCsv: string) => {
    const firstId = parseIdList(rawCsv)[0];
    if (!firstId) {
      notify("warning", `请先在「${label}」填入至少一个音色 ID`);
      return;
    }
    void runAudition(`pool:${label}`, {
      mode: "tts",
      reference_id: firstId,
      voice_name: label,
      text: previewText.trim() || null,
    });
  };

  const renderVoiceMarket = () => (
    <section className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h3 className="text-sm font-semibold">Fish Audio 中文音色市场</h3>
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={previewText}
            onChange={(e) => setPreviewText(e.target.value)}
            placeholder="自定义试听台词（留空则使用默认句子）"
            className="w-60 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-1.5 text-xs outline-none focus:border-[var(--nv-primary)]"
          />
          <input
            value={searchTerm}
            onChange={(e) => setSearchTerm(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && handleSearchVoices()}
            placeholder="输入关键词（如：旁白、古风、御姐、少年）..."
            className="w-56 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-1.5 text-xs outline-none focus:border-[var(--nv-primary)]"
          />
          <button
            onClick={handleSearchVoices}
            disabled={searching}
            className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-3.5 py-1.5 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)] disabled:opacity-50"
          >
            <Search className="h-3.5 w-3.5" />
            {searching ? "检索中..." : "搜索音色"}
          </button>
        </div>
      </div>

      <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
        {marketVoices.map((v) => {
          const sampleBusy = auditioningKey === `sample:${v.id}`;
          const ttsBusy = auditioningKey === `tts:${v.id}`;
          return (
            <div
              key={v.id}
              className="flex flex-col justify-between rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-3.5"
            >
              <div>
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate text-sm font-semibold">{v.title}</span>
                  <span className="inline-flex items-center gap-1 text-[11px] text-[var(--nv-text-muted)]">
                    <Star className="h-3 w-3 text-amber-500" />
                    {v.like_count}
                  </span>
                </div>
                <p className="mt-1 line-clamp-2 text-xs text-[var(--nv-text-muted)]">
                  {v.description || v.author || v.id}
                </p>
              </div>
              <div className="mt-3 flex flex-wrap items-center justify-end gap-1.5">
                {v.sample_audio_url && (
                  <button
                    onClick={() =>
                      runAudition(`sample:${v.id}`, {
                        mode: "sample",
                        reference_id: v.id,
                        sample_url: v.sample_audio_url,
                        voice_name: v.title,
                      })
                    }
                    disabled={auditioningKey !== null}
                    title="通过代理下载并缓存 Fish 官方示例音频"
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--nv-border)] px-2.5 py-1 text-xs hover:border-[var(--nv-primary)] disabled:opacity-50"
                  >
                    {sampleBusy ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      <Play className="h-3 w-3" />
                    )}
                    {sampleBusy ? "加载中..." : "官方试听"}
                  </button>
                )}
                <button
                  onClick={() =>
                    runAudition(`tts:${v.id}`, {
                      mode: "tts",
                      reference_id: v.id,
                      voice_name: v.title,
                      text: previewText.trim() || null,
                    })
                  }
                  disabled={auditioningKey !== null}
                  title="用当前试听台词调用 Fish 实时合成试听（自动本地缓存）"
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--nv-border)] px-2.5 py-1 text-xs hover:border-[var(--nv-primary)] disabled:opacity-50"
                >
                  {ttsBusy ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    <Volume2 className="h-3 w-3" />
                  )}
                  {ttsBusy ? "合成中..." : "台词试听"}
                </button>
                {viewTab === "roles" ? (
                  <button
                    onClick={() => {
                      setRefIdInput(v.id);
                      setVoiceNameInput(v.title);
                      notify("info", `已填入音色「${v.title}」，点击“保存选角”生效`);
                    }}
                    className="inline-flex items-center gap-1 rounded-lg bg-[var(--nv-primary-soft)] px-2.5 py-1 text-xs font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white"
                  >
                    <UserCheck className="h-3 w-3" />
                    应用给当前角色
                  </button>
                ) : (
                  <>
                    <button
                      onClick={() => {
                        setNarratorVoiceId(v.id);
                        notify("info", `已设为默认旁白「${v.title}」，点击“保存兜底池”生效`);
                      }}
                      className="rounded-lg border border-[var(--nv-border)] px-2 py-1 text-[11px] hover:border-[var(--nv-primary)]"
                    >
                      +旁白
                    </button>
                    <button
                      onClick={() => {
                        setDefaultPool((prev) => appendToCsv(prev, v.id));
                        notify("info", `已加入通用兜底角色池`);
                      }}
                      className="rounded-lg border border-[var(--nv-border)] px-2 py-1 text-[11px] hover:border-[var(--nv-primary)]"
                    >
                      +通用兜底
                    </button>
                    <button
                      onClick={() => {
                        setMaleYoungPool((prev) => appendToCsv(prev, v.id));
                        notify("info", `已加入男声兜底池`);
                      }}
                      className="rounded-lg border border-[var(--nv-border)] px-2 py-1 text-[11px] hover:border-[var(--nv-primary)]"
                    >
                      +男声池
                    </button>
                    <button
                      onClick={() => {
                        setFemaleYoungPool((prev) => appendToCsv(prev, v.id));
                        notify("info", `已加入女声兜底池`);
                      }}
                      className="rounded-lg border border-[var(--nv-border)] px-2 py-1 text-[11px] hover:border-[var(--nv-primary)]"
                    >
                      +女声池
                    </button>
                  </>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* 顶部模式切换栏 */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--nv-border)] px-6 py-3.5">
        <div className="flex items-center gap-3">
          <h1 className="text-base font-semibold">角色圣经与配音选角</h1>
          <div className="flex items-center gap-1 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] p-0.5">
            <button
              onClick={() => setViewTab("roles")}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1 text-xs font-medium transition ${
                viewTab === "roles"
                  ? "bg-[var(--nv-surface)] text-[var(--nv-primary)] shadow-xs"
                  : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
              }`}
            >
              <Users className="h-3.5 w-3.5" />
              角色选角 ({chars.length})
            </button>
            <button
              onClick={() => setViewTab("pool")}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1 text-xs font-medium transition ${
                viewTab === "pool"
                  ? "bg-[var(--nv-surface)] text-[var(--nv-primary)] shadow-xs"
                  : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
              }`}
            >
              <Layers className="h-3.5 w-3.5" />
              全局兜底音色池
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 text-xs text-[var(--nv-text-muted)]">
          {viewTab === "roles" && activeProject && (
            <>
              <button
                onClick={handleExtractAppearances}
                disabled={batchVisualBusy}
                className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-border)] px-2.5 py-1.5 text-xs font-medium text-[var(--nv-text)] hover:border-[var(--nv-primary)] disabled:opacity-40"
              >
                {batchVisualBusy ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Sparkles className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
                )}
                补全缺失外貌
              </button>
              <button
                onClick={handleBatchSheets}
                disabled={batchVisualBusy}
                className="inline-flex items-center gap-1 rounded-xl bg-[var(--nv-primary-soft)] px-3 py-1.5 text-xs font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white disabled:opacity-40"
              >
                {batchVisualBusy ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <ImageIcon className="h-3.5 w-3.5" />
                )}
                批量生成主配角定妆照
              </button>
            </>
          )}
          <ShieldCheck className="h-4 w-4 text-[var(--nv-primary)]" />
          <span>
            旁白兜底：{narratorVoiceId ? `${narratorVoiceId.slice(0, 10)}…` : "未设置"}
          </span>
        </div>
      </div>

      {viewTab === "pool" ? (
        <div className="flex-1 overflow-y-auto p-6 space-y-6">
          <section className="rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-5 space-y-4">
            <div className="flex items-center justify-between gap-3">
              <div>
                <h2 className="text-base font-semibold">全局兜底角色音色池</h2>
                <p className="mt-0.5 text-xs text-[var(--nv-text-muted)]">
                  未单独绑定的龙套或新出场角色，会按「性别/年龄池 → 通用兜底角色音色 → 默认旁白音色」确定性固定分配，确保同一角色前后声线一致。多个 ID 用逗号分隔，支持直接粘贴 Fish 链接。
                </p>
              </div>
              <button
                onClick={handleSaveVoicePool}
                className="inline-flex shrink-0 items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white shadow-sm hover:bg-[var(--nv-primary-hover)]"
              >
                <Save className="h-3.5 w-3.5" />
                保存兜底池
              </button>
            </div>

            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <div className="space-y-1 text-xs">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[var(--nv-primary)]">
                    默认旁白音色（兼作最终兜底）
                  </span>
                  <button
                    type="button"
                    onClick={() => handleAuditionPoolField("默认旁白音色", narratorVoiceId)}
                    disabled={auditioningKey !== null}
                    className="inline-flex items-center gap-1 rounded-md border border-[var(--nv-border)] px-2 py-0.5 text-[11px] text-[var(--nv-primary)] hover:border-[var(--nv-primary)] disabled:opacity-50"
                  >
                    {auditioningKey === "pool:默认旁白音色" ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      <Play className="h-3 w-3" />
                    )}
                    试听
                  </button>
                </div>
                <input
                  value={narratorVoiceId}
                  onChange={(e) => setNarratorVoiceId(e.target.value)}
                  placeholder="32 位 reference_id 或 Fish 链接"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </div>

              <div className="space-y-1 text-xs">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[var(--nv-primary)]">
                    通用兜底角色音色（性别未知 / 未命中分池时使用）
                  </span>
                  <button
                    type="button"
                    onClick={() => handleAuditionPoolField("通用兜底角色音色", defaultPool)}
                    disabled={auditioningKey !== null}
                    className="inline-flex items-center gap-1 rounded-md border border-[var(--nv-border)] px-2 py-0.5 text-[11px] text-[var(--nv-primary)] hover:border-[var(--nv-primary)] disabled:opacity-50"
                  >
                    {auditioningKey === "pool:通用兜底角色音色" ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      <Play className="h-3 w-3" />
                    )}
                    试听
                  </button>
                </div>
                <input
                  value={defaultPool}
                  onChange={(e) => setDefaultPool(e.target.value)}
                  placeholder="多个 ID 用逗号分隔"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </div>

              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">青年男声兜底池</span>
                <input
                  value={maleYoungPool}
                  onChange={(e) => setMaleYoungPool(e.target.value)}
                  placeholder="逗号分隔多个男声 ID"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">青年女声兜底池</span>
                <input
                  value={femaleYoungPool}
                  onChange={(e) => setFemaleYoungPool(e.target.value)}
                  placeholder="逗号分隔多个女声 ID"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">中年男声兜底池</span>
                <input
                  value={maleMiddlePool}
                  onChange={(e) => setMaleMiddlePool(e.target.value)}
                  placeholder="留空时回退至青年男声池"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">中年女声兜底池</span>
                <input
                  value={femaleMiddlePool}
                  onChange={(e) => setFemaleMiddlePool(e.target.value)}
                  placeholder="留空时回退至青年女声池"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">长者兜底池（中老年）</span>
                <input
                  value={elderPool}
                  onChange={(e) => setElderPool(e.target.value)}
                  placeholder="逗号分隔长者音色 ID"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <div className="grid grid-cols-2 gap-3">
                <label className="space-y-1 text-xs">
                  <span className="font-medium text-[var(--nv-text-muted)]">儿童兜底池</span>
                  <input
                    value={childPool}
                    onChange={(e) => setChildPool(e.target.value)}
                    placeholder="选填"
                    className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                  />
                </label>
                <label className="space-y-1 text-xs">
                  <span className="font-medium text-[var(--nv-text-muted)]">系统提示音池</span>
                  <input
                    value={systemPool}
                    onChange={(e) => setSystemPool(e.target.value)}
                    placeholder="选填"
                    className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                  />
                </label>
              </div>
            </div>
          </section>

          {renderVoiceMarket()}
        </div>
      ) : !activeProject ? (
        <div className="flex flex-1 items-center justify-center text-sm text-[var(--nv-text-muted)]">
          请先打开一个小说项目查看角色表（可先切换到上方「全局兜底音色池」配置通用兜底音色）。
        </div>
      ) : (
        <div className="grid min-h-0 flex-1 grid-cols-[310px_1fr] divide-x divide-[var(--nv-border)] overflow-hidden">
          {/* 左侧角色列表 */}
          <div className="flex flex-col overflow-hidden">
            <div className="flex-1 overflow-y-auto p-2.5 space-y-1">
              {chars.map((c) => {
                const va = assignments[c.id];
                const active = currentChar?.id === c.id;
                const rowBusy = auditioningKey === `char:${c.id}`;
                return (
                  <div
                    key={c.id}
                    onClick={() => setSelectedId(c.id)}
                    role="button"
                    tabIndex={0}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") setSelectedId(c.id);
                    }}
                    className={`flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-3 py-2.5 text-left transition ${
                      active
                        ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                        : "hover:bg-[var(--nv-canvas)]"
                    }`}
                  >
                    {c.ref_image_path && !c.is_special ? (
                      <img
                        src={toAssetUrl(c.ref_image_path, imgBust)}
                        alt={c.name}
                        className="h-8 w-8 shrink-0 rounded-lg object-cover border border-[var(--nv-border)]"
                      />
                    ) : (
                      <span
                        className="h-3 w-3 shrink-0 rounded-full"
                        style={{ backgroundColor: c.color_hex || "#3B5BDB" }}
                      />
                    )}
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate text-sm font-medium">{c.name}</span>
                        <span className="text-[11px] tabular-nums text-[var(--nv-text-muted)]">
                          {lineCounts[c.id] ?? 0} 句
                        </span>
                      </div>
                      <div className="truncate text-[11px] text-[var(--nv-text-muted)]">
                        {va?.reference_id
                          ? `已绑：${va.voice_name || va.reference_id.slice(0, 10)}`
                          : "未绑定（自动走兜底音色池）"}
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        handleAuditionCharRow(c);
                      }}
                      disabled={auditioningKey !== null}
                      title={`试听角色「${c.name}」的当前配音`}
                      className="shrink-0 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] p-1.5 text-[var(--nv-text-muted)] transition hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)] disabled:opacity-40"
                    >
                      {rowBusy ? (
                        <Loader2 className="h-3 w-3 animate-spin text-[var(--nv-primary)]" />
                      ) : (
                        <Play className="h-3 w-3" />
                      )}
                    </button>
                  </div>
                );
              })}
            </div>
          </div>

          {/* 右侧音色绑定 & 在线音色库 */}
          <div className="flex flex-col overflow-y-auto p-6 space-y-6">
            {currentChar && (
              <section className="rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-5 space-y-4">
                <div className="flex items-center justify-between">
                  <div className="flex items-center gap-3">
                    <div
                      className="flex h-10 w-10 items-center justify-center rounded-xl text-white font-semibold"
                      style={{ backgroundColor: currentChar.color_hex || "#3B5BDB" }}
                    >
                      {currentChar.name.slice(0, 1)}
                    </div>
                    <div>
                      <h3 className="text-base font-semibold">{currentChar.name}</h3>
                      <p className="text-xs text-[var(--nv-text-muted)]">
                        {currentChar.gender} · {currentChar.age_group}
                        {currentChar.speech_style ? ` · ${currentChar.speech_style}` : ""}
                      </p>
                    </div>
                  </div>
                  <div className="flex items-center gap-2">
                    <button
                      onClick={handleAuditionCurrentChar}
                      disabled={auditioningKey !== null}
                      title="按当前填入的音色、语速和演绎基调即时合成试听（留空音色则试听兜底池匹配音色）"
                      className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary-soft)] px-3.5 py-2 text-xs font-medium text-[var(--nv-primary)] transition hover:bg-[var(--nv-primary)] hover:text-white disabled:opacity-50"
                    >
                      {auditioningKey === `char:${currentChar.id}` ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <Play className="h-3.5 w-3.5" />
                      )}
                      {auditioningKey === `char:${currentChar.id}` ? "合成试听中..." : "试听角色"}
                    </button>
                    <button
                      onClick={() => setViewTab("pool")}
                      className="rounded-xl border border-[var(--nv-border)] px-3 py-2 text-xs font-medium text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)]"
                    >
                      配置兜底音色池
                    </button>
                    <button
                      onClick={handleSaveAssignment}
                      className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)]"
                    >
                      <Save className="h-3.5 w-3.5" />
                      保存选角
                    </button>
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-4">
                  <label className="space-y-1 text-xs">
                    <span className="font-medium text-[var(--nv-text-muted)]">
                      Fish Audio reference_id（留空则自动使用兜底音色池）
                    </span>
                    <input
                      value={refIdInput}
                      onChange={(e) => setRefIdInput(e.target.value)}
                      placeholder="32 位模型 ID 或 fish.audio 链接"
                      className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                    />
                  </label>
                  <label className="space-y-1 text-xs">
                    <span className="font-medium text-[var(--nv-text-muted)]">音色备注名</span>
                    <input
                      value={voiceNameInput}
                      onChange={(e) => setVoiceNameInput(e.target.value)}
                      placeholder="例如：沉稳磁性男播音"
                      className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                    />
                  </label>
                </div>

                <div className="grid grid-cols-2 gap-4">
                  <div className="space-y-1.5 text-xs">
                    <div className="flex items-center justify-between font-medium text-[var(--nv-text-muted)]">
                      <span>语速倍率</span>
                      <span className="rounded-md bg-[var(--nv-surface)] px-2 py-0.5 font-mono text-[11px] font-semibold text-[var(--nv-primary)]">
                        {speedInput.toFixed(2)}x
                      </span>
                    </div>
                    <div className="pt-1.5">
                      <UiSlider
                        min={0.7}
                        max={1.4}
                        step={0.05}
                        value={speedInput}
                        onValueChange={setSpeedInput}
                      />
                    </div>
                    {!supportsCustomProsody && (
                      <p className="text-[11px] leading-relaxed text-[var(--nv-text-muted)]">
                        当前模型 <span className="font-mono">{activeFishModel}</span>{" "}
                        不支持自定义语速，合成时将自动使用默认 1.00x（切换付费模型后生效）。
                      </p>
                    )}
                  </div>
                  <label className="space-y-1 text-xs">
                    <span className="font-medium text-[var(--nv-text-muted)]">
                      默认中文演绎基调（选填）
                    </span>
                    <input
                      value={dirInput}
                      onChange={(e) => setDirInput(e.target.value)}
                      placeholder="例如：低沉克制 / 清脆灵动"
                      className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                    />
                  </label>
                </div>
              </section>
            )}

            {currentChar && !currentChar.is_special && (
              <section className="rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-5 space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2">
                    <ImageIcon className="h-4 w-4 text-[var(--nv-primary)]" />
                    <h3 className="text-sm font-semibold">
                      固定角色参考图（
                      {(activeProject?.book.character_sheet_mode || "body_base") === "body_base"
                        ? "全身素体体态参考 · 便于自由换装"
                        : "标准着装定妆照"}
                      ）
                    </h3>
                    {activeProject && (
                      <button
                        type="button"
                        onClick={async () => {
                          const nextMode =
                            (activeProject.book.character_sheet_mode || "body_base") === "body_base"
                              ? "costumed"
                              : "body_base";
                          await api.updateBook({
                            ...activeProject.book,
                            character_sheet_mode: nextMode,
                          });
                          await refreshActiveProject();
                          notify(
                            "info",
                            nextMode === "body_base"
                              ? "已切换为「全身素体体态参考」模式（突出身材体态与相貌，分镜按剧情换装）"
                              : "已切换为「标准着装定妆照」模式"
                          );
                        }}
                        className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2 py-0.5 text-[11px] text-[var(--nv-primary)] hover:border-[var(--nv-primary)]"
                      >
                        切换为
                        {(activeProject.book.character_sheet_mode || "body_base") === "body_base"
                          ? "着装定妆"
                          : "素体体态"}
                      </button>
                    )}
                    {currentChar.ref_image_locked && (
                      <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-semibold text-amber-600">
                        已锁定
                      </span>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      onClick={() => handleGenerateSheet(Boolean(currentChar.ref_image_path))}
                      disabled={sheetBusyId !== null}
                      className="inline-flex items-center gap-1 rounded-xl bg-[var(--nv-primary)] px-3 py-1.5 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)] disabled:opacity-50"
                    >
                      {sheetBusyId === currentChar.id ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <RefreshCw className="h-3.5 w-3.5" />
                      )}
                      {currentChar.ref_image_path ? "重绘定妆照" : "生成定妆照"}
                    </button>
                    <button
                      onClick={handleUploadSheet}
                      disabled={sheetBusyId !== null}
                      className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-border)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)] disabled:opacity-50"
                    >
                      <Upload className="h-3.5 w-3.5" />
                      上传本地图
                    </button>
                    {currentChar.ref_image_path && (
                      <button
                        onClick={handleToggleLockSheet}
                        className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-border)] px-2.5 py-1.5 text-xs font-medium text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)] hover:text-[var(--nv-text)]"
                      >
                        {currentChar.ref_image_locked ? (
                          <>
                            <Unlock className="h-3.5 w-3.5" />
                            解锁
                          </>
                        ) : (
                          <>
                            <Lock className="h-3.5 w-3.5" />
                            锁定
                          </>
                        )}
                      </button>
                    )}
                  </div>
                </div>

                <div className="grid grid-cols-1 gap-4 md:grid-cols-[156px_1fr]">
                  <div className="flex h-48 w-full items-center justify-center overflow-hidden rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)]">
                    {currentChar.ref_image_path ? (
                      <img
                        src={toAssetUrl(currentChar.ref_image_path, imgBust)}
                        alt={`${currentChar.name} 定妆照`}
                        className="h-full w-full object-cover"
                      />
                    ) : (
                      <div className="flex flex-col items-center gap-1.5 px-3 text-center text-[11px] text-[var(--nv-text-muted)]">
                        <ImageIcon className="h-6 w-6 opacity-40" />
                        <span>尚未设置固定参考图</span>
                      </div>
                    )}
                  </div>

                  <div className="flex flex-col justify-between space-y-2">
                    <label className="space-y-1 text-xs">
                      <span className="font-medium text-[var(--nv-text-muted)]">
                        体型体态与永久外貌设定（用于生成全身素体参考图与多镜头锁脸：建议写清身高比例、体型胖瘦、肤色、五官相貌与发型发色）
                      </span>
                      <textarea
                        rows={4}
                        value={appearanceInput}
                        onChange={(e) => setAppearanceInput(e.target.value)}
                        placeholder="例如：身高约182cm，身形清瘦挺拔、肩宽腰窄，肤色偏白，剑眉星目、鼻梁高挺，乌黑长发高束，眼神沉静锐利..."
                        className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-xs leading-relaxed outline-none focus:border-[var(--nv-primary)]"
                      />
                    </label>
                    <div className="flex items-center justify-between gap-2">
                      <div className="text-[11px] text-[var(--nv-danger)] truncate">
                        {currentChar.ref_image_error
                          ? `上次生成失败：${currentChar.ref_image_error}`
                          : ""}
                      </div>
                      <button
                        onClick={handleSaveAppearanceOnly}
                        className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--nv-border)] px-3 py-1 text-xs font-medium hover:border-[var(--nv-primary)]"
                      >
                        <Save className="h-3 w-3" />
                        仅保存外貌
                      </button>
                    </div>
                  </div>
                </div>
              </section>
            )}

            {renderVoiceMarket()}
          </div>
        </div>
      )}
    </div>
  );
}
