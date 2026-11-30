# AGENTS.md

本文件约束在本仓库工作的 AI / 人类协作者。开始改代码前，按顺序读：

1. `README.md`
2. `docs/MVP_PLAN.md`
3. 本地开发日志（不随公开仓库分发；公开结论以 `docs/` 为准）
4. 本文件

如果文档和代码冲突，以代码和 `cargo test` 的结果为准；改完代码后同步文档。

## 当前状态

- UI demo 已完成：菜单栏、工具栏、浏览器、编排区、检查器、钢琴卷帘、88 键键盘、状态栏。
- 主线音源路线是 **sfizz + SFZ**，走 sfizz 原生 C API；VST3 是默认构建包含的可选模块
  （`motiflow-vst3`），可用 `--no-default-features` 构建纯 CLI/MCP/headless 版本。
- `crates/motiflow-core` 已有 `project`（工程/轨道/片段）和 `schedule`（绝对 tick 事件）。
- `crates/motiflow-audio` 已是多轨引擎：块调度、每轨 SFZ 音源、混音
  （volume/gain/pan/mute/solo）、transport、节拍器、设备选择、`render_offline()`。
  **内置合成器已删除**：轨道没挂 SFZ 就是不发声（`Instrument::Unloaded`）。
- `crates/motiflow-sfizz` 已封装 `sfizz.dll`，离线 smoke test 通过。
- `vendor/sfizz/` 是 sfizz 1.2.3（BSD-2-Clause；静态依赖与 Faust 例外见
  `vendor/sfizz/THIRD-PARTY.md`）；`vendor/pianos/` 是本地音色库，不进仓库。
- 旧 Kontakt VST2 外壳已验证为“能加载、编辑器能开，但音频不回传宿主”，**不作为产品路径**。
  VST3 垂直切片已用 TestSynth 离线验证，Kontakt 8 也已在独立音频宿主中实机
  加载、开窗、出声。Kontakt 音色 state 的保存/恢复仍不可靠；录音、音符/片段/
  表情编辑已走时间线热更新，撤销/重做、轨道增删/重排和设备切换仍会重建引擎。
- 主 UI 的播放/暂停/停止/回开头/跳结尾/循环/节拍器已接音频引擎；轨道头
  M/S 也接实时 mute/solo。UI 的 Pad 用 `assets/pads/warm_pad/` 的 SFZ，
  headless demo 用 Headroom。UI 工程直接用 `motiflow_core::project::Project`，
  不再维护第二套绘制结构。
- M2 已落地：UI 虚拟键盘/电脑键盘/`midir` MIDI 输入走 `motiflow-audio::live`
  无锁队列实时发声（`midir` 设备/监听线程在 `motiflow-workspace::midi`）；
  录音事件由音频线程打 tick，UI 配对成 clip；钢琴卷帘
  基础编辑、片段移动/改长/复制/删除、undo/redo 已接。
- 工程存盘已接：`.mtfl` 单文件（zip）、文件菜单、`Ctrl+N/O/S`、未保存确认、最近工程、原子写盘。
- 轨道可增删改名；检查器音量/声像可拖。
- **增益是音源的属性**（`instruments.json` 里每条一个 `gain_db`，±36 dB）：
  只存这一处，**工程文件里没有增益字段**（`Track` 没有 `gain`）。
  引擎建轨时按音源路径查 `InstrumentGains`；调增益走 `Engine::set_track_mix` 实时下发。
  控件在浏览器音源列表里，不在轨道检查器里。音轨之间的平衡由推子负责。
  实机声卡已确认出声（UI 默认设备）。
- 打开/另存为/导入音源用系统原生文件对话框（`motiflow-ui` 私有的 `dialogs` 模块 + `rfd`），不再自绘路径输入框。
- 音源走**导入登记**：浏览器只列已导入的 `.sfz`（配置目录 `instruments.json`），
  入口是 文件 → 导入音源…（或浏览器右上角「导入」），双击挂到选中轨（换音源走后台构建：
  `assign_instrument` → `after_edit` → `flush_audio` → `AudioLoader` worker → `AudioController::open`）；
  首次启动自动登记随程序自带的 `assets/pads/warm_pad/`。新轨道默认不带音源。
