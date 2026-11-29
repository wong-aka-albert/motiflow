# Motiflow MVP 方案

> 状态：M2 实时演奏 + MIDI 输入 + 录音 + 基础编辑已落地；M1 工程模型已切 core，`.motiflow` 存盘/读取已接；实机声卡听音已确认（UI 默认设备出声），实机 MIDI 键盘录音已通过（录 4 小节 → 改音符 → 回放一致）；浏览器已接真实 SFZ 音色库；M3 的菜单/弹层/快捷键/存盘接线已完成，剩余项见 [`BASELINE_PLAN.md`](BASELINE_PLAN.md)
> 更新：2026-11-13（基础补齐 P0/A/B/C/P1–P6 与 E4 集成验收已完成，下一项 M4，见 [`BASELINE_PLAN.md`](BASELINE_PLAN.md) 附录 D）
> 本文是产品和技术的唯一总计划；`devlog.md` 记录实际进度，`AGENTS.md` 记录开发规范。
> 后续专项：表情功能补全（M5）的 M5a/M5b 与 X4 已落地（表情车道 + CC/弯音全链路 + 轨道音量/声像自动化），见 [`EXPRESSION_PLAN.md`](EXPRESSION_PLAN.md)；Write/Touch/Latch 等 X5 候选仍为后续，不改变上述 MVP 边界。

## 1. 目标

做一个 Windows 桌面编曲工作台 MVP：

- 所有可见 UI 都能用，没有假按钮/假数据；
- 接 MIDI 键盘，虚拟键盘/电脑键盘也能弹；
- 输入的音符能录进 clip；
- 播放时通过软音源发声；
- 工程能保存/加载；
- 编排区、钢琴卷帘、检查器、浏览器、设置都能实际操作。

### 不做什么（MVP 边界）

- 不做音频录制、音频导出；
- 不做自动化包络、MPE、MIDI CC 录制；
- 不做多输出/多通道 Rack；
- 不做 VST3 插件宿主/插件扫描器；
- 不做 Kontakt 集成（以后可选）；
- 不做 macOS/Linux。

## 2. 关键技术决策

### 2.1 音源：sfizz + SFZ

- 使用 **sfizz 1.2.3**（BSD-2-Clause）的原生 C API，而不是 VST3 宿主。
- 动态加载 `vendor/sfizz/bin/sfizz.dll`；一个轨道一个 `SfizzSynth`。
- 工程只保存 SFZ 路径，不保存采样数据。
- 默认示例音色：
  - headless：`vendor/pianos/headroom/Headroom Piano (NoFX).sfz`，5 层力度，
    约 150MB，CC-BY 4.0；本地音色库，不进 git；发布时要署名。
  - UI pad：`assets/pads/warm_pad/warm_pad.sfz`，项目内生成的 4 秒单采样，
    没有第三方素材，随仓库提交。
- 备选：Salamander Grand Piano（CC-BY）、Ivory 转换后的 SFZ。

本地音色库复现：

1. 下载 <https://github.com/sfzinstruments/BengtNilsson.HeadroomPiano> 的 zip；
2. 解压到 `vendor/pianos/headroom/`，确认存在
   `Headroom Piano (NoFX).sfz` 和 `Samples/`；
3. 运行 `spikes/sfizz-host` 验证。

`vendor/pianos/` 不进 git；没有音色库时，`spikes/sfizz-host` 会退回测试用正弦 SFZ。

### 2.2 Kontakt 不再阻塞 MVP

- 本机的 Kontakt 6.3.2 portable 是 VST2 外壳：
  - 能加载、能开编辑器、编辑器试听能响；
  - 但插件音频不写回宿主缓冲区，宿主 MIDI 也收不到输出。
- 结论：这个 portable 版本不能做进程内宿主；不再投入。
- 以后如果有 VST3 版 Kontakt（6.6+ / 7 / 8），可以作为可选音源另做宿主模块。

### 2.3 为什么不用 rustysynth + SF2

- rustysynth 更简单、纯 Rust，但 SF2 表现力有限，大钢琴库要全量进内存；
- sfizz + SFZ 更接近 Kontakt 的采样能力：力度层、release、round robin、keyswitch；
- sfizz 还能验证“通用采样器”这个产品方向。

### 2.4 分层

