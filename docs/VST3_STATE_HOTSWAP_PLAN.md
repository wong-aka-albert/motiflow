# VST3 状态保存/恢复与热替换专项方案

> 状态：**已实施（D1/D3/D4 主体 + D5 换源恢复 + P0/P1 状态健壮化）**。2026-11-24 实施；
> P0 见 §0.2（稳定 uid / manifest / 超时 / 隔离 / 保留池 / 离线导出 / 关窗警告），
> P1 见 §0.3（两阶段提交 / project_id 重命名 / 检查器状态 / GC+锁），
> D6 与 Kontakt 实测见 §0.4。D2 的强类型 `confirmed/desired/inflight` 没有单独
> 建类，改由 `AudioController::sync_project` 的快照比较承担；D6 已实施，Kontakt
> 的 0 字节 state 是 `MemoryStream` 语义 bug，修好后可保存/恢复，切采样率走
> 整引擎重建。
> 目标：**会话内任何工程编辑都不销毁插件实例**；工程保存/打开/另存为/宿主崩溃重启后尽量恢复插件状态；无法恢复时明确告诉用户，绝不静默丢音色。
> 上游：[`VST3_HOST_PLAN.md`](VST3_HOST_PLAN.md)、[`BASELINE_PLAN.md`](BASELINE_PLAN.md)、[`AGENTS.md`](../AGENTS.md)。
> 范围：`motiflow-vst3` / `motiflow-audio` / `motiflow-app` 的 VST3 路径；不改 SFZ 语义，不改产品非目标。

> **2026-11-25 收口**：插件 state 已改为存进单文件 `.motiflow` zip
> （`vst3/<track_uid>.state`）。本文 §C / §0.3 里的 `<工程>.motiflow-data`、
> committed/autosave、staged manifest/两阶段提交属于历史方案，不再是产品路径；
> `StateStore` 现在只用于换设备/采样率/整引擎重建前的临时内存 handoff。

## 0. 结论先行

现在有两个独立问题，必须分开解决：

1. **热替换**：撤销/重做、加删轨道、重排轨道、改工程长度仍会让音频宿主执行一次 `Command::Load`，把整个 `Engine` 连同所有 Kontakt 实例销毁重建。只要这条路径还在，"编辑一下音色就没了"就一定会复发。
2. **状态**：VST3 state 的恢复顺序写错了（把 controller 自己的字节喂给了 `setComponentState`，且从未调用 `controller.setState`），state 文件又绑在"工程路径 hash"上，保存/另存为/首次保存都不迁移；同时每 15 秒的周期保存会直接覆盖"已保存"的 state，哪怕工程本身没保存。

方案分四条主线：

- **A. 图重建替代整引擎重建**：控制线程把 `Renderer` 临时从音频回调**交还**，在控制线程重排/增删 `TrackNode`（插件实例随节点移动，不重载），再交回回调。回调在交接的几毫秒里输出静音，不做任何分配、加锁或插件销毁。
- **B. 快照 diff 取代 `ChangeSet` 策略**：音频侧不再根据"整份工程被换掉了"直接重建，而是比较"引擎确认装载的工程"和"当前工程"，只有设备/宿主重启等真正需要全量的场景才 `Command::Load`。撤销/重做因此不再重载 Kontakt。
- **C. 工程数据目录 + committed/autosave 分离**：state 跟着 `<工程>.motiflow-data/` 走，保存/另存为/首次保存都有明确迁移；内部重建前只写 `autosave/` 交接，只有用户显式保存才写 `committed/`。
- **D. 协议与可见性**：修正 VST3 state 三步恢复、补 `IAttributeList`、给 state 文件加版本和插件身份；每轨 state 的"已保存 / 插件未导出 / 失败"进入检查器和保存结果，不再只打 `eprintln!`。

**关键前提（必须先实测）**：Kontakt 8 在加载 NKI 后是否导出非空 `IComponent::getState()`。历史记录里它多次返回 0 字节。若仍为 0 字节，**跨进程重启保留 Kontakt 音色不在 VST3 state 能力范围内**；本方案保证"会话内不销毁实例"，并在保存时明确警告"该插件未导出状态，重开可能需重新选音色"，不假装成功。

### 0.1 实施记录（2026-11-24）

已落地：

- **state 协议**：三步恢复（component → controller.setComponentState(component) →
  controller.setState(controller)）、`HostContext::createInstance` 补 `IAttributeList`、
  v2 信封（magic/版本/路径 hash/class ID/插件版本/长度上限），旧 8 字节格式仍可读。
- **结构热同步**：新增 `Command::SyncProject` / `Engine::sync_project`。控制线程先在
  交接窗口外加载新实例，再通过 `RendererHandoff` 把 Renderer 从回调手里接过来，按
  `TrackId + Instrument` 复用节点、重建 `Shared`/`LiveControlState`，最后交回回调。
  回调在交接窗口输出静音，前后各做一次一回调长度的淡出/淡入；超时会撤销请求、旧图
  继续播。撤销/重做、加删轨、重排、改工程长度不再发 `Command::Load`。
- **state 生命周期**：`<工程>.motiflow-data/vst3/{committed,autosave}`；未命名工程用
  `%APPDATA%/motiflow/staging/<会话 id>/vst3/`（新建工程换新 id）。周期保存/退出只写
  autosave，Ctrl+S 才写 committed；首次保存/另存为会先清目标目录、再把旧目录复制过去。
  `Load` 带 `StatePreference`：打开工程/冷启动按 `Committed` 先读 committed，换设备/
  手动重启/宿主崩溃恢复按 `Latest` 先读 autosave。恢复在 `Renderer` 交接窗口里做，
  避免和 `process()` 抢插件状态。
- **换源恢复**：`ReplaceInstrument` 在实例进音频图之前按 `track + plugin` 读
  committed/autosave 并恢复；换源前三步保存旧 state 到 autosave。撤销换源/删轨
  重加能找回音色（前提是插件导出非空 state）。
- **可见性**：保存后宿主异步回 `StateReport`（Saved/Empty/Error/Restored），状态栏
  显示"几轨已保存 / 几轨未导出（重开需重选音色）/ 失败原因"。打开工程时的恢复
  结果也走同一通道。

### 0.2 P0 落地（2026-11-24 第二轮）

这一轮按“先让状态不丢、坏了不拖垮宿主”的顺序补了 P0：

- **稳定轨道 id**：`Track.uid` + `Project.next_track_uid`；旧工程加载时
  `ensure_ids` 补齐，删最大号轨再新建也不会复用 uid。state 的 manifest 以
  `track_uid` 为键，`TrackId` 只用于旧格式兜底；旧 `<id>-<pathhash>.state`
  第一次读到就迁移成 uid 键并删掉旧文件，避免新轨误读被删轨的状态。
- **manifest + 内容寻址**：`<工程>.motiflow-data/vst3/{committed,autosave}/`
  下新增 `manifest.json`（版本、txn、`complete`、每轨 plugin hash/文件/sha256/
  bytes/saved_at/status）和 `states/<uid>-<sha16>.state`。读取时校验 sha256，
  不匹配就移进 `quarantine/` 并清 manifest；manifest 损坏回退
  `manifest.bak.json`；旧 `<id>-<pathhash>.state` 仍可读并自动迁移。
- **保存事务（检测层）**：显式保存生成一个 txn，同时写进工程 JSON
  (`Project.audio_state_txn`) 和 state manifest；打开时 committed 的 txn
  对不上、或 manifest `complete=false`，就拒绝恢复并报警。完整的
  staged-manifest 两阶段提交（JSON 与 state 同时提交）仍留在 P1。