- 设置面板（左下角齿轮）：输出设备、缓冲、采样率、主输出、节拍器音量、MIDI 输入、
  限幅器；存在 `%APPDATA%/motiflow/settings.json`（设备存名字不存下标，找不到回落系统默认）。
- 主总线：`Engine::set_master_gain` + 可选限幅（`motiflow-audio/src/limiter.rs`，
  无 look-ahead）；状态栏常驻主输出推子和 GR 读数。
- 顶栏 BPM 可就地输入；拍号（分子 1–32 + 分母 1/2/4/8/16/32）与
  调性（12 根音 × 大小调，`core::project::Key`）是弹层选择。
  播放中改速度/拍号走控制线程预分配的 `Arc` + generation，在音频线程块边界以
  `try_lock` 换表并交还旧表，不阻塞、不释放旧表、不重载音源。
- 调性参与卷帘显示（音阶外压暗 + 键列 ACCENT），但仍不参与调度。
- UI 仍不是完整产品：音阶高亮、编排区多选/框选已接；
  工程轨道树**不做**（轨头 + 检查器已覆盖选轨/换音源）。
  剩下的按 `docs/BASELINE_PLAN.md` / `docs/EXECUTION_PLAN.md` 排期（P6 与 E4 已完成；E5 稳定性与性能进行中，当前分支 `feature/p6-e5-stability`）。
- 工程长度（P1）与片段边界/重叠（P2）已完成：长度字段非破坏（缩短不动数据，
  范围外虚线灰显）；拖动自动延长只增不减；**片段边界就是播放边界**，
  同轨禁止重叠——拖动是「挡住」（停在最后合法位置 + 红框），粘贴/录音落点被占直接拒绝。
- **音频录制（`feature/audio-recording` 分支）**：主程序仍然只有 MIDI 轨；
  `motiflow-audio::capture` 提供麦克风（cpal）和系统内录（WASAPI loopback），
  `motiflow-record` 是验证工具（→ wav，不碰工程）。音频轨的数据模型、引擎混音、
  UI 波形和录音进轨设计稿见 [`docs/AUDIO_TRACK_DESIGN.md`](docs/AUDIO_TRACK_DESIGN.md)，
  按 S1–S3 落地。识别实验已移除，不再维护。`motiflow <工程.mtfl>` 命令行入口保留。
- **音频导出已接（`feature/audio-export` 分支）**：文件 →「导出音频…」或
  `motiflow --render out.wav [工程]`。渲染统一走 `motiflow-audio::export` 的
  `OfflineSession`（和实时播放同一套建轨/混音/主总线），先写 `.part` 成功后才改名；
  后台线程 + 进度 + 取消。**不要再另写一套离线渲染**，也不要直接
  `File::create(目标)` 写导出文件。

## 1. 分层与硬约束

| crate | 职责 | 硬约束 |
|---|---|---|
| `motiflow-core` | 时间、工程模型、调度纯函数 | 不碰 IO/音频/采样率；默认零第三方依赖 |
| `motiflow-sfizz` | sfizz C API 包装 | 不碰 UI/音频设备；只负责加载、MIDI、渲染 |
| `motiflow-audio` | cpal 输出/输入、transport、混音、SFZ 节点 | 唯一允许知道“采样率/秒/块大小”的地方 |
| `motiflow-workspace` | 编辑事务与 `Session`、`.mtfl`/旧 JSON 工程文件、音频控制与后台加载、MIDI（`midir`）、音源库/设置、Agent API、`project_metrics` | 不许依赖 `eframe`/`egui`/`rfd`/`rmcp`/`tokio`；不直接碰音频线程内部状态 |
| `motiflow-ui` | 全部 eframe/egui 界面：`menu`/`widgets`/`theme`、`chrome`/`arrange`/`lanes`、`dialogs`、`bench`/`probe` | 公开入口只有 `App::new`/`open_project`/`eframe::App`；只经 workspace 公开 API 读写工程，不自己建引擎、不自己压撤销 |
| `motiflow-app` | 二进制：CLI、GUI 组装、MCP stdio 传输、`--audio-host` 子进程、console/logging | 不画界面（`Painter`/`egui::Ui` 只在 ui crate）；`eframe`/`rfd`/`motiflow_ui` 只在 `main.rs` 的 `gui` 门后 |
| `motiflow-record` | 录音验证工具：麦克风/系统内录 → wav | 不碰工程；只写音频文件 |