```
motiflow-core      时间/工程模型/调度纯函数（无 IO/音频/采样率）
motiflow-sfizz     sfizz C API 包装（已完成）
motiflow-audio     cpal + transport + 每轨 SFZ + 混音 + 节拍器
motiflow-workspace 编辑事务（Session/ChangeSet）+ 工程文件 + 音频控制/后台加载
                   + MIDI + 音源库/设置 + Agent API + project_metrics
motiflow-ui        eframe/egui 自绘界面（菜单/控件/主题、编排区/卷帘/车道、
                   弹层、测试台）+ 系统原生文件对话框
motiflow-app       二进制：CLI + GUI 组装 + MCP stdio + --audio-host 子进程
```

依赖方向单向：`motiflow-app` → `motiflow-ui` → `motiflow-workspace` → `motiflow-audio` /
`motiflow-core`。`motiflow-workspace` 是「没有画面也能跑」的应用服务层（不许依赖
`eframe`/`egui`/`rfd`/`rmcp`/`tokio`），`motiflow-ui` 是唯一画界面的 crate，
二进制只剩组装与协议传输；`--no-default-features` 关掉 `gui` 后 `motiflow-ui` 整个不在依赖树里。

### 2.5 线程模型

```
UI 线程 ──最新工程快照──▶ AudioLoader 后台 worker ──加载 SFZ / 创建 SfizzSynth──▶ 音频线程
       ▲                                      │                              │
       └──── 原子量：位置/电平/声部数 ◀────────┴──────────────────────────────┘

MIDI 线程 ──无锁队列──▶ 音频线程：Note On/Off + sample offset
```

约束：

- 播放头由音频线程拥有，UI 只读；
- 音频回调不分配、不加阻塞锁、不读文件、不打印；
- SFZ 加载/释放只在控制线程；音频线程只 render；
- stop/seek/loop/切轨/换设备都发 `all_sound_off`；
- 音频线程与 UI 用命令队列/原子量，不用共享 `Mutex<Project>`。

## 3. M0：已完成与已验证

| 项 | 结果 |
|---|---|
| UI demo | 菜单栏/工具栏/浏览器/编排区/检查器/卷帘/键盘/状态栏已自绘 |
| sfizz 1.2.3 win64 | 已下载并放入 `vendor/sfizz/` |
| `motiflow-sfizz` | 动态加载 + C API 包装完成 |
| 离线测试 | `cargo test --workspace` 通过（含 sfizz smoke test） |
| 真实钢琴 | Headroom Piano 通过 sfizz → cpal 出声；`voices=2`，峰值正常 |
| 输出设备 | 默认是显示器 HDMI；笔记本扬声器 endpoint 打开失败，需设备选择 |
| Kontakt | portable VST2 不把音频写回宿主，弃用 |

当前验证命令：

```bash
cargo test --workspace

# 不开声卡，验证 4 轨工程、SFZ 加载、块调度、循环和混音
cargo run -p motiflow-app -- --offline --seconds 10

# 实机播放；设备下标用 --list-devices 查
cargo run -p motiflow-app -- --headless --device 1 --seconds 5
```

## 3.1 M1 当前进度

| 项 | 状态 |
|---|---|
| core 工程模型 / 事件摊平 | ✅ 已完成 |
| 多轨 `SfizzSynth` + 内置兜底 | ✅ 已完成 |
| 512 frame 块调度、显式 note-off | ✅ 已完成 |
| volume/pan/mute/solo 混音 | ✅ 已完成 |
| play/pause/stop/seek/loop | ✅ 已完成（pause 立即静音，不留 release 尾音） |
| 节拍器 | ✅ 已完成（可开关） |
| 输出设备 / buffer 选择 | ✅ 已完成 |
| 采样率选择 | ✅ 已完成（设置面板可选「默认 / 44.1k / 48k / 96k」，切失败自动回退上一个） |
| 离线渲染 `render_offline()` | ✅ 已完成 |
| headless 8 小节 4 轨 demo | ✅ 已完成 |
| `ui/data.rs` 换 core 模型 | ✅ 已完成：`App.project` 直接用 core，删除 adapter |
| UI 播放/暂停/停止/定位/循环/节拍器接线 | ✅ 已完成 |
| UI 轨道 M/S 接实时 mute/solo | ✅ 已完成 |
| 默认 SFZ 路径跨 cwd 解析 / 缺失降级 | ✅ 已完成 |
| 实机声卡确认 | ✅ 已完成：UI 默认输出设备直接出声 |
| `TempoMap` 变速接调度 | ✅ 已完成 |
| `MeterMap` 拍号 core/edit、标尺 UI 与实时节拍器 | ✅ 已完成（含播放中安全换表、seek/loop 重对齐） |

