import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { CheckCircle2, Eye, Play, Sparkles, Volume2 } from "lucide-react";
import { api } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { Segment } from "@/types/models";

export function ReviewPage() {
  const {
    activeProject,
    reviewChapterId,
    openReviewChapter,
    playSingle,
    refreshActiveProject,
    bootstrap,
    notify,
  } = useAppStore();

  const [segments, setSegments] = useState<Segment[]>([]);
  const [loading, setLoading] = useState(false);
  const [synthBusyId, setSynthBusyId] = useState<string | null>(null);
  const [previewMap, setPreviewMap] = useState<Record<string, string>>({});
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const chapters = activeProject?.chapters ?? [];
  const characters = activeProject?.characters ?? [];
  const charById = new Map(characters.map((c) => [c.id, c]));
  const emotions = bootstrap?.fish_tags?.emotions ?? [];

  useEffect(() => {
    if (!reviewChapterId) return;
    setLoading(true);
    api
      .getChapterReviewData(reviewChapterId)
      .then((data) => {
        setSegments(data.segments);
        setPreviewMap({});
      })
      .catch((err) => notify("error", `加载审校数据失败：${String(err)}`))
      .finally(() => setLoading(false));
  }, [reviewChapterId]);

  const rowVirtualizer = useVirtualizer({
    count: segments.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 136,
    overscan: 8,
  });

  if (!activeProject) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
        请先打开项目并选择章节进入剧本审校。
      </div>
    );
  }

  const patchSegment = async (seg: Segment, patch: Partial<Segment>) => {
    const next: Segment = { ...seg, ...patch, edited_by_user: true };
    setSegments((prev) => prev.map((s) => (s.id === seg.id ? next : s)));
    try {
      await api.updateSegment(next);
    } catch (err) {
      notify("error", `保存片段修改失败：${String(err)}`);
    }
  };

  const handlePreviewFish = async (seg: Segment) => {
    try {
      const payload = await api.previewRenderedSegment(seg);
      setPreviewMap((m) => ({
        ...m,
        [seg.id]: payload.is_speakable ? payload.text : "（本句无可朗读内容）",
      }));
    } catch (err) {
      notify("error", `预览失败：${String(err)}`);
    }
  };

  const handleTrySpeak = async (seg: Segment) => {
    setSynthBusyId(seg.id);
    try {
      const audioPath = await api.synthesizeSingleSegment(seg);
      const speakerName = charById.get(seg.speaker_id)?.name ?? seg.speaker_id;
      playSingle({
        id: seg.id,
        title: `${speakerName}：${seg.raw_text.slice(0, 24)}`,
        subtitle: "单句即时试听",
        path: audioPath,
      });
    } catch (err) {
      notify("error", `单句合成试听失败：${String(err)}`);
    } finally {
      setSynthBusyId(null);
    }
  };

  const handleMarkReviewed = async () => {
    if (!reviewChapterId) return;
    try {
      await api.markChapterReviewed(reviewChapterId);
      await refreshActiveProject();
      notify("success", "本章已标记为「已审校」，可进入合成队列生成音频");
    } catch (err) {
      notify("error", `标记失败：${String(err)}`);
    }
  };

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* 顶栏 */}
      <div className="flex items-center justify-between gap-3 border-b border-[var(--nv-border)] px-6 py-3.5">
        <div className="flex items-center gap-3">
          <h1 className="text-base font-semibold">虚拟滚动剧本审校</h1>
          <select
            value={reviewChapterId ?? ""}
            onChange={(e) => openReviewChapter(e.target.value)}
            className="max-w-xs rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-1.5 text-xs outline-none"
          >
            {chapters.map((c) => (
              <option key={c.id} value={c.id}>
                #{String(c.chapter_index).padStart(3, "0")} {c.title}
              </option>
            ))}
          </select>
          <span className="text-xs text-[var(--nv-text-muted)]">
            共 {segments.length} 个片段
          </span>
        </div>

        <button
          onClick={handleMarkReviewed}
          disabled={!reviewChapterId}
          className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)] disabled:opacity-40"
        >
          <CheckCircle2 className="h-3.5 w-3.5" />
          确认本章审校完成
        </button>
      </div>

      {/* 虚拟滚动剧本流 */}
      {loading ? (
        <div className="flex flex-1 items-center justify-center text-sm text-[var(--nv-text-muted)]">
          正在加载章节剧本...
        </div>
      ) : segments.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 text-sm text-[var(--nv-text-muted)]">
          <Sparkles className="h-6 w-6 text-[var(--nv-primary)]" />
          本章尚未执行标注切分，请先在「章节管理」中运行标注。
        </div>
      ) : (
        <div ref={scrollRef} className="flex-1 overflow-y-auto px-6 py-4">
          <div
            style={{
              height: `${rowVirtualizer.getTotalSize()}px`,
              width: "100%",
              position: "relative",
            }}
          >
            {rowVirtualizer.getVirtualItems().map((vRow) => {
              const seg = segments[vRow.index];
              const speaker = charById.get(seg.speaker_id);
              const barColor = speaker?.color_hex ?? "#64748b";
              const isBusy = synthBusyId === seg.id;

              return (
                <div
                  key={seg.id}
                  data-index={vRow.index}
                  ref={rowVirtualizer.measureElement}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    transform: `translateY(${vRow.start}px)`,
                  }}
                  className="pb-2.5"
                >
                  <div className="flex overflow-hidden rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] transition hover:border-[var(--nv-primary)]/50">
                    <div className="w-1.5 shrink-0" style={{ backgroundColor: barColor }} />
                    <div className="flex-1 space-y-2 p-3.5">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-mono text-[11px] text-[var(--nv-text-muted)]">
                          #{seg.seq_order}
                        </span>
                        <select
                          value={seg.speaker_id}
                          onChange={(e) => patchSegment(seg, { speaker_id: e.target.value })}
                          className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2 py-1 text-xs font-medium outline-none"
                        >
                          {characters.map((c) => (
                            <option key={c.id} value={c.id}>
                              {c.name}
                            </option>
                          ))}
                        </select>
                        <select
                          value={seg.emotion}
                          onChange={(e) => patchSegment(seg, { emotion: e.target.value })}
                          className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2 py-1 text-xs outline-none"
                        >
                          <option value="">自然语气</option>
                          {emotions.map((em) => (
                            <option key={em} value={em}>
                              [{em}]
                            </option>
                          ))}
                        </select>
                        <input
                          defaultValue={seg.direction}
                          onBlur={(e) => {
                            if (e.target.value !== seg.direction) {
                              patchSegment(seg, { direction: e.target.value });
                            }
                          }}
                          placeholder="中文演绎指令（如：压低声音冷笑）"
                          className="w-48 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1 text-xs outline-none focus:border-[var(--nv-primary)]"
                        />
                        <label className="flex items-center gap-1 text-[11px] text-[var(--nv-text-muted)]">
                          停顿
                          <input
                            type="number"
                            defaultValue={seg.pause_after_ms}
                            step={50}
                            min={0}
                            max={3000}
                            onBlur={(e) =>
                              patchSegment(seg, { pause_after_ms: Number(e.target.value) || 0 })
                            }
                            className="w-16 rounded-md border border-[var(--nv-border)] bg-[var(--nv-surface)] px-1.5 py-0.5 text-xs tabular-nums"
                          />
                          ms
                        </label>

                        <div className="ml-auto flex items-center gap-1.5">
                          <button
                            onClick={() => handlePreviewFish(seg)}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--nv-border)] px-2 py-1 text-[11px] text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                          >
                            <Eye className="h-3 w-3" />
                            渲染预览
                          </button>
                          <button
                            onClick={() => handleTrySpeak(seg)}
                            disabled={isBusy}
                            className="inline-flex items-center gap-1 rounded-lg bg-[var(--nv-primary-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white disabled:opacity-50"
                          >
                            {isBusy ? (
                              <Volume2 className="h-3 w-3 animate-pulse" />
                            ) : (
                              <Play className="h-3 w-3" />
                            )}
                            {isBusy ? "合成中..." : "试听"}
                          </button>
                        </div>
                      </div>

                      <p className="text-sm leading-relaxed">{seg.raw_text}</p>

                      {previewMap[seg.id] && (
                        <div className="rounded-lg bg-[var(--nv-canvas)] px-3 py-1.5 font-mono text-xs text-[var(--nv-primary)]">
                          Fish 最终请求文本：{previewMap[seg.id]}
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