- 依赖方向单向：`motiflow-app` → `motiflow-ui` → `motiflow-workspace` → `motiflow-audio` / `motiflow-core`。
  `motiflow-app` 的包名/bin 名（`motiflow`）和 `default = ["vst3", "gui"]` 是外部契约
  （发布脚本、便携包、命令行都依赖），`gui` 必须是可选 feature。
- 工程数据里的位置一律用 `Tick`（`PPQ = 960`），**不要把 `f64` 秒写进工程**。
- `motiflow-core` 需要序列化时用 optional feature，不把 `serde`/IO 变成默认依赖。
- 不要让 `motiflow-app` / `motiflow-ui` / `motiflow-workspace` 依赖 `cpal`/`sfizz` 的内部类型；通过 `motiflow-audio` 的 API 交互。

## 2. 实时音频规则

- 播放头由音频线程拥有；UI 只能读原子量，**禁止用 `dt` 推进播放头**。
- **块内 tick↔采样一律用 `timeline::SegmentTime`**（按速度表积分），不要拿
  `Transport::ticks_per_sample()` 乘帧数：速度点可能落在块内，线性外推会差出
  几十帧。节拍器、实时事件时间戳、时间线事件偏移都走这一份换算。
- 音频回调里禁止：堆分配、文件 IO、`println!`、阻塞锁、`unwrap` 锁、加载/释放 SFZ、panic。
- 音频线程与 UI 之间用无锁队列/原子量；控制命令在块边界处理。
- 停止、定位、循环回绕、换设备、关闭窗口都必须按语义清音，不能留挂音。
  全局 `AllSoundOff + None` 走独立原子标志，不占普通 MIDI 队列；通用单轨清音仍按事件顺序。
  切轨只释放旧监听轨的实时键：`Engine::release_live_note` 写按轨 128 键原子 Note Off 位图，
  音频线程在旧队列之后消费，队列饱和也不能丢；不要用全局清音误伤其它轨的时间线。
- CPAL 流错误只发布给 `Engine::take_stream_error` 并唤醒 UI；恢复决策在 UI/控制线程做，
  实际建流/SFZ 加载在 `AudioLoader` 后台 worker 做。优先按名字恢复原设备，回退后不自动续播。
- UI 的所有引擎重建都走单个 `AudioLoader`：在途最多一份、pending 只保留最新快照；
  旧引擎先 stop/全局清音再交 worker 销毁。加载期走带修改 `ResumeIntent`，关窗作废旧任务；
  过期结果不得安装或触发旧设置回退。不要在 UI 线程直接 `AudioController::open`。
- **结构编辑不得发 `Command::Load`**：加/删/重排轨、改工程长度、撤销/重做走
  `Command::SyncProject`（`RendererHandoff` 交接 + 按 `TrackId` 复用 `Source`）。
  `Command::Load` 只用于打开/新建工程、设备/采样率/缓冲变化、宿主重启。
  新插件实例必须在交接窗口（回调不跑 `process()`）里恢复 state，再交回调取回。
- **VST3 state 只能在实例进音频图之前 `setState`**：打开工程走
  `Engine::restore_vst3_states_batch`，换源走 `replace_track_instrument` 的 `state` 参数；
  不要在实例已经 `process()` 时从控制线程调 `setState`。
