"""UI 共享应用上下文：集中持有配置、密钥、仓储、当前项目与后台运行时。"""

from __future__ import annotations

from pathlib import Path

from novelvoice.app.orchestrator import PipelineOrchestrator
from novelvoice.app.runtime import AsyncRuntime
from novelvoice.core.audio_engine import AudioEngine
from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.llm_client import LlmClient
from novelvoice.core.models import AppConfig, BgmTrack, Book, VoiceBookmark
from novelvoice.core.voice_cache import VoiceLibraryCache
from novelvoice.infra.config import ConfigStore, ResourceCatalog
from novelvoice.infra.paths import PortablePaths, resolve_paths
from novelvoice.infra.secrets import SecretStore
from novelvoice.storage.cache import ClipCache
from novelvoice.storage.repository import ProjectManager, ProjectRepository


class AppContext:
    def __init__(self, paths: PortablePaths | None = None) -> None:
        self.paths = paths or resolve_paths()
        self.catalog = ResourceCatalog(self.paths)
        self.config_store = ConfigStore(self.paths)
        self.config: AppConfig = self.config_store.load_config()
        self.secrets = SecretStore(self.paths.secrets_file)
        self.project_manager = ProjectManager(self.paths)
        self.voice_library_cache = VoiceLibraryCache(self.paths.data_dir / "voice_library_cache.json", ttl_sec=300.0)
        self.voice_samples_dir = self.paths.data_dir / "voice_samples"
        self.runtime = AsyncRuntime()
        self.runtime.start()

        self.current_book: Book | None = None
        self.current_repo: ProjectRepository | None = None
        self.active_orchestrator: PipelineOrchestrator | None = None

    def save_config(self) -> None:
        self.config_store.save_config(self.config)

    def load_bgm_tracks(self) -> list[BgmTrack]:
        return self.config_store.load_bgm_tracks()

    def save_bgm_tracks(self, tracks: list[BgmTrack]) -> None:
        self.config_store.save_bgm_tracks(tracks)

    def load_voice_bookmarks(self) -> list[VoiceBookmark]:
        return self.config_store.load_voice_bookmarks()

    def save_voice_bookmarks(self, bookmarks: list[VoiceBookmark]) -> None:
        self.config_store.save_voice_bookmarks(bookmarks)

    def open_project(self, project_id: str) -> tuple[Book, ProjectRepository]:
        book, repo = self.project_manager.open_project(project_id)
        self.current_book = book
        self.current_repo = repo
        if project_id in self.config.recent_project_ids:
            self.config.recent_project_ids.remove(project_id)
        self.config.recent_project_ids.insert(0, project_id)
        self.config.recent_project_ids = self.config.recent_project_ids[:20]
        self.save_config()
        return book, repo

    def get_clip_cache(self, project_id: str | None = None) -> ClipCache:
        pid = project_id or (self.current_book.id if self.current_book else "")
        if not pid:
            raise ValueError("尚未打开项目")
        return ClipCache(self.paths.project_dir(pid) / "cache" / "clips")

    def create_llm_client(self) -> LlmClient:
        profile = self.config.get_active_llm_profile()
        key = self.secrets.get(profile.secret_key_name)
        return LlmClient(
            profile,
            key,
            self.catalog,
            self.config.proxy,
            on_request_event=self.runtime.llm_request_event.emit,
            on_route_event=self.runtime.network_route_event.emit,
        )

    def create_fish_client(self) -> FishAudioClient:
        key = self.secrets.get(self.config.fish.secret_key_name)
        return FishAudioClient(
            key,
            self.config.fish,
            self.catalog,
            self.config.proxy,
            on_route_event=self.runtime.network_route_event.emit,
        )

    def create_audio_engine(self) -> AudioEngine:
        return AudioEngine(self.paths.resolve_ffmpeg())

    def create_orchestrator(self, *, need_llm: bool = True, need_fish: bool = True) -> PipelineOrchestrator:
        if self.current_book is None or self.current_repo is None:
            raise ValueError("请先新建或打开一个小说项目。")
        llm = self.create_llm_client() if need_llm else None
        fish = self.create_fish_client() if need_fish else None
        orch = PipelineOrchestrator(
            repo=self.current_repo,
            clip_cache=self.get_clip_cache(),
            catalog=self.catalog,
            config=self.config,
            llm_client=llm,
            fish_client=fish,
            audio_engine=self.create_audio_engine(),
            bgm_tracks=self.load_bgm_tracks(),
        )
        self.active_orchestrator = orch
        return orch

    def shutdown(self) -> None:
        if self.active_orchestrator:
            self.active_orchestrator.cancel_all()
            if self.active_orchestrator.scheduler:
                self.active_orchestrator.scheduler.cancel()
        self.runtime.stop()