- **超时/熔断**：VST3 UI 命令（open/state/close/hide）统一 10s 超时，超时后
  句柄标记 closed，不把 UI 线程卡死；恢复/保存失败把 state 移进 quarantine。
  宿主 60s 内崩溃两次，下一次恢复自动进入 safe mode（`StatePreference::Skip`），
  跳过所有插件 state，并在状态栏说明；手动重启音频会清掉 safe mode。
- **保留池**：删轨/换源时 VST3 实例不再立即销毁，而是 `hide` 窗口后进
  `Engine.retired_vst3`（最多 4 个）。撤销回来按 `(track_uid, plugin_path)`
  直接复用同一个 component/controller，不依赖插件能否导出 state；超过上限
  按最旧释放，退回 state 恢复。
- **离线导出**：`ExportOptions.state_dirs` 把工程的 committed/autosave 目录
  传给 `render_to_part`；离线渲染按“autosave 优先”恢复 VST3，再渲染，导出
  不再只输出插件默认音色。
- **关窗警告**：恢复/保存后把 Empty/Error/Quarantined 的轨收集成
  `plugin_state_issues`；关窗时先弹“有插件轨的状态无法保存或恢复”，逐条列出
  轨名，确认后再走“未保存改动”那层。Skipped（safe mode）只在状态栏提示，
  不堆进警告。

### 0.3 P1 落地（2026-11-24 第三轮）

这一轮把 P0 里“能检测但不够好用”的部分补成完整流程：

- **完整两阶段提交**：显式保存先把 state 写进 `staging/<txn>.json`（内容文件
  仍在 `states/`），**工程 JSON 成功落盘后**才发 `CommitVst3States`，把
  staged manifest 提升成 `manifest.json`。崩在 JSON 之前：staged txn 和工程
  txn 对不上，打开时不会提升；崩在 JSON 之后、Commit 之前：打开时按工程里的
  txn 自动提升 staged。保存失败/插件返回 Error 时 staged 不完整，不会提升，
  旧 committed 和 autosave 都保留。
- **暂存不丢旧轨**：staged manifest 从当前 committed manifest 起步；这次
  Empty/Error 的轨保留上一份 state，不会因为一次失败把整个 index 清空。
- **project_id / 重命名**：工程 JSON 增加稳定 `project_id`（第一次显式保存
  时补），`%APPDATA%/motiflow/projects.json` 记录 id → state 目录。打开时
  先看新路径的 `.motiflow-data` 是否存在；没有就用 id 找回旧目录。工程只
  改名、没搬数据目录也能恢复；下次保存再把 state 迁到新路径。移动工程时
  连 `.motiflow-data` 一起搬则直接走新路径。
- **per-track 检查器状态**：`StateReport` 带 `track_uid`，检查器 VST3 轨多一行
  “插件状态”（已保存/已恢复/未导出/安全模式/失败/已隔离），完整原因和字节数
  在 tooltip。`TrackId` 复用不会串到别的轨。
- **GC / 锁 / staging 清理**：保存后删 `states/` 里 manifest 不再引用的旧
  sha 文件；`state.lock`（`create_new` + 5 分钟 stale）阻止两个实例同时写；
  清理超过 7 天的 `staging/*.json` 和未命名工程的旧 staging 目录。
- **pending 保存更严**：保存时音频引擎还在构建，装好后只有工程仍干净且
  工程 txn 没变才补写 state；用户在构建期间又改过，就不拿当前实例冒充那次
  保存的状态。

仍未做（P2 / 环境受限）：

- **跨机器重命名**：`projects.json` 在本地配置目录；工程文件单独拷到另一台
  机器、又不带 `.motiflow-data` 时，无法按 id 找回旧 state。带数据目录一起
  移动仍然工作。
- **headless**：CLI `--headless` 只跑内置 demo，没有工程文件；CLI
  `--render <project>` 已经带 state 目录，离线导出会恢复插件状态。
- **插件编辑标脏**已做（见 §0.1）：参数编辑置全局 dirty，显式保存成功后清掉；
  插件参数仍不进 undo。

### 0.4 D6 采样率热切换与 Kontakt 实测（2026-11-25）

耳机接入、WASAPI 可用之后补了实机证据：

- **D6 已落地**：`Command::ReconfigureSampleRate` 复用同一个宿主进程；`Engine`
  停旧流、从回调交接 Renderer，按
  `setActive(0) → setupProcessing(新采样率) → setActive(1)` 改 VST3，SFZ 调
  `sfizz_set_sample_rate`，重建音频轨/传输/节拍器/限幅器，再装新流。TestSynth
  实机验证切换后实例、state 入口、播放头都保留；播放头短暂停顿来自换流，不是
  实例重建。
- **“滋啦”根因**：`RendererHandoff::grab` 留下的 `request` 没清，新流每块都
  淡出再交还 Renderer，形成持续淡入淡出。装新流前清 `request`，并加实机断言。
- **Kontakt 0 字节根因**：最初 `IComponent::getState` /
  `IEditController::getState` 都写 0 字节。对照 VST3 SDK 的
  `MemoryStream` 和 Ardour/JUCE 的 state 路径后确认：我们的
  `MemoryStream` 要求 `numBytesRead/numBytesWritten/seek result` 非空，并把
  `seek` 夹到当前长度；而 SDK 允许这些输出指针为空、允许 seek 到未来位置。
  Kontakt 正好这么用，结果“返回成功但没写”。按 SDK 语义修好后，Kontakt
  导出 4 KB（空 patch）到 64 KB（实际音色）component state，setState 也能恢复；
  实机打开工程日志为 `restored VST3 state Kontakt (64079 bytes)`。
- **Kontakt 采样率策略**：Kontakt 仍不能在活实例上 `setupProcessing`（会弹窗
  要求重启），所以有 Kontakt 时采样率走整引擎重建：先保存 state，再关窗重启并
  恢复；播放头短暂停顿，音色会回来。不再禁止切采样率。
- **未做**：Kontakt 的编辑器窗口不能跨进程保留，重建期间会短暂消失再自动重开。

## 1. 现状取证

### 1.1 会话内仍会销毁插件的路径

> 本节是实施前的取证，保留作回归清单；当前行为见 §0.1/§0.2。

| 触发 | 当前代码路径 | 后果 |
|---|---|---|
| 撤销 / 重做 | `Session::undo` / `redo` 返回 `ChangeSet::replaced_everything`（`session.rs:303`、`:323`）→ `plan()` 见 `project_replaced` 直接 `Rebuild`（`audio_controller.rs:243`） | 撤销一次画音符 = 所有 Kontakt 重载 |
| 加轨道 / 删轨道 / 重排 | `TrackChange::{Added, Removed, Reordered}` 在 `plan()` 里归为 `Rebuild`（`audio_controller.rs:248-257`） | 加一条空轨也会把别的轨 Kontakt 销毁 |
| 改工程长度 | `ChangeSet.project_length` → `Rebuild`（`audio_controller.rs:243`） | 顶栏改小节数 = 全插件重载 |
| 换音源 | `TrackChange::InstrumentChanged` → `Rebuild`；但 `install_instrument_at` 随后又派发 `AudioOperation::Instrument`（`ui/mod.rs:4527`、`:4540`） | 正常路径被第二次派发覆盖成单轨热替换；若已有整重建在途，仍会先完成一次全量重建 |
| 设备 / 缓冲 / 采样率 | `AudioOperation::{Output, Buffer, SampleRate}` → 新 `AudioController` → 新宿主进程 | 全插件重载；这是当前唯一"合理"的全量场景，但恢复能力不足 |
| 宿主崩溃 | 子进程退出，所有实例消失 | 只能靠 autosave 恢复 |

