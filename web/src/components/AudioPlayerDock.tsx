import { useEffect, useRef, useState } from "react";
import {
  Pause,
  Play,
  Repeat,
  Repeat1,
  SkipBack,
  SkipForward,
  Volume2,
  X,
  AudioWaveform,
} from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { UiSlider } from "@/components/ui";
import { toAudioUrl } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import { usePlaybackStore } from "@/store/usePlaybackStore";

function formatTime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) return "0:00";
  const m = Math.floor(sec / 60);
  const s = Math.floor(sec % 60);
  return `${m}:${s.toString().padStart(2, "0")}`;
}

const RATES = [0.8, 1.0, 1.25, 1.5, 2.0];

export function AudioPlayerDock() {
  const {
    playlist,
    currentTrackIndex,
    playTrigger,
    loopMode,
    playbackRate,
    setCurrentTrackIndex,
    toggleLoopMode,
    setPlaybackRate,
    closePlayer,
    notify,
  } = useAppStore(
    useShallow((s) => ({
      playlist: s.playlist,
      currentTrackIndex: s.currentTrackIndex,
      playTrigger: s.playTrigger,
      loopMode: s.loopMode,
      playbackRate: s.playbackRate,
      setCurrentTrackIndex: s.setCurrentTrackIndex,
      toggleLoopMode: s.toggleLoopMode,
      setPlaybackRate: s.setPlaybackRate,
      closePlayer: s.closePlayer,
      notify: s.notify,
    }))
  );
  const setPlaybackPosition = usePlaybackStore((s) => s.setPlaybackPosition);
  const resetPlaybackPosition = usePlaybackStore((s) => s.resetPlaybackPosition);

  const audioRef = useRef<HTMLAudioElement | null>(null);
  const [playing, setPlaying] = useState(false);
  const [currentTime, setCurrentTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [volume, setVolume] = useState(0.9);

  const track = currentTrackIndex >= 0 ? playlist[currentTrackIndex] : null;
  const src = track ? toAudioUrl(track.path) : "";

  useEffect(() => {
    const el = audioRef.current;
    if (!el || !src) return;
    el.pause();
    el.src = src;
    el.currentTime = 0;
    el.defaultPlaybackRate = playbackRate;
    el.volume = volume;
    el.load();
    // HTMLMediaElement.load() 会重置 playbackRate，因此必须在 load() 之后重新施加倍速
    el.playbackRate = playbackRate;
    el.play()
      .then(() => {
        el.playbackRate = playbackRate;
        setPlaying(true);
      })
      .catch((err) => {
        setPlaying(false);
        if (err && typeof err === "object" && "name" in err && err.name === "AbortError") {
          return;
        }
        notify("warning", `音频未能自动播放，请点击底部播放按钮重试：${String(err)}`);
      });
  }, [src, currentTrackIndex, playTrigger]);

  useEffect(() => {
    if (audioRef.current) {
      audioRef.current.defaultPlaybackRate = playbackRate;
      audioRef.current.playbackRate = playbackRate;
    }
  }, [playbackRate]);

  useEffect(() => {
    if (audioRef.current) {
      audioRef.current.volume = volume;
    }
  }, [volume]);

  if (!track) return null;

  const togglePlay = () => {
    const el = audioRef.current;
    if (!el) return;
    if (playing) {
      el.pause();
      setPlaying(false);
    } else {
      el.play().then(() => setPlaying(true)).catch(() => {});
    }
  };

  const handlePrev = () => {
    if (playlist.length <= 1) return;
    setCurrentTrackIndex((currentTrackIndex - 1 + playlist.length) % playlist.length);
  };

  const handleNext = () => {
    if (playlist.length <= 1) return;
    setCurrentTrackIndex((currentTrackIndex + 1) % playlist.length);
  };

  const handleEnded = () => {
    if (loopMode === "single" || playlist.length <= 1) {
      const el = audioRef.current;
      if (el) {
        el.currentTime = 0;
        el.play().catch(() => {});
      }
    } else {
      handleNext();
    }
  };

  const nextRate = () => {
    const idx = RATES.indexOf(playbackRate);
    setPlaybackRate(RATES[(idx + 1) % RATES.length]);
  };

  return (
    <div className="shrink-0 border-t border-[var(--nv-border)] bg-[var(--nv-surface)] px-5 py-2.5 shadow-[0_-4px_24px_rgba(15,23,42,0.06)]">
      <audio
        ref={audioRef}
        onTimeUpdate={(e) => {
          const sec = e.currentTarget.currentTime;
          setCurrentTime(sec);
          setPlaybackPosition(track.id, Math.round(sec * 1000));
        }}
        onLoadedMetadata={(e) => {
          e.currentTarget.playbackRate = playbackRate;
          setDuration(e.currentTarget.duration);
        }}
        onEnded={handleEnded}
        onPause={() => setPlaying(false)}
        onPlay={() => setPlaying(true)}
        onError={() => {
          setPlaying(false);
          resetPlaybackPosition();
          notify("error", `音频加载失败（${track.title}），请确认文件存在或网络/代理正常`);
        }}
      />
      <div className="flex items-center gap-4">
        <div className="flex min-w-0 w-60 items-center gap-3">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]">
            <AudioWaveform className={`h-4 w-4 ${playing ? "animate-pulse" : ""}`} />
          </div>
          <div className="min-w-0">
            <div className="truncate text-sm font-medium">{track.title}</div>
            <div className="truncate text-xs text-[var(--nv-text-muted)]">
              {track.subtitle} · {currentTrackIndex + 1}/{playlist.length}
            </div>
          </div>
        </div>

        <div className="flex flex-1 flex-col items-center gap-1">
          <div className="flex items-center gap-2">
            <button
              onClick={toggleLoopMode}
              title={loopMode === "single" ? "单曲循环" : "列表循环"}
              className="rounded-lg p-1.5 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
            >
              {loopMode === "single" ? <Repeat1 className="h-4 w-4 text-[var(--nv-primary)]" /> : <Repeat className="h-4 w-4" />}
            </button>
            <button
              onClick={handlePrev}
              disabled={playlist.length <= 1}
              className="rounded-lg p-1.5 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)] disabled:opacity-30"
            >
              <SkipBack className="h-4 w-4" />
            </button>
            <button
              onClick={togglePlay}
              className="flex h-8 w-8 items-center justify-center rounded-full bg-[var(--nv-primary)] text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)]"
            >
              {playing ? <Pause className="h-4 w-4" /> : <Play className="h-4 w-4 translate-x-0.5" />}
            </button>
            <button
              onClick={handleNext}
              disabled={playlist.length <= 1}
              className="rounded-lg p-1.5 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)] disabled:opacity-30"
            >
              <SkipForward className="h-4 w-4" />
            </button>
            <button
              onClick={nextRate}
              className="rounded-md border border-[var(--nv-border)] px-2 py-0.5 text-xs font-medium text-[var(--nv-text-muted)] transition hover:text-[var(--nv-text)]"
            >
              {playbackRate.toFixed(2).replace(/\.00$/, "")}x
            </button>
          </div>

          <div className="flex w-full max-w-xl items-center gap-2.5 text-[11px] tabular-nums text-[var(--nv-text-muted)]">
            <span className="w-9 text-right">{formatTime(currentTime)}</span>
            <UiSlider
              size="sm"
              min={0}
              max={duration || 1}
              step={0.1}
              value={Math.min(currentTime, duration || 1)}
              onValueChange={(v) => {
                setCurrentTime(v);
                if (audioRef.current) audioRef.current.currentTime = v;
              }}
              className="flex-1"
            />
            <span className="w-9">{formatTime(duration)}</span>
          </div>
        </div>

        <div className="flex w-44 items-center justify-end gap-2">
          <Volume2 className="h-4 w-4 shrink-0 text-[var(--nv-text-muted)]" />
          <UiSlider
            size="sm"
            min={0}
            max={1}
            step={0.02}
            value={volume}
            onValueChange={setVolume}
            className="w-24"
          />
          <button
            onClick={closePlayer}
            className="ml-1 rounded-lg p-1.5 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>
    </div>
  );
}
