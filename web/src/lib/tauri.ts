import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import type {
  AppConfig,
  AuditionVoicePayload,
  AuditionVoiceResult,
  BgmTrack,
  Book,
  BootstrapInfo,
  Chapter,
  ChapterDraft,
  Character,
  FishRequestEvent,
  FishVoiceModel,
  ImportPreviewResult,
  LlmRequestEvent,
  PipelineProgressSnapshot,
  ProjectDetail,
  ProjectSummary,
  ProxyProbeResult,
  QueueFinishedEvent,
  RenderedPayload,
  ResolvedProxy,
  ReviewChapterData,
  Segment,
  UpdateInfo,
  VoiceAssignment,
  VoiceBookmark,
  WorkflowMode,
} from "@/types/models";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function toAudioUrl(filePath: string): string {
  if (!filePath) return "";
  if (filePath.startsWith("http://") || filePath.startsWith("https://")) {
    return filePath;
  }
  return isTauriRuntime() ? convertFileSrc(filePath) : filePath;
}

export async function pickFile(filters: { name: string; extensions: string[] }[]): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  const selected = await openDialog({ multiple: false, directory: false, filters });
  return typeof selected === "string" ? selected : null;
}

export async function pickDirectory(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  const selected = await openDialog({ multiple: false, directory: true });
  return typeof selected === "string" ? selected : null;
}

export async function openExternalUrl(url: string): Promise<void> {
  if (!url) return;
  if (isTauriRuntime()) {
    await openUrl(url);
  } else {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

export const api = {
  getBootstrapInfo: () => invoke<BootstrapInfo>("get_bootstrap_info"),
  saveConfig: (config: AppConfig) => invoke<AppConfig>("save_config", { config }),
  setSecret: (name: string, value: string) => invoke<boolean>("set_secret", { name, value }),

  previewImportTxt: (args: {
    filePath: string;
    encodingOverride?: string | null;
    chapterPattern?: string | null;
    volumePattern?: string | null;
  }) =>
    invoke<ImportPreviewResult>("preview_import_txt", {
      filePath: args.filePath,
      encodingOverride: args.encodingOverride ?? null,
      chapterPattern: args.chapterPattern ?? null,
      volumePattern: args.volumePattern ?? null,
    }),

  createProject: (payload: {
    title: string;
    author: string;
    workflow_mode: WorkflowMode;
    fish_model: string;
    file_path: string | null;
    drafts: ChapterDraft[];
  }) => invoke<Book>("create_project", { payload }),

  openProject: (projectId: string) => invoke<ProjectDetail>("open_project", { projectId }),
  listProjects: () => invoke<ProjectSummary[]>("list_projects"),
  deleteProject: (projectId: string, keepExports: boolean) =>
    invoke<void>("delete_project", { projectId, keepExports }),
  updateBook: (book: Book) => invoke<Book>("update_book", { book }),

  listChapters: () => invoke<Chapter[]>("list_chapters"),
  resetChaptersForReprocess: (chapterIds: string[]) =>
    invoke<number>("reset_chapters_for_reprocess", { chapterIds }),
  batchExportChapters: (args: {
    chapterIds: string[];
    destinationRoot: string;
    nestedChapterDirs: boolean;
    includeTextFile: boolean;
  }) => invoke<[string, number]>("batch_export_chapters", args),

  saveCharacter: (character: Character) => invoke<void>("save_character", { character }),
  mergeCharacters: (sourceId: string, targetId: string) =>
    invoke<void>("merge_characters", { sourceId, targetId }),
  saveVoiceAssignment: (assignment: VoiceAssignment) =>
    invoke<VoiceAssignment>("save_voice_assignment", { assignment }),
  searchFishVoices: (args: {
    title: string;
    tag: string;
    language: string;
    pageNumber: number;
  }) => invoke<FishVoiceModel[]>("search_fish_voices", args),
  auditionVoice: (payload: AuditionVoicePayload) =>
    invoke<AuditionVoiceResult>("audition_voice", { payload }),
  saveVoiceBookmarks: (bookmarks: VoiceBookmark[]) =>
    invoke<void>("save_voice_bookmarks", { bookmarks }),

  getChapterReviewData: (chapterId: string) =>
    invoke<ReviewChapterData>("get_chapter_review_data", { chapterId }),
  updateSegment: (segment: Segment) => invoke<Segment>("update_segment", { segment }),
  previewRenderedSegment: (segment: Segment) =>
    invoke<RenderedPayload>("preview_rendered_segment", { segment }),
  synthesizeSingleSegment: (segment: Segment) =>
    invoke<string>("synthesize_single_segment", { segment }),
  markChapterReviewed: (chapterId: string) =>
    invoke<void>("mark_chapter_reviewed", { chapterId }),

  importBgmFile: (sourcePath: string) => invoke<BgmTrack>("import_bgm_file", { sourcePath }),
  saveBgmTracks: (tracks: BgmTrack[]) => invoke<void>("save_bgm_tracks", { tracks }),

  startPipeline: (payload: {
    book_id?: string | null;
    label?: string | null;
    chapter_ids: string[];
    workflow_mode: WorkflowMode;
    force_reannotate: boolean;
    bypass_cache: boolean;
  }) => invoke<PipelineProgressSnapshot>("start_pipeline", { payload }),

  controlPipeline: (
    action: "pause" | "resume" | "cancel",
    queueId?: string | null,
    chapterId?: string | null
  ) =>
    invoke<void>("control_pipeline", {
      queueId: queueId ?? null,
      action,
      chapterId: chapterId ?? null,
    }),
  removeQueue: (queueId: string) => invoke<void>("remove_queue", { queueId }),
  getPipelineState: () =>
    invoke<[PipelineProgressSnapshot[], LlmRequestEvent[], FishRequestEvent[]]>(
      "get_pipeline_state"
    ),
  clearTraces: (target: "llm" | "fish" | "all", queueId?: string | null) =>
    invoke<void>("clear_traces", { target, queueId: queueId ?? null }),

  inspectProxyRoutes: () => invoke<[ResolvedProxy, ResolvedProxy]>("inspect_proxy_routes"),
  probeProxy: (proxyUrl: string) => invoke<ProxyProbeResult>("probe_proxy", { proxyUrl }),
  testLlmConnection: () => invoke<[boolean, string]>("test_llm_connection"),
  testFishConnection: () => invoke<[boolean, string]>("test_fish_connection"),
  checkUpdate: () => invoke<UpdateInfo>("check_update"),
  applyLocalUpdateZip: (zipPath: string) =>
    invoke<[boolean, string]>("apply_local_update_zip", { zipPath }),
  downloadAndApplyUpdate: (downloadUrl: string, sha256: string) =>
    invoke<[boolean, string]>("download_and_apply_update", { downloadUrl, sha256 }),

  onPipelineProgress: (cb: (snap: PipelineProgressSnapshot) => void): Promise<UnlistenFn> =>
    listen<PipelineProgressSnapshot>("pipeline:progress", (e) => cb(e.payload)),
  onPipelineFinished: (cb: (ev: QueueFinishedEvent) => void): Promise<UnlistenFn> =>
    listen<QueueFinishedEvent>("pipeline:finished", (e) => cb(e.payload)),
  onLlmTrace: (cb: (ev: LlmRequestEvent) => void): Promise<UnlistenFn> =>
    listen<LlmRequestEvent>("llm:trace", (e) => cb(e.payload)),
  onFishTrace: (cb: (ev: FishRequestEvent) => void): Promise<UnlistenFn> =>
    listen<FishRequestEvent>("fish:trace", (e) => cb(e.payload)),
};