`Command::Load` 的处理在 `audio_host.rs:67-118`：先 `save_vst3_states`，再 `drop(engine.take())`，然后 `open_engine` 重建。实例、编辑器、采样库全部重来。

### 1.2 VST3 state 协议错误

`crates/motiflow-vst3/src/editor.rs:466-491` 的 `NativeEditor::set_state`：

```rust
let (component, controller) = split_state(bytes)?;
if !component.is_empty() {
    component.setState(component_stream);              // ✓
}
if !controller.is_empty() {
    controller.setComponentState(controller_stream);   // ✗ 这里传的是 controller 自己的字节
}
// ✗ 从未调用 controller.setState(controller_stream)
```

按 VST3 规范，恢复顺序应该是：

1. `component.setState(component 字节)`；
2. `controller.setComponentState(**同一份 component 字节**)`，让 controller 与 processor 重新同步；
3. `controller.setState(controller 自己的字节)`（非空时）。

现在第 2 步喂错流，第 3 步整个缺失。对 Kontakt 这种 processor/controller 分离、且 controller 负责界面的插件，这足以让"保存成功、恢复失败"。

另外：

- `HostContext::createInstance`（`host.rs:281-315`）只识别 `IMessage::IID`，不识别 `IAttributeList::IID`；而 `spikes/vst3-probe/src/main.rs:340` 是两者都支持的。插件在 processor/controller 之间传消息时拿不到 attribute list，可能直接放弃同步。
- state 文件是 `u32 component_len + u32 controller_len + bytes`（`editor.rs:458-463`），没有 magic、版本、插件身份；长度不对就整份拒绝。
- 空 state 直接跳过写文件（`audio_host.rs:400`），旧文件会保留。用户装了新音色、插件仍返回 0 字节时，磁盘上留着的是**上一次**的状态，却没有任何标记说明它过期。

### 1.3 state 文件的生命周期问题

`audio_host.rs:355-367` 的路径：

```text
%APPDATA%/motiflow/vst3-state/<hash(state_key, track_id, plugin_path)>.state
state_key = "saved:<工程绝对路径>" | "untitled:<进程 id>"
```

问题：

1. **未命名 → 首次保存**：`state_key` 从 `untitled:<pid>` 变成 `saved:<path>`，hash 全变，之前 15 秒周期保存的 state 全部变成孤儿。用户第一次保存后重开，Kontakt 音色丢失。
2. **另存为**：新路径 = 新 hash，旧 state 不会复制过去。
3. **保存不落 state**：`save_project_to_with_recent`（`ui/mod.rs:3698-3726`）只写 JSON，从不让宿主同步抓取 state。用户按 Ctrl+S 后立刻退出，最后一次修改可能还没到 15 秒周期点。
4. **15 秒周期保存写的是"已保存"位置**：`audio_host.rs:318-323` 只要宿主还活着就写 `current_state_key`。打开一个工程、改一下 Kontakt 音色、不保存工程直接打开另一个工程，第一个工程的已保存 state 已经被悄悄覆盖。这是数据完整性问题，不只是性能问题。
5. **不可携带**：state 在 `%APPDATA%`，拷贝 `.motiflow` 文件到另一台机器不会带 state；manifest 也没有，无法清理孤儿、无法报告"哪轨存了多少字节"。

### 1.4 可见性缺失

- `save_vst3_states` 失败只 `eprintln!`（`audio_host.rs:388`、`:401`），UI 仍然显示"已保存"。
- `getState` 返回 0 字节被当成"没什么可存"（`audio_host.rs:400`），用户无法区分"插件支持且为空"与"插件根本不导出"。
- 插件 GUI 里改参数时，`IComponentHandler2::setDirty` 固定返回 `kResultOk`（`host.rs:336-338`），没有通知 UI，`is_dirty` 只看 `Session` 状态号（`ui/mod.rs:3359`），所以"只改了 Kontakt 音色、没改工程"不会出现星号，也不会触发显式保存。

### 1.5 待实测的 Kontakt 行为

以下不是预设结论，是 D0 必须拿到证据的项：

- 加载 NKI 后 `component.getState()` / `controller.getState()` 是否非空；字节数多少。
- 在 `setActive(1)` / `setProcessing(1)` 前后、`view.removed()` 前后、`setDirty` 之后、不同线程调用，结果是否不同。
- `IUnitInfo` 的 selected unit / program、`IUnitData` / `IProgramListData` 是否能作为 state 之外的恢复线索。
- 恢复三步顺序下，Kontakt 是否真的恢复音色；需要重启进程验证，不能只看返回值。

## 2. 目标与不变量

### 2.1 目标

1. 会话内编辑（音符、片段、表情、录音、混音、自动化、轨道增删、重排、长度、撤销/重做）**不销毁、不重载**未受影响的插件实例。
2. 换音源只换目标轨；其它轨的实例、编辑器、已选音色继续存活。
3. 保存 / 打开 / 另存为 / 未命名首次保存，state 跟着工程走；失败可见。
4. 宿主崩溃/设备切换后，能恢复的尽量恢复；不能恢复的明确说明原因。
5. 所有新增同步路径在音频回调里不分配、不加锁、不 drop 插件。

### 2.2 不变量

- **I1**：`Command::Load` 只在"设备/采样率/缓冲变化、宿主重启、打开/新建工程、手动重启"时发出。普通编辑、撤销/重做、轨道拓扑变化不得发它。
- **I2**：插件实例的销毁只发生在：换音源、删轨、关闭工程/退出、全量重建、宿主崩溃。删轨/换源前先抓 state。
- **I3**：state 恢复严格按 `component.setState → controller.setComponentState(component bytes) → controller.setState(controller bytes)`；任何一步失败都要记录，不允许静默跳过。
- **I4**：state 文件带 magic、版本、插件身份；读不了就报错，不把坏文件当空状态。
- **I5**：只有用户显式保存才写 `committed/`；不做周期保存，只有内部重建前写 `autosave/`。
- **I6**：`AudioController` 的"引擎已装载快照"只在该命令被宿主确认后更新；结构性命令在途时只保留最新 desired，避免用旧快照做错误决策。
- **I7**：UI 线程不做插件加载、不做 `getState` 等待；这些都在音频宿主控制线程或专用 worker 上。

### 2.3 非目标

- 运行期插件进程隔离（现有"音频宿主子进程"边界不变）。
- 多输出、PDC、插件参数自动化车道、插件参数进 undo。
- macOS/Linux。
- 直接解析 `.nki` 或管理 Kontakt 采样库授权。
- 保证"插件不实现 state 也能跨重启恢复音色"；这类插件只能保证会话内不丢，并在保存时警告。
- 多实例同时打开同一个工程的数据目录锁（先登记为已知限制）。

## 3. 目标架构

### 3.1 职责分层

```text
motiflow-app
  Session / Project        工程事实、撤销、存盘
  AudioController          维护 confirmed / desired / inflight，决定同步动作
  AudioLoader worker       慢加载（新音源、整重建）不阻塞 UI

motiflow-audio（宿主内）
  Engine                   控制线程：实例、编辑器、statuses、state 抓取
  Renderer                 音频线程：调度、混音、transport
  Renderer handoff         结构性变化时把 Renderer 交还控制线程做图重建

motiflow-vst3
  实例加载/编辑器/state 协议
```

