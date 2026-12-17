import { create } from "zustand";
import { api, isTauriRuntime } from "@/lib/tauri";
import type {
  AppConfig,
  BgmTrack,
  BootstrapInfo,
  FishRequestEvent,
  LlmRequestEvent,
  PipelineProgressSnapshot,
  ProjectDetail,
  ProjectSummary,
  ResolvedProxy,
  UpdateInfo,
  VoiceBookmark,
} from "@/types/models";

export type NavKey = "home" | "chapters" | "roles" | "review" | "bgm" | "queue" | "settings";

export interface PlaylistItem {
  id: string;
  title: string;
  subtitle: string;
  path: string;
}

export interface ToastItem {
  id: number;
  kind: "info" | "success" | "warning" | "error";
  message: string;
}

export interface ConfirmDialogOptions {
  title: string;
  description: string;
  confirmLabel?: string;
  cancelLabel?: string;
  tone?: "primary" | "warning" | "danger";
}

interface ActiveConfirmState extends ConfirmDialogOptions {
  resolve: (accepted: boolean) => void;
}

interface AppStoreState {
  nav: NavKey;
  sidebarCollapsed: boolean;
  searchQuery: string;
  showNewProjectDialog: boolean;
  showUpdateDialog: boolean;
  availableUpdate: UpdateInfo | null;
  confirmDialog: ActiveConfirmState | null;
  reviewChapterId: string | null;

  loading: boolean;
  bootstrap: BootstrapInfo | null;
  config: AppConfig | null;
  projects: ProjectSummary[];
  activeProject: ProjectDetail | null;
  bgmTracks: BgmTrack[];
  voiceBookmarks: VoiceBookmark[];
  proxyRoutes: [ResolvedProxy, ResolvedProxy] | null;

  pipelineSnapshot: PipelineProgressSnapshot | null;
  llmTraces: LlmRequestEvent[];
  fishTraces: FishRequestEvent[];
  pipelineRunning: boolean;

  playlist: PlaylistItem[];
  currentTrackIndex: number;
  playTrigger: number;
  loopMode: "list" | "single";
  playbackRate: number;

  toasts: ToastItem[];

  setNav: (nav: NavKey) => void;
  toggleSidebar: () => void;
  setSearchQuery: (q: string) => void;
  setShowNewProjectDialog: (open: boolean) => void;
  setShowUpdateDialog: (open: boolean) => void;
  setAvailableUpdate: (info: UpdateInfo | null) => void;
  confirmAction: (opts: ConfirmDialogOptions) => Promise<boolean>;
  resolveConfirm: (accepted: boolean) => void;
  openReviewChapter: (chapterId: string) => void;

  init: () => Promise<void>;
  refreshProjects: () => Promise<void>;
  openProject: (projectId: string) => Promise<void>;
  refreshActiveProject: () => Promise<void>;
  saveConfig: (next: AppConfig) => Promise<void>;
  refreshProxyRoutes: () => Promise<void>;
  toggleTheme: () => Promise<void>;
  setBgmTracks: (tracks: BgmTrack[]) => void;
  setVoiceBookmarks: (bookmarks: VoiceBookmark[]) => void;

  setPipelineSnapshot: (snap: PipelineProgressSnapshot | null) => void;
  pushLlmTrace: (ev: LlmRequestEvent) => void;
  pushFishTrace: (ev: FishRequestEvent) => void;
  clearTraces: (target: "llm" | "fish" | "all") => Promise<void>;
  setPipelineRunning: (running: boolean) => void;

  playSingle: (item: PlaylistItem) => void;
  playPlaylist: (items: PlaylistItem[], startIndex?: number) => void;
  setCurrentTrackIndex: (idx: number) => void;
  toggleLoopMode: () => void;
  setPlaybackRate: (rate: number) => void;
  closePlayer: () => void;

  notify: (kind: ToastItem["kind"], message: string) => void;
  dismissToast: (id: number) => void;
}

