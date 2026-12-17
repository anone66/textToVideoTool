import { useEffect, useState } from "react";
import { Layers, Play, Save, Search, ShieldCheck, Star, UserCheck, Users } from "lucide-react";
import { api } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { Character, FishVoiceModel, VoiceAssignment } from "@/types/models";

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
  const { activeProject, config, saveConfig, refreshActiveProject, playSingle, notify } =
    useAppStore();

  const [viewTab, setViewTab] = useState<"roles" | "pool">("roles");
  const [selectedId, setSelectedId] = useState<string>("narrator");
  const [searchTerm, setSearchTerm] = useState("");
  const [marketVoices, setMarketVoices] = useState<FishVoiceModel[]>([]);
  const [searching, setSearching] = useState(false);

  // 单角色绑定表单
  const [refIdInput, setRefIdInput] = useState("");
  const [voiceNameInput, setVoiceNameInput] = useState("");
  const [speedInput, setSpeedInput] = useState(1.0);
  const [dirInput, setDirInput] = useState("");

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
  }, [currentChar?.id, activeProject?.book.updated_at]);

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
      await refreshActiveProject();
      notify("success", `已保存「${currentChar.name}」的配音绑定`);
    } catch (err) {
      notify("error", `保存失败：${String(err)}`);
    }
  };

  const handleSaveVoicePool = async () => {
    if (!config) return;
    const elderList = parseIdList(elderPool);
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
          female_elder: elderList,
          child: parseIdList(childPool),
          system: parseIdList(systemPool),
        },
      },
    };
    await saveConfig(nextConfig);
    notify("success", "全局兜底音色池已保存，未单独绑定的角色将按性别年龄自动匹配兜底音色");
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

  const renderVoiceMarket = () => (
    <section className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h3 className="text-sm font-semibold">Fish Audio 中文音色市场</h3>
        <div className="flex items-center gap-2">
          <input
            value={searchTerm}
            onChange={(e) => setSearchTerm(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && handleSearchVoices()}
            placeholder="输入关键词（如：旁白、古风、御姐、少年）..."
            className="w-64 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-1.5 text-xs outline-none focus:border-[var(--nv-primary)]"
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
        {marketVoices.map((v) => (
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
                    playSingle({
                      id: v.id,
                      title: v.title,
                      subtitle: "Fish 音色试听",
                      path: v.sample_audio_url,
                    })
                  }
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--nv-border)] px-2.5 py-1 text-xs hover:border-[var(--nv-primary)]"
                >
                  <Play className="h-3 w-3" />
                  试听
                </button>
              )}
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
        ))}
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

        <div className="flex items-center gap-2 text-xs text-[var(--nv-text-muted)]">
          <ShieldCheck className="h-4 w-4 text-[var(--nv-primary)]" />
          <span>
            旁白兜底：{narratorVoiceId ? `${narratorVoiceId.slice(0, 10)}…` : "未设置"} · 通用兜底池：
            {parseIdList(defaultPool).length} 个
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
              <label className="space-y-1 text-xs">
                <span className="font-semibold text-[var(--nv-primary)]">
                  默认旁白音色（兼作最终兜底）
                </span>
                <input
                  value={narratorVoiceId}
                  onChange={(e) => setNarratorVoiceId(e.target.value)}
                  placeholder="32 位 reference_id 或 Fish 链接"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <label className="space-y-1 text-xs">
                <span className="font-semibold text-[var(--nv-primary)]">
                  通用兜底角色音色（性别未知 / 未命中分池时使用）
                </span>
                <input
                  value={defaultPool}
                  onChange={(e) => setDefaultPool(e.target.value)}
                  placeholder="多个 ID 用逗号分隔"
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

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
                return (
                  <button
                    key={c.id}
                    onClick={() => setSelectedId(c.id)}
                    className={`flex w-full items-center gap-3 rounded-xl px-3 py-2.5 text-left transition ${
                      active
                        ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                        : "hover:bg-[var(--nv-canvas)]"
                    }`}
                  >
                    <span
                      className="h-3 w-3 shrink-0 rounded-full"
                      style={{ backgroundColor: c.color_hex || "#3B5BDB" }}
                    />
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
                  </button>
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
                  <label className="space-y-1 text-xs">
                    <span className="font-medium text-[var(--nv-text-muted)]">
                      语速倍率：{speedInput.toFixed(2)}x
                    </span>
                    <input
                      type="range"
                      min={0.7}
                      max={1.4}
                      step={0.05}
                      value={speedInput}
                      onChange={(e) => setSpeedInput(Number(e.target.value))}
                      className="w-full accent-[var(--nv-primary)]"
                    />
                  </label>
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

            {renderVoiceMarket()}
          </div>
        </div>
      )}
    </div>
  );
}