**策略只在一个地方回答**：`AudioController` 比较 `confirmed` 与 `desired`，产出 `SyncPlan`。`edit/*` 继续只报事实（`ChangeSet`），但音频侧不再用 `ChangeSet` 的 `project_replaced` 直接决定重建。

### 3.2 快照与同步模型

`AudioController` 持有三份状态：

```rust
struct AudioController {
    engine: RemoteEngine,
    confirmed: Project,          // 宿主已确认装载的工程
    desired: Project,            // UI 当前工程（每次编辑后更新）
    inflight: Option<SyncRequest>, // 结构性同步在途
    next_request: u64,
}
```

同步规则：

1. 每次编辑/撤销/重做后调用 `sync(project)`，更新 `desired`。
2. 没有 `inflight` 时，用 `plan(confirmed, desired)` 产出动作：
   - **Realtime**：速度/拍号/循环/混音/自动化/改名，走现有原子量/专用命令。
   - **Timelines**：只有片段内容变了，逐轨 `SetTrackTimeline`（无停顿）。
   - **Graph**：顺序、轨道集合、长度、音源变化，走 `SyncProject`（见 3.3）。
   - **Nothing**：不动。
3. 有 `inflight` 时只更新 `desired`；结构命令回执后，若 `desired != confirmed` 再算一次。这样"加载 Kontakt 很慢、用户继续编辑"不会堆积一串过期命令。
4. `SetTrackTimeline` 这类幂等、顺序有保证、失败只影响单轨的命令，可以发送后乐观更新 `confirmed` 的对应片段；结构命令必须等回执。

`ChangeSet` 继续服务 UI（选择失效、引用修正、状态栏），但不再直接喂给音频策略。`project_replaced` 对音频侧只意味着"请比较快照"，不意味着"请重建"。

**diff 的成本**：按 `TrackId` 比较轨道顺序与音源；逐轨比较 `clips`；只有 `clips` 变了才 `flatten_track`。这与现在 `sync_arrangement` 的逐轨比较同一量级，远低于重载 Kontakt。若以后工程大到比较成为瓶颈，再给 `Clip` 加内容版本号，不预先把复杂度引进模型。

### 3.3 图重建：Renderer 交还控制线程

这是本方案的核心。**不要试图在音频回调里插入/删除/重排 `TrackNode`**：`Vec` 扩容、`Shared` 每轨向量重建、`LiveControlState` 重建都会分配；在回调里做要么违反实时约束，要么把代码写成难以审计的无分配特技。

改成"暂停几毫秒，交还 Renderer"：

```text
UI/宿主控制线程                    音频回调
      │  SyncProject
      ├─ 加载新增/换源实例（慢，旧引擎继续播）
      ├─ 准备 new_nodes / timelines / new Shared
      ├─ handoff_requested = true ──────────────▶ 下一块开头看到标志
      │                                          淡出 → try_send(Renderer)
      │ ◀─────────────────────────────────────── 回调进入 renderer = None，输出静音
      ├─ 拿到 Renderer：
      │    · 按 TrackId 复用旧 TrackNode
      │    · 换掉需要换的 Source / Timeline
      │    · 新轨道插入、被删轨道移出（交控制线程 drop）
      │    · 重建 Shared（顺序、每轨原子量、LiveControlState）
      │    · transport.set_project_end(new_length)
      ├─ send(Renderer) ────────────────────────▶ 回调下一块取回，淡入，继续播
      │  SyncApplied(statuses)
```

要点：

- **回调里只做 `Option<Renderer>` 的取/放和静音输出**，不做 Vec 操作、不加载、不释放插件。
- Renderer 被移出回调后，控制线程独占 `renderer.tracks`，可以安全地 `std::mem::take(&mut renderer.tracks)`、重排；`Shared` 不在旧 `Arc` 上原地改，而是按新图**整体重建**后同时替换 `Engine.shared` 与 `renderer.shared`，避免两个 `Arc` 同时存在时改 `Vec`。
- 旧节点按 `TrackId` 取出复用；`TrackNode` 自带 scratch、自动化缓冲、`Source`，整体移动，不重新分配。
- 被删除的节点在控制线程 `drop`；`TrackNode::drop` 会把 VST3 实例交给 VST3 UI 线程销毁（现有 `release_source` 语义不变）。
- 换音源的节点先 `save` 旧状态（写 autosave），再 `replace_source`；新 `Source` 在交接前已经由控制线程加载好。
- `Shared` 重建时按新顺序生成每轨原子量；`LiveControlState` 重建并按 `TrackId` 复制存活的 CC/Bend 最终状态（至少不能把旧轨状态错配到新轨）。
- 交接前 drain 旧 `LiveReceiver` 已排队的事件，重建后用新 sender 重发；队列满/发送失败要计数并清音，不能静默丢 Note Off。长期做法是把 `LiveControlState` 改成固定槽位 + `TrackId` 映射，交接时只改映射，不必重建队列。
- 交接完成后对所有复用节点 `reset(at)` + `panic()`，播放中再按当前位置 chase；否则旧 Note On / 延音踏板可能留在插件里，出现挂音或"新片段一开就响"。
- 交接期间 `renderer = None`，transport 不前进；交回后从原 tick 继续。结构编辑本来就不是"无缝"操作，几毫秒静音可以接受；用 1–2 ms 淡出/淡入避免爆音。
- 交接超时（例如回调被插件阻塞）：如果 Renderer 还在回调手里，清标志、旧图继续播；如果已经被取走，控制线程必须把原 Renderer 交回，交回失败才静音并报告。不允许把 Renderer 永久留在控制线程。

工程长度变化也走图重建：`flatten_track` 用 `project.length` 截断，长度变了所有相关时间线都要重排；一次交接比"先改 transport 长度、再逐轨换表"更容易保证原子性。

单轨换音源仍保留现有的 `PendingSource` 热替换（无停顿，块边界换指针）；只有"多轨/拓扑"才走 handoff。两者都遵守"旧实例交控制线程释放"。

### 3.4 单轨热替换的语义

`replace_track_instrument` 已经是正确方向：新实例在控制线程加载，音频线程块边界换 `Source`，其它轨不动。需要补三件事：

1. **state 恢复意图**：命令带 `intent: Fresh | Restore`。用户显式换音色 = `Fresh`（不恢复旧状态）；撤销/重做把音源换回来 = `Restore`（从 autosave/committed 按 track + plugin 身份找）。
2. **换之前先抓旧状态**：现有 `save_vst3_states` 只写"当前 state_key"，要改成写当前工程的 autosave（或 committed，取决于是否有显式保存上下文）。
3. **失败可见**：新实例加载失败时保留 `Source::Offline`，状态栏说明原因；旧实例如果已经换掉，不能假装还在。

### 3.5 设备/采样率/缓冲变化

首版保留"全量重建"：保存 state 到 autosave → 新宿主加载 → 按 autosave 恢复。对 Kontakt，若 state 为空，UI 必须提示"切换输出设备会重新加载插件，未导出状态的音色需要重新选择"。

可选 D6（不列入首版 DoD）：Renderer 交还控制线程后，对每个实例在 VST3 UI 线程做 `setProcessing(0) → setActive(0) → setupProcessing(new rate/block) → setActive(1) → setProcessing(1)`，再用同一个 Renderer 重建 cpal 流。理论上不销毁实例，但 Kontakt 对运行期改采样率的行为未验证，必须先做 spike，失败就退回全量重建。

