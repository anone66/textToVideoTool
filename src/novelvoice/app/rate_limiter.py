"""自适应限流器：动态并发控制、最小请求间隔节流与 429 指数退避。"""

from __future__ import annotations

import asyncio
import random
import time


class AdaptiveRateLimiter:
    """专为 Fish Audio（特别是 s3-pro-free 免费层）设计的自适应并发限流器。"""

    def __init__(self, max_concurrency: int = 2, min_interval_ms: int = 300) -> None:
        self.base_concurrency = max(1, min(50, max_concurrency))
        self.current_concurrency = self.base_concurrency
        self.min_interval_sec = max(0.0, min_interval_ms / 1000.0)

        self._active = 0
        self._consecutive_success = 0
        self._consecutive_rate_limits = 0
        self._last_dispatch_ts = 0.0
        self._cooldown_until = 0.0
        self._cond = asyncio.Condition()

    @property
    def consecutive_rate_limits(self) -> int:
        return self._consecutive_rate_limits

    async def acquire(self) -> None:
        while True:
            async with self._cond:
                while self._active >= self.current_concurrency:
                    await self._cond.wait()

                now = time.monotonic()
                wait_cooldown = self._cooldown_until - now
                wait_interval = (self._last_dispatch_ts + self.min_interval_sec) - now
                wait_time = max(wait_cooldown, wait_interval)

                if wait_time <= 0:
                    self._active += 1
                    self._last_dispatch_ts = now
                    return

            await asyncio.sleep(min(wait_time, 1.0))

    async def release(self) -> None:
        async with self._cond:
            self._active = max(0, self._active - 1)
            self._cond.notify_all()

    async def report_success(self) -> None:
        async with self._cond:
            self._consecutive_rate_limits = 0
            self._consecutive_success += 1
            if self.current_concurrency < self.base_concurrency and self._consecutive_success >= 5:
                self.current_concurrency = min(self.base_concurrency, self.current_concurrency + 1)
                self._consecutive_success = 0
                self._cond.notify_all()

    async def report_rate_limit(self, attempt: int) -> float:
        """收到 429 时触发全局冷却并临时降并发，返回本次建议退避秒数。"""
        backoff = min(32.0, float(2 ** min(attempt + 1, 5))) + random.uniform(0.1, 0.7)
        async with self._cond:
            self._consecutive_success = 0
            self._consecutive_rate_limits += 1
            self.current_concurrency = 1
            self._cooldown_until = max(self._cooldown_until, time.monotonic() + backoff)
            self._cond.notify_all()
        return backoff