- **state 键是 `Track.uid`，不是 `TrackId`**：`TrackId` 删最大号轨后会复用；
  删除/换源时按 `(track_uid, plugin_path)` 管理保留池。
- **VST3 state 只存在工程 `.mtfl` 里**：zip 里的 `vst3/<track_uid>.state`
  是唯一持久化位置；不要再写/读 `<工程>.motiflow-data` sidecar、两阶段
  manifest 或 autosave 目录。`StateStore` 只用于换设备/采样率/整引擎重建前的
  临时内存交接（`project_bundle::capture_states` / `write_handoff`）。
- **打开/保存只走 `project_bundle`**：`save` 原子写 zip（bincode `project.bin` +
  `midi/<clip>.bin` + state）；`load_any` 只把旧 JSON 当只读兼容，下次保存转新格式。
  不要在 UI 里再写 JSON 工程，也不要让 state 落在工程目录旁边。
- **检查器每轨状态用 `TrackStateReport.track_uid`**：不要用 `TrackId` 当键，
  删除最大号轨后它会复用。
- **sfizz 的 preload 必须覆盖起音段**：sfizz 默认只预载 8192 个 float
  （约 0.09 秒立体声），长钢琴采样在播到约 0.2 秒后就会因为流式读盘跟不上而
  断掉——听起来就是“某些音特别弱”。`SfizzSynth::load` 固定设成
  `PRELOAD_FLOATS = 65536`（约 0.7 秒）；改小会复现断音，调大只会线性拖慢加载
  （1M floats 时 Headroom 要 2.4 秒），没有收益。smoke test 会断言这个值。
- **采样库本身的按音高电平/音色差异不补偿**：Headroom Piano 的采样块之间
  有电平和音色差异，**不要**加逐键增益表，也不要重写 vendor 里的 SFZ
  （用户不接受音色变化）。曾尝试展开成扁平 SFZ + 逐键 volume 补偿，已撤回；
  引擎只做整体音源校准（`gain_db`）。
- **`MemoryStream` 必须按 VST3 SDK 语义实现**：`read`/`write` 的
  `numBytesRead`/`numBytesWritten` 可以为 null；`seek` 的 result 可以为 null，
  且允许 seek 到当前长度之后（写时再扩容）。严格拒绝会让 Kontakt 的
  `getState` 返回成功但写 0 字节——这正是“保存工程后 Kontakt 没音色”的根因。
- **采样率热切换要清交接请求**：`Engine::reconfigure_sample_rate` 从
  `RendererHandoff::grab` 拿到 Renderer 后，装新流前必须把 `request` 清掉，
  否则新流每块淡出/取回，实机是持续“滋啦”声。
- **不要在活 Kontakt 上 `setupProcessing`**：Kontakt 会弹 “Please close and
  restart Kontakt after a sample rate change!”。检测到 Kontakt 时走整引擎重建：
  先用 `capture_states` 把当前音色抓成内存 handoff，关窗后新实例 setState 并自动
  重开编辑器；播放头会短暂停顿，但音色必须恢复。
- **删轨/换源先 `hide` 进保留池**：VST3 实例最多保留 4 个，undo 按
  `(track_uid, plugin_path)` 复用；不要为了省内存立刻 `close`/drop component。
- **VST3 UI 命令必须带超时**：open/state/close/hide 统一 10s；超时把句柄标记
  closed，不能把 UI 线程无限期挂住。
- **宿主进程退出时不要 drop Engine/走 Kontakt 析构**：Kontakt 会在
  `bmemory.cpp` 对未锁定页 `VirtualUnlock`，刷 `errno=158`。退出时直接
  `mem::forget(engine)` + `process::exit`，内存交还 OS；不要用 stderr 过滤
  掩盖这些日志。
- **不要周期/退出自动保存**：工程状态只由 Ctrl+S 写进 `.mtfl`。
  换设备/采样率/换源/删轨这种会销毁实例的内部重建，只把当前音色抓成内存临时
  handoff，不能写 `<工程>.motiflow-data`，也不能每 15 秒或关程序时偷偷写。