## 4. 音频宿主协议改造

### 4.1 新增/调整命令

| 命令 | 作用 | 是否停顿 |
|---|---|---|
| `SetTrackTimeline` | 单轨调度表替换（音符/片段/表情/录音收尾） | 否 |
| `SyncProject { request, order, length, patches }` | 顺序/集合/长度/音源/时间线的权威对账 | 图变化时短暂静音 |
| `ReplaceInstrument { request, track, instrument, gain, intent }` | 单轨换源，保留其它实例 | 否 |
| `SetStateDir { dir, autosave_dir }` | 首次保存/另存为后切换 state 根目录 | 否 |
| `SaveVst3States { request, target }` | 显式抓取 state（`Committed` / `Autosave`） | 否（音频线程不受影响） |
| `Load` | 全量重建（设备/宿主重启/打开工程） | 是，整段加载 |

`SyncProject` 的 `patches` 对**所有**轨道给出元数据（`id`、`name`、`instrument`、`gain`、`mix`、`automation`），但 `timeline: Option<Vec<TimedEvent>>` 只在"内容变了或长度变了"时给 `Some`。宿主按 `TrackId` 对账：

- 顺序里没有的现有轨 → 删除（先抓 state 到 autosave，再 drop）；
- 顺序里有、当前没有 → 新增（`Source` 在控制线程加载）；
- 两边都有且 `instrument` 相同 → 复用节点，只按需换 timeline/混音；
- 两边都有但 `instrument` 不同 → 加载新 `Source`，旧节点在交接时换掉，旧状态写 autosave。

`SyncProject` 是幂等的：同一份 plan 重复应用结果一致；旧 plan 后到也只会短暂回到旧顺序，随后被新 plan 覆盖。UI 侧只保留一个在途结构同步，回执后再发最新 desired，避免队列堆积。

实现注意：

- `patches.timeline` 的构建（`flatten_track`）在工程很大时会占 UI 线程。首版可以先在 UI 线程做并测成本；超过一帧预算就移到 `AudioLoader` worker（worker 拿工程快照，产物只是 `Vec<TimedEvent>`）。
- 宿主在 `SyncProject` 里加载新插件时，控制循环被占用，`Event::Status` 暂停上报；音频回调继续播，但 UI 上的播放头/电平会短暂停住。`SyncProgress` 必须让用户知道这是"正在加载"，不是卡死。

### 4.2 新增事件

| 事件 | 用途 |
|---|---|
| `SyncApplied { request, result: Result<Vec<TrackStatus>, String> }` | 图重建完成/失败；失败时若原 Renderer 已交回，旧图继续播，否则静音并报告 |
| `SyncProgress { request, stage }` | "正在加载 Kontakt…"、"正在重排轨道…"，状态栏用 |
| `StateReport { request, tracks: Vec<TrackStateReport> }` | 每轨 state 保存/恢复结果 |
| `PluginEdited { track }` | 插件 GUI 改参数/音色，合并后通知 UI 标脏 |

`StateReport` 的每轨结果至少区分：

```text
NotApplicable      // 非 VST3 / 没有实例
Saved { bytes }    // 保存：真的写入了
Restored { bytes } // 恢复：真的读入并交给插件
Empty              // 插件返回 0 字节（支持 state 但当前没有内容）
Unsupported        // 插件没有可用的 getState 实现
Error(String)      // 抓取/写盘/恢复失败
```

### 4.3 超时与代际

- `SyncProject` 不阻塞 UI；宿主加载慢时用 `SyncProgress` 更新状态栏。宿主崩溃时读线程把所有在途 request 回成错误。
- `SaveVst3States` 有超时（建议 10 秒）；超时后 UI 继续完成工程 JSON 保存，但状态栏必须写"插件状态未保存"。
- `ReplaceInstrument` 保留现有 120 秒超时。
- 所有结构性回执带 `request`，UI 只接受当前在途 request 的结果；过期结果只更新日志，不覆盖 `confirmed`。

## 5. VST3 state 协议修复

### 5.1 三步恢复

`NativeEditor::set_state` 改成：

```rust
let (component, controller) = split_state(bytes)?;

if !component.is_empty() {
    let stream = MemoryStream::from_bytes(component.to_vec());
    component.setState(stream)?;          // 1. processor 先恢复
}

if !component.is_empty() {
    let stream = MemoryStream::from_bytes(component.to_vec()); // 重新一份，读位置有状态
    controller.setComponentState(stream)?; // 2. controller 跟 processor 同步
}

if !controller.is_empty() {
    let stream = MemoryStream::from_bytes(controller.to_vec());
    controller.setState(stream)?;          // 3. controller 自己的界面/参数状态
}
```

容错规则：

- `component.setState` 失败 → 整次恢复失败，保留错误。
- `controller.setComponentState` 返回 `kResultFalse` / `kNotImplemented` 时记录警告，不直接判整次失败（部分插件允许 controller 不参与）。
- `controller.setState` 非空但失败 → 记录警告；若 component 已恢复，声音可能正常、界面状态可能不完整，必须在 `StateReport` 里体现。

### 5.2 HostContext 补 `IAttributeList`

`HostContext::createInstance` 增加与 probe 一致的分支：

```rust
if matches(&IAttributeList::IID) {
    let list = ComWrapper::new(AttributeList::new());
    *obj = list.to_com_ptr::<IAttributeList>()?.into_raw() as *mut c_void;
    return kResultOk;
}
```

同时检查 `Message::getAttributes` 返回的引用计数语义（`into_raw` 转移所有权），补一个最小单测或 probe 用例。

### 5.3 state 信封 v2

保留旧 8 字节头读取，新写入使用带身份的信封：

```text
magic       8 字节  "MFV3ST\0\0"
version     u16     = 2
header_len  u16
flags       u32
plugin_hash u64     路径规范化后的 hash（Windows 大小写不敏感）
class_id    16 字节 插件 class ID（从 PClassInfo 取）
version_len u16 + utf8 插件版本字符串（PClassInfo2::version）
component_len u64
controller_len u64
component bytes
controller bytes
```

读取规则：

- magic 不匹配 → 尝试旧 8 字节格式；再失败就报"不是可识别的 state 文件"。
- 长度超出上限（例如单段 > 256 MB）→ 拒绝，避免坏文件把内存吃光。
- `class_id` 不匹配 → 拒绝恢复，报"插件身份不匹配"。
- `class_id` 相同但 `plugin_hash` 不同 → 允许恢复（插件可能被移动/重装），日志记录路径变化。
- 插件版本不同 → 先提示可能不兼容，再尝试恢复；失败就报错并保留旧文件。不要因为版本号不同就自动丢状态。
- 旧文件读到后在下一次保存时升级为 v2。

`motiflow-vst3` 的 `Vst3Instrument` 需要暴露 `class_id` 与 `plugin_version`，`TrackStatus` 带上它们；`find_instrument_class` 已经拿到 `PClassInfo`，只差存下来。

### 5.4 抓取时机与线程

- `getState` / `setState` 继续只在 VST3 UI 线程执行；控制线程通过现有 `HostCommand::{GetState, SetState}` 同步等待。
- 抓取前后各泵一次消息（或至少保证 UI 线程当前不在 `createView`/菜单阻塞中），避免拿到半同步状态。
- 显式保存时逐轨抓取；某轨慢不阻塞其它轨，但整个 `SaveVst3States` 有总超时。
- 恢复时逐轨应用；某轨失败只影响该轨，其余轨继续。
- 抓取结果为空时记录 `Empty`，**不覆盖**已有非空文件；manifest 标记 `captured_at` 和 `stale = true`，UI 提示"将恢复上次成功保存的状态（时间）"。

