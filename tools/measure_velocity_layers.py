#!/usr/bin/env python3
"""多层力度验收：同音高、多档力度渲染 → 比响度与谐波结构。

GAPS 1.2 的「关掉标准」是「同一条力度曲线，pp 与 ff 的频谱/听感明显不同」。
这个脚本把这件事变成可复跑的数字：

1. 生成一个临时工程（一轨、每个力度一个长音，60 BPM 一小节一个音）；
2. 调 `motiflow --render`（就是产品里那条导出路径）写成 32f WAV；
3. 取每个音的击弦瞬间（0.10–0.60 s），算 RMS、谐波比（h2/h1、h4/h1）和
   谐波/噪声比；
4. 给出 PASS/FAIL：ff 至少比 pp 响 6 dB，且归一化后的谐波结构确实变了
   （h2/h1 改变 ≥ 0.10，或 h4/h1 变化 ≥ 2 倍）。

用法::

    python tools/measure_velocity_layers.py
    python tools/measure_velocity_layers.py --sfz "path/to/piano/piano.sfz" \
        --velocities 40,70,100,127
    python tools/measure_velocity_layers.py --keep   # 保留临时工程和 WAV

依赖：numpy；`motiflow` 能在仓库根编出来（脚本自己调 cargo run）。
"""

from __future__ import annotations

import argparse
import json
import math
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

try:
    import numpy as np
except ImportError:  # pragma: no cover - 环境问题，直接用文字说清楚
    sys.exit("需要 numpy：pip install numpy")

REPO = Path(__file__).resolve().parent.parent
DEFAULT_SFZ = REPO / "vendor" / "pianos" / "headroom" / "Headroom Piano (NoFX).sfz"
PPQ = 960


def note_off_note(key: int) -> str:
    names = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"]
    return f"{names[key % 12]}{key // 12 - 1}"