## 3.2 M2 当前进度

| 项 | 状态 |
|---|---|
| 无锁实时 Note On/Off 队列（UI + MIDI 多生产者） | ✅ 已完成 |
| UI 虚拟键盘按下/松开、力度/八度 | ✅ 已完成（鼠标按住持续到松开，八度 −/+） |
| 电脑键盘 A–; 演奏开关 | ✅ 已完成（默认关，左下角开关） |
| MIDI/鼠标/电脑键盘按下时 88 键同步高亮 | ✅ 已完成 |
| `midir` 设备枚举/选择/刷新/热插拔/断连提示 | ✅ 已完成 |
| MIDI Note On/Off、Sustain/CC、All Notes Off 转发 | ✅ 已完成 |
| 监听选中轨，切换轨道实时改落点 | ✅ 已完成 |
| arm 轨 + 录音到新 clip | ✅ 已完成 |
| 录音时间戳由音频线程按 tick 打 | ✅ 已完成（`RecordedEvent` SPSC） |
| 录音时实时显示临时 clip / 音符 | ✅ 已完成（编排区 + 卷帘） |
| 录音结束自动收尾按住音符 / 生成 clip | ✅ 已完成 |
| 量化 | ✅ 已完成（播放菜单开关；网格=吸附档位，预览与收尾同一套转换；`core::quantize` 有 7 个单测） |
| 播放头自由定位 / 时间轴拖动平移 | ✅ 已完成（标尺/底部横向滚动条） |
| 编排区：轨道纵向滚动 | ✅ 已完成（滚轮/右侧纵向滚动条，表头固定） |
| 钢琴卷帘：时间轴 + 时间/音域平移 | ✅ 已完成（顶部时间轴/键列，主网格不平移） |
| 钢琴卷帘：鼠标画音符 | ✅ 已完成（默认指针：空白双击落点、拖右边缘改长；顶栏「+」创建模式与编排区加片段共用，打开后单击落点、拖动定长；都按吸附步长） |
| 钢琴卷帘：建/删/拖/改长/力度/吸附/撤销 | ✅ 已完成 |
| 钢琴卷帘：框选、复制粘贴 | ✅ 已完成（指针模式拖空白框选、Shift 加选（创建模式为 Shift+拖）、Ctrl+点击加减选、整组拖动、Ctrl+C/V 音符剪贴板、Delete 批量删） |
| 编排区：clip 拖动/改长/复制粘贴/右键菜单/Delete 删除 | ✅ 已完成 |
| 编排区：轨道增删改 | ✅ 已完成（加轨 / 重命名 / 删除，右键菜单 + 顶栏「轨道」菜单） |
| MIDI/音频轨：手动片段与同片段补录 | ✅ 已完成（空白处双击或工具栏「+」创建模式单击建对应类型空白片段，按吸附网格落点；MIDI 合并新音符/表情，音频覆盖式补录保留前后采样；均一步撤销） |
| undo/redo（快照 + 拖动合并） | ✅ 已完成（拖动只压一次快照） |
| 检查器音量/声像可编辑 | ✅ 已完成（拖动 + 双击复位） |
| 实机 MIDI 键盘录音验证 | ✅ 已完成（录 4 小节 → 改音符 → 回放一致，无偏移；量化后拖动/改长都对网格） |

> 音频结构性编辑（录音落 clip、改音符、拖片段、换音色）目前会重建引擎；
> 重建时保留播放位置/播放状态，但会有一次短暂的音频重启。后续可做
> 无分配的热替换。

## 4. 数据模型

### 4.1 工程

```rust
Project {
    tempo: TempoMap,
    meter: MeterMap,
    length: Tick,
    loop_range: Option<(Tick, Tick)>,
    tracks: Vec<Track>,
    sections: Vec<Section>,
    chords: Vec<Chord>,
}
```

- 位置全部 `Tick`，`PPQ = 960`；
- `Session` 在应用服务层（`crates/motiflow-workspace/src/session.rs`）：持工程、
  撤销栈、保存点与文件路径，UI/CLI/Agent 都只经它读写工程；