### 5.5 空 state / 不支持 state 的语义

| 情况 | 行为 |
|---|---|
| 插件返回 0 字节，且从未有过非空 state | `Unsupported`/`Empty`；保存工程时警告"该插件未导出状态，重开可能需重新选择音色" |
| 插件返回 0 字节，但磁盘上有旧 state | 保留旧文件，manifest 标 `stale`；重开时恢复旧状态并提示"可能不是当前音色" |
| 插件返回非空 state，写盘失败 | `Error`；工程 JSON 仍可保存，状态栏明确"插件状态未保存" |
| 插件升级后 state 不兼容 | 保留旧文件，报身份/版本不匹配；不自动清空 |

### 5.6 插件编辑标脏

- `HostContext` 增加 `track: TrackId` 与 `dirty: Arc<AtomicBool>`；`performEdit` / `setDirty(true)` / `restartComponent` 置位。
- 宿主控制循环每 ~250 ms 检查一次，合并成 `Event::PluginEdited { track }` 发给 UI。
- UI 增加 `plugin_state_dirty`，`is_dirty()` 返回 `session.is_dirty() || plugin_state_dirty`；显式保存成功后清掉。
- 插件参数编辑仍**不进 undo**；状态栏可以说"插件状态已修改"，不制造"可以撤销"的错觉。
- Kontakt 可能不调用 `setDirty`，autosave 仍然兜底；这条只是提高"该提示保存"的准确率，不是唯一依赖。

## 6. state 存储生命周期

### 6.1 目录布局

```text
song.motiflow
song.motiflow-data/
  vst3/
    manifest.json                  # committed 索引
    <track_id>/
      <plugin_hash>.state          # 带 v2 信封的二进制
    autosave/
      manifest.json
      <track_id>/
        <plugin_hash>.state
```

- 未命名工程：`%APPDATA%/motiflow/staging/<session_id>/vst3/...`，`session_id` 用启动时间 + pid，避免重启复用。
- `manifest.json` 记录：`track_id`、`plugin_path`、`class_id`、`plugin_version`、`file`、`bytes`、`sha256`（可选）、`saved_at`、`stale`。
- state 不内联进 `.motiflow` JSON：`Project` 每次编辑都会 clone/比较，二进制会放大撤销栈和每帧成本。
- 工程 JSON 不新增 state 字段；目录约定 + manifest 足以定位。移动工程必须一起移动 `.motiflow-data/`，README/保存提示要写清楚。

### 6.2 保存流程

用户按 Ctrl+S：

1. UI 先把工程 JSON 原子写入目标路径（现有 `storage::save`），成功后立即 `session.mark_saved()`。
2. 请求宿主 `SaveVst3States { target: Committed }`；宿主逐轨抓取、写临时文件、`sync_all`、rename，更新 manifest。
3. 若第 2 步有失败/超时：状态栏显示"工程已保存；N 轨插件状态未保存：原因"；`plugin_state_dirty` 保持 true，下次保存再试。
4. 全部成功：清 `plugin_state_dirty`，清理 `autosave/`。

为什么 JSON 先写：JSON 是工程的提交点；state 后写失败最多是"插件状态没跟上"，不会出现"state 比工程新、重开对不上轨道"的反向问题。manifest 里的 `track_id` + 插件身份足以让旧 state 被忽略而不是错配。`session.mark_saved()` 只认 JSON，插件状态失败**不能**把已经写盘的工程改动重新标脏；标题里的星号由 `plugin_state_dirty` 单独维持。

### 6.3 另存为 / 首次保存

- **未命名 → 首次保存**：先写 JSON 到新路径；成功后把 `staging/vst3/` 复制到 `<新工程>.motiflow-data/vst3/`，再 `SetStateDir(new_dir)`，最后按 6.2 抓当前实例写 committed。
- **另存为**：先把 JSON 写到新路径；成功后把旧工程的 `committed/vst3/`（包括离线/未加载插件的旧 state）复制到新目录，再 `SetStateDir(new_dir)`，最后抓当前实例写 committed。不要只复制当前实例的 state，否则撤销/换回旧音源时没有状态。
- 复制失败不阻塞已经完成的 JSON 保存，但必须报告"新工程的插件状态不完整"；`SetStateDir` 仍要执行，避免后续 autosave 继续写旧目录。
- 旧工程目录保持不动；Save As 不是移动。

### 6.4 committed 与 autosave 分离

- 宿主每 15 秒写 `autosave/`，**永远不写 committed**。
- 用户显式保存才写 committed；保存成功后清空该工程的 `autosave/`。
- 宿主崩溃/重启：UI 用 `autosave/` 作为 `state_dir` 重新加载，恢复最近 15 秒内的状态；恢复成功后在状态栏说明"已从自动保存恢复插件状态"。
- 正常退出：宿主收到 `Shutdown` 时写 autosave（不是 committed），避免"没保存工程却更新了已保存 state"。
- 打开工程：优先读 committed；如果工程 JSON 的修改时间晚于 committed manifest（上次保存后崩溃），可选地提示"有较新的自动保存状态"，由用户选择。首版可以只恢复 committed，autosave 仅用于同一会话内的宿主重启；跨重启提示放 D4+。

这一条直接修掉 1.3 的第 4 点：打开工程、改 Kontakt、不保存就切走，不会覆盖磁盘上的 committed state。

### 6.5 打开工程与旧数据迁移

1. 读 `.motiflow`；确定 `<path>.motiflow-data`。
2. 若没有 manifest，但存在旧 `%APPDATA%/motiflow/vst3-state/`：按旧 hash 公式（`state_key = "saved:<绝对路径>"`、`track.id.0`、`plugin_path`）逐轨计算并复制到新目录，作为 committed 的初始内容；不删除旧文件，保存成功后再清。路径大小写/分隔符可能让 hash 对不上，迁移是"尽力而为"：匹配不到就保留旧文件并在检查器里报"旧状态未迁移"，不能假装没有旧状态。
3. 启动宿主 `Load`，带 `state_dir = committed`；恢复按 `track_id` + 插件身份匹配。
4. 恢复结果逐轨进入 `StateReport`；缺失/不匹配/空状态都在检查器里显示。
5. 若工程里有 VST3 轨但宿主/插件缺失，工程仍可打开编辑；state 文件保留，等插件回来后重试。

### 6.6 清理与保留

- 删轨/换音源不立即删 state：撤销可能换回来。保留到下一次显式保存，按当前工程轨道集合 + manifest 清理孤儿。
- 每轨每个插件保留最近 N 份（例如 4 份）或按 manifest 时间清理；Kontakt 多/大 state 要注意磁盘占用。
- 多实例同时打开同一工程：首版不做锁；manifest 写入用临时文件 + rename，最坏情况是后写者覆盖。登记为已知限制，D4 可加 `.lock`。

## 7. UI 与可见性

### 7.1 检查器/状态栏

每轨 VST3 增加一行状态：

```text
插件状态：已保存 12.3 KB（2026-11-18 21:40）
插件状态：未导出（重开工程后可能需重新选择音色）
插件状态：恢复失败（插件身份不匹配）
插件状态：上次保存为空，将恢复 2026-11-18 20:12 的旧状态
```

保存结果：

