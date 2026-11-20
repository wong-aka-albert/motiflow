# 音频轨与麦克风录音（分支 `feature/audio-recording`）

> 目标：在 Motiflow 里录麦克风（以及系统内录），把录音当成**音频片段**放进工程，
> 和现有 MIDI 轨一起播放。识别实验（YIN 转录）已移除，不作为能力保留。

## 0. 一句话答案

现在**所有音轨都是 MIDI**：`Track` 只有 `Instrument` + `Clip { notes, performance }`，
引擎只调度 `Note`/CC，没有波形、采样或输入流。要支持音频轨，需要同时补四层：

1. **工程模型**：轨道/片段要有「音频」这个类型，音频片段引用磁盘上的 wav；
2. **音频引擎**：把 wav 预加载进来，按时间线混音；
3. **录音链路**：输入设备 → 环形缓冲 → 落盘 wav（已有 `capture` 作为起点）；
4. **UI**：波形绘制、录音按钮/电平、音频片段的裁剪/增益。

## 1. 现状

- `motiflow-core::project`：`Track { instrument, volume, pan, clips }`，
  `Clip { start, length, notes, performance }`；位置一律 `Tick`（PPQ=960）。
- `motiflow-audio`：每轨一个 sfizz/vst3 音源，块调度 MIDI 事件、混音、离线渲染。
- `motiflow-record`：麦克风 / WASAPI loopback → 单声道 PCM16 wav。这是录音链路的
  验证工具，不参与工程。
- 工程存盘：`.motiflow` JSON，只存 SFZ/VST3 路径，不存采样。

## 2. 目标 / 非目标

**目标（S1–S3）**

- 新建音频轨，按 `R` 从麦克风录音，停止后生成音频片段；
- 音频片段显示波形，能拖动、裁剪、复制、删除；
- 音频片段和 MIDI 轨一起播放、循环、seek；
- 系统内录（loopback）作为输入源之一，可以录「正在播放的参考音频」。

**非目标（本轮）**

- 时间拉伸/变调（audio warp）、自动对齐（melodyne 类）；
- 多轨同时录音、punch in/out、comping（可后续）；
- 音频导出/混音导出（单独排期）；
- 视频/多声道环绕。

## 3. 工程模型

### 3.1 轨道类型

```rust
pub enum TrackKind { Midi, Audio }

pub struct Track {
    pub kind: TrackKind,        // serde(default) → Midi，旧工程不变
    pub input: Option<InputRef>, // 音频轨：麦克风/loopback 设备名
    // 原有字段保留
}
```

- `Midi` 轨才有 `Instrument`；`Audio` 轨的 `instrument` 固定 `Unloaded`。
- 轨道的 `muted/solo/volume/pan/automation` 对两种轨都生效（音频片段走同一个推子）。
- 旧工程读进来 `kind = Midi`，行为一个字节都不变。

### 3.2 片段内容

为了不破坏旧 JSON，**不把 `Clip` 改成 enum**，而是并列加一个可选字段：

```rust
pub struct Clip {
    pub start: Tick,
    pub length: Tick,           // 时间线上的长度（UI/编辑用）
    // 原有 MIDI 字段：
    pub notes: Vec<Note>,
    pub performance: Vec<PerformanceEvent>,
    // 新增：
    #[serde(default)]
    pub audio: Option<AudioClip>,
}

pub struct AudioClip {
    /// 相对工程文件的路径（移动工程目录仍能找到）；加载时解析成绝对路径。
    pub path: PathBuf,
    /// 源文件里的起点（帧）。文件域，不是音乐时间；见 3.3。
    pub source_frames: u64,
    /// 源文件总帧数/采样率（导入时写入，避免每次都读文件头）。
    pub frames: u64,
    pub sample_rate: u32,
    /// 片段增益（dB）、淡入/淡出（Tick，跟时间线走）。
    pub gain_db: f32,
    pub fade_in: Tick,
    pub fade_out: Tick,
}
```

- 约束：同一片段要么 `audio.is_some()` 且 `notes`/`performance` 为空，要么反过来。
  加载时由 `Project::validate` 拒绝两者都有的片段。
- 片段名字/颜色/静音仍走 `Clip`/`Track` 的现有字段。

### 3.3 音频长度与速度（重要）

MIDI 片段的长度是 `Tick`；音频片段的真实长度是**帧**，不随 BPM 变化。规则：

- 时间线位置（`start`）用 `Tick`；
- 音频源的裁剪起点/长度用 `source_frames` / `frames`（文件域）；
- `Clip.length` 是**派生值**：加载/改速度后按 `TempoMap` 重新计算
  （`frames → 秒 → tick`），只作 UI 显示和编辑边界；
- 播放时引擎按 `start` 所在的 tick 换算到帧，再按帧数混音，**不按 `length` 截断**；
- 速度变化后重新计算 `length`；音频不拉伸（不做 warp）。

这条是音频轨和纯 MIDI 工程模型最大的区别，必须写进 `docs` 和测试。

## 4. 文件与目录

- 录音落盘：`<工程目录>/<工程名>.audio/take-<UTC>.wav`（临时文件 `.tmp`，
  停止后原子改名）。
- 工程里存**相对路径**；`storage::load` 解析成绝对路径，保存时再转回相对。
- 采样格式：录音用设备原生采样率、单声道（麦克风）或双声道（loopback）；
  写 **PCM24** 或 **float32** wav（PCM16 只用于 `motiflow-record` 的快速验证）。
  引擎加载时统一转成内部 f32/设备采样率。
- 文件缺失：片段标成离线（编排区画斜线/灰显），不阻塞工程打开；
  不自动删除磁盘文件（删除片段只删引用）。

## 5. 音频引擎

### 5.1 数据

