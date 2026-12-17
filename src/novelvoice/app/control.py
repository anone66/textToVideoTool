"""两级优雅任务控制门控：支持全局队列与单章节级「等待在途请求结束后立刻暂停 / 继续 / 软中止」。"""

from __future__ import annotations

import asyncio
from contextlib import contextmanager
from typing import Callable, Iterator, Literal

ControlState = Literal["running", "pausing", "paused", "cancelling", "cancelled"]
QueueControlState = Literal["idle", "running", "pausing", "paused", "cancelling", "cancelled", "done"]


class TaskControlGate:
    """线程安全的两级任务控制门控，可从 Qt UI 线程安全触发并唤醒后台 asyncio 协程。"""

    def __init__(self, on_state_change: Callable[[], None] | None = None) -> None:
        self._loop: asyncio.AbstractEventLoop | None = None
        self._on_state_change = on_state_change

        self._global_pause_requested = False
        self._global_cancel_requested = False
        self._global_resume_event: asyncio.Event | None = None

        self._ch_pause_requested: set[str] = set()
        self._ch_cancel_requested: set[str] = set()
        self._ch_resume_events: dict[str, asyncio.Event] = {}

        self._global_inflight = 0
        self._ch_inflight: dict[str, int] = {}
        self._known_chapters: list[str] = []

    def register_chapters(self, chapter_ids: list[str]) -> None:
        self._known_chapters = list(chapter_ids)

    def bind_loop(self, loop: asyncio.AbstractEventLoop | None = None) -> None:
        """在后台 asyncio 事件循环启动时绑定 loop 与 Event，确保跨线程调用安全。"""
        if loop is None:
            try:
                loop = asyncio.get_running_loop()
            except RuntimeError:
                return
        self._loop = loop
        if self._global_resume_event is None:
            self._global_resume_event = asyncio.Event()
            if not self._global_pause_requested or self._global_cancel_requested:
                self._global_resume_event.set()

    def set_on_state_change(self, cb: Callable[[], None] | None) -> None:
        self._on_state_change = cb

    def _notify(self) -> None:
        if self._on_state_change is not None:
            try:
                self._on_state_change()
            except Exception:
                pass

    def _dispatch_to_loop(self, fn: Callable[[], None]) -> None:
        loop = self._loop
        if loop is not None and loop.is_running():
            try:
                running = asyncio.get_running_loop()
            except RuntimeError:
                running = None
            if running is loop:
                fn()
            else:
                loop.call_soon_threadsafe(fn)
            return
        fn()

    def _ensure_global_event(self) -> asyncio.Event:
        if self._loop is None:
            self.bind_loop()
        if self._global_resume_event is None:
            self._global_resume_event = asyncio.Event()
            if not self._global_pause_requested or self._global_cancel_requested:
                self._global_resume_event.set()
        return self._global_resume_event

    def _ensure_chapter_event(self, chapter_id: str) -> asyncio.Event:
        if self._loop is None:
            self.bind_loop()
        ev = self._ch_resume_events.get(chapter_id)
        if ev is None:
            ev = asyncio.Event()
            if chapter_id not in self._ch_pause_requested or chapter_id in self._ch_cancel_requested or self._global_cancel_requested:
                ev.set()
            self._ch_resume_events[chapter_id] = ev
        return ev

    # ---------- 查询接口 ----------

    @property
    def global_inflight(self) -> int:
        return self._global_inflight

    def chapter_inflight(self, chapter_id: str) -> int:
        return self._ch_inflight.get(chapter_id, 0)

    def is_global_paused(self) -> bool:
        return self._global_pause_requested and not self._global_cancel_requested

    def is_global_cancelled(self) -> bool:
        return self._global_cancel_requested

    def is_chapter_paused(self, chapter_id: str) -> bool:
        if self.is_cancelled(chapter_id):
            return False
        return self._global_pause_requested or (chapter_id in self._ch_pause_requested)

    def is_chapter_individually_paused(self, chapter_id: str) -> bool:
        return chapter_id in self._ch_pause_requested and not self.is_cancelled(chapter_id)

    def is_chapter_cancelled(self, chapter_id: str) -> bool:
        return chapter_id in self._ch_cancel_requested

    def is_cancelled(self, chapter_id: str | None = None) -> bool:
        if self._global_cancel_requested:
            return True
        if chapter_id is not None and chapter_id in self._ch_cancel_requested:
            return True
        return False

    def is_paused_or_cancelled(self, chapter_id: str | None = None) -> bool:
        if self.is_cancelled(chapter_id):
            return True
        if self._global_pause_requested:
            return True
        if chapter_id is not None and chapter_id in self._ch_pause_requested:
            return True
        return False

    def global_state(self) -> ControlState:
        if self._global_cancel_requested:
            return "cancelling" if self._global_inflight > 0 else "cancelled"
        if self._global_pause_requested:
            return "pausing" if self._global_inflight > 0 else "paused"
        return "running"

    def chapter_state(self, chapter_id: str) -> ControlState:
        inflight = self.chapter_inflight(chapter_id)
        if self._global_cancel_requested or chapter_id in self._ch_cancel_requested:
            return "cancelling" if inflight > 0 else "cancelled"
        if self._global_pause_requested or chapter_id in self._ch_pause_requested:
            return "pausing" if inflight > 0 else "paused"
        return "running"

    # ---------- 全局与单章节操作（可从任意线程安全调用） ----------

    def pause_all(self) -> None:
        def _apply() -> None:
            if self._global_cancel_requested:
                return
            self._global_pause_requested = True
            if self._global_resume_event is not None:
                self._global_resume_event.clear()
            self._notify()

        self._dispatch_to_loop(_apply)

    def resume_all(self) -> None:
        def _apply() -> None:
            if self._global_cancel_requested:
                return
            self._global_pause_requested = False
            self._ch_pause_requested.clear()
            if self._global_resume_event is not None:
                self._global_resume_event.set()
            for ev in self._ch_resume_events.values():
                ev.set()
            self._notify()

        self._dispatch_to_loop(_apply)

    def cancel_all(self) -> None:
        def _apply() -> None:
            self._global_cancel_requested = True
            self._global_pause_requested = False
            if self._global_resume_event is not None:
                self._global_resume_event.set()
            for ev in self._ch_resume_events.values():
                ev.set()
            self._notify()

        self._dispatch_to_loop(_apply)

    def pause_chapter(self, chapter_id: str) -> None:
        def _apply() -> None:
            if self._global_cancel_requested or chapter_id in self._ch_cancel_requested:
                return
            self._ch_pause_requested.add(chapter_id)
            ev = self._ch_resume_events.get(chapter_id)
            if ev is not None:
                ev.clear()
            self._notify()

        self._dispatch_to_loop(_apply)

    def resume_chapter(self, chapter_id: str) -> None:
        def _apply() -> None:
            if self._global_cancel_requested or chapter_id in self._ch_cancel_requested:
                return
            if self._global_pause_requested:
                # 若此前是整队暂停，单点某章继续时将其他未中止章节转为单章暂停，仅放行该章
                for other_id in self._known_chapters:
                    if other_id != chapter_id and other_id not in self._ch_cancel_requested:
                        self._ch_pause_requested.add(other_id)
                        other_ev = self._ch_resume_events.get(other_id)
                        if other_ev is not None:
                            other_ev.clear()
                self._global_pause_requested = False
                if self._global_resume_event is not None:
                    self._global_resume_event.set()
            self._ch_pause_requested.discard(chapter_id)
            ev = self._ch_resume_events.get(chapter_id)
            if ev is not None:
                ev.set()
            self._notify()

        self._dispatch_to_loop(_apply)

    def cancel_chapter(self, chapter_id: str) -> None:
        def _apply() -> None:
            self._ch_cancel_requested.add(chapter_id)
            self._ch_pause_requested.discard(chapter_id)
            ev = self._ch_resume_events.get(chapter_id)
            if ev is not None:
                ev.set()
            self._notify()

        self._dispatch_to_loop(_apply)

    def reset(self) -> None:
        def _apply() -> None:
            self._global_pause_requested = False
            self._global_cancel_requested = False
            self._ch_pause_requested.clear()
            self._ch_cancel_requested.clear()
            self._global_inflight = 0
            self._ch_inflight.clear()
            if self._global_resume_event is not None:
                self._global_resume_event.set()
            for ev in self._ch_resume_events.values():
                ev.set()
            self._ch_resume_events.clear()

        self._dispatch_to_loop(_apply)

    # ---------- 协程等待与在途计数 ----------

    async def wait_if_paused(self, chapter_id: str | None = None) -> bool:
        """若处于暂停状态则挂起等待；返回 True 表示可继续执行，False 表示已被中止。"""
        self.bind_loop()
        while True:
            if self.is_cancelled(chapter_id):
                return False
            if self._global_pause_requested:
                ev = self._ensure_global_event()
                await ev.wait()
                continue
            if chapter_id is not None and chapter_id in self._ch_pause_requested:
                ev = self._ensure_chapter_event(chapter_id)
                await ev.wait()
                continue
            return True

    @contextmanager
    def inflight(self, chapter_id: str | None = None) -> Iterator[None]:
        """标记一个正在进行的原子请求（单次 LLM / 单句 Fish / 单章导出），结束后自动触发状态跃迁。"""
        self._global_inflight += 1
        if chapter_id is not None:
            self._ch_inflight[chapter_id] = self._ch_inflight.get(chapter_id, 0) + 1
        self._notify()
        try:
            yield
        finally:
            self._global_inflight = max(0, self._global_inflight - 1)
            if chapter_id is not None:
                cur = self._ch_inflight.get(chapter_id, 0) - 1
                if cur <= 0:
                    self._ch_inflight.pop(chapter_id, None)
                else:
                    self._ch_inflight[chapter_id] = cur
            self._notify()