def make_project(sfz: Path, velocities: list[int], key: int, bpm: float, bars: int) -> dict:
    bar = 4 * PPQ
    length = bar * len(velocities)
    notes = [
        {"at": i * bar, "key": key, "length": bar // 2, "velocity": v}
        for i, v in enumerate(velocities)
    ]
    return {
        "format": "motiflow-project",
        "version": 3,
        "project": {
            "key": "C 大调",
            "length": length,
            "loop_range": [0, length],
            "tempo": {
                "segs": [{"bpm": float(bpm), "curve": "Step", "start": 0, "start_sec": 0.0}]
            },
            "meter": {
                "segs": [
                    {"start": 0, "start_bar": 0, "ts": {"denominator": 4, "numerator": 4}}
                ]
            },
            "sections": [],
            "chords": [],
            "tracks": [
                {
                    "id": 1,
                    "name": "VelocityLayers",
                    "color": 0x7AA2F7,
                    "kind": "Midi",
                    "instrument": {"Sfizz": {"sfz_path": str(sfz)}},
                    "volume": 1.0,
                    "pan": 0.0,
                    "armed": False,
                    "muted": False,
                    "solo": False,
                    "automation": [],
                    "clips": [
                        {
                            "id": 1,
                            "name": "AB",
                            "start": 0,
                            "length": length,
                            "notes": notes,
                            "performance": [],
                        }
                    ],
                }
            ],
        },
    }


def render(project_path: Path, wav_path: Path, sample_rate: int) -> None:
    command = [
        "cargo",
        "run",
        "-q",
        "-p",
        "motiflow-app",
        "--",
        "--render",
        str(wav_path),
        str(project_path),
        "--render-bits",
        "32f",
        "--sample-rate",
        str(sample_rate),
        "--render-tail",
        "0",
    ]
    print("$ " + " ".join(command))
    # cargo/程序输出是 UTF-8；Windows 默认可能按 GBK 解码，显式指定并容错。
    result = subprocess.run(
        command,
        cwd=REPO,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if result.returncode != 0:
        sys.stderr.write(result.stdout)
        sys.stderr.write(result.stderr)
        sys.exit(f"渲染失败（退出码 {result.returncode}）")
    for line in result.stdout.splitlines():
        if line.startswith(("导出:", "完成:", "注意:")):
            print("  " + line)


def read_float32_wav(path: Path) -> tuple[int, np.ndarray]:
    data = path.read_bytes()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        sys.exit(f"{path} 不是 WAV")
    pos = 12
    fmt = None
    pcm = None
    while pos + 8 <= len(data):
        cid = data[pos : pos + 4]
        size = struct.unpack("<I", data[pos + 4 : pos + 8])[0]
        body = data[pos + 8 : pos + 8 + size]
        if cid == b"fmt ":
            tag, channels, rate, _byte_rate, _align, bits = struct.unpack("<HHIIHH", body[:16])
            fmt = (tag, channels, rate, bits)
        elif cid == b"data":
            pcm = body
        pos += 8 + size + (size & 1)
    if fmt is None or pcm is None:
        sys.exit(f"{path} 缺少 fmt/data chunk")
    tag, channels, rate, bits = fmt
    if tag != 3 or bits != 32:
        sys.exit(f"{path} 需要 32 bit 浮点（用 --render-bits 32f）；实际 tag={tag} bits={bits}")
    samples = np.frombuffer(pcm, dtype="<f4").reshape(-1, channels)
    return rate, samples.mean(axis=1)


def harmonic_profile(x: np.ndarray, rate: int, f0: float, count: int = 8) -> np.ndarray:
    window = x - x.mean()
    window = window * np.hanning(len(window))
    spectrum = np.abs(np.fft.rfft(window))
    freqs = np.fft.rfftfreq(len(window), 1 / rate)
    amps = []
    for n in range(1, count + 1):
        target = f0 * n
        band = (freqs > target * 0.97) & (freqs < target * 1.03)
        amps.append(float(spectrum[band].max()) if band.any() else 0.0)
    amps = np.array(amps)
    return amps / max(amps[0], 1e-12)


def harmonic_to_noise(x: np.ndarray, rate: int, f0: float, count: int = 20) -> float:
    spectrum = np.abs(np.fft.rfft(x * np.hanning(len(x))))
    freqs = np.fft.rfftfreq(len(x), 1 / rate)
    mask = np.zeros_like(spectrum, dtype=bool)
    for n in range(1, count + 1):
        target = f0 * n
        if target > rate / 2:
            break
        mask |= (freqs > target * 0.97) & (freqs < target * 1.03)
    return float((spectrum[mask] ** 2).sum() / max((spectrum[~mask] ** 2).sum(), 1e-30))


def main() -> int:
    parser = argparse.ArgumentParser(description="多层力度验收（GAPS 1.2）")
    parser.add_argument("--sfz", type=Path, default=DEFAULT_SFZ, help="要测的 SFZ 音色")
    parser.add_argument(
        "--velocities", default="48,72,96,120", help="逗号分隔的力度，从弱到强"
    )
    parser.add_argument("--note", type=int, default=60, help="测试音高（MIDI 编号）")
    parser.add_argument("--bpm", type=float, default=60.0, help="速度（60 BPM = 1 小节 4 秒）")
    parser.add_argument("--sample-rate", type=int, default=48_000)
    parser.add_argument("--keep", action="store_true", help="保留临时工程与 WAV")
    args = parser.parse_args()

    sfz: Path = args.sfz.expanduser()
    if not sfz.is_file():
        sys.exit(f"找不到音色文件：{sfz}")
    velocities = [int(v) for v in args.velocities.split(",") if v.strip()]
    if len(velocities) < 2:
        sys.exit("至少给两档力度")
    if any(v < 1 or v > 127 for v in velocities):
        sys.exit("力度必须在 1..127")
    if velocities != sorted(velocities):
        sys.exit("力度要按从弱到强写")

    work = Path(tempfile.mkdtemp(prefix="motiflow-velocity-"))
    project_path = work / "velocity.motiflow"
    wav_path = work / "velocity.wav"
    project_path.write_text(
        json.dumps(
            make_project(sfz, velocities, args.note, args.bpm, len(velocities)),
            ensure_ascii=False,
        ),
        encoding="utf-8",
    )
    try:
        render(project_path, wav_path, args.sample_rate)
        rate, mono = read_float32_wav(wav_path)
        bar_sec = 4 * 60.0 / args.bpm
        f0 = 440.0 * 2 ** ((args.note - 69) / 12)
        print()
        print(f"音色: {sfz}")
        print(f"音高: {note_off_note(args.note)} ({f0:.1f} Hz) / {rate} Hz / {len(mono)/rate:.1f}s")
        print(f"{'力度':>5} {'RMS':>9} {'峰值':>8} {'h2/h1':>7} {'h4/h1':>7} {'谐波/噪声':>10}")
        rows = []
        for index, velocity in enumerate(velocities):
            start = int((index * bar_sec + 0.10) * rate)
            end = int((index * bar_sec + 0.60) * rate)
            segment = mono[start:end]
            if len(segment) < 1024:
                sys.exit("渲染结果比预期短，检查 BPM/小节设置")
            rms = float(np.sqrt(np.mean(segment**2)))
            peak = float(np.max(np.abs(segment)))
            profile = harmonic_profile(segment, rate, f0)
            rows.append((velocity, rms, profile, harmonic_to_noise(segment, rate, f0)))
            print(
                f"{velocity:>5} {rms:>9.4f} {peak:>8.3f} {profile[1]:>7.2f}"
                f" {profile[3]:>7.2f} {rows[-1][3]:>10.1f}"
            )

        pp, ff = rows[0], rows[-1]
        loudness_db = 20 * math.log10(max(ff[1], 1e-12) / max(pp[1], 1e-12))
        h2_change = abs(ff[2][1] - pp[2][1])
        h4_ratio = max(ff[2][3], 1e-6) / max(pp[2][3], 1e-6)
        print()
        print(f"响度差: {loudness_db:.1f} dB（要求 ≥ 6 dB）")
        print(
            f"谐波结构: h2/h1 变化 {h2_change:.2f}（要求 ≥ 0.10），"
            f"h4/h1 变化 {h4_ratio:.2f} 倍（要求 ≥ 2 倍或 h2 达标）"
        )
        passed = loudness_db >= 6.0 and (h2_change >= 0.10 or h4_ratio >= 2.0)
        print()
        print(
            "PASS: 力度改变了音色，不只是音量。"
            if passed
            else "FAIL: 只有音量变化（或声音太小），这层音色没有力度分层。"
        )
        return 0 if passed else 1
    finally:
        if args.keep:
            print(f"\n临时文件保留在 {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