```rust
struct AudioBuffer { channels: usize, frames: usize, data: Vec<f32> } // 已转到引擎采样率
struct AudioSource { buffer: Arc<AudioBuffer>, /* 加载代次 */ }
```

- 控制线程在 `AudioLoader` 里加载/重采样，音频线程只拿 `Arc`；
- 每帧按 `(clip, sample)` 混音：`buffer[source_frame] * gain * fade`；
- 缓存按工程里出现过的 wav 去重；上限（如 512 MB）超出时只保留最近使用的。

### 5.2 调度

- 新增 `AudioSegment { start_tick, end_tick, clip_ref, source_start_frame, gain }`，
  和现有 MIDI 事件一样在 `play/pause/seek/loop` 时重建/重定位；
- 每个块把 `[block_start, block_end)` 拆成落在音频片段内的子段，按 offset 混入；
- 循环回绕、seek、暂停清音规则与 MIDI 一致；
- 改动片段/增益/淡入淡出走实时快照（不重建引擎），换文件/换结构才重建。

### 5.3 内存与格式

- 4 分钟立体声 48 kHz f32 ≈ 92 MB；先整段加载，超过上限再考虑流式；
- wav 读取放在 `motiflow-audio`（唯一允许知道采样率/秒的地方）；
- 重采样用简单的窗口/线性插值（录音轨通常和引擎同设备，命中率很高）。

## 6. 录音链路

`motiflow-audio::capture` 已有：设备枚举、麦克风录音、WASAPI loopback、xrun 处理。
要变成「录进工程」，还需要：

1. **输入设备设置**：设置面板选麦克风/loopback，存设备名（和输出设备同一套回退策略）。
2. **立体声**：`Capture` 从「混成单声道」改成保留声道（或按轨决定的 N→2 混音）；
   wav 写出支持多声道。
3. **不阻塞音频线程**：录音回调只写**预分配环形缓冲**，独立 writer 线程排空并落盘；
   回调里不分配、不加锁、不打印。
4. **对齐时间线**：录音起点按 `playhead` 的 tick 打在片段上；倒计时 N 小节；
   可选「录音偏移 ms」补偿输入+输出延迟（先手动，后面做往返校准）。
5. **停止收尾**：关文件 → 生成波形峰值（min/max 每 N 帧）→ 在 `Session` 事务里
   插入音频片段（一次撤销）；录音文件不因撤销删除。
6. **监听**：默认关闭（外放会啸叫）；需要时走「直接监听」+ 延迟提示。
7. **loopback**：同一套 writer/峰值逻辑，输入源换成系统输出；用于录参考音频。

## 7. UI

- **编排区**：音频片段画波形（用峰值缓存，不读原始采样）；拖动/裁剪/复制/删除
  复用现有片段手势；裁剪只改 `source_frames`，不破坏源文件。
- **录音**：轨头 `R` 按钮 + 红框计时；输入电平表；录音中片段实时增长（可选）。
- **钢琴卷帘**：音频片段不进入卷帘，显示「音频片段」占位；表情车道同理。
- **检查器**：音频片段的增益/淡入淡出；轨道类型和输入源。
- **设置**：麦克风设备、录音偏移、监听开关。
- **状态栏**：录音状态、削顶、磁盘剩余空间不足提示。

## 8. 撤销 / 删除 / 一致性

- 录音产生的 wav 是**外部文件**：撤销只移除片段引用，不删文件；
- 删除片段/轨道同理（提供「清理未引用录音」手动命令，后续）；
- 打开工程时校验音频路径；缺失只标记，不改工程；
- 存盘版本升到 4：`TrackKind`/`AudioClip` 都带 `serde(default)`；
  旧程序读新工程仍会被版本检查拒绝（已有行为）。

## 9. 实施切片

| 切片 | 内容 | 验收 |
|---|---|---|
| **S0** | 移除转录实验；保留 `capture`；新增 `motiflow-record`（wav 验证工具）；分支就位 | `cargo test --workspace` 全绿；录音/内录各自落盘 |
| **S1** | 模型 + 存盘 + wav 读取 + 音频片段（先不播）+ 编排区波形 + 检查器 | 手放一个 wav 进工程能显示波形；存盘/重开往返；旧工程不变 |
| **S2** | 引擎播放/混音/循环/seek + 片段增益/淡入淡出 | 离线渲染含音频片段，peak 非零；实时播放与 MIDI 同步 |
| **S3** | 麦克风/loopback 录音进音频轨（环形缓冲→wav→峰值→片段）+ 录音偏移 | 按 R 录 4 小节，停止后出现波形并能播放；撤销只删片段 |
| **S4** | 打磨：监听、倒计时、削顶提示、文件清理、性能 | 按 E5 的验收口径跑 4 轨（含 2 轨音频） |

## 10. 测试

- core：`TrackKind`/`AudioClip` serde 往返、旧工程默认值、`validate` 双内容拒绝、
  音频 `length` 随速度重算；
- audio：wav 读（PCM16/24/32f、多声道）、重采样、离线渲染含音频片段的 peak/RMS 与位置、
  seek/loop/暂停清音；
- app：录音事务（插入片段一次撤销）、缺失文件提示、波形点击/拖动命中；
- 手动：麦克风 4 小节录音、loopback 录系统播放、耳机监听（避免啸叫）。

## 11. 开放问题

- 录音偏移是全局值还是每设备？先全局 + 设置项，后续做校准；
- 波形峰值存内存还是 sidecar（`.peak`）？先内存，长录音再落 sidecar；
- 采样率不一致的重采样质量：线性够不够，是否需要 rubato/FFT；
- 多轨同时录音/overdub 的调度（S4 以后）；
- 音频导出（和现有 `render_offline` 合并）另开计划。
