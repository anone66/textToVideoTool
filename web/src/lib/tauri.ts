import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import type {
  AppConfig,
  AuditionVoicePayload,
  AuditionVoiceResult,
  BatchSheetResult,
  BgmTrack,
  Book,
  BootstrapInfo,
  BundleExportOptions,
  Chapter,
  ChapterBundleResult,
  ChapterDraft,
  ChapterTimeline,
  Character,
  ExportSubtitleResult,
  FishRequestEvent,
  FishVoiceModel,
  ImageRequestEvent,
  ImportPreviewResult,
  JianyingDraftExportResult,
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
  StoryboardShot,
  TrayPopoverState,
  UpdateInfo,
  VisualSummary,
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

export function toAssetUrl(filePath: string, cacheKey?: string | number): string {
  const base = toAudioUrl(filePath);
  if (!base) return "";
  if (cacheKey === undefined || cacheKey === "") return base;
  const sep = base.includes("?") ? "&" : "?";
  return `${base}${sep}v=${encodeURIComponent(String(cacheKey))}`;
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

export async function pickSaveFile(
  defaultPath: string,
  filters: { name: string; extensions: string[] }[]
): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  const selected = await saveDialog({ defaultPath, filters });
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
  getImageTraces: () => invoke<ImageRequestEvent[]>("get_image_traces"),
  clearTraces: (target: "llm" | "fish" | "image" | "all", queueId?: string | null) =>
    invoke<void>("clear_traces", { target, queueId: queueId ?? null }),

  inspectProxyRoutes: () => invoke<[ResolvedProxy, ResolvedProxy]>("inspect_proxy_routes"),
  probeProxy: (proxyUrl: string) => invoke<ProxyProbeResult>("probe_proxy", { proxyUrl }),
  testLlmConnection: () => invoke<[boolean, string]>("test_llm_connection"),
  testFishConnection: () => invoke<[boolean, string]>("test_fish_connection"),
  testImageConnection: (profileId?: string | null) =>
    invoke<[boolean, string]>("test_image_connection", { profileId: profileId ?? null }),

  getChapterTimeline: (chapterId: string) =>
    invoke<ChapterTimeline | null>("get_chapter_timeline", { chapterId }),
  exportChapterSubtitles: (chapterId: string) =>
    invoke<ExportSubtitleResult>("export_chapter_subtitles", { chapterId }),

  extractMissingAppearances: () => invoke<number>("extract_missing_appearances"),
  generateCharacterSheet: (characterId: string, force = false) =>
    invoke<Character>("generate_character_sheet", { characterId, force }),
  batchGenerateCharacterSheets: (includeMinor = false) =>
    invoke<BatchSheetResult>("batch_generate_character_sheets", { includeMinor }),
  uploadCharacterRefImage: (characterId: string, sourcePath: string) =>
    invoke<Character>("upload_character_ref_image", { characterId, sourcePath }),

  listChapterShots: (chapterId: string) =>
    invoke<StoryboardShot[]>("list_chapter_shots", { chapterId }),
  planChapterStoryboard: (chapterId: string, forceReplan = false) =>
    invoke<StoryboardShot[]>("plan_chapter_storyboard", { chapterId, forceReplan }),
  updateStoryboardShot: (shot: StoryboardShot) =>
    invoke<StoryboardShot>("update_storyboard_shot", { shot }),
  splitStoryboardShot: (chapterId: string, shotId: string, splitBeforeSegmentId: string) =>
    invoke<StoryboardShot[]>("split_storyboard_shot", {
      chapterId,
      shotId,
      splitBeforeSegmentId,
    }),
  mergeStoryboardShots: (chapterId: string, shotIdA: string, shotIdB: string) =>
    invoke<StoryboardShot[]>("merge_storyboard_shots", { chapterId, shotIdA, shotIdB }),
  generateSingleShotImage: (chapterId: string, shotId: string, force = true) =>
    invoke<StoryboardShot>("generate_single_shot_image", { chapterId, shotId, force }),
  runChapterVisuals: (chapterId: string, forceReplan = false, bypassCache = false) =>
    invoke<VisualSummary>("run_chapter_visuals", { chapterId, forceReplan, bypassCache }),

  exportChaptersBundle: (args: {
    chapterIds: string[];
    destinationRoot: string;
    options: BundleExportOptions;
  }) => invoke<ChapterBundleResult[]>("export_chapters_bundle", args),
  exportJianyingDrafts: (args: { chapterIds: string[]; destinationRoot: string }) =>
    invoke<JianyingDraftExportResult[]>("export_jianying_drafts", args),
  openVideoExportSession: (defaultName: string) =>
    invoke<{ session_id: string; output_path: string } | null>("open_video_export_session", {
      defaultName,
    }),
  writeBinaryExportChunk: (sessionId: string, data: Uint8Array, position?: number) => {
    const headers: Record<string, string> = { "x-export-session-id": sessionId };
    if (position !== undefined) {
      headers["x-export-position"] = String(position);
    }
    return invoke<number>("write_binary_export_chunk", data, { headers });
  },
  finishBinaryExportSession: (sessionId: string) =>
    invoke<string>("finish_binary_export_session", { sessionId }),
  abortBinaryExportSession: (sessionId: string) =>
    invoke<void>("abort_binary_export_session", { sessionId }),
  reportVideoExportProgress: (
    sessionId: string,
    percent: number,
    status: "running" | "done" | "cancelled" | "failed"
  ) => invoke<void>("report_video_export_progress", { sessionId, percent, status }),
  checkUpdate: () => invoke<UpdateInfo>("check_update"),
  applyLocalUpdateZip: (zipPath: string) =>
    invoke<[boolean, string]>("apply_local_update_zip", { zipPath }),
  downloadAndApplyUpdate: (downloadUrl: string, sha256: string) =>
    invoke<[boolean, string]>("download_and_apply_update", { downloadUrl, sha256 }),
  hideToTray: () => invoke<void>("hide_to_tray"),
  showMainFromTray: () => invoke<void>("show_main_from_tray"),
  getTrayPopoverState: () => invoke<TrayPopoverState>("get_tray_popover_state"),
  setTrayPopoverPointerState: (inside: boolean) =>
    invoke<void>("tray_popover_pointer_state", { inside }),
  resizeTrayPopover: (height: number) => invoke<void>("tray_popover_resize", { height }),
  hideTrayPopover: () => invoke<void>("hide_tray_popover"),
  quitApp: () => invoke<void>("quit_app"),

  onPipelineProgress: (cb: (snap: PipelineProgressSnapshot) => void): Promise<UnlistenFn> =>
    listen<PipelineProgressSnapshot>("pipeline:progress", (e) => cb(e.payload)),
  onPipelineFinished: (cb: (ev: QueueFinishedEvent) => void): Promise<UnlistenFn> =>
    listen<QueueFinishedEvent>("pipeline:finished", (e) => cb(e.payload)),
  onLlmTrace: (cb: (ev: LlmRequestEvent) => void): Promise<UnlistenFn> =>
    listen<LlmRequestEvent>("llm:trace", (e) => cb(e.payload)),
  onFishTrace: (cb: (ev: FishRequestEvent) => void): Promise<UnlistenFn> =>
    listen<FishRequestEvent>("fish:trace", (e) => cb(e.payload)),
  onImageTrace: (cb: (ev: ImageRequestEvent) => void): Promise<UnlistenFn> =>
    listen<ImageRequestEvent>("image:trace", (e) => cb(e.payload)),
  onTrayProgress: (cb: (state: TrayPopoverState) => void): Promise<UnlistenFn> =>
    listen<TrayPopoverState>("tray:progress", (e) => cb(e.payload)),
};