```text
已保存：song.motiflow（3 轨插件状态；1 轨插件未导出）
已保存：song.motiflow（2 轨插件状态保存失败：Kontakt 超时）
```

### 7.2 结构性同步提示

- 图重建期间状态栏短暂显示"正在重排轨道…（音频短暂静音）"；不要用模态框。
- Kontakt 加载期间显示"正在加载 Kontakt…"，与现有后台加载提示一致。
- 撤销/重做不再出现"正在重建音频"。

### 7.3 保存前的警告

- 有 VST3 轨且该轨 `plugin_state` 为 `Unsupported/Empty` 时，第一次保存给一次性提示；不要每次保存都弹窗打断。
- 设备切换前，如果有 `Unsupported/Empty` 的 VST3 轨，明确提示"切换输出设备会重新加载插件，未导出状态的音色需要重新选择"。

## 8. 分阶段实施

| 阶段 | 内容 | 依赖 | 估时 | 出口 |
|---|---|---|---:|---|
| D0 | 取证与基线：给"撤销/加轨/改长度会重建"写失败测试或计数断言；用 Kontakt 实测 state 矩阵（1.5）；记录当前 `getState` 字节数与恢复行为 | — | 1–2 d | 有一份可复现的实机记录；知道 Kontakt 到底导不导出 state |
| D1 | VST3 state 协议：三步恢复、`IAttributeList`、v2 信封、身份校验、`StateReport` 数据结构 | D0 | 1.5–2 d | 单元测试通过；TestSynth/Kontakt 的 state roundtrip 有日志和结果 |
| D2 | 快照 diff：`AudioController` 的 confirmed/desired/inflight；撤销/重做、长度、拓扑先分类但不重建（拓扑暂时仍回退全量，作为过渡） | D0 | 1.5–2 d | 撤销/重做音符、混音、速度不再 `Command::Load`；回归全绿 |
| D3 | 图重建：Renderer handoff、`SyncProject`、`Shared`/`LiveControlState` 重建、淡入淡出、超时回退 | D2 | 4–6 d | 加/删/重排/改长度不重载未受影响的 Kontakt；交接期间无爆音、无挂音 |
| D4 | 存储生命周期：`<工程>.motiflow-data`、committed/autosave、首次保存/另存为迁移、旧 sidecar 迁移、保存结果报告 | D1 | 2–3 d | 未命名→保存、另存为、重开都能带 state；周期保存不再覆盖 committed |
| D5 | 换源/恢复意图：`ReplaceInstrument { intent }`、换源前抓 state、撤销换源恢复、空状态警告、插件编辑 dirty | D1/D3/D4 | 1.5–2 d | 换源再撤销，音色回来；Kontakt 空状态有明确提示 |
| D6（可选） | 设备/采样率软切换 spike：Renderer 交还后逐实例 `setupProcessing`，不销毁实例 | D3 | 3–5 d | 有结论；失败就退回全量重建，不影响 D0–D5 |

总计约 **12–17 人日**（不含 D6），再加 Kontakt 实机验收 1–2 d。D1 和 D4 可以并行；D3 是最大块，必须先有 D2 的快照模型。

### 每阶段 DoD

1. `cargo fmt --all -- --check`、`cargo test --workspace`、`cargo clippy --workspace --all-targets` 通过，无新增警告；
2. 新增单测覆盖规则本身：diff 分类、图重建顺序/复用、state 信封/旧格式、保存迁移；
3. 架构测试补断言：`Command::Load` 只由 `RemoteEngine::open` 发出；`after_edit` 不调用 `request_audio_rebuild`；普通编辑不出现 `AudioSync::Rebuild`；
4. 实机按第 9 节走一遍，结果写 `devlog.md`；
5. 文档同步：本文件状态、`VST3_HOST_PLAN.md` 链接、README 能力说明（只在功能落地后改）、`devlog.md`；
6. 不写占位实现；D6 如果没做，明确标注"未实施"，不能写成"已支持设备热切换"。

## 9. 验收矩阵

### 9.1 自动化

- `plan(confirmed, project)`：
  - 只改音符/片段/表情 → `Timelines`；
  - 只改速度/拍号/循环/混音/自动化/改名 → `Realtime`；
  - 撤销/重做上述内容 → 与原始编辑相同的分类，不出现 `Graph`/`Load`；
  - 加/删/重排/长度/换源 → `Graph`（或单轨换源）；
  - 同一次编辑混多种事实 → 取最高动作，且不丢时间线。
- 图重建计划：按 `TrackId` 复用节点、删除节点只出现在 retired、顺序与 `order` 一致、新增节点来自控制线程预构建。
- Handoff 状态机（无 cpal，用 fake renderer）：
  - 请求 → 回调交出 → 控制线程改图 → 交回 → 继续；
  - 超时：Renderer 未被取走时放弃并保持旧图；已被取走时必须把原 Renderer 交回，交回失败才静音并报错；
  - 交接期间输出静音、无 panic、无分配断言（可用测试计数器）。
- state 信封：v2 roundtrip、旧 8 字节兼容、magic 损坏、长度超限、身份不匹配。
- 存储：临时目录下未命名→保存、另存为复制、committed/autosave 隔离、旧 hash 迁移、manifest 清理。

### 9.2 Kontakt 实机

1. 加载 Kontakt + `Piano Uno.nki`，画/改音符 20 次，撤销/重做 20 次：实例加载次数保持 1，窗口不关，声音立即可用。
2. 加 3 条轨、删 2 条、重排：未受影响的 Kontakt 不重载；被删轨的实例在控制线程释放；短暂静音可接受。
3. 改工程长度（例如 8 → 16 → 8 小节）：不重载插件，越界片段按现有非破坏语义处理。
4. 保存 → 完全退出 → 重开：若 state 非空，音色恢复；若为空，检查器/状态栏明确提示，不能假装恢复。
5. 另存为 → 打开新文件：音色恢复；旧文件仍可打开。
6. 未命名工程加载 Kontakt → 首次保存 → 重开：音色恢复（或明确空状态警告）。
7. 强制结束音频宿主 → 主程序存活、自动重启、从 autosave 恢复；恢复失败有明确提示。
8. 切换输出设备：记录是否重载、state 是否恢复；Kontakt 空状态时提示重新选音色。
9. 保存过程中保持播放/编辑：不崩、不挂音、状态栏如实反映"正在保存插件状态"。
10. 关闭主程序：退出码 0，无 Qt 定时器跨线程告警；下次打开无孤儿/损坏 state。

### 9.3 回归

- 现有时间线热更新、transport、循环、seek、暂停清音、录音、自动化测试全部通过。
- SFZ 轨行为不变；VST3 关闭 feature 时构建与测试不变。
- 无设备/无插件环境下工程仍可打开、编辑、保存；错误不被"打开成功"覆盖。

## 10. 风险与决策边界

