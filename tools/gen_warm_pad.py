#!/usr/bin/env python3
"""生成一个可循环的立体声 Warm Pad 采样。

没有外部素材依赖：所有频率都是 0.5 Hz 的整数倍，4 秒循环首尾严格同相，
不会在 loop 点产生 click。输出 16-bit PCM WAV，供 sfizz 的 SFZ 使用。
当前 SFZ 按 one-shot 使用，4 秒足够覆盖 demo 里最长音符 + release。
"""

from __future__ import annotations

import math
import struct
import wave
from pathlib import Path

SAMPLE_RATE = 48_000
SECONDS = 4.0
FRAMES = int(SAMPLE_RATE * SECONDS)
OUT = Path(__file__).resolve().parents[1] / "assets/pads/warm_pad/Samples/warm_pad_c3.wav"


def partials() -> list[tuple[float, float, float, float]]:
    # (频率 Hz, 振幅, 左相位, 右相位)。频率均为 0.5 Hz 的整数倍。
    return [
        (130.0, 0.46, 0.00, 0.10),
        (129.5, 0.22, 0.60, 0.00),
        (130.5, 0.22, 0.00, 0.60),
        (260.0, 0.18, 0.20, 0.50),
        (259.5, 0.08, 0.75, 0.10),
        (260.5, 0.08, 0.10, 0.75),
        (390.0, 0.09, 0.30, 0.00),
        (390.5, 0.04, 0.00, 0.30),
        (520.0, 0.05, 0.55, 0.20),
        (650.0, 0.025, 0.10, 0.65),
        (780.0, 0.012, 0.70, 0.35),
    ]


def main() -> None:
    OUT.parent.mkdir(parents=True, exist_ok=True)
    parts = partials()
    left = [0.0] * FRAMES
    right = [0.0] * FRAMES

    for freq, amp, phase_l, phase_r in parts:
        w = math.tau * freq / SAMPLE_RATE
        for i in range(FRAMES):
            # 0.5 Hz 的呼吸感；2 秒正好一个周期。
            lfo = 0.92 + 0.08 * math.sin(math.tau * 0.5 * i / SAMPLE_RATE)
            left[i] += amp * lfo * math.sin(w * i + phase_l)
            right[i] += amp * lfo * math.sin(w * i + phase_r)

    # 留足余量，具体音量由 SFZ 的 volume 控制。
    peak = max(max(abs(x) for x in left), max(abs(x) for x in right), 1e-9)
    scale = 0.50 / peak
    frames = bytearray()
    for l, r in zip(left, right):
        frames += struct.pack(
            "<hh",
            max(-32768, min(32767, round(l * scale * 32767.0))),
            max(-32768, min(32767, round(r * scale * 32767.0))),
        )

    with wave.open(str(OUT), "wb") as f:
        f.setnchannels(2)
        f.setsampwidth(2)
        f.setframerate(SAMPLE_RATE)
        f.writeframes(frames)

    print(f"wrote {OUT} ({len(frames)} bytes, {FRAMES} frames)")


if __name__ == "__main__":
    main()
