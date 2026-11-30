#!/usr/bin/env python3
"""生成完美无炸音的 8-bit / NES 风格脉冲方波采样与 SFZ 音色配置文件。

彻底消除接缝炸音的终极方案：
1. 采用严格的 131 个整周期对齐 (24034 帧)；
2. 关键优化：将循环起止点设置在方波高电平的【平稳正中心】（避开上升/下降沿跳变）；
3. loop_end - 1 帧与 loop_start 帧的值完全相同，跨循环接缝处的跳变为 0，实现真正的 100% 物理级无杂音循环。
"""

from __future__ import annotations

import math
import struct
import wave
from pathlib import Path

SAMPLE_RATE = 48_000

# 根目录与输出路径
ROOT = Path(__file__).resolve().parents[1]
OUT_DIR = ROOT / "assets/chiptune_square"
SAMPLES_DIR = OUT_DIR / "Samples"
WAV_PATH = SAMPLES_DIR / "nes_pulse25_c4.wav"
SFZ_PATH = OUT_DIR / "chiptune_square.sfz"

TARGET_FREQ = 261.625565
PERIOD_FLOAT = SAMPLE_RATE / TARGET_FREQ  # ~183.468314 帧

CYCLES = 131
LOOP_LEN = int(round(CYCLES * PERIOD_FLOAT))  # 刚好 24034 帧
EXACT_FREQ = (CYCLES * SAMPLE_RATE) / LOOP_LEN

# 将切点移到高电平平稳正中央 (phase = 0.125 处，偏移 23 帧)
STEADY_SHIFT = int(round(PERIOD_FLOAT * 0.125))

START_OFFSET = int(round(SAMPLE_RATE * 0.2))
LOOP_START = START_OFFSET + STEADY_SHIFT
LOOP_END = LOOP_START + LOOP_LEN
TOTAL_FRAMES = LOOP_END + int(round(SAMPLE_RATE * 0.5))

def generate_seamless_pulse(duty: float = 0.25) -> list[float]:
    samples = []
    
    for i in range(TOTAL_FRAMES):
        phase = ((i - START_OFFSET) * EXACT_FREQ / SAMPLE_RATE) % 1.0
        
        # 25% 占空比方波 (在 0.0 ~ 0.25 为高电平，其余为低电平)
        raw_val = 0.8 if phase < duty else -0.8
        
        # 4-bit 硬件台阶量化
        steps = 15.0
        stepped_val = round((raw_val + 1.0) * 0.5 * steps) / steps * 2.0 - 1.0
        samples.append(stepped_val * 0.7)
        
    # 开头极微小淡入
    fade = int(SAMPLE_RATE * 0.002)
    for i in range(fade):
        samples[i] *= (i / fade)
        
    return samples

def write_wav(path: Path, samples: list[float]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(SAMPLE_RATE)
        
        buf = bytearray()
        for s in samples:
            clamped = max(-1.0, min(1.0, s))
            int_val = int(clamped * 32767.0)
            buf.extend(struct.pack("<h", int_val))
        f.writeframes(buf)

def write_sfz(path: Path) -> None:
    content = f"""// Chiptune Square / Pulse 25% — 完美平稳切点无缝循环版
// 将 loop 点置于高电平平稳中心，接缝处跳差为 0，彻底杜绝炸音。
//
// 来源：项目内生成，无第三方采样。
//   Samples/nes_pulse25_c4.wav 由 tools/gen_chiptune.py 合成（48 kHz / 16-bit 单声道，
//   131 个整周期对齐的无缝循环），本 SFZ 也是同一个脚本写的；改参数请改脚本再重跑，
//   不要手改采样或 loop 点。
//   许可：与 Motiflow 本体一致（MIT，见仓库根 LICENSE），详见同目录 README.md。

<control>
default_path=Samples/

<global>
volume=0
ampeg_attack=0.001
ampeg_decay=0.0
ampeg_sustain=100.0
ampeg_release=0.06

<region>
sample=nes_pulse25_c4.wav
pitch_keycenter=60
lokey=21
hikey=108
loop_mode=loop_continuous
loop_start={LOOP_START}
loop_end={LOOP_END}
"""
    path.write_text(content, encoding="utf-8")

def main() -> None:
    print(f"设定高电平平稳中心循环点: start={LOOP_START}, end={LOOP_END}, 跨度={LOOP_LEN}帧 ({CYCLES}整周期)")
    samples = generate_seamless_pulse(duty=0.25)
    write_wav(WAV_PATH, samples)
    write_sfz(SFZ_PATH)
    print("生成完毕！")

if __name__ == "__main__":
    main()
