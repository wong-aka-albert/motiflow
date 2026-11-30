# motiflow-audio 测试夹具

这个目录只放测试用的最小音频，不要当素材用（程序运行时不读这里）。

## tiny.flac

`src/decode.rs` 的 `decodes_the_checked_in_flac_fixture` 用它验证「FLAC 解码不需要
任何外部工具」。测试只断言解出来的 PCM 是 44.1 kHz / 双声道 / 8820 帧（0.2 秒），
不比对波形。

- **来源**：ffmpeg 的 lavfi `sine` 源直接生成，没有第三方素材；
- **规格**：440 Hz 正弦、44.1 kHz、双声道（左右同相）、16-bit、0.2 秒，11,424 字节；
- **可复现**：下面这条命令能**逐字节**重现当前文件
  （SHA-256 `cb6e7dd3c9d72712dccf4ebe5be5d9fb1204c7c7ff527abfaff82ea4c25d6037`）：

  ```bash
  ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=0.2" \
      -ac 2 -c:a flac tiny.flac
  ```

  换 ffmpeg 版本（FLAC 文件里带 `Lavf<版本>` 的 vendor 串）后字节会变，这没关系：
  测试不依赖具体编码器，只要格式/时长对得上就行。

## 关于 sine.wav（已删除）

`crates/motiflow-sfizz/tests/fixtures/` 里原来有个 `sine.wav`，是早先 sfizz 侧
`sine.sfz` 的采样。现在那份 SFZ 用的是 sfizz 内置发生器（`sample=*sine`，
逐采样回归不受异步文件加载和调度竞争影响），这个 88 KB 的 WAV 在仓库里已经
**零引用**（`git grep sine.wav` 无命中），所以删掉了。

音频侧的 SFZ 夹具只有 `crates/motiflow-sfizz/tests/fixtures/sine.sfz`（内置正弦，
不读任何 WAV）；随包 demo 音色在 `assets/`（`warm_pad` / `chiptune_square`），
都由项目内脚本生成，来源见各自目录的 README。