- 插件/采样器状态不进 core；core 不认识 sfizz。

### 4.2 轨道与音源

```rust
Track {
    id: TrackId,
    name: String,
    color: u32,
    instrument: Instrument,
    volume: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    armed: bool,
    clips: Vec<Clip>,
}

enum Instrument {
    /// 还没加载音源：剪辑照常可编辑，但不发声。新轨道默认就是它。
    Unloaded,
    Sfizz { sfz_path: PathBuf },
}
```

- 每轨一个 `SfizzSynth`；没挂音源的轨道静音，不假装有音色；
- 音量/声像在自家混音器做，sustain/CC 转发给 sfizz；
- 找不到 SFZ → 轨道离线，显示错误，不崩溃；
- 工程文件只存路径，不内嵌采样。

### 4.3 MIDI / 录音

- `midir` 枚举设备，支持热插拔/重扫；
- 硬件 MIDI、虚拟键盘、电脑键盘合并为同一事件源；
- 录音时间戳由音频线程按当前 tick 打，不用 UI 时钟换算；
- 录到当前 arm 轨；量化可选项；
- 先只录 Note On/Off，Sustain/CC 现场转发但不录。

## 5. 里程碑

### M1：工程模型 + 音频引擎 2.0（10~15 人日）

已完成：

- [x] `motiflow-core` 加 `project`/`schedule`；
- [x] `motiflow-audio` 块渲染（内部 512 frame）；
- [x] transport（play/pause/stop/seek/loop/metronome）；
- [x] 每轨 `SfizzSynth` + 混音 + volume/pan/mute/solo（内置合成器后来删除）；
- [x] 播放头/电平/声部数原子量；
- [x] 设备选择（输出设备、缓冲、采样率）；
- [x] headless 4 轨 demo：2 轨 SFZ + 2 轨内置，循环播放；
- [x] 离线渲染，便于无设备验证；
- [x] UI 播放/暂停/停止/回开头/跳结尾/循环/节拍器接引擎；
- [x] UI 轨道 M/S 接实时 mute/solo；
- [x] UI 启动时把轻量工程转成 core 工程（Pad 轨用 `assets/pads/warm_pad/` SFZ）；
- [x] UI 工程直接用 core 模型，去掉 `to_core_project` adapter；
- [x] `.motiflow` 单文件存盘/读取（zip：bincode 工程 + MIDI chunk + VST3 state）+ 文件菜单 + Ctrl+N/O/S 快捷键；旧 JSON 只读兼容；
- [x] 默认 SFZ 路径跨 cwd 解析；文件缺失时 Pad 降级内置音色。

剩余：

- [x] 未保存关闭提示 / 放弃确认、最近工程列表（`App::handle_close_request`、`storage::load_recent`、文件菜单「最近打开」）；
- [x] 实机声卡听音确认（默认设备出声，4 轨 warm_pad 同时播放不爆音）；
- [x] `TempoMap` 变速接进音频调度（Transport 持有完整表，块边界安全换表）。
- [x] 实时节拍器读取完整 `MeterMap`（拍距/重音、播放中换表、seek 与循环回跳均有回归测试）。

**P6 / E4 验收（2026-11-13）**：多拍号点 + 速度点 + 循环工程通过真实 App 入口完成存盘重开、
删点与 undo/redo；真实窗口检查编排区/卷帘、跨点播放和循环回跳。旧 `.arranger` / 旧 JSON
工程可直接打开，保存时转成同名 `.motiflow` 单文件，旧文件不被改写；首段编辑/删点不重吸
后续点或循环端点的短小节行为也有回归与说明。全工作区 424 项（423 通过 / 1 ignored）。

**出口**：`cargo run -p motiflow-app -- --headless` 播放工程；停止/定位/循环不挂音；4 轨不爆音。

### M2：MIDI + 录音 + 基础编辑（10~15 人日）

已完成：

- [x] MIDI 设备列表/选择/热插拔/断连提示；
- [x] 实时监听选中轨（硬件 MIDI、虚拟键盘、电脑键盘同一队列）；
- [x] 录音到 clip、音频线程时间戳、停止时收尾按住音；
- [x] all-notes-off（停止/失焦/断连/All Notes Off CC）；
- [x] 钢琴卷帘：建/删/拖/改长/力度/吸附/撤销；
- [x] 编排区：clip 移动/改长/复制粘贴/右键删除；
- [x] 加轨；
- [x] undo/redo（拖动开始压一次快照）。

