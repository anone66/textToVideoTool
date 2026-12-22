import { create } from "zustand";

interface PlaybackPositionState {
  currentPlaybackTrackId: string | null;
  currentPlaybackMs: number;
  setPlaybackPosition: (trackId: string | null, timeMs: number) => void;
  resetPlaybackPosition: () => void;
}

/**
 * 独立的高频播放进度 Store（~4Hz HTML5 timeupdate），
 * 避免与主 AppStore 耦合导致全应用组件树随音频进度频繁重渲染。
 */
export const usePlaybackStore = create<PlaybackPositionState>((set) => ({
  currentPlaybackTrackId: null,
  currentPlaybackMs: 0,
  setPlaybackPosition: (trackId, timeMs) =>
    set({
      currentPlaybackTrackId: trackId,
      currentPlaybackMs: Number.isFinite(timeMs) ? Math.max(0, timeMs) : 0,
    }),
  resetPlaybackPosition: () =>
    set({
      currentPlaybackTrackId: null,
      currentPlaybackMs: 0,
    }),
}));