| 风险 | 应对 |
|---|---|
| Kontakt 不导出 state | 会话内不销毁实例是主保障；保存时明确警告；D6 之外不承诺跨重启保留音色。先做 D0 取证，不预设结论 |
| 图重建的短暂静音/爆音 | 1–2 ms 淡出淡入；只发生在结构编辑；用实机录音检查；必要时把 handoff 限定在非播放状态，但优先保证可用 |
| Renderer 交接超时 | 未被取走时清标志、旧图继续播；已被取走时必须交回原 Renderer，交回失败才静音并报错；绝不让回调永久无 renderer |
| 重建 `Shared` 时错配轨道 | 一律按 `TrackId` 复制/重建；单测覆盖"删中间轨、重排、加轨"三种顺序 |
| `getState` 在 UI 线程阻塞 | 只在宿主控制线程抓取；总超时；不阻塞音频回调；保存失败不阻塞 JSON |
| state 文件很大 | 不内联 JSON；临时文件 + rename；限制单段大小；日志记录字节数 |
| 插件升级/路径变化 | 信封记录 class_id/version/path hash；不匹配就报错并保留旧文件，不自动清空 |
| 多实例同时打开同一工程 | 首版登记为已知限制；D4 可加 `.lock`；manifest 写入原子化 |
| 把"能保存"当成"能恢复" | 验收必须重启进程；只看 `setState` 返回值不算通过 |

## 11. 文档与依赖同步

- 本文件：实施时逐阶段更新状态、补实测结果；D6 未做就明确写"未实施"。
- `docs/VST3_HOST_PLAN.md`：头部加本文件链接；1.6 节"仍未完成"在 D3/D4 完成后更新，不改写历史结论。
- `README.md`：只有 D4/D5 真正落地后才改"保存/恢复"能力说明；补一句"工程状态在 `.motiflow-data`，移动工程要一起移动"。
- `devlog.md`：每阶段记录日期、做了什么、验证命令、实机结果、下一步/阻塞。
- `AGENTS.md`：如果新增"结构性同步不得走 `Command::Load`"的硬规矩，补进开发规范；否则只在本文件维护。

## 附录 A：IPC 草案（示意，不是最终代码）

```rust
enum Command {
    // 现有 Load 保留，只用于设备/重启/打开工程/手动重启
    Load { generation, project, options, gains, state_dir },

    // 无停顿：单轨时间线
    SetTrackTimeline { track, events },

    // 结构对账：顺序/集合/长度/音源/时间线
    SyncProject {
        request: u64,
        order: Vec<TrackId>,
        length: Tick,
        patches: Vec<TrackPatch>,
    },

    // 单轨换源，保留其它实例
    ReplaceInstrument {
        request: u64,
        track: TrackId,
        instrument: Instrument,
        gain: f32,
        intent: StateIntent, // Fresh | Restore
    },

    SetStateDir { dir: PathBuf, autosave_dir: PathBuf },
    SaveVst3States { request: u64, target: StateTarget },
}

struct TrackPatch {
    id: TrackId,
    name: String,
    instrument: Instrument,
    gain: f32,
    volume: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    armed: bool,
    automation: Vec<TrackAutomationLane>,
    /// None = 时间线没变；Some = 用这份替换（新增轨/长度变化/内容变化）
    timeline: Option<Vec<TimedEvent>>,
}

enum StateTarget { Committed, Autosave }
enum StateIntent { Fresh, Restore }

enum Event {
    SyncApplied { request: u64, result: Result<Vec<TrackStatus>, String> },
    SyncProgress { request: u64, stage: String },
    StateReport { request: u64, tracks: Vec<TrackStateReport> },
    PluginEdited { track: TrackId },
}

struct TrackStateReport {
    track: TrackId,
    status: PluginStateStatus,
}
```

## 附录 B：state 信封 v2

```text
offset  size  field
0       8     magic = "MFV3ST\0\0"
8       2     version = 2（u16 LE）
10      2     header_len（u16 LE，含 magic 到 header 末尾）
12      4     flags（u32 LE）
16      8     plugin_hash（u64 LE）
24      16    class_id
40      2     version_len（u16 LE）
42      N     plugin_version utf8
42+N    8     component_len（u64 LE）
50+N    8     controller_len（u64 LE）
58+N    ...   component bytes
...     ...   controller bytes
```

读取时先看 magic；不是 v2 就按旧 `u32 + u32 + bytes` 解析。单段上限 256 MB，总长必须精确匹配。

## 附录 C：编辑 → 同步动作

| 编辑事实 | 动作 | 是否动实例 |
|---|---|---|
| 音符 / 片段 / 表情 / 录音落盘 | `SetTrackTimeline` | 否 |
| 速度 / 拍号 / 循环 / 改名 / 混音 / 自动化 / arm | 现有实时命令 | 否 |
| 撤销/重做，仅上述内容 | 按 diff 还原为上述动作 | 否 |
| 加轨 / 删轨 / 重排 / 工程长度 | `SyncProject` + handoff | 否（除非新轨要加载） |
| 单轨换源 | `ReplaceInstrument` | 只该轨 |
| 撤销/重做换源 | `ReplaceInstrument { intent: Restore }` | 只该轨 |
| 设备 / 采样率 / 缓冲 | `Load`（先 Autosave） | 是，全部 |
| 宿主崩溃 | 新宿主 `Load`（Autosave） | 是，全部 |
| 打开/新建工程 | `Load`（对应 state_dir） | 是，全部 |

## 附录 D：代码位置索引（本次核对）

| 位置 | 现状 |
|---|---|
| `crates/motiflow-app/src/audio_controller.rs:239-277` | `plan()` 把 `project_replaced/project_length/轨道增删/换源/重排` 归为 Rebuild |
| `crates/motiflow-app/src/session.rs:286-324` | 撤销/重做返回 `replaced_everything` |
| `crates/motiflow-app/src/ui/mod.rs:2987-3000` | `after_edit` 按 `plan()` 派发 |
| `crates/motiflow-app/src/ui/mod.rs:3195-3214` | `request_audio_rebuild` 只排一个 pending job |
| `crates/motiflow-app/src/ui/mod.rs:3698-3726` | 保存只写 JSON，不抓 state |
| `crates/motiflow-app/src/ui/mod.rs:3903-3908` | `state_key` = 路径或 pid |
| `crates/motiflow-app/src/ui/mod.rs:4517-4548` | 换源先 `assign_instrument` 再派发 `AudioOperation::Instrument` |
| `crates/motiflow-app/src/audio_host.rs:67-118` | `Load` 保存旧 state 后 drop 整个 Engine |
| `crates/motiflow-app/src/audio_host.rs:246-274` | `ReplaceInstrument` 保存但不恢复 state |
| `crates/motiflow-app/src/audio_host.rs:318-323` | 15 秒周期保存写当前 key |
| `crates/motiflow-app/src/audio_host.rs:355-427` | sidecar 路径与保存/恢复 |
| `crates/motiflow-vst3/src/editor.rs:447-529` | state 抓取/恢复与信封 |
| `crates/motiflow-vst3/src/host.rs:281-315` | `createInstance` 只支持 IMessage |
| `crates/motiflow-vst3/src/instrument.rs:354-380`、`:663-685` | `Vst3Instrument` 字段与 editor_parts，尚未保存 class_id/version |
| `crates/motiflow-audio/src/engine.rs:2829-2980` | 单轨换源 |
| `crates/motiflow-audio/src/engine.rs:2982-3007` | 单轨时间线热替换 |
| `crates/motiflow-audio/src/engine.rs:3022-3060` | 编辑器关闭、state 抓取/恢复入口 |
| `crates/motiflow-audio/src/timeline.rs:47-75` | `Transport::new` 固定 `project_end` |
| `crates/motiflow-app/tests/architecture.rs:80-88` | 现有 `Engine::new` 单调用点断言，可扩展 |

---

本文件只描述方案，没有修改产品代码。D0 的第一件事是用 Kontakt 实测 state 矩阵：如果它确实返回 0 字节，方案必须如实降级为"会话内不丢 + 明确警告"，而不能把"保存工程"写成"音色一定能恢复"。
