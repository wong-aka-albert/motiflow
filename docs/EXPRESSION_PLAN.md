# Motiflow 表情功能补全方案（M5）

> 状态：M5a（X0–X2）、M5b（X3）与 X4（Track 音量/声像自动化）已实施：力度 / CC64 / CC1 / CC11 / 14-bit Pitch Bend 已进工程、录音、调度与卷帘车道 UI；轨道音量/声像自动化已进编排区车道、走音频求值并支持保存/定位/循环/撤销。Write/Touch/Latch 与 X5 候选仍为后续。
> 调研日期：2026-11-14；实施收口：2026-11-15。
> 当前发布线：E5 稳定性收尾 → E6 Portable → E7 发布回归；本方案不自动改变 E0–E7 的完成口径。
> 上游文档：[`MVP_PLAN.md`](MVP_PLAN.md)、[`EXECUTION_PLAN.md`](EXECUTION_PLAN.md)、[`AGENTS.md`](../AGENTS.md)。

## 1. 背景与目标

Motiflow 当前已经支持：

- MIDI Note On/Off 与真实力度录入；
- 单音、多选力度编辑；
- 音符位置、时值、断奏/连奏和关闭吸附的精细编辑；
- MIDI CC 的现场转发；
- 工程保存、实时播放与离线渲染。

当前缺口是：**现场控制器数据没有进入工程，因此一次演奏的表情不能完整复现。**

典型例子：踩延音踏板录钢琴时，现场监听有踏板效果；停止后重新播放，工程只有音符，踏板状态消失，声音会变干、变短。

M5 的目标是：

1. **录得下来**：踏板、调制、表情和弯音不会在停止录音后丢失。
2. **放得准确**：保存重开、定位、循环、移动或拆分片段后，控制状态仍然确定。
3. **改得方便**：力度和控制数据有适合各自语义的编辑方式，并支持撤销、复制和拆分。
4. **守住实时约束**：音频线程不分配、不读文件、不等待锁；控制队列饱和不能留下挂音或失控状态。

### 1.1 首版推荐范围

- CC64 Sustain；
- CC1 Modulation；
- CC11 Expression；
- 可视化力度与 CC 编辑车道；
- 14-bit Pitch Bend；
- 上述数据的保存、回放、定位、循环、停止和 Clip 编辑闭环。

Track 音量/声像自动化是独立图层（Track），不与 Clip CC 混做；X4 已按独立车道落地。

### 1.2 本轮不做

- MPE、每音触后、每音弯音和多通道声部路由；
- VST3 宿主或通用插件参数自动化；
- 贝塞尔曲线、切线编辑；
- 每条 Clip Envelope 独立的循环区间；
- 自动化 Write / Touch / Latch 等完整写入模式；
- FL Studio 式 Pattern Event 与 Automation Clip 相互转换；
- 人性化、swing、速度曲线。这些可在基础表情闭环后另立工作包。

## 2. 调研方法与证据边界

调研覆盖 Ableton Live、FL Studio、REAPER、Ardour 和 LMMS。

- 对闭源产品，只引用**官方手册和公开 API 所表达的工程语义**，不声称逆向了其私有工程文件格式。
- 对 Ardour、LMMS，引用实际持久化、求值、UI 和 transport 源码。
- 下文把“竞品已核实的事实”与“Motiflow 决定采用的规则”分开；竞品做法不直接等同于本项目需求。

Ardour 源码固定到提交：

`f99affa4f56f4d91ba932f28054f5aa7262e268f`

## 3. 同类产品调研

### 3.1 Ableton Live

官方资料：

