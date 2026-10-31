# Warm Pad

项目内生成的简易 pad 音色，供 UI demo 的 Pad 轨使用。

- `warm_pad.sfz`：sfizz 预设，C3 单采样映射到 21..108；
- `Samples/warm_pad_c3.wav`：4 秒、48 kHz、16-bit stereo，首尾同相，
  需要时可以无缝循环；当前 SFZ 按 one-shot 使用；
- 生成脚本：`tools/gen_warm_pad.py`。

这个音色没有使用第三方采样，只用于验证 sfizz 的 loop/ADSR/多轨混音链路；
真正发布前应替换为有明确授权、层次更完整的 pad 采样库。
