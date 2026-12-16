"""独立后台 QThread + asyncio 事件循环桥接器，确保 UI 线程永不阻塞。"""

from __future__ import annotations

import asyncio
import logging
from typing import Any, Callable, Coroutine

from PySide6.QtCore import QObject, QThread, Signal

logger = logging.getLogger(__name__)


class AsyncRuntime(QObject):
    """在单一后台 QThread 内维护持久化 asyncio 事件循环，向 UI 发送线程安全信号。"""

    task_started = Signal(str, str)  # task_id, label
    task_finished = Signal(str, object)  # task_id, result
    task_failed = Signal(str, str)  # task_id, error_message
    status_message = Signal(str)
    clip_progress = Signal(int, int, str)  # done, total, desc
    pipeline_progress = Signal(object)  # PipelineProgressSnapshot
    rate_limit_notice = Signal(str)
    llm_request_event = Signal(object)  # LlmRequestEvent
    network_route_event = Signal(object)  # RouteStatusReport

    def __init__(self, parent: QObject | None = None) -> None:
        super().__init__(parent)
        self._thread = QThread()
        self._loop: asyncio.AbstractEventLoop | None = None
        self._ready = asyncio.Event() if False else None
        self._tasks: dict[str, asyncio.Task[Any]] = {}
        self._started = False

    def start(self) -> None:
        if self._started:
            return
        import threading

        ready_evt = threading.Event()

        def _runner() -> None:
            loop = asyncio.new_event_loop()
            asyncio.set_event_loop(loop)
            self._loop = loop
            ready_evt.set()
            try:
                loop.run_forever()
            finally:
                pending = asyncio.all_tasks(loop)
                for t in pending:
                    t.cancel()
                if pending:
                    loop.run_until_complete(asyncio.gather(*pending, return_exceptions=True))
                loop.close()

        self._thread.run = _runner  # type: ignore[method-assign]
        self._thread.start()
        ready_evt.wait(timeout=5.0)
        self._started = True

    def stop(self) -> None:
        if not self._started:
            return
        if self._loop and self._loop.is_running():
            self._loop.call_soon_threadsafe(self._loop.stop)
        self._thread.quit()
        self._thread.wait(5000)
        self._started = False

    def submit(
        self,
        task_id: str,
        coro_factory: Callable[[], Coroutine[Any, Any, Any]],
        label: str = "",
    ) -> None:
        """从 UI 线程安全提交异步协程任务。"""
        if not self._started:
            self.start()
        assert self._loop is not None

        def _schedule() -> None:
            async def _wrapped() -> None:
                self.task_started.emit(task_id, label)
                try:
                    result = await coro_factory()
                    self.task_finished.emit(task_id, result)
                except asyncio.CancelledError:
                    self.task_failed.emit(task_id, "任务已取消")
                except Exception as exc:
                    logger.exception("后台任务 %s 失败", task_id)
                    self.task_failed.emit(task_id, str(exc))
                finally:
                    self._tasks.pop(task_id, None)

            task = self._loop.create_task(_wrapped())  # type: ignore[union-attr]
            self._tasks[task_id] = task

        self._loop.call_soon_threadsafe(_schedule)

    def cancel_task(self, task_id: str) -> None:
        if not self._loop or not self._loop.is_running():
            return

        def _cancel() -> None:
            task = self._tasks.get(task_id)
            if task and not task.done():
                task.cancel()

        self._loop.call_soon_threadsafe(_cancel)
