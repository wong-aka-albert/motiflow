# Chiptune Square

项目内生成的 8-bit / NES 风格脉冲方波音色，供 UI demo 的 Chiptune 轨使用。

- `chiptune_square.sfz`：sfizz 预设，C4 单采样映射到 21..108，`loop_continuous`；
- `Samples/nes_pulse25_c4.wav`：48 kHz、16-bit 单声道，131 个整周期对齐，
  loop 点落在高电平平稳中心，跨接缝跳差为 0（真无缝循环，不炸音）；
- 生成脚本：`tools/gen_chiptune.py`（同一个脚本既写采样也写 SFZ）。

## 来源与许可

- **没有第三方采样**，也没有采样库：整段波形由脚本里的数学表达式直接合成
  （25% 占空比方波 + 4-bit 台阶量化 + 开头 2 ms 淡入），随仓库分发。
- 和 `assets/pads/warm_pad/` 一致：素材与 SFZ 都是**项目内生成**的东西，
  跟 Motiflow 本体同许可（MIT，全文见仓库根 `LICENSE`），不含别人的版权。
- 这只是 demo 音色，用来验证 sfizz 的 loop / ADSR / 多轨混音链路；
  正式作品请换有明确授权、层次更完整的音色库。

## 重新生成

```bash
python tools/gen_chiptune.py     # 覆盖 Samples/nes_pulse25_c4.wav 与 chiptune_square.sfz
```

改音色请改脚本再重跑，不要手改采样或 SFZ 里的 loop 点：loop_start / loop_end
是脚本按 131 个整周期算出来的，手改就破坏无缝循环。