剩余：

- [x] 录音量化选项（播放菜单，网格直接取吸附档位）；
- [x] 钢琴卷帘框选、音符复制粘贴（含整组拖动与批量删除）；
- [x] 轨道改名/删除、检查器音量/声像可编辑；
- [x] 用真实 MIDI 键盘完成一次 4 小节录音验收（录音 → 量化 → 改音符 → 回放一致）。

**出口**：接 MIDI 键盘录 4 小节 → 改音符 → 回放一致。

### M3：UI 全量接线（15~20 人日）

- 菜单、弹层、快捷键、文本输入（egui TextEdit 叠层）；✅ 文件/编辑/视图/轨道/播放五个菜单都已接线（编辑=撤销·重做·片段剪贴板，视图=面板显隐·吸附·缩放，播放=走带）；BPM/拍号/调性已可编辑（BPM 就地输入，拍号/调性走弹层）；
- 浏览器：✅ 只列**已导入**音源（文件 → 导入音源… 或右上角「导入」，支持 `.sfz` 文件和目录），双击挂到选中轨，缺文件的条目标红；✅ 搜索（Ctrl+F）、拖拽分配到轨头/检查器音色行；⏳ 最近使用、工程轨道树；
- 检查器：音色槽、音量/声像、静音/独奏/录音准备；
- 设置：✅ 输出设备、缓冲、采样率、主输出、节拍器音量、限幅器、MIDI 输入并入面板；⏳ SFZ 目录；
- ✅ 段落/和弦编辑（双击改名/改符号、右键重命名/删除、按小节拖动）+ ✅ 标尺定位 + ✅ 循环范围拖拽；
- ✅ 打开/保存/另存为接 `.motiflow`；✅ 未保存关闭提示/放弃确认/最近工程；
- 逐项检查“控件 → 动作”，移除假控件。

**出口**：UI 控件清单 100% 有真实行为；没有假数据。

### M4：稳定与打包（5~10 人日）

- 4 轨 SFZ 同时播放，测 CPU/内存/加载时间；
- 大钢琴库加载、缺失 SFZ、设备断开、错误提示；
- `sfizz.dll` 随包；Headroom 署名；
- portable zip / 安装包；
- README、devlog、已知问题。

2026-11-14 E5 最新验收见 [`E5_ACCEPTANCE.md`](E5_ACCEPTANCE.md) §10：真实 MIDI 与已测听感由用户
确认通过；切轨使用独立按轨 Note Off 位图，大 SFZ 由单后台 worker 加载并合并连续编辑。
性能采集按用户决定延后，不作为已通过项；性能与组合长跑关闭前不自动进入发布打包。

## 6. 工期

| 阶段 | 人日 |
|---|---|
| M1 工程 + 音频 | 10~15 |
| M2 MIDI + 录音 + 编辑 | 10~15 |
| M3 UI 全量 | 15~20 |
| M4 稳定打包 | 5~10 |
| **合计** | **40~60 人日 ≈ 8~12 周** |

全职、熟悉 Rust/Windows 的估算；加 20% buffer 约 **10~14 周**。  
只做“能弹、能放、能录”闭环：M1+M2，约 **4~6 周**。

## 7. UI 控件清单（M3 验收）

