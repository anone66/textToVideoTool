import { create } from "zustand";
import { api, isTauriRuntime } from "@/lib/tauri";
import type {
  AppConfig,
  BgmTrack,
  BootstrapInfo,
  FishRequestEvent,
  ImageRequestEvent,
  LlmRequestEvent,
  PipelineProgressSnapshot,
  ProjectDetail,
  ProjectSummary,
  QueueFinishedEvent,
  ResolvedProxy,
  UpdateInfo,
  VoiceBookmark,
} from "@/types/models";

let openProjectSeq = 0;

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

  queues: PipelineProgressSnapshot[];
  activeQueueId: string | null;
  llmTraces: LlmRequestEvent[];
  fishTraces: FishRequestEvent[];
  imageTraces: ImageRequestEvent[];

  playlist: PlaylistItem[];
  currentTrackIndex: number;
  currentPlaybackTrackId: string | null;
  currentPlaybackMs: number;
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
  clearActiveProjectIfDeleted: (projectId: string) => void;
  markSecretConfigured: (keyName: string, configured: boolean) => void;
  refreshActiveProject: () => Promise<void>;
  saveConfig: (next: AppConfig) => Promise<void>;
  refreshProxyRoutes: () => Promise<void>;
  toggleTheme: () => Promise<void>;
  setBgmTracks: (tracks: BgmTrack[]) => void;
  setVoiceBookmarks: (bookmarks: VoiceBookmark[]) => void;

  upsertQueueSnapshot: (snap: PipelineProgressSnapshot) => void;
  setActiveQueueId: (queueId: string | null) => void;
  removeQueue: (queueId: string) => Promise<void>;
  handleQueueFinished: (ev: QueueFinishedEvent) => Promise<void>;
  pushLlmTrace: (ev: LlmRequestEvent) => void;
  pushFishTrace: (ev: FishRequestEvent) => void;
  pushImageTrace: (ev: ImageRequestEvent) => void;
  clearTraces: (target: "llm" | "fish" | "image" | "all", queueId?: string | null) => Promise<void>;

  playSingle: (item: PlaylistItem) => void;
  playPlaylist: (items: PlaylistItem[], startIndex?: number) => void;
  setCurrentTrackIndex: (idx: number) => void;
  setPlaybackPosition: (trackId: string | null, timeMs: number) => void;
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

  queues: [],
  activeQueueId: null,
  llmTraces: [],
  fishTraces: [],
  imageTraces: [],

  playlist: [],
  currentTrackIndex: -1,
  currentPlaybackTrackId: null,
  currentPlaybackMs: 0,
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
      const [queues, traces, fishTraces] = await api
        .getPipelineState()
        .catch((): [PipelineProgressSnapshot[], LlmRequestEvent[], FishRequestEvent[]] => [
          [],
          [],
          [],
        ]);
      const imageTraces = await api.getImageTraces().catch(() => [] as ImageRequestEvent[]);

      set({
        bootstrap: info,
        config: info.config,
        projects: info.projects,
        bgmTracks: info.bgm_tracks,
        voiceBookmarks: info.voice_bookmarks,
        proxyRoutes: routes,
        queues,
        activeQueueId: queues[0]?.queue_id ?? null,
        llmTraces: traces,
        fishTraces,
        imageTraces,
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
    const reqSeq = ++openProjectSeq;
    const prevBookId = get().activeProject?.book.id ?? null;
    try {
      const detail = await api.openProject(projectId);
      if (reqSeq !== openProjectSeq) return;
      const switchedProject = prevBookId !== detail.book.id;
      const curReviewId = get().reviewChapterId;
      const keepReviewId =
        !switchedProject &&
        curReviewId !== null &&
        detail.chapters.some((c) => c.id === curReviewId);
      set({
        activeProject: detail,
        reviewChapterId: keepReviewId ? curReviewId : (detail.chapters[0]?.id ?? null),
      });
    } catch (err) {
      if (reqSeq !== openProjectSeq) return;
      get().notify("error", `打开项目失败：${String(err)}`);
    }
  },

  clearActiveProjectIfDeleted: (projectId) => {
    const active = get().activeProject;
    if (active && active.book.id === projectId) {
      set({ activeProject: null, reviewChapterId: null });
    }
  },

  markSecretConfigured: (keyName, configured) => {
    const boot = get().bootstrap;
    if (!boot) return;
    set({
      bootstrap: {
        ...boot,
        secrets_status: {
          ...boot.secrets_status,
          [keyName]: configured,
        },
      },
    });
  },

  refreshActiveProject: async () => {
    const pid = get().activeProject?.book.id;
    if (pid) {
      await get().openProject(pid);
    }
    await get().refreshProjects();
  },

  saveConfig: async (next) => {
    const prevConfig = get().config;
    applyThemeToDom(next.theme);
    set({ config: next });
    if (!isTauriRuntime()) return;
    try {
      const saved = await api.saveConfig(next);
      const routes = await api.inspectProxyRoutes().catch(() => null);
      set({ config: saved, proxyRoutes: routes });
    } catch (err) {
      if (prevConfig) {
        applyThemeToDom(prevConfig.theme);
        set({ config: prevConfig });
      }
      get().notify("error", `保存配置失败：${String(err)}`);
      throw err;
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

  upsertQueueSnapshot: (snap) =>
    set((s) => {
      const idx = s.queues.findIndex((q) => q.queue_id === snap.queue_id);
      const next =
        idx >= 0
          ? s.queues.map((q, i) => (i === idx ? snap : q))
          : [snap, ...s.queues];
      return {
        queues: next,
        activeQueueId: s.activeQueueId ?? snap.queue_id,
      };
    }),
  setActiveQueueId: (activeQueueId) => set({ activeQueueId }),
  removeQueue: async (queueId) => {
    if (isTauriRuntime()) {
      await api.removeQueue(queueId);
    }
    set((s) => {
      const next = s.queues.filter((q) => q.queue_id !== queueId);
      const nextActive =
        s.activeQueueId === queueId ? (next[0]?.queue_id ?? null) : s.activeQueueId;
      return {
        queues: next,
        activeQueueId: nextActive,
        llmTraces: s.llmTraces.filter((ev) => ev.queue_id !== queueId),
        fishTraces: s.fishTraces.filter((ev) => ev.queue_id !== queueId),
        imageTraces: s.imageTraces.filter((ev) => ev.queue_id !== queueId),
      };
    });
  },
  handleQueueFinished: async (ev) => {
    await get().refreshProjects();
    if (get().activeProject?.book.id === ev.book_id) {
      await get().openProject(ev.book_id);
    }
    if (ev.error) {
      get().notify("error", `《${ev.book_title}》${ev.label} 执行异常：${ev.error}`);
    } else if (ev.cancelled_chapters > 0 && ev.done_chapters === 0 && ev.review_waiting_chapters === 0) {
      get().notify("info", `《${ev.book_title}》${ev.label} 已中止（已缓存进度均已保留）`);
    } else if (ev.failed_chapters > 0) {
      get().notify(
        "warning",
        `《${ev.book_title}》${ev.label} 结束：完成 ${ev.done_chapters} 章，失败 ${ev.failed_chapters} 章`
      );
    } else {
      get().notify(
        "success",
        `《${ev.book_title}》${ev.label} 已完成（完成 ${ev.done_chapters + ev.review_waiting_chapters} 章）`
      );
    }
  },
  pushLlmTrace: (ev) =>
    set((s) => {
      const next = [
        ...s.llmTraces.filter(
          (x) =>
            x.queue_id !== ev.queue_id ||
            x.request_id !== ev.request_id ||
            x.attempt !== ev.attempt
        ),
        ev,
      ];
      return { llmTraces: next.slice(-400) };
    }),
  pushFishTrace: (ev) =>
    set((s) => {
      const next = [
        ...s.fishTraces.filter(
          (x) => x.queue_id !== ev.queue_id || x.request_id !== ev.request_id
        ),
        ev,
      ];
      return { fishTraces: next.slice(-500) };
    }),
  pushImageTrace: (ev) =>
    set((s) => {
      const next = [
        ...s.imageTraces.filter(
          (x) => x.queue_id !== ev.queue_id || x.request_id !== ev.request_id
        ),
        ev,
      ];
      return { imageTraces: next.slice(-300) };
    }),
  clearTraces: async (target, queueId = null) => {
    if (isTauriRuntime()) {
      await api.clearTraces(target, queueId).catch(() => {});
    }
    set((s) => ({
      llmTraces:
        target === "llm" || target === "all"
          ? queueId
            ? s.llmTraces.filter((ev) => ev.queue_id !== queueId)
            : []
          : s.llmTraces,
      fishTraces:
        target === "fish" || target === "all"
          ? queueId
            ? s.fishTraces.filter((ev) => ev.queue_id !== queueId)
            : []
          : s.fishTraces,
      imageTraces:
        target === "image" || target === "all"
          ? queueId
            ? s.imageTraces.filter((ev) => ev.queue_id !== queueId)
            : []
          : s.imageTraces,
    }));
  },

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
  setPlaybackPosition: (currentPlaybackTrackId, currentPlaybackMs) =>
    set({ currentPlaybackTrackId, currentPlaybackMs }),
  toggleLoopMode: () =>
    set((s) => ({ loopMode: s.loopMode === "list" ? "single" : "list" })),
  setPlaybackRate: (playbackRate) => set({ playbackRate }),
  closePlayer: () =>
    set({
      playlist: [],
      currentTrackIndex: -1,
      currentPlaybackTrackId: null,
      currentPlaybackMs: 0,
    }),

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
