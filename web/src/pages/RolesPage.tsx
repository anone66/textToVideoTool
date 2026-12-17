import { useState } from "react";
import { Play, Save, Search, Star, UserCheck } from "lucide-react";
import { api } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { Character, FishVoiceModel, VoiceAssignment } from "@/types/models";

export function RolesPage() {
  const { activeProject, refreshActiveProject, playSingle, notify } = useAppStore();
  const [selectedId, setSelectedId] = useState<string>("narrator");
  const [searchTerm, setSearchTerm] = useState("");
  const [marketVoices, setMarketVoices] = useState<FishVoiceModel[]>([]);
  const [searching, setSearching] = useState(false);

  const [refIdInput, setRefIdInput] = useState("");
  const [voiceNameInput, setVoiceNameInput] = useState("");
  const [speedInput, setSpeedInput] = useState(1.0);
  const [dirInput, setDirInput] = useState("");

  if (!activeProject) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
        请先打开一个小说项目查看角色表与配音方案。
      </div>
    );
  }

  const chars = activeProject.characters;
  const assignments = activeProject.voice_assignments;
  const lineCounts = activeProject.character_line_counts;
  const currentChar: Character | undefined =
    chars.find((c) => c.id === selectedId) ?? chars[0];

  const selectCharacter = (c: Character) => {
    setSelectedId(c.id);
    const va = assignments[c.id];
    setRefIdInput(va?.reference_id ?? "");
    setVoiceNameInput(va?.voice_name ?? "");
    setSpeedInput(va?.speed ?? 1.0);
    setDirInput(va?.default_direction ?? "");
  };

  const handleSaveAssignment = async () => {
    if (!currentChar) return;
    const va: VoiceAssignment = {
      character_id: currentChar.id,
      reference_id: refIdInput.trim(),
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

  return (
    <div className="grid h-full grid-cols-[320px_1fr] divide-x divide-[var(--nv-border)] overflow-hidden">
      {/* 左侧角色列表 */}
      <div className="flex flex-col overflow-hidden">
        <div className="border-b border-[var(--nv-border)] px-5 py-4">
          <h2 className="text-base font-semibold">角色圣经 ({chars.length})</h2>
          <p className="mt-0.5 text-xs text-[var(--nv-text-muted)]">
            按角色独立绑定音色、语速与默认表演基调
          </p>
        </div>
        <div className="flex-1 overflow-y-auto p-2.5 space-y-1">
          {chars.map((c) => {
            const va = assignments[c.id];
            const active = currentChar?.id === c.id;
            return (
              <button
                key={c.id}
                onClick={() => selectCharacter(c)}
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
                      : "未绑定（将使用兜底音色池）"}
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
              <button
                onClick={handleSaveAssignment}
                className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)]"
              >
                <Save className="h-3.5 w-3.5" />
                保存选角
              </button>
            </div>

            <div className="grid grid-cols-2 gap-4">
              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  Fish Audio reference_id（支持直接粘贴模型链接）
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

        {/* Fish 在线中文音色库检索 */}
        <section className="space-y-3">
          <div className="flex items-center justify-between gap-3">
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
                <div className="mt-3 flex items-center justify-end gap-2">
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
                </div>
              </div>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
}