- **离线导出也要恢复 state**：插件轨导出前必须把 bundle 里的 state（或当前实例
  抓到的 handoff）交给离线引擎，否则导出的只是默认音色。
- MIDI 事件要带块内 sample offset；同一 tick 的顺序：note off 在 note on 前。
- 播放循环时，块要跨 loop 边界拆分；不要在回绕后用回绕后的 tick 当扫描基准。
- 渲染缓冲在控制线程预分配，音频回调只复用；块大小不得超过 `sfizz_set_samples_per_block`。
- 设备选择是必需功能：Windows 默认输出经常是显示器 HDMI，不能假设用户听得到。
  cpal 打不开设备时显示错误，不要静默失败。

## 3. sfizz 使用规则

- 动态加载 `vendor/sfizz/bin/sfizz.dll`；打包时复制到 `motiflow.exe` 同目录，或设置 `MOTIFLOW_SFIZZ_DLL`。
  便携包用 `scripts/package-portable.ps1` 打（exe + `sfizz.dll` + `assets\` + `projects\`，
  静态 CRT 编译，目标机器不用装 VC 运行时），细节见 `docs/PORTABLE.md`。
- UI 默认 pad 音色在 `assets/pads/warm_pad/`，可用 `MOTIFLOW_PAD_SFZ` 覆盖；
  headless 默认钢琴音色用 `MOTIFLOW_SFZ` 覆盖。
- 音源必须**先导入**才进列表：单文件导入登记路径并装到当前选中轨，目录扫描只建库；
  都不复制采样。登记表在 `%APPDATA%/motiflow/instruments.json`（`MOTIFLOW_CONFIG_DIR` 可覆盖）。
  导入目录时递归最多 4 层、跳过 `Samples/`、最多 1000 个，不要在 UI 线程扫全盘。
  排查用 `motiflow --list-patches`。
- **SFZ 加载在专用后台控制 worker**（不是 UI 线程）；加载完把 `SfizzSynth` 所有权移交给音频线程。
- 音频线程只做 `note_on/note_off/cc/render/all_sound_off`；不要在音频线程 `sfizz_load_file`。
- 换音色/销毁时把旧 `SfizzSynth` 回传控制线程再释放；不要在回调里 `drop`。
- 一个 track 一个 `SfizzSynth`，stereo 输出；MVP 不做多输出/多通道 rack。
- 工程只存 SFZ **路径**；找不到文件时轨道标记离线，不崩溃、不自动扫描全盘。
  默认示例音色不能用裸相对路径，必须从 cwd / exe 祖先 / workspace 根解析。
- 不要直接读 `.nki`；Ivory 要转换/另做映射，sfizz 只认 SFZ。
- SFZ 的键位范围用 `lokey`/`hikey`，不要写 `key=21-108`（sfizz 会静音）。
- **力度分层是音色的属性**：引擎把 MIDI 力度原样交给 sfizz，不要加缩放/曲线。
  多层音色用 SFZ 的 `lovel/hivel`（可配 `group_volume` 逐层校准）；验收跑
  `python tools/measure_velocity_layers.py`（同音高多力度 → 导出 → 谐波对比，打印 PASS/FAIL）。
- 大音色库（`vendor/pianos/`）不进 git；只保留下载说明/署名。

## 4. UI 规则

- 界面只住 `motiflow-ui`（`crates/motiflow-ui/src/`）：`motiflow-app` 不画界面，只做
  CLI / MCP stdio / `--audio-host` / GUI 组装。对外的公开面只有 `App::new` +
  `App::open_project` + `impl eframe::App`，其余类型和函数都是 `pub(crate)`。
- **`App` 只有两半，不要再加第三个散装字段**：`state: AppState`
  （`crates/motiflow-ui/src/state.rs`，应用运行状态：工程会话与跨帧引用、音频引擎与后台构建、
  插件 state、设备与设置、MIDI 与实时演奏、录音、导出、剪贴板与编辑设置）和
  `view: ViewState`（`crates/motiflow-ui/src/view_state.rs`，egui 视图与交互：坐标与命中矩形、
  面板显隐/宽高、滚动缩放、弹层与内联编辑、拖拽、多选集合、浏览器搜索、电平表弹道、
  窗口标题缓存）。分组看的是「下一帧不画也不会改变工程/声音」——会改变的那一半归
  `AppState`。**不许写 `Deref`/`DerefMut`**：调用点一律显式 `self.state.x` / `self.view.x`，
  `crates/motiflow-app/tests/architecture.rs` 会拦住第三堆散装字段和旧的扁平写法。
- 现阶段是自绘 UI：继续用 `Painter` + `theme` token，不要混入 egui 默认皮肤。
- 文本输入用 egui `TextEdit` 叠层（IME/剪贴板/选中），外框仍自绘。
- **弹层只有一套画法**：`crates/motiflow-ui/src/menu.rs`。面板（`frame` /
  `paint_panel`）、行（`item` / `check` / `check_tag` / `detail` / `heading` /
  `separator`）、开合（`dropdown` / `context`）都从那里取；不要在调用点自己搭
  `egui::Popup` / `ComboBox` / `selectable_label`，也不要手写第二份面板 + 行。
  `crates/motiflow-app/tests/architecture.rs::popups_are_drawn_in_one_place` 会拦住第二套
  （架构测试留在 `motiflow-app` 包里，但扫描三个 crate 的源码）。
- **文件选择用系统原生对话框**（`motiflow-ui` 私有的 `dialogs` 模块，底层 `rfd`）：打开/另存为/导入音源
  都走 Windows 的 `IFileOpenDialog`。最近位置、网络盘、搜索、类型过滤、无障碍是系统
  替我们做的，自绘一套追不上。不要再自绘文件浏览器。
- **每个可见控件必须对应真实行为**；做不到就隐藏/删除，不能留假按钮、假数据、点了没反应的菜单。
- **工程最终提交只有一个边界**：UI 编辑走 `Session::apply`，Agent 走
  `Session::apply_labelled`；两者共用私有提交实现，纯函数放 `edit/*` 并返回 `ChangeSet`。
  `Session`、`edit/*` 和 Agent API 都在 `motiflow-workspace`（`motiflow_workspace::session` /
  `motiflow_workspace::edit` / `motiflow_workspace::api`），UI 侧只有 `AppState.session` 这一份。
  UI 只读 `App::project()`；不要自己 `push_undo`，也不要绕过
  `request_audio_rebuild` / `flush_audio` 自己建引擎，更不要直接改工程。
  现状（P0/A/B/C 已完成）：一次性编辑走 `Session::apply`，「要不要重建音频」由
  `motiflow_workspace::audio_controller::plan` 统一回答、帧末合并；拖动走手势事务
  （`begin_gesture` / `commit_gesture` / `cancel_gesture`），`push_undo` 已清零；
  引擎创建收口到 `motiflow_workspace::audio_controller::AudioController::open`，
  UI 不再自己建引擎；音频快照私有（`snapshot()`），应用级设置走
  `motiflow_workspace::settings_controller::SettingsController`。这三条由
  `crates/motiflow-app/tests/architecture.rs` 固定。**新写的代码必须先满足这条**：
  不要在绘制函数里直接改工程，也不要在手势里做一次性编辑（会被 debug 断言挡住）。
  **写入口目前有四条调用路径**：`Session::apply`（UI 一次性）、
  `Session::apply_labelled`（Agent，经 `api::Document`，与前者共用提交实现）、
  `write_project`（手势里每帧）、`write_tempo_point`（速度点拖动专用，内部也走
  `write_project` + `edit::project`）。再扩路径之前先想清楚，并同步
  `architecture.rs` 的 grep 断言。
- **拖动类编辑**：`begin_gesture` 只快照一次，过程中只改受影响对象，`commit` 时产生一层撤销；
  `commit_with_changes` 从真实事务起点计算最终 Moved/Resized，不在逐帧路径发中间事实。
  不要每帧压栈，也不要每帧克隆整份 `Project`（`Project` 里全是嵌套 `Vec`/`String`）。
  速度点拖动就是按这条做的：`TempoMap::set_point(index, tick, bpm)` 就地改一段，
  不整表替换。收尾前先判 `in_gesture()`——句柄被 `cancel_gesture` / 换工程丢掉之后
  不能再写，也不能再把状态栏刷成「松手落地」。
- **跨帧状态用稳定 ID**（`TrackId`/`ClipId`），不要存 `Vec` 下标；下标只在当帧命中测试与绘制里用。
- **同一条规则只写一份**：越界夹取、整组位移收紧、重叠判定这类约束放 `edit/*` 纯函数，
  UI 只传意图。画音符/录音落 clip 已经走 `edit::notes::insert_notes`、
  `edit::clips::add_clip` / `replace_notes`，Agent 摆放走 `edit::clips::place`——别再退回
  UI 或 API 里手写 `push`（`crates/motiflow-app/tests/architecture.rs` 会失败）。
- **片段重叠只有一条判定**：`Track::clip_overlapping(start, end, ignore)`（半开区间，
  首尾相接不算）。粘贴/再制走 `edit::clips::add_clip`，API 摆放走 `edit::clips::place`，
  拖动走 `motiflow-ui` 的 `arrange::apply_clip_drag`，录音落点走 `start_recording` + `clamp_to_next_clip`；
  不要再各写一份区间比较。
- 音频设备、SFZ 路径、MIDI 输入必须能在设置/浏览器里选，不能写死。

## 5. 依赖与许可

- `motiflow-core` 默认零第三方；新增依赖先说明理由。
- 音频只允许 `cpal` + `motiflow-sfizz`；`motiflow-workspace` 只允许
  `midir`/`serde`/`schemars`/`bincode`/`zip` 这类应用服务依赖，
  **不许出现 `eframe`/`egui`/`rfd`/`rmcp`/`tokio`**（也不许依赖 `motiflow-ui`，会成环）；
  `eframe`/`egui`/`rfd` 只属于 `motiflow-ui`，`rmcp`/`tokio` 只属于 `motiflow-app`
  的 MCP stdio 传输层。
- VST3 只允许留在 `motiflow-vst3` + `--features vst3` 的可选模块里，默认构建不加载
  插件 DLL、不启动扫描器；Kontakt 未通过前不得写成“已支持 Kontakt”。
- `sfizz.dll` 是 BSD-2-Clause，`vendor/sfizz/LICENSE` 必须保留。
- 音色库授权要记录：Headroom Piano 是 CC-BY 4.0，发布时要署名；不要把大库提交仓库。
  `assets/pads/warm_pad/` 是项目内生成音色，没有第三方采样。
- `Cargo.lock` 要提交；`spikes/**/Cargo.lock`、`spikes/**/target`、`vendor/pianos/` 不提交。

## 6. 工作流

1. 先 `git status`，确认没有覆盖维护者未提交的改动。
2. 读相关源码和文档；多步骤任务先列 todo。
3. 做最小垂直切片：能编译、能测、能出声，再扩展。
4. 运行验证：
   ```bash
   cargo fmt --all
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   cargo check -p motiflow-app --no-default-features   # 无界面构建不许把 ui/eframe/egui/rfd 拖进来
   cargo test -p motiflow-app --test architecture      # 三个 crate 的架构不变量
   ```
   新增警告要修；已有历史警告不要扩大。
5. 涉及音频改动时，额外跑：
   ```bash
   cargo run -p motiflow-app -- --offline --seconds 2
   cargo run -p motiflow-app -- --headless --device 1 --seconds 5
   ```
   `--offline` 不打开声卡，必须有非零 peak/rms；`--headless` 才验证真实设备。
   记录输出/峰值/声部数；不要在没验证的情况下说“能响”。
6. 更新本地开发日志：日期、阶段、做了什么、验证命令与结果、下一步/阻塞。
7. 只有维护者明确要求时才 `git commit`/`git push`。

## 7. 代码风格

- Rust edition 2024；先 `cargo fmt`。
- 注释/文档/提交信息用中文；标识符用英文。
- 错误用 `Result` + 明确上下文；音频/UI 路径不要 `unwrap()`。
- 纯函数优先放 `motiflow-core` 并写单测；音频/设备相关测试要能在无设备环境跳过。
- 不要为了“看起来完整”写占位实现；占位必须显式标记并登记到本地开发日志/计划。

## 8. Git

- 提交信息用 Conventional Commits：`feat:`、`fix:`、`docs:`、`refactor:`、`test:`、`chore:`。
- 一个提交只做一件事；不要混入格式化全仓/无关重命名。
- 不要提交：`target/`、本地日志、截图、`vendor/pianos/`、spike 的构建产物。
- 提交前看 `git diff --stat` 和 `git status`。

## 9. Definition of Done

一个任务算完成，必须同时满足：

- `cargo fmt --all`、`cargo test --workspace` 通过；
- 新增/修改行为有对应测试或手动验证记录；
- 音频路径无挂音、无回调分配/阻塞；
- UI 没有新增假按钮/假数据；
- 文档（`docs/MVP_PLAN.md`）和本地开发日志已同步；
- 许可/署名没有遗漏。

## 10. 常见坑

| 坑 | 处理 |
|---|---|
| SFZ `key=21-108` 静音 | 用 `lokey=21` + `hikey=108` |
| 测试 SFZ 只有一个 `key=60`，却发 note 69 | 音频测试会 peak=0；音符必须在 `key/lokey/hikey` 内 |
| 循环回绕后事件游标不回退 | 用 `TrackTimeline::reset(loop_start)`，不要写死 0 |
| 离线能响、实时不响 | 两者共用 `build_tracks` + `Renderer`；先跑 `--offline` 排掉设备 |
| Windows 默认输出是 HDMI | 设置里选设备；处理 cpal endpoint 错误 |
| 笔记本扬声器 endpoint 打不开 | 记录错误码，提示用户换输出/检查驱动，不要静默 |
| cpal 0.18 `config` 按值传 | 见 `engine.rs` |
| eframe 0.37 `App::ui` / `Panel` API | 不要照旧教程写 `update(ctx)` |
| sfizz 测试找不到 DLL | `cargo test` 会跳过；设置 `MOTIFLOW_SFIZZ_DLL` 或放到 `vendor/sfizz/bin` |
| 旧 Kontakt VST2 外壳静音 | 已验证，不再投入；Kontakt VST3 以后可选 |
| 大钢琴库加载慢/占内存 | 先测 4 轨；必要时做共享/流式优化，不要盲目加实例 |
| `then_some` 在哨兵值上立即求值 | `decode_track_id(0)` 曾因此下溢 panic；用 `then(|| ...)` |
| UI/MIDI 实时事件走音频回调 | 只允许无锁队列；不要用 UI 帧轮询推进演奏时间 |
| 自绘面板里叠的 TextEdit 抢不到焦点 | 打开时无条件 `request_focus`（不能只判断「没人有焦点」），否则输入落到全局快捷键，按 Delete 会删片段 |
| 同一帧先 `ui.painter()` 再 `ui.put(TextEdit)` | painter 是借用；先 `painter().clone()` |
| 跨屏拖动窗口「放大 + 闪烁」（混合 DPI） | winit 0.30.13 在 `WM_DPICHANGED` 里把窗口推回旧屏，反复触发 DPI 变化。用 `vendor/winit`（打了上游 PR #4694）经 `[patch.crates-io]` 顶替；上游发 0.30.x 修复后删 patch + `cargo update -p winit` |