function applyThemeToDom(theme: string) {
  const prefersDark =
    typeof window !== "undefined" &&
    window.matchMedia?.("(prefers-color-scheme: dark)").matches;
  const effective = theme === "system" ? (prefersDark ? "dark" : "light") : theme;
  document.documentElement.setAttribute("data-theme", effective);
}

let toastSeq = 1;

export const useAppStore = create<AppStoreState>((set, get) => ({
  nav: "home",
  sidebarCollapsed: false,
  searchQuery: "",
  showNewProjectDialog: false,
  showUpdateDialog: false,
  availableUpdate: null,
  confirmDialog: null,
  reviewChapterId: null,

  loading: true,
  bootstrap: null,
  config: null,
  projects: [],
  activeProject: null,
  bgmTracks: [],
  voiceBookmarks: [],
  proxyRoutes: null,

  pipelineSnapshot: null,
  llmTraces: [],
  fishTraces: [],
  pipelineRunning: false,

  playlist: [],
  currentTrackIndex: -1,
  playTrigger: 0,
  loopMode: "list",
  playbackRate: 1.0,

  toasts: [],

  setNav: (nav) => set({ nav }),
  toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
  setSearchQuery: (searchQuery) => set({ searchQuery }),
  setShowNewProjectDialog: (showNewProjectDialog) => set({ showNewProjectDialog }),
  setShowUpdateDialog: (showUpdateDialog) => set({ showUpdateDialog }),
  setAvailableUpdate: (availableUpdate) => set({ availableUpdate }),
  confirmAction: (opts) =>
    new Promise<boolean>((resolve) => {
      const prev = get().confirmDialog;
      if (prev) prev.resolve(false);
      set({ confirmDialog: { ...opts, resolve } });
    }),
  resolveConfirm: (accepted) => {
    const cur = get().confirmDialog;
    if (cur) {
      cur.resolve(accepted);
      set({ confirmDialog: null });
    }
  },
  openReviewChapter: (chapterId) => set({ reviewChapterId: chapterId, nav: "review" }),

  init: async () => {
    set({ loading: true });
    if (!isTauriRuntime()) {
      applyThemeToDom("light");
      set({ loading: false });
      return;
    }
    try {
      const info = await api.getBootstrapInfo();
      applyThemeToDom(info.config.theme);
      const routes = await api.inspectProxyRoutes().catch(() => null);
      const [snap, traces, fishTraces] = await api
        .getPipelineState()
        .catch((): [PipelineProgressSnapshot | null, LlmRequestEvent[], FishRequestEvent[]] => [
          null,
          [],
          [],
        ]);

      set({
        bootstrap: info,
        config: info.config,
        projects: info.projects,
        bgmTracks: info.bgm_tracks,
        voiceBookmarks: info.voice_bookmarks,
        proxyRoutes: routes,
        pipelineSnapshot: snap,
        llmTraces: traces,
        fishTraces,
        loading: false,
      });

      if (info.secrets_decryption_failed) {
        get().notify("warning", "检测到更换设备或系统账户，密钥文件无法解密，请到设置页重新填写 API Key。");
      }

      if (info.projects.length > 0) {
        const recent = info.config.recent_project_ids[0];
        const target = info.projects.find((p) => p.id === recent) ?? info.projects[0];
        await get().openProject(target.id);
      }

      // 启动后静默后台检查新版本，不阻塞工作台初始化
      void api
        .checkUpdate()
        .then((u) => {
          set({ availableUpdate: u });
          if (u.has_update) {
            get().notify(
              "info",
              `发现新版本 v${u.latest_version}，点击顶栏「新版本」即可一键无损更新`
            );
          }
        })
        .catch(() => {});
    } catch (err) {
      set({ loading: false });
      get().notify("error", `初始化应用失败：${String(err)}`);
    }
  },

  refreshProjects: async () => {
    if (!isTauriRuntime()) return;
    try {
      const projects = await api.listProjects();
      set({ projects });
    } catch (err) {
      get().notify("error", `刷新项目列表失败：${String(err)}`);
    }
  },

  openProject: async (projectId) => {
    if (!isTauriRuntime()) return;
    try {
      const detail = await api.openProject(projectId);
      set({ activeProject: detail });
      if (detail.chapters.length > 0 && !get().reviewChapterId) {
        set({ reviewChapterId: detail.chapters[0].id });
      }
    } catch (err) {
      get().notify("error", `打开项目失败：${String(err)}`);
    }
  },

  refreshActiveProject: async () => {
    const pid = get().activeProject?.book.id;
    if (pid) {
      await get().openProject(pid);
    }
    await get().refreshProjects();
  },

  saveConfig: async (next) => {
    applyThemeToDom(next.theme);
    set({ config: next });
    if (!isTauriRuntime()) return;
    try {
      const saved = await api.saveConfig(next);
      const routes = await api.inspectProxyRoutes().catch(() => null);
      set({ config: saved, proxyRoutes: routes });
    } catch (err) {
      get().notify("error", `保存配置失败：${String(err)}`);
    }
  },

  refreshProxyRoutes: async () => {
    if (!isTauriRuntime()) return;
    const routes = await api.inspectProxyRoutes().catch(() => null);
    if (routes) set({ proxyRoutes: routes });
  },

  toggleTheme: async () => {
    const cfg = get().config;
    if (!cfg) {
      const cur = document.documentElement.getAttribute("data-theme") === "dark" ? "light" : "dark";
      applyThemeToDom(cur);
      return;
    }
    const nextTheme = cfg.theme === "dark" ? "light" : "dark";
    await get().saveConfig({ ...cfg, theme: nextTheme });
  },

  setBgmTracks: (bgmTracks) => set({ bgmTracks }),
  setVoiceBookmarks: (voiceBookmarks) => set({ voiceBookmarks }),

  setPipelineSnapshot: (pipelineSnapshot) => set({ pipelineSnapshot }),
  pushLlmTrace: (ev) =>
    set((s) => {
      const next = [
        ...s.llmTraces.filter((x) => x.request_id !== ev.request_id || x.attempt !== ev.attempt),
        ev,
      ];
      return { llmTraces: next.slice(-150) };
    }),
  pushFishTrace: (ev) =>
    set((s) => {
      const next = [
        ...s.fishTraces.filter((x) => x.request_id !== ev.request_id),
        ev,
      ];
      return { fishTraces: next.slice(-200) };
    }),
  clearTraces: async (target) => {
    if (isTauriRuntime()) {
      await api.clearTraces(target).catch(() => {});
    }
    set((s) => ({
      llmTraces: target === "llm" || target === "all" ? [] : s.llmTraces,
      fishTraces: target === "fish" || target === "all" ? [] : s.fishTraces,
    }));
  },
  setPipelineRunning: (pipelineRunning) => set({ pipelineRunning }),

  playSingle: (item) =>
    set((s) => ({ playlist: [item], currentTrackIndex: 0, playTrigger: s.playTrigger + 1 })),
  playPlaylist: (items, startIndex = 0) => {
    if (items.length === 0) return;
    set((s) => ({
      playlist: items,
      currentTrackIndex: Math.max(0, Math.min(startIndex, items.length - 1)),
      playTrigger: s.playTrigger + 1,
    }));
  },
  setCurrentTrackIndex: (idx) =>
    set((s) => ({ currentTrackIndex: idx, playTrigger: s.playTrigger + 1 })),
  toggleLoopMode: () =>
    set((s) => ({ loopMode: s.loopMode === "list" ? "single" : "list" })),
  setPlaybackRate: (playbackRate) => set({ playbackRate }),
  closePlayer: () => set({ playlist: [], currentTrackIndex: -1 }),

  notify: (kind, message) => {
    const id = toastSeq++;
    set((s) => ({ toasts: [...s.toasts.slice(-3), { id, kind, message }] }));
    setTimeout(() => {
      get().dismissToast(id);
    }, 4500);
  },
  dismissToast: (id) =>
    set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })),
}));