| 区域 | 必须可用 |
|---|---|
| 菜单栏 | 文件新建/打开/保存/另存为（系统原生对话框）；✅ 编辑撤销/重做/复制/粘贴/再制/删除；✅ 视图切换/吸附/缩放；轨道增删/静音/独奏/录音准备；✅ 播放控制 |
| 工具栏 | 播放/停止/录音/循环/节拍器、回开头/回结尾、BPM、拍号、调性、undo/redo、吸附、缩放 |
| 浏览器 | ✅ 已导入音源列表/导入入口/双击加载/移除登记/**音源增益（±36 dB，拖 dB 片）**/✅ 搜索/✅ 拖拽分配；⏳ 工程轨道树 |
| 检查器 | 轨道名、SFZ 音色槽、音量、声像、静音/独奏/录音准备；⏳ 替换/打开目录 |
| 编排区 | ✅ 标尺定位、✅ 循环范围拖拽、✅ 段落/和弦编辑（改名/删除/拖动）、✅ 轨道头操作、✅ clip 创建/移动/改长/复制/删除、✅ 滚动/缩放 |
| 钢琴卷帘 | 音符创建/删除/移动/改长、力度、框选、复制粘贴、吸附、滚动/缩放、试听、播放头 |
| 键盘 | 真实 MIDI 设备、八度、力度、鼠标/电脑键盘、按下反馈 |
| 状态栏 | 设备/采样率/缓冲、CPU/声部数、MIDI 活动、播放位置、录音状态 |
| 设置 | 输出设备、采样率、缓冲、主输出、节拍器音量、MIDI 输入、限幅器、错误提示；⏳ SFZ 目录 |
| 窗口 | 最小化/最大化/关闭、未保存提示、拖动/缩放 |

## 8. 验收标准

1. 接硬件 MIDI 键盘，选中轨道弹奏，sfizz 发声；虚拟键盘/电脑键盘同样有效。
2. 录 4 小节 → 生成 clip → 卷帘改音符 → 回放与录音一致；节拍器/循环/定位正常。
3. 4 轨 SFZ（至少 2 轨真实钢琴）同时播放 8 小节，无明显爆音；CPU/内存可接受。
4. 保存工程、关闭、重开：轨道、音符、SFZ 路径恢复；缺失 SFZ 有明确提示。
5. 所有可见控件都有真实行为；没有假数据/假按钮。
6. 停止、定位、循环、切轨、换设备、关闭窗口都不留挂音。
7. 输出设备可在设置里切换；设备打开失败有错误提示。
8. 打包 portable zip，`sfizz.dll` 随包，Headroom 署名，README 可复现。

## 9. 风险与应对

| 风险 | 应对 |
|---|---|
| 某些 SFZ 用 ARIA 扩展，sfizz 不完全支持 | 先测音色库；优先 NoFX/简单 SFZ；保留 Headroom 作为基线 |
| 大钢琴库加载慢/占内存 | 每轨一个实例，先测 4 轨；必要时共享/流式优化 |
| Ivory `.nki` 不能直接用 | 用 ConvertWithMoss 等工具转 SFZ，或继续用 Kontakt 独立版；不阻塞 MVP |
| Windows 默认输出是 HDMI | 设置里选设备；显示 cpal endpoint 错误 |
| sfizz 线程/销毁约束 | 控制线程加载/释放；音频线程只 render；命令队列 |
| 采样库授权 | 工程只存路径；Headroom CC-BY 署名；大库不进 git |
| UI 范围失控 | 固定控件清单；没实现就隐藏/删除，不放假按钮 |
| 实时爆音/挂音 | 回调无分配/无锁；stop/seek/loop all-sound-off；4 轨压力测试 |

## 10. 下一步

> 分两批收口。第一批（小修补）已完成：三个死菜单接线、过载灯、齿轮弹层、
> 录音期改动提示、Ctrl+C 让位给音符。下面是第二批（新功能）。

1. ✅ 设置面板：输出设备、缓冲、采样率、主输出、节拍器音量、限幅器、MIDI 输入
   （存 `settings.json`）；✅ 采样率切失败报错回退、✅ 音源登记表管理；⏳ SFZ 目录。
2. ✅ 主输出推子 + 限幅：状态栏常驻推子，限幅器有实时 GR 读数；算法见
   `motiflow-audio/src/limiter.rs`（无 look-ahead）。
3. ✅ 顶栏 BPM / 拍号 / 调性可编辑：BPM 就地输入，拍号（分子 + 分母六选一）与
   调性（12 根音 × 大小调）走弹层；播放中改速度/拍号在音频线程块边界生效。
4. ✅ 浏览器搜索/拖拽分配；⏳ 工程轨道树；`sfizz` 换音色仍走整引擎重建（实测约 0.4s），
   用真实听感评估要不要做热替换。
5. ✅ M2 收尾：录音量化、卷帘框选/复制粘贴、实机 MIDI 键盘验收（2026-11-01 通过，见 §3.2 与 `devlog.md`「M2 出口验收」）。
6. 调性接卷帘：音阶高亮 / 只显示音阶内音符（调性目前只是注释，不参与调度）。
