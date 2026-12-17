import { Music, Play, Plus, Trash2, Volume2 } from "lucide-react";
import { api, pickFile } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { BgmMode } from "@/types/models";

export function BgmPage() {
  const {
    bgmTracks,
    setBgmTracks,
    activeProject,
    refreshActiveProject,
    playSingle,
    notify,
  } = useAppStore();

  const handleImport = async () => {
    const picked = await pickFile([
      { name: "背景音乐音频", extensions: ["mp3", "wav", "flac", "ogg", "m4a", "aac"] },
    ]);
    if (!picked) return;
    try {
      const track = await api.importBgmFile(picked);
      setBgmTracks([...bgmTracks, track]);
      notify("success", `已导入背景音乐「${track.name}」`);
    } catch (err) {
      notify("error", `导入失败：${String(err)}`);
    }
  };

  const handleDelete = async (id: string) => {
    const next = bgmTracks.filter((t) => t.id !== id);
    try {
      await api.saveBgmTracks(next);
      setBgmTracks(next);
      notify("success", "已从曲库移除");
    } catch (err) {
      notify("error", `保存失败：${String(err)}`);
    }
  };

  const updateProjectBgm = async (patch: {
    bgm_mode?: BgmMode;
    default_bgm_id?: string;
    bgm_volume_db?: number;
  }) => {
    if (!activeProject) return;
    try {
      await api.updateBook({ ...activeProject.book, ...patch });
      await refreshActiveProject();
      notify("success", "已更新当前项目背景音乐混音配置");
    } catch (err) {
      notify("error", `保存失败：${String(err)}`);
    }
  };

  return (
    <div className="flex h-full flex-col overflow-y-auto p-6 space-y-6">
      <div className="flex items-center justify-between border-b border-[var(--nv-border)] pb-4">
        <div>
          <h1 className="text-lg font-semibold">背景音乐与智能闪避混音</h1>
          <p className="mt-0.5 text-xs text-[var(--nv-text-muted)]">
            支持 MP3 / WAV / FLAC / OGG / M4A 本地导入，纯 Rust 引擎自动循环铺底并在人声开口时平滑自动闪避
          </p>
        </div>
        <button
          onClick={handleImport}
          className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)]"
        >
          <Plus className="h-4 w-4" />
          导入本地音乐
        </button>
      </div>

      {activeProject && (
        <section className="grid grid-cols-1 gap-4 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-5 md:grid-cols-3">
          <label className="space-y-1.5 text-xs">
            <span className="font-medium text-[var(--nv-text-muted)]">当前项目 BGM 模式</span>
            <select
              value={activeProject.book.bgm_mode}
              onChange={(e) => updateProjectBgm({ bgm_mode: e.target.value as BgmMode })}
              className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none"
            >
              <option value="off">关闭（纯人声）</option>
              <option value="fixed">整章固定铺底（推荐）</option>
            </select>
          </label>
          <label className="space-y-1.5 text-xs">
            <span className="font-medium text-[var(--nv-text-muted)]">默认铺底曲目</span>
            <select
              value={activeProject.book.default_bgm_id}
              onChange={(e) => updateProjectBgm({ default_bgm_id: e.target.value })}
              className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-sm outline-none"
            >
              <option value="">未选择曲目</option>
              {bgmTracks.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.name} ({Math.round(t.duration_sec)}s)
                </option>
              ))}
            </select>
          </label>
          <label className="space-y-1.5 text-xs">
            <span className="font-medium text-[var(--nv-text-muted)]">
              铺底基准音量：{activeProject.book.bgm_volume_db.toFixed(1)} dB
            </span>
            <input
              type="range"
              min={-30}
              max={-6}
              step={0.5}
              value={activeProject.book.bgm_volume_db}
              onChange={(e) => updateProjectBgm({ bgm_volume_db: Number(e.target.value) })}
              className="mt-2 w-full accent-[var(--nv-primary)]"
            />
          </label>
        </section>
      )}

      <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3">
        {bgmTracks.length === 0 ? (
          <div className="col-span-full flex flex-col items-center justify-center rounded-2xl border border-dashed border-[var(--nv-border)] py-14 text-sm text-[var(--nv-text-muted)]">
            <Music className="mb-2 h-8 w-8 opacity-40" />
            本地曲库为空，点击右上角导入背景音乐
          </div>
        ) : (
          bgmTracks.map((t) => (
            <div
              key={t.id}
              className="flex items-center justify-between gap-3 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-4"
            >
              <div className="flex min-w-0 items-center gap-3">
                <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]">
                  <Volume2 className="h-5 w-5" />
                </div>
                <div className="min-w-0">
                  <div className="truncate text-sm font-semibold">{t.name}</div>
                  <div className="text-xs text-[var(--nv-text-muted)]">
                    时长 {Math.round(t.duration_sec)} 秒
                  </div>
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  onClick={() =>
                    playSingle({
                      id: t.id,
                      title: t.name,
                      subtitle: "本地背景音乐试听",
                      path: t.file_path,
                    })
                  }
                  className="rounded-lg bg-[var(--nv-primary-soft)] p-2 text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white"
                  title="试听"
                >
                  <Play className="h-3.5 w-3.5" />
                </button>
                <button
                  onClick={() => handleDelete(t.id)}
                  className="rounded-lg p-2 text-[var(--nv-text-muted)] hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-danger)]"
                  title="删除"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