- [Clip Envelopes](https://www.ableton.com/en/live-manual/12/clip-envelopes/)
- [Automation](https://www.ableton.com/en/live-manual/12/automation/)
- [Editing MPE](https://www.ableton.com/en/live-manual/12/editing-mpe/)

已核实：

1. 每个 Clip 可以有自己的 Clip Envelopes；MIDI Clip 可用它们表示、创建和编辑 MIDI 控制器数据。
2. Session Clip 与 Arrangement Track 自动化是不同层级。复制含自动化的 Session Clip 到 Arrangement 时，自动化会加入为 **track-based automation**。
3. 移动 Arrangement Clip 默认会带动自动化；`Lock Envelopes` 可以把包络锁定在时间线位置。
4. Arrangement 可以添加多条自动化车道；编辑器支持断点、线段、选区和精确数值编辑。
5. MPE 的 Note Expression 是每音的 Pitch、Slide、Pressure、Velocity、Release Velocity，与普通通道级 MIDI 控制器不是同一模型。

对本项目的启示：

- Clip 演奏数据与 Track 自动化的分层合理。
- “自动化是否随 Clip 移动”是产品规则，不能当作天然事实；Motiflow 必须自行写清楚。
- MPE 不能简化成“再增加一条普通 CC 车道”。
- 独立包络循环和 Automation/Modulation 双层语义很强大，但不适合塞进首版。

### 3.2 FL Studio

官方资料：

- [Piano Roll](https://www.image-line.com/fl-studio-learning/fl-studio-online-manual/html/pianoroll.htm)
- [Mouse & Controller Recording](https://www.image-line.com/fl-studio-learning/fl-studio-online-manual/html/recording_automation.htm)

已核实：

1. 钢琴卷帘下方的 Target Control / Event Editor 可编辑 Note Velocity、Pan、Pitch、Release、Mod X/Y 等每音属性，也可切换到 Automation Events。
2. 现场鼠标或外部控制器产生的自动化，先录进录音时所选 **Pattern 的 Event Data**。
3. Pattern Event Data 可以继续用 Event Editor 编辑，并随 Pattern 保持同步。
4. Event Data 可转换成 Automation Clip；转换后与原 Pattern 的同步关系丢失，需要在 Playlist 时间线上重新对齐。

对本项目的启示：

- 卷帘下方的统一目标选择器是高效交互，可以减少独立窗口。
- Pattern Event、Automation Clip 与 Playlist 的转换规则明显增加理解成本，首版不照搬。
- FL 的宿主参数 Event Automation 不应直接等同于原始 MIDI CC 事件模型。

### 3.3 REAPER

官方公开 API：

- [MIDI_GetAllEvts](https://www.reaper.fm/sdk/reascript/reascripthelp.html#MIDI_GetAllEvts)
- [MIDI_GetCC](https://www.reaper.fm/sdk/reascript/reascripthelp.html#MIDI_GetCC)
- [MIDIEditor_GetSetting_int](https://www.reaper.fm/sdk/reascript/reascripthelp.html#MIDIEditor_GetSetting_int)
- [GetTrackEnvelope](https://www.reaper.fm/sdk/reascript/reascripthelp.html#GetTrackEnvelope)
- [GetTakeEnvelope](https://www.reaper.fm/sdk/reascript/reascripthelp.html#GetTakeEnvelope)

已核实：

1. 音符和 CC 事件都以 `MediaItem_Take` 为编辑目标，使用 PPQ 位置。
2. MIDI 原始事件流还包含 CC shape：linear、slow start/end、fast start/end、bezier 等。
3. MIDI 编辑器车道区分 CC、14-bit CC、Velocity、Pitch、Channel Pressure、Aftertouch 等类型。
4. Track Envelope 与 Take Envelope 是不同公开模型。

对本项目的启示：

- 这是与 Motiflow 当前 Clip 结构最接近的参考。
- 曲线形状本身也是数据；不能只把两个事件用线连起来，就声称支持连续曲线。
- 力度、通道 CC、弯音和每音数据应按不同语义显示，而不是统一画成一种点。

### 3.4 Ardour

官方源码：

- [`MidiSource::session_saved()`](https://github.com/Ardour/ardour/blob/f99affa4f56f4d91ba932f28054f5aa7262e268f/libs/ardour/midi_source.cc#L465-L490)
- [`MidiAutomationListBinder`](https://github.com/Ardour/ardour/blob/f99affa4f56f4d91ba932f28054f5aa7262e268f/libs/ardour/midi_automation_list_binder.cc#L28-L93)
- [`AutomationRegionView`](https://github.com/Ardour/ardour/blob/f99affa4f56f4d91ba932f28054f5aa7262e268f/gtk2_ardour/automation_region_view.cc#L51-L110)
- [`MidiTrack::non_realtime_locate()`](https://github.com/Ardour/ardour/blob/f99affa4f56f4d91ba932f28054f5aa7262e268f/libs/ardour/midi_track.cc#L448-L518)
- [`MidiTrack::midi_panic()`](https://github.com/Ardour/ardour/blob/f99affa4f56f4d91ba932f28054f5aa7262e268f/libs/ardour/midi_track.cc#L699-L710)
- [`DiskReader` 的 loop 读取](https://github.com/Ardour/ardour/blob/f99affa4f56f4d91ba932f28054f5aa7262e268f/libs/ardour/disk_reader.cc#L1547-L1620)
- [`AutomationControl::automation_run()`](https://github.com/Ardour/ardour/blob/f99affa4f56f4d91ba932f28054f5aa7262e268f/libs/ardour/automation_control.cc#L166-L184)

已核实：

1. 保存时，编辑过的 `MidiModel` 会同步回 MIDI source。
2. Region 自动化通过 `source-id + parameter` 绑定到该 source/model 的 `AutomationList`；UI 使用 `AutomationRegionView`。
3. Track/Processor 自动化使用独立的 `AutomationList` 与运行期求值入口。
4. 定位时，MIDI Track 会对当前 Region 的控制器列表求值，并通过控制器发送 MIDI 消息。
5. Panic 会发送 Sustain Off、All Notes Off 和 Reset Controllers。
6. Loop 读取按新区间取事件，并处理跨界音符；它不能简单等同于普通 seek。
7. Velocity UI 使用独立的 lollipop 显示与拖动逻辑，不强行复用普通连续包络。

对本项目的启示：

- Region 级 MIDI 自动化与 Track 级混音自动化可以共享部分绘制技术，但数据归属不能混。
- **音符 chase、CC/弯音求值重发、停止 panic/reset 是三件不同的事。**
- Seek、Loop、Stop 必须分别定义和验收。

### 3.5 LMMS

官方源码：

- [`MidiClip`](https://github.com/LMMS/lmms/blob/master/include/MidiClip.h)
- [`AutomationClip`](https://github.com/LMMS/lmms/blob/master/include/AutomationClip.h)
- [`AutomationClip::valueAt()` 与保存](https://github.com/LMMS/lmms/blob/master/src/core/AutomationClip.cpp#L518-L599)
- [`PianoRoll` 的可调下方编辑区](https://github.com/LMMS/lmms/blob/master/src/gui/editors/PianoRoll.cpp#L2478-L2518)

已核实：

1. 查看的 `MidiClip` 模型以 NoteVector 管理音符；自动化另有 `AutomationClip` 模型。
2. `AutomationClip` 使用有序节点表，支持 Discrete、Linear、CubicHermite。
3. 保存内容包括节点位置、入值、出值、切线、progression 类型和 tension；`valueAt()` 按类型求值。
4. 钢琴卷帘下方的音符属性编辑区可拖动调整高度。

对本项目的启示：

- 离散事件与连续自动化要有不同求值语义。
- 车道高度可调是低成本、高价值的交互。
- 首版只做离散/线性，不为追求外观提前引入切线模型。

## 4. Motiflow 数据语义

### 4.1 三层归属

| 数据 | 所属层级 | 时间坐标 | 移动/复制规则 |
|---|---|---|---|
| Note On Velocity、Release Velocity（以后） | `Note` | 相对 Clip，随 Note | 跟随单个音符 |
| CC、普通 Pitch Bend、Channel Pressure（以后） | `Clip` 的演奏事件流 | 相对 Clip | 不跟随单个音符；跟随整个 Clip |
| Volume、Pan 等混音自动化 | `Track` 的自动化车道 | 工程绝对 Tick | 不随 Clip；按 Track 时间线规则编辑 |
| MPE 每音表情 | 未来的 Note/声部模型 | 每音生命周期 | 独立立项，不套用普通 CC |

普通 CC/弯音是**通道上的时间事件**，不是某个音符的属性。CC7/CC10 与混音器 Volume/Pan 是不同控制层，UI 必须明确命名，不能合并显示。

### 4.2 逻辑数据模型

以下只规定语义，不是最终 Rust API：

```text
Clip
  notes: Vec<Note>
  performance: Vec<PerformanceEvent>

PerformanceEvent
  at: Tick                 # 相对 Clip 起点
  order: integer           # 同 Tick 的稳定顺序，或等价的保序机制
  kind:
    ControlChange { controller: 0..127, value: 0..127 }
    PitchBend     { value: -8192..8191 }

Track
  automation: Vec<TrackAutomationLane>

TrackAutomationLane
  target: Volume | Pan
  points: Vec<AutomationPoint>

AutomationPoint
  at: Tick                 # 工程绝对时间
  value: validated number
  shape: Step | Linear     # 首版只做这两种
```

约束：

- 首版保留 `Note` 作为独立模型，不为了统一而把音符全部压成裸 MIDI 字节。
- CC 保存原始 7-bit 值；Pitch Bend 保存完整 14-bit，不降成 7-bit。
- 同 Tick 必须保序；现有“同 Tick Note Off 先于 Note On”的约束仍需保留，不能被通用排序破坏。
- UI 当前显示哪条车道、车道高度和选择状态属于视图状态，不改变演奏数据。
- 工程格式升级时，按“没有旧用户、无需旧工程兼容”的既定决定，不投入旧工程自动迁移；但解析失败或版本不支持必须明确提示，不能静默丢掉表情字段。

### 4.3 Clip 与 Note 编辑规则

| 操作 | Velocity | CC / Pitch Bend | Track Automation |
|---|---|---|---|
| 移动单个/选区音符 | 跟随音符 | 留在原时间位置 | 不变 |
| 复制粘贴选区音符 | 跟随音符 | 默认不隐式复制；CC 在车道中单独选择/复制 | 不变 |
| 移动/复制整个 Clip | 跟随 Clip | 跟随 Clip | 不跟随 |
| 跨轨粘贴 Clip | 保留原始值；实际效果取决于新音源映射 | 同左 | 不变 |
| 裁剪 Clip 边界 | 沿用当前“边界=播放边界、数据非破坏保留” | 同样只裁播放，不擅自删除越界数据 | 不变 |
| 拆分 Clip | 按切点拆分 | 分配两侧事件，并处理切点状态 | 不变 |
| 删除 Clip | 随 Clip 删除 | 随 Clip 删除 | 不自动删除 Track 车道 |
| `Q` / 录音量化 | 只量化 Note | **不量化 CC / Pitch Bend** | 不适用 |

#### 拆分切点状态

拆分不能只按左右分配事件：

1. 左侧保留切点前内容，右侧重算相对位置。
2. 对持续型控制器，在切点求值。
3. 必要时在右侧切点写入边界状态点，使右半边单独移动、复制或播放时仍有确定状态。
4. 左右连续播放时，边界清理与右侧初始状态的顺序必须确定，不能产生可听见的控制器空档。

### 4.4 默认状态与 transport

首版默认值：

| 控制 | 中性/默认值 |
|---|---|
| CC64 Sustain | 0 |
| CC1 Modulation | 0 |
| CC11 Expression | 127 |
| Pitch Bend | 0（中心） |
| 其他以后开放的普通 CC | 按控制器定义；未定义时不得随意猜测 |

#### Seek

- 找到当前位置的 Clip；Motiflow 同轨 Clip 不重叠，因此不需要解决同轨多 Clip 叠放竞争。
- 求出当前位置之前最近的有效控制状态，并在后续 Note On 前发送。
- 无先前事件时使用明确默认值，而不是保留另一位置或另一 Clip 的残留。
- Note chase 与 CC chase 分开处理；本方案不自动承诺从音符中部补响起音。

#### Loop

- 循环回绕按新区间读取事件，不能只调用普通 seek 就算完成。
- 跨界音符按现有清音/reset 规则收尾。
- 循环起点的 CC/弯音状态由工程数据重新求值，不能依赖上一轮循环尾残留。
- 同一位置从不同历史进入，控制状态必须一致。

#### Stop / 切轨 / 换设备

- 可靠清音仍是第一安全约束。
- Sustain 必须释放，Pitch Bend 必须回中或进入确定的安全状态。
- 连续 CC 不在停止时随意改写工程数据；下次播放按当前位置重新 chase。
- 引擎安全复位是运行期行为，不伪造用户没有演奏过的 Clip 事件。

#### 录音开始/结束

- 若监听引擎已经掌握确定的控制器状态，可在录音起点保存必要的初始状态点。
- 状态未知时不伪造。
- 停止录音只结束录音；不为数据完整性伪造踏板抬起或弯音回中事件，运行期安全复位另行执行。

### 4.5 MIDI、队列与音源边界

- MIDI 解析、实时事件和录音事件逐步改为类型化数据，不继续扩张 `key/velocity` 的兼用含义。
- 录音继续由音频线程打时间戳，不能使用 UI 帧时间。
- CC/Pitch Bend 不参与录音量化。
- 普通实时队列饱和时：
  - 连续控制可以为实时监听合并中间值，但最终状态必须可靠；
  - Sustain 等安全相关状态不能因普通 FIFO 饱和而失效；
  - 录音事件丢失必须计数并明确提示，不能仍显示“录音完整”。
- 首版 CC64/CC1/CC11 可沿用当前块级时间精度；**X3 Pitch Bend 发布前必须完成同块事件 sample offset 或等价精度方案**。
- 音频线程只消费预分配的快照、索引和事件数据，不加载文件、不分配、不等待锁。
- SFZ 是否响应某个 CC 是音源映射问题。数据已录到与声音可听出变化必须分开验收；测试夹具需明确映射对应控制器。

## 5. 交互方案

### 5.1 卷帘下方表情车道

首版默认显示 `Velocity` 与 `Sustain · CC64` 两条车道，并提供添加/切换入口；布局和数据模型允许多条车道，不做成只能单显的架构限制。产品实现见 `crates/motiflow-app/src/ui/lanes.rs`。

> 可交互原型：`design/autodemo.html` 的第 41–42 步演示了力度 / CC64 / CC1 / CC11 / 弯音五条车道的添加与绘制（跳到第 42、43 步可以直接看到画好的样子）。原型用来核对交互和视觉，**不是**产品实现；产品行为以本节规则和 `ui/lanes.rs` 为准。

推荐车道：

- `Velocity`
- `Sustain · CC64`
- `Modulation · CC1`
- `Expression · CC11`
- `Pitch Bend`（X3）

常用工作态是可以同时展开 `Velocity + CC64` 两条车道。车道支持：

- 添加、切换、隐藏；
- 独立或整体调整高度；
- 与卷帘共用时间缩放、滚动和播放头；
- 当前车道、数值和编辑状态清晰可读。

### 5.2 按数据语义设计显示和手势

| 类型 | 显示 | 首版编辑 |
|---|---|---|
| Velocity | 每音柱形 / lollipop，与音符选择联动 | 拖动、框选、多选调整、精确数值输入 |
| CC64 | 离散阶梯或开/关区间 | 点按切换、拖画开/关、删除、选区移动 |
| CC1 / CC11 | 断点与线性段 | 画笔、拖动点、线段、删除、选区、数值输入 |
| Pitch Bend | 以零为中心的双极曲线 | 与连续 CC 类似，但显示正负值和中心线 |

统一约束：

- 一次绘制/拖动只生成一层撤销；`Esc` 取消当前手势。
- 手工编辑可使用现有网格开关；关闭吸附保留精细 Tick。
- 录音量化开关不改变原始 CC/Pitch Bend。
- 选中音符与选中 CC 事件是不同选区，不能因操作一边就隐式删除另一边。
- 复制音符不隐式复制整段 CC；Clip 复制才携带完整演奏事件。
- 车道编辑继续走纯编辑函数、`ChangeSet`、Session 事务和统一音频同步入口，不在 UI 直接改引擎。

### 5.3 Track 自动化入口（X4）

- Volume/Pan 自动化在编排区的 Track 车道中编辑，不塞进 Clip 的 MIDI CC 列表。
- 首版只提供 Read 和手工断点编辑，不做 Write/Touch/Latch。
- **优先级规则（已实现）**：
  - 某参数的车道有断点 → Read 模式用自动化值接管该参数；没有断点 → 用推子/声像的手动值。
  - 推子/声像仍保存用户的基准值；播放经过断点不会改写基准值，编辑自动化也不移动推子。
  - 自动化按工程绝对 tick 求值，移动/复制/裁剪/删除片段都不改它；删轨才随轨删除。
- 音频求值按音频块内的线性斜坡过渡；seek / 循环回绕时立即按新位置重算，避免拉链噪声和旧状态残留。

> 原型第 43 步画了 Pad 轨的音量自动化：轨头 A 开关 → 轨道行下方的自动化车道（0 / 4 / 8 小节三个断点）。实际应用已补上 Pan 车道、音频求值和存盘；原型本身仍只做显示，不接求值，也不做 Write/Touch/Latch。

**实现约定**

- 轨头 `A` = 音量车道、`P` = 声像车道；每轨可同时展开两条，行高各 34px。
- 点空白加断点、拖断点改时间/值、双击删点；时间吸当前编辑网格，音量按 10%、声像按 5% 量化。
- 一次拖动只占一层撤销；展开/收起车道属于视图状态，不占撤销。
- 自动化改动走无锁快照实时下发给音频线程：添加/拖动/删除断点不重建引擎，播放不会因此停一下；停止/试听时也按当前播放头读自动化。
- CC64 / CC1 / CC11 不是同一种东西：CC64 踏板和弯音由 sfizz 引擎按标准处理；**CC11 也由 sfizz 默认当作 expression 音量**，即使 SFZ 没写映射；**CC1 没有默认目标**，音色不映射就听不出变化。轨道 `A/P` 音量/声像自动化是 post-fader，任何已加载音源都会被它控制。
- CC1 / CC11 / 弯音的断点之间按 1/64 拍补中间 CC 值，第一个断点之前从车道默认值补斜坡；延音保持开关阶梯，不补成斜坡。工程里仍只保存用户画的断点，补点只发生在播放调度层。

### 5.4 视觉稿与规格

视觉稿不在本文里画成静态图，而是放在可交互原型 `design/autodemo.html`：打开第 42 步或第 43 步，卷帘下方就是这套车道。

- [原型 · 第 42 步：力度 + CC64 两条车道](../design/autodemo.html?step=42)
- [原型 · 第 43 步：五条车道（含 CC11）](../design/autodemo.html?step=43)
- [原型 · 第 44 步：Track 音量自动化（Pad 轨的 A 车道）](../design/autodemo.html?step=44)
- 原型界面右上角的步骤号可以直接跳到「⑬ 表情车道」；`?step=N` 只是快捷键。
- 原型里的车道是视觉稿；`ui/lanes.rs` 的默认两条车道、共享缩放/播放头和下列手势才是产品口径。

车道区在钢琴卷帘（`ce-body`）下方、键盘上方，横向时间轴与卷帘完全共用；左侧 42px 的车道头和琴键列同宽，滚动时一起粘住：

```
┌ 卷帘头部：片段名 · 力度滑杆（有选区才出现）· 横/纵缩放 ─────────────┐
│ 琴键 │ 网格（小节 / 拍 / 十六分线，横向滚动 + 缩放与车道共用）        │
├──────┼──────────────────────────────────────────────────────────────┤
│ 力度与表情  力度●  延音●  调制○  CC11○  弯音○        双击数值 · Shift 框选 │
├──────┼──────────────────────────────────────────────────────────────┤
│ 力度 │  ▂▄▆   每音一根柱，选中时变白                                 │
│ 延音 │  ▁▁▔▔▔▁▁   离散阶梯（开/关区间）                              │
│ 调制 │  ╱‾╲   断点折线                                              │
│ 弯音 │  ──╱╲──   零中心双极曲线，虚线是 0                            │
└──────┴──────────────────────────────────────────────────────────────┘
```

| 项 | 规格（与原型一致） |
|---|---|
| 车道栏 | 23px 高：标题「表情车道」+ 五个开关片；右侧一行预览标记 |
| 单条车道 | 默认 36px 高（可拖 24～72px）；车道头 42px（与琴键列同宽），显示车道名与当前值 |
| 力度 | 柱宽 3px、距底 3px，高度 = `v/127 × (车道高 - 6)`；按**音符起点**定位，时间轴不偏移；同起点的和弦柱会重叠，靠卷帘选区区分（选中变白、其余半透明）；拖动 1px = 2 个力度单位 |
| 延音 CC64 | 阶梯 + 14% 透明度填充；只记「变化」，按住不放不堆点 |
| 调制 / 表情 | `0..127` 断点折线；绘制按 8 一档量化，保证存的是整数 |
| 弯音 | `-8192..8191`，y 以零为中心；按 256 一档量化；默认音域 ±2 半音（+4096 ≈ +1 半音） |
| 颜色 | 力度 `#f08a3e`、CC64 `#5a9cf8`、CC1 `#45c99a`、CC11 `#a98cf0`、弯音 `#e07ab0` |
| 播放头 | 与编排区同一个位置：落进当前片段时在车道区画一条 1px 橙线 |
| 加/减车道 | 点车道片切换；顺序固定为 力度 → 延音 → 调制 → CC11 → 弯音 |
| 车道高度 | 24～72px，拖车道头底边改；属于视图状态，不进撤销栈；每步由 fixture 的 `laneH` 还原 |
| CC 选区 | 点事件点选中，Ctrl 加减选；拖动整组改时间和数值（只带同一种事件）；Delete 删除；单击空白 = 取消选区，拖动才落点 |
| 精确数值 | 双击事件点/力度柱弹出输入框：Enter 或失焦提交、Esc 取消；不靠像素去凑 127 档 |
| Track 自动化 | 轨头 A 打开，轨道行下方 34px 车道；点加断点、拖移动、双击删；音量按 10% 量化 |

视觉稿现在覆盖：车道布局、力度 / CC / 弯音的显示与绘制、加车道、高度调整、事件选区与移动、精确数值输入、Track 音量自动化的断点编辑。交互约定：单击空白取消选区、拖动才画笔；力度柱按音符真实起点排，重叠靠选区区分，不做横向错位；高度只是视图状态，不占撤销。

仍然不在原型里：片段复制携带完整演奏事件、CC 录音与音频求值（原型的播放器不消费 `perf`，画出来不等于听得到）、Tick 精度；X4 的 Pan 与自动化求值已在实际应用里补上，Write/Touch/Latch 仍不做。

## 6. 分阶段实施

### X0：语义冻结与测试夹具（约 0.5～1 人日）

- 将第 4、5 章规则转成可执行验收用例。
- 建立带 CC64/CC1/CC11/Pitch Bend 映射的测试 SFZ。
- 冻结工程格式、同 Tick 顺序、默认值、切点和 transport 矩阵。
- 确认核心调度可预计算控制器 chase 索引，不在音频回调分配。

**出口**：数据语义和边界测试先成立；没有“UI 先画起来、播放以后再定”的返工风险。

### X1：通用事件模型与 CC 垂直闭环（约 2～3 人日）

- 增加 Clip 演奏事件及存盘。
- MIDI 录制、调度、SFZ 输出支持 CC64/CC1/CC11。
- 完成保存重开、seek、loop、stop、队列溢出提示。
- 先用 CC64 验证完整链路，再复用同一模型接入 CC1/CC11。
- 保留现有现场 CC 转发，不因加入录音而增加监听延迟。

**出口**：真实踏板/调制控制器录入后，停止回放、保存重开均能复现事件和可听效果。

### X2：力度与 CC 编辑车道（已实施）

- 实现车道选择、添加/隐藏、高度调整。
- 实现力度、CC64、CC1/CC11 的显示与手势。
- 接入撤销、选区、精确数值和 Clip 移动/复制/裁剪/拆分。
- 增加真实控件矩形与 RawInput 回归，不复制布局公式造测试。

**出口**：M5a。用户无需手改 JSON，就能完成基本强弱、踏板和连续表情制作。

### X3：14-bit Pitch Bend（已实施）

- MIDI 解析、录音、存盘、调度和 SFZ FFI 支持完整 14-bit。
- 完成零中心车道、seek/loop/stop 状态处理。
- 完成同块事件 sample offset 或等价精度方案。
- 验证密集弯音的最终状态可靠、录音溢出可见。

**出口**：M5b，形成可发布的基础表情功能包。

### X4：Track 音量/声像自动化（已实施）

- 独立 Track 数据模型和编排区车道。
- 平滑求值、保存、定位、循环、撤销。
- 明确推子与自动化优先级。

**出口**：M5c。该阶段不影响 M5b 已交付的 Clip 演奏数据。

**已交付**：`Track.automation` 两条车道（音量/声像）、编排区 34px 车道、A/P 开关、点/拖/双击断点编辑、10%/5% 量化、工程存盘、音频块内斜坡求值、seek/循环重算、无锁实时下发与停止态 Read 增益、轨道自动化撤销。真机人耳走查仍按发布线单独验收。

### X5：后续候选，不纳入当前估时

- Channel Pressure；
- 选区渐强/渐弱、确定性人性化；
- 贝塞尔与切线；
- 独立包络循环；
- MPE。MPE 需要每音稳定身份、每音数据和通道路由，必须单独设计。

## 7. 验收矩阵

每个实际交付阶段至少覆盖：

### 数据与调度

- CC/Pitch Bend 保存重开不丢失、不降低精度。
- 同 Tick 顺序稳定，Note Off / Note On 旧规则不回归。
- 非法控制器编号、值域、Tick 和曲线点有验证与明确错误。
- Clip 移动、复制、裁剪、拆分后事件归属与边界状态正确。
- `Q` 和录音量化只影响音符。

### Transport 与实时安全

- 录制 → 停止 → 回放一致。
- 从 Clip 中部、Loop 起点和工程中部开始播放，状态确定。
- 连续 Loop 不积累踏板、弯音或其他控制残留。
- Stop、切轨、换音源、换设备、关窗无挂音。
- 普通队列饱和时，安全状态仍可靠；录音丢事件有用户可见提示。
- 音频线程不分配、不读文件、不等待锁。

### UI

- 车道选择、添加/隐藏、高度调整、滚动/缩放与卷帘一致。
- 力度与音符选择联动；CC 选区不与音符选区混淆。
- 一次手势一层撤销，Esc 可取消。
- 控件矩形和 RawInput 回归覆盖实际命中区域。
- 音源不支持某控制器时，不把它误报为“录音失败”。

### 音频与真机

- 测试 SFZ 明确映射 CC64/CC1/CC11/Pitch Bend，逐事件和离线输出可验证。
- 真实 MIDI 踏板、调制轮/推子、弯音轮分别验收。
- 人耳确认已测场景没有爆音、挂音和明显控制器阶梯伪影；自动化测试不能冒充人耳结论。
- 密集事件做本功能必需的压力测试；这不等于重新开启用户已延后的全局性能优化。
- `cargo fmt --check`、`cargo test --workspace`、`cargo clippy --workspace --all-targets`、offline render 和可行真机路径全部记录真实结果。

## 8. 与当前发布线的关系

默认顺序：

1. 完成当前 E5/E6/E7，发布轻量 Portable MVP；
2. 以新工作线执行 M5a（X0～X2）；
3. 执行 M5b（X3）；
4. 按产品需要执行 M5c（X4）。

如果把“完整记录演奏表情”纳入首版核心范围，则只建议把 **X0～X2** 提前为发布阻塞项；是否调整发布顺序需要单独确认，本方案不自行改变当前 E5 状态或提交边界。

## 9. 最终产品判断

Motiflow 目前已经能写出有强弱、长短、节奏松紧和音色差异的音乐，但不能完整保存演奏者的控制表情。

M5 完成后应达到的最低承诺是：

> **录下什么，工程就保存什么；从什么位置播放，控制状态都可确定；用户还能用符合音乐语义的方式修改它。**

不以车道数量或曲线外观作为完成标准，以录制、保存、回放、编辑和实时安全的完整闭环作为完成标准。
