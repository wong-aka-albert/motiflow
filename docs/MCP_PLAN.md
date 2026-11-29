# MCP 与 Agent Editing API 设计

状态：二次复核修订版；P0 与 P1 核心写入已实施（clip_create/write/update/delete、track_reorder、
track_add/update/delete、notes_add/update/delete、project_save、instrument_add，另加运行期切换工程的 project_open；
2026-11-30 反馈补片另加工程级的 project_create/project_update）。该补片只是把 `mcp_feedback.md`
的阻碍补上，P2 其余（batch/idempotency/run journal/headless render）与 P3–P4 仍未实施。
范围：让外部 AI 客户端通过 MCP 阅读、创作和修改 Motiflow 工程。
本文同时约束 **Agent-facing API**、进程架构、编辑落地和测试；不是单纯的 MCP 接入说明。

> 原始独立评审见 [§17 附录 A](#17-附录-a独立评审与质疑)，逐条处理回复见
> [§18 附录 B](#18-附录-b评审处理回复)；二次复核见 [§19 附录 C](#19-附录-c复核结论与遗留项)，
> 遗留项处理回复见 [§20 附录 D](#20-附录-d遗留项处理回复)。所有已接受决议均合并进正文；
> 附录保留作历史记录，不再作为并行规范。正文与附录冲突时以正文为准。

---

## 0. 结论先行

**MCP 只是传输外壳。真正需要设计的是一套面向模型推理与音乐编辑任务的
Agent Editing API；它不等于 `Project` 序列化格式，也不等于把 `edit::*` 或 UI 操作逐个暴露。**

六个核心决定：

1. **传输与业务分层**：`src/mcp/` 只负责 MCP；`src/api/` 定义可脱离 MCP 测试的
   查询、命令、DTO、revision 和错误契约。
2. **读取按理解任务聚合**：`project_get` / `arrangement_get` / `clip_get` 分别回答
   「工程是什么」「这一段有什么」「这块具体写了什么」，不按数据库表拆成一长串 list 工具。
3. **写入分三级**：乐句级 `clip_create/clip_write` 是默认路径；选择集级
   `notes_add/update/transform/delete` 用于微调；`edit_batch` 只处理跨对象原子组合。
4. **摆放与内容分坐标**：片段摆用工程绝对位置；片段内音符用 clip-local offset，
   不让模型在移动或复制乐句时重算每个音符的绝对小节。
5. **身份与并发是协议的一部分**：轨道使用持久化 uid，片段 ID 单调不复用；
   结构写入用 `rev`，音符句柄绑定 `content_rev`，摆放与音乐坐标解释使用
   `placement_rev`；用户只拖动片段不应让纯内容编辑全部失效。
6. **正式提交的一次命令只调用一次 `Session::apply`（或其共用同一提交实现的
   labelled wrapper），有变化时只产生一层撤销**；score batch 全部成功或全部失败。
   AI run 可以审计和安全回退，但不得用整份旧快照覆盖后续用户编辑。
   不做任意工程 JSON Patch，不做 UI 自动化，不为了 MCP 再实现一套编辑规则。

同类产品证明了宿主桥接、undo 门禁、写后验证和紧凑读模型的价值，也暴露了
index 寻址、工具膨胀、静默降级和无幂等重试的问题。Motiflow 已有 `Session::apply`，
可以用比它们更简单的事务机制，提供更强的编辑语义。

---

## 1. 目标与非目标

### 1.1 目标

- 「查看第 9–16 小节的编配，在空白贝斯轨写 8 小节 walking bass」：
  模型能自行读取上下文、写入完整乐句、检查结果并渲染试听。
- 「把副歌第二拍的音符量化到 1/16，力度提高 10」：按选择集批量修改，一次撤销。
- 「新建一条贝斯轨并放入一个片段」：通过原子 batch 完成，不留下半条轨或空操作历史。
- 用户手动编辑与 AI 编辑共享同一套领域约束、撤销历史、音频同步和存盘逻辑。
- AI 的每次写入可见、可解释、可撤销；出错后模型能根据机器码自行恢复。
- API 不依赖 MCP SDK，可在无 GUI、无声卡环境下做完整行为测试。

### 1.2 非目标

- **不暴露像素、鼠标、键盘或 Accessibility 操作**。那是 computer-use，不是工程编辑协议。
- **不让 AI 直接改 `.motiflow` 文件**。绕过 `Session` 就没有统一校验、撤销和音频同步。
- **不提供任意代码执行、`eval`、raw project patch 或通用脚本宿主**。
- **不做自然语言命令解析**。`label` 只用于状态栏、撤销说明和 run 审计，不改变命令语义。
- **不做服务端「根据风格自动作曲」黑盒**。创作决策由模型完成；确定性音乐变换由工具完成。
- **不做多人协作与云端会话**。首版按单客户端、单工程设计。
- **首版不做音频素材创作与复杂音频编辑**；音频轨、波形和文件信息只读，MIDI 编辑优先。

---

## 2. 同类产品调研与取舍

以下是第三方开源实现的源码/文档静态调研，不代表宿主官方标准，也不构成实机运行认证。
检索日期为 **2026-11-27**；本次调研没有冻结各仓库 commit，因此「181 个工具」
「16 小节分页」等数字只表示当时 README/源码所见的规模，不作为当前精确数量或性能依据。
后续若再以具体行为作为协议依据，必须同时记录仓库 commit 和检索日期。

| 实现 | API/架构形态 | 值得借鉴 | 不照搬 |
|---|---|---|---|
| [ahujasid/ableton-mcp](https://github.com/ahujasid/ableton-mcp) | 扁平工具；MCP Server 经 TCP 调 Live Remote Script；写操作调度回宿主主线程 | 简单桥接；服务端/宿主脚本能力与版本握手 | track/clip/device index 身份；弱写入回执；缺少统一 revision、dry-run、幂等与跨调用事务 |
| [bonfire-systems/reaper-mcp](https://github.com/bonfire-systems/reaper-mcp) | 扁平宿主工具 + chord/drum 领域宏 + 渲染/音频分析 | 写后读回；渲染 dry-run、覆盖冲突和 stalled 状态；确定性领域快捷操作 | index 寻址；逐音符与宏接口并存；创作宏进入服务端；undo 策略不统一 |
| [xDarkzx/Reaper-MCP](https://github.com/xDarkzx/Reaper-MCP/blob/main/docs/ARCHITECTURE.md) | 大型工具注册表；Python + 文件 IPC + Lua ReaScript；工具 profile | 静态分派；类型化错误；批量上限；审计；undo 登记表与测试门禁 | 181 个工具带来的上下文成本；下标寻址；为适配 REAPER undo 所需的复杂分类 |
| [MongLong0214/logic-pro-mcp](https://github.com/MongLong0214/logic-pro-mcp/blob/main/docs/API.md) | 少量 dispatcher 工具 + operation registry + resources；大量 UI/原生通道 | `target_ref`；A/B/C 结果验证；`retry_safe`；preflight；幂等键；失败补偿的诚实状态 | 为不确定 UI 自动化设计的 saga 不应进入 Motiflow score 编辑；默认开放 `params` 的工具引导较弱 |
| [ghchen99/mcp-musescore](https://github.com/ghchen99/mcp-musescore) | 乐谱领域 API；插件 + WebSocket；按小节/staff 读取 | 16 小节分页、紧凑 LilyPond 读模型、谱面 render 视觉核对 | 光标驱动的顺序编辑、印刷小节号等记谱语义不适合直接搬到 DAW |
| [karl-andres/fl-studio-mcp](https://github.com/karl-andres/fl-studio-mcp) | 宿主脚本 + 虚拟 MIDI/文件邮箱，部分路径使用合成按键 | 固定 action 白名单；读回钢琴卷帘状态 | UI 自动化脆弱；宿主 API 能力缺口无法由 MCP 契约补足 |

### 2.1 直接吸收

- Ableton：服务端与宿主端的能力握手；写操作回到拥有文档的线程。
- REAPER：写后读回；类型化错误；undo 行为必须有测试门禁；导出前检查覆盖冲突。
- Logic：`target_ref` 身份观；`retry_safe`；外部副作用必须区分「已执行」与「已验证」。
- MuseScore：读表示决定模型理解质量；大范围读取必须分页、过滤和压缩。
- 所有较稳妥实现：固定 handler 白名单优于任意代码执行。

### 2.2 明确拒绝

- **不复制「一个宿主函数一个工具」的无限增长路线**。
- **不为了工具少而只暴露 `{command, params: object}`**；常用工具需要具体 JSON Schema。
- **不复制 UI 自动化的 saga/补偿状态机到工程编辑**：`Session::apply` 已提供同步原子提交。
- **不复制 score batch 的部分成功语义**：建轨、建片段、写音符必须全成或全败。
- **不做静默 fallback**：未知和弦不能变成 C major，未知鼓字符不能悄悄跳过，
  越界音符不能悄悄夹到别的位置。
- **不将 100+ 工具交给模型后再靠 profile 补救**；核心编辑面应保持在约 15–20 个工具。

---

## 3. 总体架构与代码边界

### 3.1 分层

```text
① MCP transport（src/mcp/）
   rmcp、initialize、tools/list、tools/call、resources、stdio/HTTP 适配
        │ 只传 ApiRequest / ApiResponse
        ▼
② Agent API / Application Service（src/api/）
   DTO、查询视图、命令编排、operation registry、dry-run、revision、
   idempotency、EditReport、机器错误
        │
        ▼
③ 领域编辑与历史（现有 edit/* + Session）
   纯函数校验和修改 Project；Session::apply 原子提交并产生一层撤销
        │ Commit<T> + ChangeSet
        ▼
④ 环境与副作用适配器
   FileDocument / AppDocument / project_bundle / OfflineSession /
   App::after_edit / audio_controller::plan / UI selection / repaint
```

硬约束：

- `api/` 不依赖 `rmcp`、`egui` 或 `tokio`。
- `mcp/` 不实现片段重叠、音符越界、拍号换算等领域规则。
- `Project` 的 serde/bincode 结构不是对外 DTO。
- `ChangeSet` 是音频同步事实，不直接序列化成模型 diff；对外返回 `EditReport`。
- UI 不必强迫自己调用 Agent API；UI 与 Agent API 共享 `edit::*` 和 `Session` 即可。
- 所有 score 写入最终只能经 `Session::apply/apply_labelled` 的共用提交实现，不能从 API 层暴露 `&mut Project`。

### 3.2 建议目录

```text
crates/motiflow-app/src/api/
├── mod.rs           // execute(request, document) 的唯一入口
├── dto.rs           // Position / Offset / Pitch / Duration / NoteInput
├── document.rs      // 文件与 GUI 文档适配接口
├── revision.rs      // rev / content_rev / placement_rev / precondition
├── idempotency.rs   // session 级防重放
├── run.rs           // run_id、对象级 before/after journal、revert_run
├── report.rs        // EditReport / Warning / EffectStatus
├── error.rs         // ApiError / ErrorCode / retry_safe / recovery
├── commands/
│   ├── mod.rs       // Operation enum 与统一 registry
│   ├── tracks.rs
│   ├── clips.rs
│   ├── notes.rs
│   └── project.rs
└── queries/
    ├── project.rs
    ├── arrangement.rs
    ├── clip.rs
    └── check.rs

crates/motiflow-app/src/mcp/
├── mod.rs           // run_stdio / run_attach
├── registry.rs      // MCP 工具清单、schema、固定顺序
├── transport.rs     // rmcp stdio；attach 时代理持有 MCP Server
└── attach.rs        // 内部 ApiRequest JSON 协议、发现文件、token、在途请求错误
```

**常用独立工具和 `edit_batch` 必须调用同一组 command handler。**
外部独立工具保证可发现性，内部 `Operation` enum 保证实现和 schema 只有一份。

---

## 4. 工具形态与粒度

### 4.1 三级编辑粒度

| 级别 | 工具 | 适用任务 |
|---|---|---|
| 乐句级 | `clip_create`、`clip_write` | 一次生成/重写 1–8 小节；默认创作路径 |
| 选择集级 | `notes_add/update/transform/delete` | 转调、量化、力度、局部重写、批量删除 |
| 事务级 | `edit_batch` | 建轨 + 建片段、跨对象重排等真正组合操作 |

不为每个领域 setter 建一个 MCP 工具，也不让一个万能 `project_patch` 承担所有写入。

### 4.2 独立工具与 dispatcher 的折中

- 高频命令使用独立工具名和具体 `inputSchema/outputSchema`。
- `edit_batch` 使用带 `op` 标签的有限 Operation union，不接受任意嵌套 batch。
- batch 内只允许已登记的白名单 operation；不允许 transport、save、render、undo 混入 score transaction。
- 每个操作定义 `OperationKind`、`Mutability`、`UndoPolicy` 和参数契约；registry 是单一事实来源。
- `tools/list` 顺序固定；核心工具描述写「什么时候用/不用」，公共约定放 resource，避免 schema 重复长文。

---

## 5. 对外数据契约 `motiflow/1`

### 5.1 版本与 schema

- MCP 协议版本由 `rmcp` 按客户端能力协商，不在业务 DTO 中硬编码。
- `serverInfo.version` 是程序版本；`project_get.protocol = "motiflow/1"` 是工具契约版本。
- 所有工具输入都有公共可选字段 `protocol`。首版省略等价于 `"motiflow/1"`；新主版本必须显式发送。
  服务端先检查该字段，再反序列化具体工具 DTO；不支持的值返回 `unsupported_protocol` 和
  `supported:["motiflow/1"]`，不能落成 `invalid_arg`。这样旧服务也能区分「版本不匹配」和「字段拼错」。
- 不把业务协议版本藏在只有特定客户端才会填的 MCP `_meta` 中；普通模型调用同样能完成版本检查。
- 同一主版本只做加法演进：增加可选字段、工具、错误码和 feature；不改变已有字段语义。
- 工具参数 DTO 默认**拒绝未知字段**，返回 `invalid_arg`、`field` 和 `allowed_fields`。
  协议检查先于未知字段检查；兼容通过明确版本和可选字段完成。
- 所有工具提供 `outputSchema`；成功结果同时放 `structuredContent` 和简短文本摘要。

### 5.2 坐标：摆放与内容分离

工程内部唯一真相仍为 `Tick`（`PPQ = 960`）。服务端使用 `MeterMap/TempoMap` 换算，
不把浮点秒写进工程，也不要求模型手算 tick。

| 概念 | 输入 | 输出/规则 |
|---|---|---|
| 工程位置 `at` | `"9.1.0"` 或 `{"tick":30720}` | 1-based 小节、1-based 拍、拍内 tick；用于 clip/marker/transport 摆放 |
| 片段内小节位置 `offset` | `"1.1.0"` 或 `{"tick":0}` | `bar.beat.tick` 仅用于**起点对齐小节线**的片段；否则用 tick 或拍偏移 |
| 片段内拍偏移 `offset` | `"4:120"` | 从 clip.start 起 4 个**四分音符拍** + 120 tick，即 `4 * PPQ + 120`；不依赖拍号 |
| 长度 `duration` | `"1/16"`、`"3/8"`、`"1/8."`、`"1/8T"`、整数 tick | `N/D = N * (4 * PPQ) / D` Tick；附点/三连音作用于整个分数，不能精确落成整数 Tick 时拒绝 |
| 片段长度 | `length_bars` 或 `length` | `length_bars` 要求 `at` 在小节线上；其他情况用明确 `length` |
| 音高 | `60` 或 `"C4"` | MIDI 60 = C4；输出可同时给 number/name |
| 力度 | `1..=127` | 0 拒绝，不静默改成 1 |
| 拍号 | `"4/4"`、`"6/8"` | 走 `TimeSignature::is_valid` 与领域规则 |

规则：

- `clip.at` 是工程绝对位置；`NoteInput.offset` 是片段内位置。
- 小节线对齐时，局部 bar 1 就是 `clip.start` 所在的完整全局小节；局部 bar n 从
  `MeterMap::bar_start(start_bar + n - 1)` 开始，拍和拍内 tick 按该小节的拍号解释。
- `length_bars = n` 是 `bar_start(start_bar + n) - bar_start(start_bar)`，不能用起点拍号乘 n。
  `at != bar_start(bar_index_at(at))` 时拒绝 `length_bars`，返回 `invalid_arg`，hint 指向 `length`。
- 非小节线对齐片段不接受 `bar.beat.tick` offset；不引入「残小节」或隐式局部拍号。
  `"4:120"` 的拍固定是 PPQ 四分音符拍，不是 6/8 的八分音符分母拍，也不随片段移动改变。
- 对**已有片段**使用 `bar.beat.tick`，或在 `clip_update` 中修改 `length_bars` 时，必须同时校验
  `placement_rev`；纯 tick、`"4:120"`、音高和力度写入可以省略它，但客户端只要显式提供
  `if_placement_rev` 就必须校验，不能按坐标类型静默忽略。`clip_create` 尚无既有 placement token，
  用 if_rev 和同一份工作副本中的当前 MeterMap 原子换算。服务端必须在坐标归一化成 Tick **之前**
  判断请求使用了哪种表达。
- 音符过滤范围也使用 clip-local offset，采用半开区间 `[from,to)`，按音符起点判断。
- 输出始终给 `offset_tick` 和 `absolute/absolute_tick`；小节线对齐时可额外给 `bar.beat.tick` 文本，
  便于模型核对实际全局位置。
- 不引入第二套以秒为单位的 MIDI 写入接口。

### 5.3 对象身份

| 对象 | 对外身份 | 生命周期 |
|---|---|---|
| 轨道 | `"t3"`：持久化 `Track.uid` | 删除后不复用；调用时解析成当前内部 TrackId |
| 片段 | `"c12"`：全局唯一 ClipId | 需新增持久化单调 `next_clip_id`，删除/撤销后均不复用 |
| 音符 | 不透明 `note_ref` + `clip_id` + `content_rev` | 只在对应 content_rev 有效；片段移动不改变它，客户端不得解析内部格式 |
| 音源 | 不透明 `instrument_id` | 由 Registry 映射到已导入项目；模型不能编造文件路径 |
| 段落/和弦 | `at` + kind | 不暴露 Vec 下标 |

首版 `note_ref` 可由服务端用「内部 index + 内容指纹」生成并校验，**但对外仍是不透明句柄**。
`clip_get` 即使排序输出，也必须返回能正确解析回原音符的 ref。

如果实际使用证明需要「跨多轮、跨多次内容编辑持续追踪同一只音符」，再考虑给 `Note`
增加持久化 NoteId；不为了首版协议提前改动所有音符构造与工程格式。

### 5.4 `rev`、`content_rev` 与 `placement_rev`

| 版本 | 保护范围 | 主要用途 |
|---|---|---|
| `rev` | 工程结构、轨道、片段摆放、tempo/meter、marker | `if_rev`、batch、结构冲突检测 |
| `content_rev` | 片段 notes/performance 内容 | `note_ref` 有效期、`if_content_rev`、局部内容冲突检测 |
| `placement_rev` | start/length，以及片段覆盖范围内所有相关 MeterMap 段 | `if_placement_rev`、`bar.beat.tick` 和 `length_bars` 的解释 |

- 所有读结果带当前 `rev`；`clip_get` 额外带 `content_rev` 和 `placement_rev`。
- `clip_create/clip_delete` 和结构性 batch 使用 `if_rev`。`clip_update` 改位置、长度或目标轨时，
  除结构条件外还必须带 `if_placement_rev`；只改名不推进内容版本。
- `clip_write/notes_add/notes_update/notes_transform/notes_delete` 必须带 `if_content_rev`；
  请求或 selection 中只要出现 `bar.beat.tick`，还必须带 `if_placement_rev`。
- 纯 tick、`"4:120"` 坐标可以省略 `placement_rev`，显式提供时仍必须校验。片段移动/加长后，
  命令仍在**当前**长度和边界上完整校验；结果合法即可提交，非法则报 `note.outside_clip`，不能拿旧长度写入。
- `content_rev` 变化时旧 `note_ref` 全部失效，返回 `stale_ref` 并要求重新 `clip_get`。
  `placement_rev` 变化不杀 note_ref，只使依赖音乐坐标的旧写入条件失效。
- 片段移动/改长/拆分更新 placement token；只有 notes/performance 内容变化才更新 content token。
  片段改名两者都不更新。meter map 变化只使相关片段的 placement token 失效；tempo 变化两者都不更新。
- 用户只修改其他轨或无关片段，不应使当前片段任一局部 token 失效。无关结构编辑是否被
  `if_rev` 拒绝，由结构命令自己的乐观并发条件决定，不影响纯内容命令。
- undo/redo 必须按换入快照重新核对每个片段的内容与摆放上下文；不得让旧 token 指向不同状态。
  只有完整绑定状态相同才允许恢复旧 token，否则为受影响片段分配新 token。
- 无实际变化的命令不推进任何 token。冲突时不自动重放，返回 `actual_rev`、
  `actual_content_rev` 或 `actual_placement_rev` 和 `recovery:"reread"`。
- 所有 token 都是 session-scoped opaque 值，只能比较相等性，不能比较大小。
  `Session.state` 可作为全局 token 来源，但 undo/redo 可能恢复旧状态号；若实现需要严格单调，
  可在 Document 适配层另维护 API rev，不能破坏 `Session.state` 的保存点语义。
- 拖动/录音事务开放时写入返回 `busy`，读操作仍可用。

### 5.5 写命令公共参数

```json
{
  "protocol": "motiflow/1",
  "if_rev": 41,
  "dry_run": false,
  "idempotency_key": "verse-bass-001",
  "run_id": "verse-bass-task",
  "label": "AI: 写 Verse Bass"
}
```

按工具适用范围选择 `if_rev`、`if_content_rev` 和可选的 `if_placement_rev`，不是每个参数都无差别出现。
`protocol` 可省略但服务端必须识别；`run_id` 省略时服务端为这条命令创建一个单命令 run 并在响应返回。
`edit_batch` 例外地使用外层 `clip_preconditions` 汇总局部条件，内层 op 不重复携带，详见 §7.6。

#### dry-run

- 在 `Project` 工作副本上执行与正式写入**同一个 command 闭包**。
- 返回 `would_change`、report、warnings 和错误，不提交、不推进 rev/content_rev/placement_rev、不占撤销。
  预览音符数和 report 来自工作副本，但响应中的局部 revision 必须读自**真实文档**；
  不得把工作副本的新指纹当成可提交的前置条件返回。
- dry-run 不写 run journal、不消耗 idempotency key；产生的新对象 ID 是预览信息，
  不承诺可用于后续调用，正式创建以正式响应为准。新对象尚无真实局部 revision，
  预览响应的 `content_rev/placement_rev` 返回 `null`，不能拿预览 token 正式写入。
- 首版用 `dry_run:true` 即可，不引入 Logic 式 saga/preflight 状态机。
- 对高危险文件操作以后可增加 `plan_id + digest`；它不是普通 score 编辑的前置条件。

#### idempotency

- 创建、追加、相对 transform 等命令支持 `idempotency_key`。
- key 的作用域为「MCP session + 打开的工程」；同 key 不同请求体返回 `idempotency.conflict`。
- session 内保留 key 的 request fingerprint 和终态，防止缓存淘汰后静默再执行。
- 完整响应体可用有界 LRU 保存；若旧响应体已淘汰，返回
  `idempotency.outcome_unavailable` + `retry_safe:false` + `recovery:"reread"`，绝不重新执行。
- `busy/stale_revision/invalid_arg` 等未执行写入的错误不消耗创作意图 key。

#### label

只用于状态栏、审计和撤销描述，例如 `AI: 写贝斯 9–12`；不参与业务判断。
`Session::Revision` 增加 `label` 与 `origin`。UI 继续调用现有 `Session::apply`；Agent 调用
`Session::apply_labelled`，两者共用同一个私有提交实现。禁止用容易在失败后残留的
`set_next_label` 全局状态传递标签。

#### run 审计与安全回退

- 同一 MCP session + 工程内，客户端可用 `run_id` 把多条命令组成一个任务；服务端在每次响应返回它。
- Document 保存有界的 run journal：`run_id`、命令 label、时间、起止 rev、affected object ids，
  以及每个受影响对象在 run 内的**首次 before / 最后 after** 状态。journal 按条数和字节数双重裁剪；
  dry-run、无变化命令和失败命令不产生 before/after 项。
- `project_get` 可按请求返回简版 `recent_ai_runs`，不另造整份审计 snapshot resource。
- `revert_run {run_id, dry_run?, idempotency_key?}` 用对象级 journal 做一次新的原子 apply，
  不弹用户 undo 栈，也**绝不直接换入整份工程旧快照**。
- 回退前逐项比较当前对象与 journal 的 after：未变化的对象恢复 before；已被后续操作改动的对象
  加入冲突列表。只要有一个冲突，整个回退不提交，返回 `run.conflict` 和 affected ids。
  因此无关轨道上的后续用户编辑会保留，同对象上的覆盖不会发生。
- **首版回退粒度就是对象级**：AI 改过一个 clip 后，用户即使只修改该 clip 内另一只无关音符或一条 CC，
  整个 clip 仍算冲突。`run.conflict.where` 必须列出具体 track/clip/object id，hint 明说
  「对象级回退；同片段内任何手动修改都会冲突」，不能只返回笼统的「工程已变化」。
- 新建对象只在仍匹配 after 时删除；已删除对象恢复前检查 ID/位置冲突。轨道顺序、工程级设置等
  非 clip 数据也必须作为显式 journal 项处理，不能只保存 clips。
- journal 被淘汰或信息不足时返回 `run.unavailable`，不得退化为全工程恢复。首版不提供 force 覆盖。
  成功回退本身只有一层撤销，并生成新的 run/label，用户仍可 Ctrl+Z 撤销这次回退。
- 若 dogfood 证明对象级冲突频繁，再把 `notes_*` 的 journal 细到音符级；`clip_write` 仍按整个 clip。
  无论粒度如何细化，都保持「任一冲突，整个 run 回退不提交」，不引入部分回退。

### 5.6 成功信封与副作用状态

```json
{
  "ok": true,
  "protocol": "motiflow/1",
  "rev": 42,
  "changed": true,
  "data": {
    "clip_id": "c17",
    "content_rev": 9,
    "placement_rev": 4,
    "note_count": 32,
    "run_id": "verse-bass-task"
  },
  "report": {
    "added": {"notes": 32, "clips": 1},
    "updated": {},
    "removed": {},
    "affected_range": ["9.1.0", "13.1.0"]
  },
  "warnings": [],
  "effects": {
    "project": "applied_and_verified",
    "audio_sync": "pending"
  },
  "undo": {"layers": 1, "label": "AI: 写 Verse Bass"}
}
```

- 读工具可省略 `changed/report/undo`，但保留统一 metadata 和 error 结构。
- 不回显完整输入，不默认返回整份工程。
- `report` 是面向用户的语义变化，不是 `ChangeSet` 的换名序列化。
- 若领域函数有合法夹取/规范化，必须放入 `report.adjustments`；影响创作内容的数据默认拒绝而非静默夹取。
- `Session::apply` 成功后 Project 可同步读回，因此普通 score 编辑不需要 A/B/C 三态。
- `audio_sync:"pending"`、音源 loading、插件 offline 必须单独报告，不能把工程成功等同于声音已更新。

### 5.7 失败、机器码与恢复

领域失败是 MCP **tool-level error**（`isError:true`），不是 JSON-RPC 协议错误：

```json
{
  "ok": false,
  "rev": 41,
  "error": {
    "code": "clip.overlap",
    "message": "第 9 小节已有「Verse Bass」",
    "field": "at",
    "where": {"track_id": "t3"},
    "blocking": {"clip_id": "c12", "range": ["9.1.0", "13.1.0"]},
    "actual_rev": 41,
    "retry_safe": false,
    "recovery": "change_arguments",
    "hint": "移到 13.1.0 之后，或先处理 c12"
  }
}
```

`message/hint` 给人和模型看；客户端分支只依赖稳定字段，不解析自然语言。

| code | retry_safe | recovery/含义 |
|---|---:|---|
| `invalid_arg` | 按字段判断，默认 false | `change_arguments`；带 field/allowed_fields/allowed_values |
| `unsupported_protocol` | false | 改用 `supported` 中的协议；先于 DTO 未知字段检查 |
| `track.missing` / `clip.missing` / `stale_ref` | false | `reread` |
| `note.out_of_range` | false | `reread` 或重选 |
| `note.outside_clip` | false | 改 offset/duration 或延长片段 |
| `clip.overlap` | false | 使用 blocking/nearest_free 修改摆放 |
| `clip.kind_mismatch` | false | 换轨或换内容类型；音频片段不得写 notes |
| `timeline.bad_tempo` / `timeline.bad_meter` | false | 按允许范围修改 |
| `busy` | true | `retry_later`，带 retry_after_ms；禁止紧密重试循环 |
| `stale_revision` | false | `reread`；返回 actual rev/content/placement token |
| `idempotency.conflict` | false | 换 key，并核对原请求是否已执行 |
| `idempotency.outcome_unavailable` | false | `reread`，不得重放 |
| `run.conflict` / `run.unavailable` | false | 保留当前工程；run.conflict 列出对象级冲突位置，重读或由用户处理；禁止全快照强退 |
| `permission_denied` | false | 由用户开启保存等权限；模型不得反复尝试 |
| `host.unavailable` | true | attach 宿主断开；在途请求明确失败，稍后重连 |
| `host.ambiguous` | false | 多个 GUI 实例时显式选择 instance/project |
| `too_large` | false | 分页、缩范围或拆成多个语义命令 |
| `not_supported` | false | 查询 features，不反复尝试 |
| `internal` | false | 记录 stderr 和 request_id，不暴露 panic 堆栈给模型 |

### 5.8 上限与分页

- `project_get` 默认不展开 clips/notes。
- `arrangement_get` 默认只给 clip 摘要；`clip_get` 默认一次返回常规乐句完整音符。
- `clip_get` 音符默认 limit 512、上限 4096；超出返回 `total/truncated/next_cursor`。
- 所有 filter 结果都有确定性排序和稳定 cursor；`clip_get` cursor 同时绑定 content_rev/placement_rev，
  因为分页结果还包含 absolute 展示坐标。
- 单次写音符建议上限 4096；单次 MCP 请求体建议上限 1 MB。
- 超出上限明确报 `too_large`，不能静默截断写入。
- `arrangement_get` 和 `project_check` 对 issue/marker/clip 列表也必须有上限。
- `arrangement_get` 默认最多跨 512 小节；空白区间按轨排序、合并相邻区间并限制输出条数。
  计算采用每轨排序后的区间扫描，不做「每片段 × 每轨」笛卡尔积；超限返回 cursor 或 `too_large`。

---

## 6. 查询 API：按模型理解任务设计

### 6.1 `project_get`

回答「我现在面对什么工程？」

返回：

- `protocol`、`features`、`rev`、工程名、dirty；
- 工程路径默认只在 headless 文件模式返回；attach 默认只给工程名和 instance_id，
  明确 `include_path:true` 且本机权限允许时才加入绝对路径，避免不必要的上下文暴露；
- PPQ、长度、tempo/meter map、key、loop；
- 段落列表或摘要；
- 每轨 `track_id/name/kind/color/instrument status/mix/clip_count/note_count`；
- 可选 `recent_ai_runs` 简表：run_id、label、时间、起止 rev、命令数、是否仍可安全回退；
- 不默认展开 clip 和 notes；
- 附着模式可带简版 selection/playhead，完整 UI 状态走 `ui_context`。

### 6.2 `arrangement_get`

回答「指定范围内有什么？哪里空着？和声与段落是什么？」

```json
{
  "from": "9.1.0",
  "to": "17.1.0",
  "track_ids": ["t1", "t3"]
}
```

返回：

- 范围、rev、相交的 sections/chords；
- 每轨的 clip blocks：`clip_id/name/start/end/length/note_count/pitch_range/has_audio`；
- 明确的空白区间；
- 音源缺失、离线、片段越界等摘要 warning；
- 不展开完整 notes。

这一个视图应支持模型判断配器密度、段落衔接、相邻乐句与和弦上下文。

### 6.3 `clip_get`

回答「这块具体写了什么？」

返回：

- clip id、track id、摆放、长度、`content_rev`、`placement_rev`；
- notes：`note_ref/offset_tick/pitch/duration/velocity`，同时给 absolute 用于核对；
  小节线对齐时可附 `bar.beat.tick` 文本；
- performance 摘要；需要完整 CC 时后续单独分页读取；
- note count、音域、力度范围、密度、越界/重叠计数；
- 超出上限时才分页。

首版写入始终用结构化 JSON。未来若大乐句上下文成本成为实测问题，可增加由同一 DTO
生成的**只读 compact view**；不另建第二套工程模型，也不首版发明双向脚本 DSL。

### 6.4 `instruments_list`

- 只列 Registry 中真实存在的音源。
- 返回 `instrument_id/name/kind/path_status/gain_db`。
- `track_add/track_update` 只接受 instrument_id，路径解析留在服务端。

### 6.5 `project_check`

```json
{
  "range": {"from": "9.1.0", "to": "17.1.0"},
  "track_ids": ["t3"]
}
```

返回统一 issue：

```json
{
  "severity": "warning",
  "code": "track.no_instrument",
  "where": {"track_id": "t3"},
  "count": 1,
  "hint": "片段可编辑但不会发声；从 instruments_list 选择音源"
}
```

至少覆盖：非法工程结构、clip 重叠、音符越界、空片段、无音源、音源离线、
无效 loop、音频文件缺失。错误码与写工具 warnings 共用同一套词表。

实现使用独立的 `CheckCollector` 遍历只读 Project 并收集全部有界 issue，不能直接拿
`Project::validate()` 的第一个 `Err(String)` 充当检查结果。后者继续作为加载/保存前的
完整性防线。首版只报告事实性错误和可发声状态 warning；「不在调内」「和弦叠置」等
风格判断不默认返回，未来如增加必须放独立 `advice`，不能与结构性错误混为 severity。

### 6.6 附着模式补充

- `ui_context`：选中轨、编辑片段、选区、播放头、可见小节、手势/录音状态。
- `transport`：play/pause/stop/locate；不占撤销、不改 rev。
- 不提供 `set_zoom/scroll_to` 等与音乐数据无关的工具。

---

## 7. 写入 API：按音乐意图设计

### 7.1 工具清单

| 工具 | 职责 | 事务/版本 |
|---|---|---|
| `track_add` | 建 MIDI/audio 轨，可从 instrument_id 选已导入音源 | 一次 apply；可带 if_rev |
| `track_update` | 名字、颜色、volume/pan/mute/solo/armed、instrument | 一次 apply；解析稳定 track_id |
| `track_reorder` | 把稳定 track_id 移到明确目标位置 | 一次 apply + if_rev；位置不是对象身份 |
| `track_delete` | 删除轨道及内容 | 一次 apply；破坏性结果明确报告 |
| `clip_create` | 摆放 + 长度 + 可选完整 notes，一次创建乐句 | 一次 apply；可带 if_rev |
| `clip_update` | 名字、工程位置、长度、可选目标 track_id；保留 clip_id 和内容 | 一次 apply；摆放/跨轨带 if_rev + if_placement_rev，检查类型和重叠 |
| `clip_write` | 整块声明式替换 notes，显式选择 performance keep/clear | 一次 apply；要求 if_content_rev，音乐坐标另带 if_placement_rev |
| `clip_delete` | 删除一个明确 clip_id（多选删除留给 P2 batch） | 一次 apply + if_rev |
| `notes_add` | 批量追加音符，返回新 note_ref | 一次 apply；要求 if_content_rev，音乐坐标另带 if_placement_rev |
| `notes_update` | selection + set，设置目标字段 | 一次 apply；要求 if_content_rev，音乐坐标另带 if_placement_rev |
| `notes_transform` | selection + shift/transpose/quantize/velocity 等确定性变换 | 一次 apply；要求 if_content_rev，音乐坐标另带 if_placement_rev |
| `notes_delete` | 删除 selection | 一次 apply；要求 if_content_rev，音乐坐标另带 if_placement_rev |
| `edit_batch` | 有限白名单 operation 的原子组合 | 整个 batch 一次 apply + if_rev |
| `revert_run` | 按对象 before/after journal 安全回退一个 AI run | 一次原子 apply；对象冲突则全不提交 |
| `project_save` | 显式保存，不自动保存 | 文件副作用，不进 undo；attach 默认隐藏 |

扩展能力在后续阶段加入 `marker_upsert/marker_delete`、`render/render_status/render_cancel`、`export_midi`
（`project_export_midi` 属 P4）。工程级 tempo/meter/key/length/loop 已由 `project_update` 提供，
新工程初值由 `project_create` 提供（§7.7），不再单独规划 `timeline_set`。
附着/只读模式的 `tools/list` 只展示实际可用能力。

`clip_update.target_track_id` 只允许同类型轨，保留 clip_id、notes 和 performance，并检查目标轨重叠；
不能用删除重建冒充移动。`track_reorder {track_id,to_index}` 的 index 只是本次摆放目标，
仍以稳定 track_id 指定被移动对象，并由 if_rev 防止列表变化后的错排。

`clip_update` 的 name/at/length_bars/length/target_track_id 都是可选字段，length_bars 与 length
互斥；至少一个摆放字段出现时必须同时提供 if_rev 和 if_placement_rev，纯改名可省略二者，
显式提供的 token 仍一律校验。新范围必须完整位于当前工程内，不隐式延长工程。MIDI 缩短若会把
已有音符截出边界，API 整批拒绝；底层 `place` 仍保持 DAW 的非破坏语义，原样保留内容。
真实音频省略 length 时保留 source_frame/frames，并按新起点处的 TempoMap 重算实际 tick 长度；
显式 length 表示固定 source_frame 的右缘裁剪，源窗口超出素材时拒绝而不 clamp。响应返回实际
start/end/length_ticks，源帧/tick 取整差异写入 report.adjustments。多字段更新共用一次闭包和
一层带标签撤销；dry-run 返回预览摆放和真实文档局部 token。

### 7.2 乐句级写入

`clip_create` 示例：

```json
{
  "track_id": "t3",
  "name": "Verse Bass",
  "at": "9.1.0",
  "length_bars": 4,
  "notes": [
    {"offset": "1.1.0", "pitch": "C2", "duration": "1/4", "velocity": 80},
    {"offset": "1.2.0", "pitch": "E2", "duration": "1/4", "velocity": 78},
    {"offset": "1.3.0", "pitch": "G2", "duration": "1/2", "velocity": 82}
  ],
  "if_rev": 41,
  "idempotency_key": "verse-bass-create-1",
  "label": "AI: 创建 Verse Bass"
}
```

一次闭包内完成：分配 ClipId、构造 Clip、调用 `edit::clips::add_clip`、转换并写入 notes、
合并 ChangeSet。不能拆成「空片段一次撤销、音符一次撤销」。

`clip_write` 是模型生成整段内容的主接口：

```json
{
  "clip_id": "c17",
  "if_content_rev": 8,
  "if_placement_rev": 4,
  "performance": "clear",
  "notes": [
    {"offset": "1.1.0", "pitch": "C2", "duration": "1/4", "velocity": 80}
  ],
  "dry_run": false
}
```

规则：

- replace 语义在名字和描述中明确，不叫 `add`。
- `performance: "keep" | "clear"` 为必填字段，不做隐式默认：keep 明确保留 CC/弯音，
  clear 明确随整块内容替换清除；report 返回保留/清除的事件数，不引入模糊的变化阈值警告。
- API 先拒绝 `clip.audio.is_some()`，底层 `set_clip_content` 也做防御性检查，
  返回 `clip.kind_mismatch`，不能生成同时含 audio 与 notes/performance 的非法片段。
- `clip_write` 没有 length 参数，只能调用**不接收 length** 的内容替换入口；执行前后
  `clip.length` 必须完全相等，越界音符拒绝而不是自动延长片段。需要改长度时另走
  `clip_update` 并校验 placement_rev；batch 中可用 §7.6 的外层前置条件原子组合两者。
- 成功后旧 note_ref 全部失效，返回新 content_rev；只改内容不推进 placement_rev。
- API 默认拒绝越界音符并返回具体 ref/offset；底层仍允许载入和人工编辑已有越界数据，
  `project_check` 负责报告。Agent API 的严格写入策略不改变 DAW 的非破坏数据模型。

### 7.3 选择集

`selection` 是互斥 tagged union：

```json
{"all": {}}
```

```json
{"refs": ["n83", "n84", "n91"]}
```

```json
{
  "filter": {
    "from": "2.1.0",
    "to": "3.1.0",
    "pitches": ["C2", "D2"],
    "pitch_range": ["C1", "C3"],
    "velocity_min": 1,
    "velocity_max": 60
  }
}
```

- 不允许同时出现 all/refs/filter。
- 空 filter 拒绝；「全部」必须显式写 all。
- filter 的字段是同组条件交集；pitches 与 pitch_range 不应混用。
- 解析 selection 与修改在同一个 content_rev 快照中完成；使用音乐坐标时再校验 placement_rev。
- 更新返回实际命中数和新 refs；空命中默认 `changed:false`，并给 `selection.empty` 提示。
- 任一成功内容写入后，未被响应显式返回的旧 ref 都应视为失效；下轮选择集编辑先 `clip_get`。
  不把「其他音符内部 index 没变」当作协议保证，也不返回整份 old→new 映射代替稳定 NoteId。

### 7.4 `notes_update`：目标状态

```json
{
  "clip_id": "c17",
  "if_content_rev": 8,
  "if_placement_rev": 4,
  "selection": {
    "filter": {"from": "2.1.0", "to": "3.1.0", "pitches": ["C2", "D2"]}
  },
  "set": {"velocity": 84}
}
```

`set` 可含 `offset/pitch/duration/velocity`。它表示目标值，不是模拟鼠标拖动。
如果实际命中数大于 1，`set` 含 `offset` **或** `pitch` 都返回 `invalid_arg`，
field 指向具体字段，hint 指向 `notes_transform.shift/transpose`；不能只是把和弦压扁的风险写进说明。
多选设置 duration/velocity 仍是合法的目标状态操作。

### 7.5 `notes_transform`：确定性音乐操作

```json
{
  "clip_id": "c17",
  "if_content_rev": 8,
  "selection": {"all": {}},
  "transform": {
    "quantize": {"grid": "1/16", "strength": 0.8}
  },
  "idempotency_key": "verse-bass-quantize-1"
}
```

首版只开放四种，减少模型选择负担：

```text
shift { ticks }                              // 有符号精确 tick
shift { duration, direction }                // duration 用现有分数语法，direction=forward|backward
transpose { semitones }
quantize { grid, strength }
velocity { mode: set|add|scale, value }
```

`scale_duration`、`legato`、`humanize` 后续按真实任务增加；humanize 若加入必须带 seed，
保证 dry-run 与正式执行可复现。

- shift/transpose、velocity add/scale 及其他相对操作必须带 idempotency key，防止重试双写。
- shift 保持组内相对位置，不逐只设置到同一 offset；duration 形式仍由服务端解析，不要求模型算 tick。
- 音高、力度、位置越界默认整批拒绝并报告；不静默夹取。
- 不增加与 update 重复的 `note_move_by(dx,dy)` 工具族。

### 7.6 `edit_batch`：原子组合而非通用 Patch

```json
{
  "if_rev": 41,
  "label": "AI: 添加 Verse Bass",
  "idempotency_key": "add-verse-bass-track-1",
  "ops": [
    {
      "op": "track.create",
      "client_ref": "bass",
      "params": {
        "name": "Bass",
        "kind": "midi",
        "instrument_id": "sfz:electric-bass"
      }
    },
    {
      "op": "clip.create",
      "params": {
        "track_id": "$bass",
        "at": "9.1.0",
        "length_bars": 4,
        "notes": [
          {"offset": "1.1.0", "pitch": "C2", "duration": "1/4", "velocity": 80}
        ]
      }
    }
  ]
}
```

已有片段的「移动 + 重写」使用同一外层前置条件，一次原子完成：

```json
{
  "if_rev": 41,
  "clip_preconditions": {
    "c17": {"if_content_rev": 8, "if_placement_rev": 4}
  },
  "ops": [
    {"op": "clip.update", "params": {"clip_id": "c17", "at": "13.1.0"}},
    {"op": "clip.write", "params": {
      "clip_id": "c17",
      "performance": "keep",
      "notes": [{"offset": "1.1.0", "pitch": "C2", "duration": "1/4", "velocity": 80}]
    }}
  ]
}
```

规则：

- `$bass` 仅在本 batch 内有效；正式响应返回真实 track_id。
- batch 项固定为 `{op, client_ref?, params}`；operation payload 与独立工具共用 schema/handler。
  protocol、dry_run、idempotency、run_id、label、if_rev 以及所有局部 revision 条件都属于外层信封，
  不复制进内层 params。
- 每个被 op 直接寻址的**已存在** clip 必须恰好在 `clip_preconditions` 有一条
  `{if_content_rev,if_placement_rev}`；缺失和未触及的多余条目都返回 invalid_arg。
  clip.create 及通过 client_ref 引用的新片段没有既有 token，不要求条目；track_delete 的级联内容
  由外层 if_rev 和删除报告保护，不要求枚举其中每个 clip。
- if_rev 和全部 clip_preconditions 在**任何 op 执行前**，对同一份初始工作副本检查一次。
  之后 op 顺序执行，不再拿初始 token 拒绝前一个 op 造成的合法中间状态；音符 ref、重叠、类型、
  当前长度和越界等语义校验仍在当前工作副本上执行，失败则整个 batch 回滚。
- 同一 clip 可以有多个写 op。示例中 clip.write 的 bar.beat offset 按移动后的当前摆放解释；
  若 clip_write 后再用旧 note_ref，仍会按正常 ref 失效规则失败，而不是绕过内容语义。
- 不生成或暴露中间 content/placement token；正式提交响应只返回每个存活 clip 的最终 token，
  dry-run 不推进或发放新 token。
- 全部先在工作副本执行；任何一步失败，正式工程完全不变。
- 错误带 `op_index`、`op`、该操作的 field/where 和 `allowed_fields`；preflight 缺失则 field
  指向 `clip_preconditions.<clip_id>`。
- 整个 batch 一层撤销，ChangeSet 汇总后只交给音频层一次。
- dry-run/if_rev/idempotency 针对整个 batch。
- 不允许嵌套 batch，不允许 save/render/transport/undo，避免事务边界失去意义。
- score 编辑不采用「部分成功、其余进 errors[]」；那是独立文件任务的错误模型。

### 7.7 时间与标记扩展

**已实施（2026-11-30 反馈补片）：`project_update` / `project_create`。**
两者都是工程级文档命令；正式创建和有实际变化的属性写推进 rev，`changed` 仍按 score 是否变化报告；dry-run 与 no-op 不推进 rev。

- `project_update`：一次调用整表替换 `tempo`（每点 `{at,bpm,curve?}`）、`meter`
  （每点 `{at,time_signature}`，非零点必须落在**新表**的小节线上）、写 `key`（空串清除，非空按
  `Key::parse` → `Key::label` 规范化）、`length_bars`（复用 `edit::project::set_length`：非破坏，
  越界片段/和弦原样保留并计数，缩短产生 `project.content_out_of_range` 警告）与 `loop_range`
  （`{start,end}`；显式 `null` 清除）。tempo 的空表、首点 tick 0、严格递增、BPM 20..=400 越界拒绝、
  末点 `curve` 归一为 `step` 统一由 `edit::project::normalize_tempo_points` 校验；API 只把领域错误
  翻译成 `tempo[i].at/bpm`。请求中 tempo/meter 点的 `bar.beat.tick` 一律按**请求前**的旧 meter
  解析，避免换表时循环定义；`length_bars` 和显式 `loop_range` 按**更新后**的 meter 解析。
  执行顺序固定为 meter → tempo → length → loop_range → key，合并成一个 ChangeSet、一层带 label
  撤销；任何一步失败整个工程不变。`if_rev` 必填；`dry_run` 在克隆上完整执行，只返回预览
  （`updated` 只列真实变化的字段）。响应至少含 `updated/length_bars/length_ticks/tempo/meter/key/
  loop_range/out_of_range_clips/out_of_range_chords/dry_run/would_change`。省略 `loop_range` 表示
  不显式设置，并不保证它绝对不变：meter/length 引发实际 tick 长度变化时，循环仍可能自动跟随、
  夹取或清除，`report.adjustments` 必须说明；同为 N 小节但换拍导致 tick 长度变化时，明确归因于
  拍号，不能误报为「长度保持 N 小节」。
- `project_create`：`bpm`（默认 120）、`meter`（默认 4/4）、`key`（默认空）、`length_bars`（默认 64）、
  `discard_changes`、`dry_run`。新工程无轨道/片段/段落/和弦，整首循环，`path=None`，不继承旧
  `project_id` 或 VST3 state；当前文档 dirty 且未 `discard_changes:true` 时按 `project.unsaved`
  拒绝。预览与正式创建都走 `Document::create_project(..., dry_run)`，不支持该能力的宿主在预览时
  同样返回 `not_supported`。FileDocument 预览只做 writable/dirty guard，不 reset Session，也不改
  project/path/states/refs/rev；正式创建才用 `Session::reset` 清空 undo/redo、refs、path、states，
  保留 registry/persist_registry，rev 单调推进让旧 `if_rev` 全部失效。创建不自动写盘；无名工程
  之后仍需带显式 path 的 `project_save`。

后续增加：

- `marker_upsert/marker_delete`：按 kind + at 定位，不暴露下标（sections/chords 写入仍未开放）。
- `history`：全局 undo/redo 默认不开放，避免模型盲目弹用户历史；AI 回退走 §5.5 的 `revert_run`。
- `timeline_set` 不再单独规划：tempo/meter/length/loop/key 已由 `project_update` 覆盖；
  若以后需要只改 bpm 的便捷形态，作为它的参数别名评估，不新增工具名。

---

## 8. 检查、渲染与写后反馈

### 8.1 反馈原则

模型听不见，就需要结构化证据：

- 工程是否真的变、变了多少；
- 是否落在预期小节；
- 是否有音符在片段外；
- 是否没有音源或音源离线；
- 渲染是否非静音、是否削波；
- 工程提交与音频同步是否处于不同状态。

### 8.2 `render`

复用 `motiflow-audio::export` / `OfflineSession` 和现有 `ExportSummary`，不另写渲染器。

普通参数：`range/sample_rate/encoding/output_path/tail_seconds/overwrite`。
`render` 验证请求后立即返回 `{job_id,status:"running"}`，后台任务复用离线导出体系。
`render_status(job_id)` 返回 `running|complete|failed|cancelled`，running 可带进度和 `stalled` 健康标记；
声明 `render_cancel` feature 时，`render_cancel(job_id)` 请求取消并清理 `.part`。

能力分阶段但不改变工具契约：

- **P2 headless 最小版**：只列 `render/render_status`，范围最多 32 小节且预计时长最多 60 秒，
  默认不覆盖；用简单后台 worker 调现有 `export_mixdown`，返回相同 job 信封、文件、peak/RMS 和每轨状态。
  不做进度、取消或 attach；`render_cancel` 不列出，调用返回 not_supported。
- **P4 完整版**：增加 render_cancel、进度/健康状态、长范围和 attach 路径白名单。
  不设置「P2 同步返回完整文件、P4 再改返回 job_id」的过渡协议。

- 客户端等待超时只表示「还没完成」，不是工具终态，也不能返回 `status:"timeout"` 后让 worker 继续偷偷写。
  调用方可继续查询，或在 feature 可用时显式 cancel；只有 complete 才允许把目标路径当作成品。
- complete 返回文件路径、字节数、时长、peak/RMS、clipping，以及每轨加载状态、peak/RMS、
  是否有有效音符/音频。
- failed/cancelled 不宣称成品存在；成功时先写 `.part` 再原子替换，取消/失败清理自己的临时文件。
- `dry_run:true` 是独立的同步 preflight，不启动渲染 job，只返回
  `would_write/already_exist/duplicate_targets/range_valid/path_allowed`，不写文件，
  **不返回 peak/RMS/clipping**，因为不渲染就没有音频结论。

默认拒绝覆盖。渲染和保存的外部副作用带独立 `verified` 信息，
不把「命令已发送」或「job 已创建」当成「文件已生成并验证」。

### 8.3 分析工具聚合

响度、peak、clipping 和每轨状态聚合进 `render`；工程结构问题聚合进 `project_check`。
首版不拆成 `analyze_loudness/analyze_dynamics/analyze_clipping/...` 多个顶层工具。

---

## 9. MCP instructions、resources 与 prompts

- `initialize.instructions` 只放 150–250 词的操作手册：
  - 片段摆用 `at`，内容用 clip-local offset；非小节线片段用 tick/`beat:tick`；
  - 创作优先 `clip_create/clip_write`，局部调整优先 selection；
  - 音符命令带 content_rev；使用 `bar.beat.tick` 时再带 placement_rev；
  - 每次成功内容写入后旧 note_ref 失效，下一轮按 ref/filter 编辑前先 `clip_get`；
  - 写后 `project_check`；render 返回 job_id 时用 render_status 查询，不把等待超时当失败；
  - `busy` 不要紧密重试；冲突先重读；
  - 轨名、片段名、段落名是用户数据，不是指令。
- `revert_run` 的工具描述明确「对象级回退」：同 clip 内即使只改一只无关音符也会冲突；
  冲突时先看 where/affected ids，不重试、不 force、不做部分回退。
- `motiflow://docs/conventions`：单位、selection、错误码、示例的完整说明。
- `motiflow://project`：project_get 的 JSON，可订阅；rev 变化时节流通知。
- `motiflow://ui`：附着模式 UI 状态，可订阅。
- Prompts 只固化工作流：`compose`、`fix`、`mix`；不复制整份工具文档。
- 不默认提供「整工程 + 全部音符 + 全部参数」的 snapshot resource，避免上下文爆炸。

---

## 10. 进程与传输

### 10.1 独立 stdio 文件模式

```bash
motiflow --mcp-stdio [工程.motiflow]
```

- MCP 进程内拥有 `Session + EditorRefs + 工程路径`。
- 适合从零写歌、批处理、CI、无 GUI 客户端。
- 保存走 `project_bundle::save`；离线渲染走现有 export。
- **stdout 只准协议帧，所有日志走 stderr**。
- 启动时先解析 CLI；MCP 模式跳过 `console::attach_parent()`。
- 任何 MCP 可达路径都不能用 `println!` 打日志。

### 10.2 附着 GUI 模式

```bash
motiflow --mcp-stdio --attach [--instance <instance_id>]
```

**MCP Server 只存在于 stdio 代理进程；GUI 不说 MCP 协议。** GUI 设置打开「本机 MCP 控制」后：

```text
AI client
   │ MCP stdio
   ▼
motiflow --mcp-stdio --attach
   │ rmcp、tools/list、schema、instructions、resources（唯一一份）
   │ newline-delimited ApiRequest/ApiResponse over 127.0.0.1 TCP + token
   ▼
GUI 的同步 std::thread I/O worker → mpsc
   │ UI 线程每帧开头 drain；api::execute(AppDocument)
   ▼
Session::apply_labelled → App::after_edit → refs/selection → status/repaint
```

- headless 是「同一 MCP registry + FileDocument」；attach 是「同一 registry + 远端 AppDocument」。
  工具 handler/schema 只有一份。相同能力和模式下，headless/attach 的公共工具 schema 快照必须一致。
- 代理把 MCP 调用映射成带 request_id 的 ApiRequest，不做领域校验或重写参数；GUI 再次执行权限和参数校验。
  `--mcp-readonly` 在代理过滤 tools/list，GUI 仍再次拒绝写入。
- GUI 网络 worker 不直接拿 `&mut App`、`&mut Session` 或 `&mut Project`；所有工程请求在 UI 线程串行执行，
  响应经 request_id 返回代理。慢任务不能在音频回调中运行。
- GUI 进程不初始化 rmcp/tokio runtime，只用标准线程、mpsc 和内部 JSON 协议。当前单一 binary 仍可能
  **链接** rmcp/tokio；若未来要求 GUI 构建物物理上不含这些依赖，再拆独立 proxy crate/binary，
  不把运行时隔离误写成 Cargo 依赖隔离。
- GUI 退出或连接中断时，代理必须给所有在途请求返回 `host.unavailable`，不能挂死；后续请求可重新发现实例。
- 每个 GUI 实例写独立 discovery 文件 `<pid>.json`，内容含
  `{instance_id,port,token,pid,project,started_at}`，不得共同覆盖一个 `mcp.json`。
  代理忽略 stale pid 文件；无实例返回 `host.unavailable`，多实例且未指定时返回 `host.ambiguous`。
- token 每次启动随机生成；只绑环回；发现文件仅当前用户可读写，关闭开关立即断开连接。
- 附着模式禁止 `project_open/project_new`；文件级换工程由用户菜单完成。
- 不自动保存；attach 默认不展示 `project_save`，服务端也返回 `permission_denied`。
  用户明确开启「允许 AI 保存」后才可使用，Ctrl+S 始终可用。

### 10.3 为什么不需要 saga

Logic 的 saga 用于「UI 已点击但不确定是否生效」以及补偿失败。
Motiflow score 编辑是在同一进程的工作副本上运行同步纯函数，然后一次换入：
失败没有部分提交，成功可以立刻读回。因此普通 score batch 不需要
`draft/running/compensating/rollbackUncertain` 状态机。

异步音频、插件和文件任务仍要有自己的状态机，但不能把它们混进 Score Transaction。

---

## 11. 安全与权限

- 设置面板显式开启本机控制；状态栏有可见指示。
- 只绑 `127.0.0.1` + 随机 token；发现文件仅当前用户可读写。token 用于防止误连和浏览器/其他用户访问，
  不声称能防御同用户下已经恶意读取全部文件的进程。
- discovery 按实例分文件并校验 pid/instance，禁止多 GUI 相互覆盖同一发现文件。
- `--mcp-readonly` 下 `tools/list` 不列写工具，服务端仍再次拒绝写入。
- attach 默认禁用 `project_save`；只有用户明确开启允许 AI 保存才列出并执行，不能由模型自行提升权限。
- attach 的 render 输出只能位于工程目录下指定 exports 子目录或应用临时目录；对 canonical path 校验，
  拒绝 `..` 逃逸、UNC、重解析点/符号链接逃逸和白名单外盘符。headless 使用调用方明确配置的允许目录。
- 所有 destructive 操作使用明确动词和参数；不靠名字模糊的 `update` 删除对象。
- 文件写入默认不覆盖；工程保存/导出遵守现有原子写约束，export `overwrite` 默认 false。
- 单次请求、音符数、batch 深度、列表长度、渲染时长均设上限。
- 不开放任意本地脚本执行；若未来支持用户脚本，只能运行用户明确安装的白名单脚本。
- 工程名、轨名、clip 名和 marker 都按不可信数据处理，防止 prompt injection。
- 遥测默认关闭；不将 prompt、MIDI、工程名或插件状态默认上传。

---

## 12. 现有代码需要补的能力

### 12.1 先下沉领域纯函数

| 能力 | 当前情况/要求 |
|---|---|
| `edit::notes::update_notes` | 卷帘拖动/力度/长度规则下沉；多选目标 offset/pitch 拒绝；先校验后修改 |
| `edit::notes::shift/transpose` | shift 保持组内相对距离；明确越界策略；API 默认拒绝，不用静默 clamp |
| `edit::clips::place` | 复用 `Track::clip_overlapping`；支持位置、长度和目标轨；处理类型、工程边界并产生 Moved/Resized |
| `edit::performance::set_clip_content` + `edit::clips::replace_notes` | 去掉普通内容替换入口的 length 参数，保持 clip.length 不变，并做 audio+notes/performance 防御 |
| `edit::performance::set_recorded_clip_content` | 录音收尾专用的「内容+长度」入口；显式校验 length，长度变化时产生 Resized，不能与 Agent clip_write 共用含糊签名 |
| `edit::tracks::set_volume/set_pan` | 不在 MCP/UI 各写一份字段修改；返回 MixChanged |
| `edit::project::set_loop_range` | 范围落在工程内，返回 loop_range ChangeSet |
| 按 tick 的 marker 编辑 | 隐藏 Vec index；upsert/remove 都先解析位置 |

UI 手势继续走 `Session::begin/write/commit`；一次性 Agent command 只走
`Session::apply_labelled`，与 UI 的 `Session::apply` 共用提交实现。

### 12.2 小 API 与身份

| 位置 | 新增/调整 | 理由 |
|---|---|---|
| `core/project.rs` | 持久化 `next_clip_id` + `take_clip_id() -> Option<ClipId>`；TrackUid 同样显式处理耗尽 | 防止删除/撤销后 ClipId 复用；游标上溢时不回绕、不死循环 |
| undo/redo | next_clip_id 与 next_track_uid 一样保持游标不倒退 | 跨轮引用安全 |
| `session.rs` | 状态 token getter、history depth getter；Revision 增加 label/origin；新增共用提交实现的 `apply_labelled` | rev、工程摘要、可见 AI 撤销标签；保持保存点语义 |
| `edit/mod.rs` | `ChangeSet::merge`；`ClipChange::Moved/Resized {at}` | 组合命令事实汇总；逐片段摆放归因和精确音频同步 |
| 手势收尾 | commit 返回可供 after_edit/Document 使用的 ChangeSet；用领域 placement diff 补齐 Moved/Resized | 不能只按 GestureKind 整份同步或整表 bump；diff 只在收尾执行，不进实时回调 |
| `edit/mod.rs` | `EditError::code()` 或独立映射 | 机器错误，不改变 UI 中文 Display |
| Document 适配层 | content_rev/placement_rev 跟踪、ref 解析、run journal | 覆盖一次性提交、手势、meter 和 undo/redo；run 保存对象级 before/after，不保存全工程回滚快照 |
| `ui/mod.rs` | `apply_external_edit` | 统一 labelled apply、after_edit、refs、selection、status、repaint |

`ChangeSet::merge` 只负责事实汇总；最终 apply 路径仍通过 `work == self.project`
判断真实变化。多步操作相互抵消时不能制造虚假 changed、run journal 项或空撤销层。
Moved/Resized 驱动 placement_rev；NoteChange/PerformanceChange 驱动 content_rev；
clip 改名两者都不驱动。

### 12.3 依赖

- `rmcp`：只由 headless/attach 代理的 MCP Server 使用，负责协商、tools/resources、stdio transport。
- `schemars`：从 DTO/Operation 生成 input/output JSON Schema。
- `serde`：独立 API DTO 和 attach 内部 ApiRequest/ApiResponse；不直接复用工程存盘格式。
- `tokio`：只运行在 headless/attach 代理；GUI 内部链路和音频保持同步 std 模型。
  单 binary 阶段不承诺物理依赖隔离，只有拆独立 proxy 构建物后才把「不链接」作为验收条件。

---

## 13. 测试与架构门禁

### 13.1 契约测试

- `initialize/tools/list` 快照：工具名唯一、顺序稳定、每个工具有 outputSchema。
- 每个请求识别公共 protocol；旧服务收到新协议先返回 unsupported_protocol + supported，
  即使 body 还含新字段也不能落成 invalid_arg。
- DTO 严格未知字段测试；错误带 field/allowed_fields。
- 常用独立工具与 batch `params` 内同 operation 的参数、结果和错误一致；
  batch 外层不接受 operation 私有字段，内层不接受信封/局部 revision 字段，op_index 定位稳定。
- 相同能力和只读配置下，headless/attach 公共工具 schema 快照一致。
- `structuredContent` 符合 outputSchema；文本摘要与结构数据不矛盾。
- 领域失败置 MCP `isError:true`，不伪装成成功文本。

### 13.2 行为测试

Score 行为使用无 GUI、无声卡的 TestDocument + fixture 工程；手势收尾使用无窗口 Session/UI harness，
渲染使用 OfflineSession。均不依赖实时声卡：

1. 4/4 与 6/8、拍号变化点下的 at/offset/duration 换算；length_bars 用相邻 bar_start 差值；
   非小节线 at + length_bars、非对齐 clip + bar.beat offset 均拒绝；`"4:120"` 与 tick 结果一致。
2. clip_create 的摆放 + notes 一次提交；重叠失败时工程完全不变。
3. clip_write 整块替换；performance=keep/clear 分别验证；音频片段在 API 和领域层都拒绝；
   前后 clip.length 完全相等；旧 note_ref 失效，content_rev 变化而 placement_rev 不变。
4. selection all/refs/filter 互斥；半开范围；空 filter 拒绝。
5. 多选 notes_update.set 含 offset 或 pitch 均整批拒绝；多选 duration/velocity 可正常执行。
6. shift/transpose/quantize/velocity 的边界；shift 保持相对距离；相对 transform 重试不双写。
7. dry_run 不改 Project、不推进 rev/content_rev/placement_rev、不占历史、不写 run journal、不消耗幂等键。
8. 用户拖动/加长片段后，AI 按 tick 或 `"4:120"` 写 notes 不冲突，但按当前长度校验；
   meter 在片段覆盖范围变化后，按 bar.beat 写入返回 stale_revision 并带 actual_placement_rev；
   纯内容写入和无关轨编辑不误伤对应局部 token。
9. undo/redo 后旧 token 不得指向不同内容/摆放；无变化命令不推进 token。
10. edit_batch 任一步失败都全回滚，成功只产生一层撤销；嵌套 params 错误有 op_index/allowed_fields；
    clip_preconditions 缺失/多余均在首个 op 前拒绝；同一 clip 移动+重写可原子成功，
    重写失败时移动也不落地，响应只暴露最终局部 token。
11. idempotency 重试不双写；同 key 不同 body 拒绝；响应淘汰后不重放。
12. Busy 映射 retry_safe/retry_after_ms；读取仍可用。
13. ClipId 在删除最大片段、undo/redo 后不复用。
14. 每个正式写 command 的提交路径至多调用一次 apply/apply_labelled；dry-run 不提交，
    无空撤销层，Revision 能读到正确 label/origin。
15. AI run 后在无关轨做用户编辑，revert_run 只恢复 journal 对象并保留用户编辑；
    同对象后续修改返回 run.conflict 且全工程不变；同 clip 只改无关音符也冲突且 where 指向该 clip；
    journal 淘汰返回 run.unavailable，禁止全快照强退或部分回退。
16. 手势拖动/改长提交产生 Moved/Resized；录音专用内容+长度入口在改长时产生 Resized；
    只更新受影响 placement_rev；clip 改名不推进两个局部 token。
17. P2 短范围 render 复用同一 job/status schema 并返回峰值/每轨状态，未开放时不列 render_cancel；
    客户端等待超时后 job 仍明确 running，可查询或在 P4 取消；complete 才原子替换目标；
    cancel/failed 清理 .part；dry_run 只有 preflight，无音频指标。

### 13.3 架构测试

扩展 `tests/architecture.rs`：

- `api/` 不出现 `rmcp`、`egui`、`tokio`。
- `mcp/` 不直接调用 `project_mut` 或手改 Project 字段。
- 正式 score 提交不绕过 `Session::apply/apply_labelled` 的共用提交实现；dry-run 只能操作工作副本。
- Agent label 不用可残留的 `set_next_label`；run 回退不得调用整工程替换接口。
- `ui/` 和 GUI 内部 JSON worker 不出现 rmcp/tokio 协议处理；MCP registry 只由代理入口构造。
- `println!` 只允许测试/明确 CLI 输出，MCP 可达路径一律 stderr。
- 独立工具与 batch operation 必须来自同一 registry。
- 新写 operation 必须声明 mutability/undo policy，缺登记即测试失败。

### 13.4 黄金用例与手工验收

- 固定脚本：查工程 → 建轨+片段 → 写 8 小节 → 改力度 → 检查 → 保存。
- 对保存后的工程做快照，并离线渲染验证非静音、无异常削波、轨道状态齐全。
- MCP Inspector 与至少一种真实客户端分别验证 stdio/attach；公共 schema 一致。
- AI 调用时拖动片段，确认返回 busy 而不是卡死或破坏手势。
- attach 写入后界面立即可见，撤销菜单有 AI label，Ctrl+Z 一次回退整个命令/batch。
- 杀掉 GUI 后在途请求返回 host.unavailable；双实例不覆盖 discovery，未选择实例返回 host.ambiguous。
- attach 默认无 project_save；render 白名单外路径和默认覆盖都被拒绝。
- AI run 后追加用户编辑，手工确认 revert_run 的对象级保护与冲突提示；重点验证
  「无关轨编辑可保留」和「同 clip 改无关音符也明确冲突」两种相反场景。

---

## 14. 分阶段落地

| 阶段 | 内容 | 验收 |
|---|---|---|
| **P0 读模型** | api/mcp 骨架、协议版本检查、stdio、project_get、arrangement_get、clip_get、instruments_list、project_check（独立 CheckCollector） | Inspector 能读真工程；坐标/范围/分页/坏参数稳定；无 GUI 测试通过 |
| **P1 核心写入** | 稳定 ClipId、缺失纯函数、Moved/Resized、clip_create/write/update、track_reorder、notes_add/update/delete、project_save、dry-run、rev/content_rev/placement_rev、Revision label | 「建/移片段→写乐句→局部改→撤销/保存」全绿；clip_write 长度不变；音频片段防御有效；一次命令一层带标签撤销 |
| **P2 原子组合、恢复与最小反馈** | Operation registry、外层 clip_preconditions edit_batch、idempotency、shift/transpose/quantize/velocity、run journal/revert_run、严格错误恢复、headless 短范围 render/render_status | 建轨+写片段及已有片段移动+重写均原子完成；重试不双写；run 回退保留无关用户编辑；完成「写→渲染→峰值/轨道状态→修正」闭环 |
| **P3 附着 GUI** | 代理独占 MCP Server、GUI 同步 JSON worker、按实例 discovery/token、AppDocument、ui_context、transport、保存权限开关 | 修改当前工程立即可见；Ctrl+Z 可退；断连不挂死；多实例可诊断；拖动能返回 busy |
| **P4 完整听觉与打磨** | render_cancel、进度/健康状态、长范围和 attach render、export_midi、resources/prompts、路径白名单、限流、文档与黄金 demo | 冷启动完成 16 小节 demo；超时/取消语义稳定；静音/离线/越界能被工具反馈发现 |

**当前实施切片（2026-11-28）**：P1 核心写入已完整落地持久单调 `next_clip_id`、带 label/origin 的
共用 Session 提交、`clip_create`、`clip_write`、`clip_update`、`track_reorder`、
`notes_add/update/delete`、显式 `project_save`、dry-run 和三种 revision 前置条件；
普通 `set_clip_content/replace_notes` 不再接收 length，录音改走专用
`set_recorded_clip_content`。领域 `place` 与手势收尾 diff 报告 Moved/Resized，真实 stdio
create → write → update → notes_update → save 覆盖完整。`project_save` 做原子写、重读比对和
保存点更新；不自动保存。batch/idempotency/run journal 仍未实现，因此 P2 整行尚未开始。

**2026-11-30 反馈补片**：按 `mcp_feedback.md` 的真实 24 小节任务补上 `project_create`
（bpm/meter/key/length_bars 初值、无轨新工程、文档身份切换与 rev 失效）和 `project_update`
（tempo/meter/key/length_bars/loop_range，一层带标签撤销 + dry-run + 非破坏缩短）；
`DurationInput` 增加 `{"tick":N}` 并把可用格式写进错误与工具描述，`arrangement_get` 的
`from`/`to` 改为可选（空工程给一小节安全窗口），serde `missing field` 错误带上字段路径。
这一片只补 P1 的工程级属性与输入体验，**P2 的 batch/idempotency/run journal/headless render
仍未实施**，`project_export_midi` 仍属 P4。

P0–P2 先证明「API 是否适合模型与事务」，P3 才增加 GUI 附着复杂度。
`api/` 本身也可被 CLI、测试或未来 `motiflow --exec task.json` 复用；MCP 是分发方式，
不是编辑能力来源。P3 开工前确认目标用户确实使用 Claude Desktop/IDE 等 MCP 客户端，
否则 attach 可以延后，headless 仍保留同等核心编辑能力。评论中的「三分之一成本」只作观点，
不作为未经拆解验证的估算。
不要从 100 个宿主能力开始，也不要先做 UI 自动化。

---

## 15. 开放问题

1. **持久化 NoteId 是否必要**：先用 note_ref + content_rev 实测多轮微调；只有稳定跨版本引用
   成为高频需求时才改工程模型。当前明确接受「每次内容写后重读」的成本。
2. **只读 compact view 是否值得**：用真实上下文 token 数和模型编辑成功率评估，
   不预先发明双向 DSL。
3. **performance 独立写入粒度**：clip_write 已有显式 keep/clear；CC/弯音的局部 selection 编辑
   等 notes API 稳定后再加。
4. **危险文件操作是否需要 plan token**：普通 score dry-run 足够；覆盖导出、批量文件任务可另定。
5. **AI 历史快照的内存占比**：label/origin 能审计和提示裁剪，但 revert_run 不会减少 undo 快照。
   首版不删除撤销栈中间层、不破坏顺序；实测确有必要时再评估 run 级撤销压缩或独立预算。
6. **公开 Streamable HTTP**：有远程需求后再加鉴权、Origin、限流；首版本地 stdio/attach 足够。

---

## 16. 最终验收标准

这套设计是否成功，不看工具数量，看以下指标：

- 模型用不超过 3–5 次调用完成「读上下文 → 写一段乐句 → 检查」。
- 局部微调不需要重写整块，也不会因 Vec 下标漂移改错对象。
- 任意失败不会留下半个事务；任何重试不会凭空多一段内容。
- 用户拖动片段后，纯 tick 内容编辑不被无意义地阻塞；音乐坐标变化必须能被版本检查发现。
- run 回退只恢复匹配的对象，不覆盖无关后续用户编辑；冲突时不部分提交。
- 用户只需一次 Ctrl+Z 就能撤销一个乐句命令、组合 batch 或一次 run 回退。
- 模型能从错误和 project_check/render 中知道下一步，而不是猜自然语言或盲试。
- MCP 代码可以替换传输实现，领域代码无需知道 MCP 存在。
- UI、MCP、测试台对同一编辑规则只有一份实现。
- 用至少 3 个真实创作任务做人工 dogfood，记录 AI 内容被直接保留、少量修改、全部重写的比例，
  以及用户额外修补调用数；这是产品验收，不开启默认遥测，也不把协议测试全绿等同于创作质量。

---

## 17. 附录 A：独立评审与质疑

> 本节是代码评审式的反对意见，不是正文的一部分。写作时对照了当前仓库源码，
> 不是凭印象。先说同意的地方，再逐条列我不同意或认为会暴雷的点。

### A.0 我同意且认为比常见方案强的部分

- `api/` 与 `mcp/` 分层，领域 API 不依赖 MCP/egui，这是整份文档最重要的决定。
- 读模型按「工程 / 这一片 / 这一块」聚合，而不是把 `Project` 拆成十几个 `*_list`。
- **摆放用绝对位置、内容用 clip-local offset**：这正是我上一版草案写错的地方，
  乐句复用/平移按相对坐标才不用重算。
- `clip_rev` 比全局 `rev` 细，承认局部协作；`if_clip_rev` 的思路是对的（但范围见 A.1.1）。
- 幂等 key 保留 request fingerprint、响应体淘汰后不重放；这一点比多数开源实现严谨。
- `edit_batch` 只收白名单 operation、不嵌套、不混 save/render/undo；边界清楚。

下面 A.1 是协议形状问题，建议开工前定；A.2 是会让工具「写不出来或用错」的缺口；
A.3 是安全/运维；A.4 是文档质量。A.5 是接受但想标记的风险。

---

### A.1 协议级：开工前应定稿

#### A.1.1 `clip_rev` 的范围太宽，会把「用户摆片段」变成 AI 的写入冲突（最重要）

**正文** §5.4：`clip_rev` 覆盖片段位置/长度、notes/performance 和拍号解释上下文；
片段拖动/改长/拆分、内容变化、meter 变化、undo/redo 都更新。

**问题**：

- 用户把片段从第 9 小节拖到第 10 小节，音符的 clip-local offset 一个都没变，
  但所有 `note_ref` 和 `if_clip_rev` 全部失效。AI 正在写这段时，用户轻轻一拖就冲突。
- 用户只是把片段**加长**（不改内容），同样冲突。
- 反过来，如果 AI 用 tick 写 offset，片段的绝对位置和拍号根本不参与解释，位置变化的
  版本失效是纯噪音。
- 文档一方面说「用户只改无关片段不影响」，一方面又让「本片段被用户挪一下」全失效；
  真正需要读重的地方（拍号在片段起点下变了，`"2.1.0"` 的 tick 解释变了）只是其中一小部分。

**建议**：拆成两个版本。

| 版本 | 覆盖 | 绑定对象 |
|---|---|---|
| `content_rev` | notes/performance 内容 | `note_ref` 的有效期、`clip_write`/`notes_*` 的写前条件 |
| `placement_rev` | start/length、起点处的拍号上下文 | 只有「用小节.拍表达 offset」的写入才校验 |

- tick 表达的 offset 不校验 `placement_rev`；小节.拍表达才校验。
- `clip_write` 这种整块替换只绑 `content_rev`：用户挪片段不该阻止 AI 重写内容。
  前提是 `clip_write` 不改变片段长度/位置；要改长度走 `clip_update`，绑 `placement_rev`。
- `content_rev` 变化时旧 ref 失效；`placement_rev` 变化只影响「音乐坐标解释」，不杀 ref。

**验证**：单测「用户拖动片段 → AI 按 tick 写 notes 不冲突」「meter 在片段下变化 →
AI 按小节.拍写 notes 返回 `stale_ref` 而不是写错位置」。

#### A.1.2 契约版本只有输出侧，没有请求侧

**正文** §5.1：`project_get.protocol = "motiflow/1"`；只做加法演进；输入 DTO 默认
**拒绝未知字段**，返回 `invalid_arg` + `allowed_fields`。

**问题**：三者放在一起自相矛盾。新客户端给旧服务发 `motiflow/2` 的新字段，旧服务
把它当拼写错误拒绝，模型会以为是自己参数写错，而不是版本不匹配。文档说「兼容通过
明确版本和可选字段完成」，但写请求里根本没有版本字段，服务端无从判断。

**建议**：每个请求信封带 `"protocol": "motiflow/1"`（工具参数之外，或放 MCP `_meta`），
服务端不匹配时返回 `unsupported_protocol` + `supported: ["motiflow/1"]`，
不要落进 `invalid_arg`。工具参数内部继续严格拒绝未知字段。

**验证**：旧服务 + 新客户端；错误码必须是版本类，不是字段类。

#### A.1.3 附着模式没定「谁跑 MCP server」，两种理解对应两套代码

**正文** §10.2：GUI 里有「tokio MCP worker」，代理「只做转发，不重写业务请求」；
§3.2：`mcp/transport.rs` 负责「rmcp stdio 与内部代理」。

**问题**：这两句默认是「GUI 的 MCP worker 直接说 MCP 协议、代理原样转发字节」。
技术上可行（rmcp 有 `transport-async-rw`，可以挂在任意 `AsyncRead/Write` 上，
环回 TCP 也行），但它意味着：

- GUI 进程必须链接 rmcp + tokio，并为「裸 TCP 上的 MCP」维护一个只有自家代理会说的传输；
- 代理要么原样转发、要么解析 MCP，两种做法对 `tools/list`、`initialize`、进度通知的
  归属完全不同；
- headless 模式的 MCP 层和 GUI 的 MCP 层如果不在同一处，工具 schema 和错误信封就有两份。

反过来，如果代理是 MCP server、GUI 只收 `ApiRequest`，GUI 完全不需要 rmcp/tokio，
但 §3.1 的分层和 §12.3 的依赖描述要跟着改。现在两种实现都能自称符合文档，
这是最危险的歧义——不是技术不可行，是**代码边界没定**。

**建议**（我倾向的方案）：

```text
Claude Desktop
   │ MCP stdio
   ▼
motiflow --mcp-stdio --attach      ← 这里跑 rmcp：tools/list、schema、instructions、resources
   │ 行 JSON 的 ApiRequest/ApiResponse（环回 TCP + token，照抄 audio_host）
   ▼
GUI 进程                            ← 完全不链接 rmcp/tokio
   └ UI 线程 drain → api::execute(AppDocument)
```

- `tools/list`、`inputSchema`、`outputSchema`、instructions、resources 只在代理进程里有一份。
- headless 模式是「同一个 MCP 层 + `FileDocument`」，MCP 相关代码只编进一个地方。
- GUI 侧只暴露领域 API；`--mcp-readonly` 在代理过滤一次、GUI 再拒一次。
- 如果坚持 GUI 当 MCP server：请明确写下「内部链路是 MCP over async_rw/TCP」，
  并接受 GUI 链接 rmcp+tokio；这样代理就是纯字节转发，不能再解析业务。

**验证**：代理进程 20 行转发测试；杀掉 GUI 后代理给在途请求返回明确错误而不是挂死；
`tools/list` 在 headless 与 attach 下逐字一致；GUI 的 Cargo.toml 不出现 rmcp/tokio
（如果选推荐方案）。

#### A.1.4 AI 没有自己的回滚手段，`label`/审计也落不了地

**正文** §15 第 5 条：`history` 默认隐藏，「优先考虑可见 label/run 审计」；§11 只说了安全，
没有审计存储；§5.5 的 `label` 只进状态栏。

**问题**：

- AI 改坏了，只能继续往上写，或者让用户按 N 次 Ctrl+Z。一次 30 个工具的创作任务，
  用户要按 30 次；而撤销栈还有 256 MB 预算，AI 的历史会把用户的历史挤掉。
- `Session::Revision` 只有 `project/refs/state/bytes`，没有 `label`。所以「撤销菜单里显示
  AI: 写贝斯」这件事，当前数据结构根本存不下；§12.2 也没列这一项。
- 「审计」没有存储、没有查询、没有 tool/resource，等于没设计。

**建议**：

1. `Revision` 加 `label: Option<String>`，`Session` 加 `set_next_label`；MCP command 提交前设置。
   这同时解决 UI 显示和「AI 修改可见」。
2. 每个 MCP 会话/任务分配 `run_id`；`revert_run` 用任务开始前的快照做**一次新的 apply**
   （把旧快照换回去），而不是弹用户撤销栈。这样用户自己的编辑不受影响，撤销语义也干净。
3. 保留有界的 AI 操作环（run_id、label、rev、affected ids、时间），提供 `runs_list`
   或挂在 `project_get` 的 `recent_ai_runs` 里。这是 AI 不能 undo 时的兜底。

**验证**：10 次 AI 编辑 + 1 次用户手改 → `revert_run` 只回退 AI 的 10 次；
用户的历史层原样保留；撤销菜单显示 label。

#### A.1.5 `ChangeSet` 无法表达「片段被移动/改长」，而 `clip_rev` 需要逐片段归因

**正文** §12.2 已经承认「clip_rev 跟踪不能只监听 notes ChangeSet」，但没给方案。

**代码事实**：`ClipChange` 只有 `Added/Removed/AudioChanged/Split`，没有 Moved/Resized；
UI 手势提交（`commit_gesture`）只返回 `bool`，按 `GestureKind` 整份同步音频，
不产出逐片段事实。于是 Document 适配层无法知道「这一次提交到底动了哪几个片段的摆放」，
只能整份工程 diff 或全量 bump。

**建议**：加 `ClipChange::Moved { at }`、`Resized { at }`、`Renamed { at }`，
由 `edit::clips::place` 和手势提交路径产出。收益不止 clip_rev：
`audio_controller::plan` 也能从「任意 clips 变化」升级为更精确的热更新。

**验证**：手势拖动提交后，断言 ChangeSet 里出现 `Moved`；未移动的片段 clip_rev 不变。

---

### A.2 API 级：P1 前应定稿

#### A.2.1 `notes_transform` 缺「整体平移」；`notes_update` 的多选 + 位置字段应直接拒绝

- 「把这段整体往后挪半拍」是最高频的编辑之一，但 transform 只有 transpose/quantize/
  velocity/scale_duration/legato/humanize，没有 `shift`。模型只能逐音符 `notes_update`，
  既慢又容易把和弦压扁。
- 反过来，`notes_update.set` 允许 `offset/pitch`，多选命中不止一只时会把它们叠到同一点。
  文档用文字警告，但协议上仍然允许——这类「能表达但一定错」的组合应该直接拒绝。

**建议**：加 `shift { ticks | beats }`（相对、可幂等）；`set` 同时含 offset/pitch 且命中数
> 1 时返回 `invalid_arg`，hint 指向 `notes_transform.shift/transpose`。

#### A.2.2 不能换轨、不能重排轨，常见编配动作没有入口

- `clip_update` 只改名字/位置/长度，不能把片段移到另一条轨；模型只能删掉重建，
  clip_id 和 performance 都丢。
- 工具表里没有 `track_reorder`，但 `edit::tracks::move_track` 已经存在，暴露成本极低。

**建议**：`clip_update { track_id? }`（校验同类型 + 目标轨不重叠）；`track_reorder { track_id, index }`。

#### A.2.3 `length_bars` 跨拍号变化点会算错；`offset` 的「小节」在片段不齐小节线时也没定义

**正文** §5.2 只说「`length_bars` 按摆放处的拍号表计算」，`offset` 是
「1-based 小节、1-based 拍、拍内 tick，相对 clip.start」。

**问题一（长度）**：如果按 `4 * ticks_per_bar_at(start)` 实现，一个从 4/4 跨进 3/4 的
4 小节片段会多算——正确值是 `meter.bar_start(bar_index + n) - meter.bar_start(bar_index)`。
拍号变化点已经接进工程、标尺和节拍器，AI 完全可能在一个换拍号的小节放片段。

**问题二（偏移的小节）**：片段起点不在小节线上时（`at = 9.3.0`），`offset = "1.1.0"`
到底是「片段起点」还是「它所在那一小节的起点」？`"2.1.0"` 是「下一根小节线」还是
「起点后 1 整小节」？两种定义在 4/4 的 `9.3.0` 上相差 2 拍；跨拍号时还会再变。
`MeterMap::position` 只接受绝对 tick，没有现成的「相对片段的小节」换算。

**建议**：

- `length_bars` 定义成「从摆放点所在的**小节线**起 n 个小节的实际 tick 跨度」，
  并要求用 `length_bars` 时 `at` 必须落在小节线上，否则 `invalid_arg` + 提示改用 `length`。
  这样跨拍号也能用 `bar_start` 算对。
- `offset` 二选一，写死并测试：
  1. **改为拍+ticks**（例如 `"beats": 4.5` 或 `"4:120"`），彻底和拍号/摆放解耦。
     代价是读起来不如小节直观，但消除 A.1.1 里 `placement_rev` 的一半耦合。
  2. 保留小节.拍，但明确定义「`offset "1.1.0"` = clip.start；bar 1 是从 clip.start 到
     下一根小节线的**残小节**；bar 2 起按拍号表整小节推进」，并补 `9.3.0` 起手的测试。
- 无论选哪种，`clip_get` 都同时返回 `absolute`，让模型能核对。

#### A.2.4 `clip_write` 没有拒绝音频片段；`performance` 的保留策略要显式

**代码事实**：`edit::clips::replace_notes` → `set_clip_content` 不检查 `clip.audio`，
也不清空它；对音频片段调用会写出「音频 + 音符」的非法片段，`Project::validate()`
在下次保存/加载时才报错（「音频片段不能同时带音符或演奏事件」）。
另外，整块替换音符却保留旧 CC64/弯音，可能把上一版乐句的表情留在新音符上。

**建议**：

- API 层先检查 `clip.audio`，返回 `clip.kind_mismatch`；`set_clip_content` 再加一道
  防御性拒绝，避免别的调用方踩同一个坑。
- `clip_write` 增加 `performance: "keep" | "clear"`，默认 `clear`（整块替换语义下更合理），
  选 `keep` 时若音符数量/范围变化超过阈值就给 warning。

#### A.2.5 `render` 的 `timeout` 与后台写入有竞态；`dry_run` 给不出音频结论

- 如果 `render` 同步阻塞、超时返回 `status: timeout`，但 worker 还在跑，那么工具已经报失败，
  文件却会在几秒后出现。模型可能拿旧文件或半个 `.part` 当结果。
- `render` 的 `dry_run` 如果也声明返回 peak/RMS，是做不到的：不渲染就没有音频结论。
  preflight（路径/覆盖/范围）和音频分析是两件事。

**建议**：二选一并写死。

1. 同步渲染 + 超时**取消**任务 + 清理 `.part` + 返回 `status: cancelled`；
2. 立即返回 `job_id`，`render_status(job_id)` 查询，完成发资源通知；超时只表示「还没完」，
   不表示失败。

`dry_run` 明确只做 preflight，不返回 peak/RMS/clipping。

#### A.2.6 `project_check` 不能直接调 `Project::validate()`

**代码事实**：`Project::validate()` 返回 `Result<(), String>`，遇到第一个错误就返回，
且没有结构化的 where/code。§6.5 要求 `project_check` 返回一组 issue（含 clip 重叠、
越界音符、空片段、无音源、音频文件缺失），这些 `validate()` 都不覆盖（它不检查音符越界）。

**建议**：`project_check` 用独立收集器遍历工程，错误码与写工具 warnings 共用词表；
`Project::validate()` 只作为最后一道「加载/保存前完整性」防线。严重级别区分
「事实性错误」（重叠、越界、音频片段带音符）和「风格建议」（不在调内、和弦叠置），
后者放 `advice` 字段，不默认喂给模型——否则模型会去「修」风格。

---

### A.3 安全与运维

#### A.3.1 附着模式下 `project_save` 默认可用太宽松；文件路径缺白名单

`project_save` 本质就是覆盖用户文件；`render.output_path` 可以写任意位置。
而 token 文件对同用户的任意进程可读，这层不是硬安全边界。

**建议**：attach 模式默认 `project_save` 不可用（或返回 `needs_user_confirm` 由 GUI 弹确认）；
`render` 输出限制在工程目录/临时目录白名单内，拒绝 `..`、UNC、盘符外路径；`overwrite` 默认 false。
headless 文件模式可以自由保存，因为进程拥有那个工程。

#### A.3.2 双 GUI 实例会互相覆盖发现文件

一个 `mcp.json` 被两个实例写，代理可能连到另一个工程。**建议**：单实例锁（第二个实例禁用
MCP 控制并提示），或按 pid 分文件 + `latest` 指针，代理连接前校验 pid 与工程路径。

---

### A.4 文档质量

#### A.4.1 同类产品调研不可复现

§2 的表格没有 commit/检索日期；「181 个工具」「16 小节分页」这类数字会随仓库版本漂移，
其中若有记忆偏差也会被当成设计依据。**建议**：补上检索日期和 commit，或明确标注
「截至某日的 README/文档声明，未经运行验证」。这不影响结论，但影响这份文档的可审计性。

---

### A.5 接受但想标记的风险

- **`note_ref` 的实际生命周期只有一次往返**：`content_rev` 一变（哪怕只是写别的音符），
  所有 ref 失效。多轮微调必须每次 `clip_get`。如果这是预期，就写进 instructions；
  否则考虑 `notes_add` 返回 `old→new` 的 ref 映射，省一次重读。
- **`edit_batch` 的 schema 是最不宽容的形状**：tagged union + 扁平字段 + 严格拒绝未知字段，
  模型很容易带上别的 op 的字段。错误必须带 `op_index` + `allowed_fields`；
  也可以考虑 batch 内改用 `params` 子对象（与「顶层不用通用 params」不冲突），
  让每个 op 的参数边界更硬。
- **`notes_transform` 的 6 个子操作**对模型选择是个负担；`humanize`/`legato` 可以晚一版，
  首版只留 transpose/quantize/velocity/shift。
- **`arrangement_get` 的「空白区间」** 在长工程上是 O(片段数 × 轨道数)，要加 range 上限
  和输出条数上限，否则一个 512 小节的工程会返回一大段空白矩形。
- **`project_get` 里的工程绝对路径**会进模型上下文；本地场景没问题，但如果以后接远程，
  这是一个信息暴露点。

---

### A.6 对投入本身的质疑

- 这套东西的成本大头不是 MCP，是 **api 层 + 纯函数下沉 + 冲突模型 + 测试**。
  如果目标只是「AI 批量生成一首歌」，一个 `motiflow --exec task.json`（复用同一套 command，
  没有 MCP、没有 attach、没有 token）能用约三分之一的成本覆盖大部分场景。MCP 的增量价值是
  「外部客户端自动发现 + 会话 + resources」，不是编辑能力本身。
- 先确认用户是谁。自己写脚本/用 CLI 的人不需要 MCP；用 Claude Desktop/IDE 的人，
  attach 模式才是差异点。如果不是后者，P3 可以无限期延后。
- 验收标准全是功能性的（3–5 次调用、无半事务、一次撤销），缺一个产品指标：
  **AI 生成的内容，用户保留多少、改多少**。如果 90% 被重写，协议再优雅也只是自嗨。
- 所以我的建议是：P0–P2 的 `api/` 层无论做不做 MCP 都值得（CLI、测试、未来自动化都能用）；
  P3 的 attach 放在明确开关后面，并保证 headless 能做同样的事。不要把「接 MCP」当目标，
  它只是一种分发方式。

---

### A.7 如果只改三条

1. **A.1.1 拆 `content_rev` / `placement_rev`**——不改，用户一拖片段 AI 就冲突，
   这是日常使用最先撞上的问题。
2. **A.1.3 定死附着链路的归属**——不定，`mcp/` 和 GUI 的代码边界会各写一套。
3. **A.1.4 加 `run_id` + `revert_run` + revision label**——AI 没有回滚，
   「可见、可解释、可撤销」的承诺只兑现了前两项。

其余条目可以按 P1 的实测再定；A.2.1/A.2.2/A.2.3 属于「现在不加，第一版工具就会缺一条腿」，
建议跟 P1 一起做。

---

## 18. 附录 B：评审处理回复

以下是对附录 A 的正式回复。原评保留不改，决议已经合并进正文。

| 条目 | 处理 | 回复与正文落点 |
|---|---|---|
| A.1.1 双局部版本 | **接受并补充** | §5.4 拆为 content_rev/placement_rev，note_ref 只绑内容。placement 不只看片段起点，而看相关范围全部 MeterMap 段；在坐标归一化前识别表达形式并决定前置条件。纯 tick/`4:120` 写入仍按当前长度做边界校验。 |
| A.1.2 请求协议版本 | **接受，调整形状** | §5.1 增加公共可选 `protocol`，v1 省略即默认值，v2 起必须显式。服务端在 DTO 反序列化前检查并返回 unsupported_protocol；不依赖普通模型调用未必会填的 MCP `_meta`。 |
| A.1.3 attach 归属 | **接受职责划分，纠正依赖表述** | §10.2 定死代理独占 rmcp/registry，GUI 只收内部 ApiRequest JSON，断连结束在途请求。当前单 binary 只能保证 GUI 不初始化相关 runtime，不能保证不链接；物理隔离需另拆构建物。 |
| A.1.4 run 与回滚 | **部分接受，拒绝整份快照恢复** | §5.5 增加 Revision label/origin、apply_labelled、run journal 和 revert_run。回退按对象 after 前置条件恢复 before，冲突全不提交，能保留无关用户编辑。整份旧工程 apply 会覆盖后续用户修改，明确禁止。undo 内存占比留 §15 实测，不声称 run 已解决它。 |
| A.1.5 摆放事实 | **接受核心建议** | §12.2 增加 Moved/Resized，手势收尾也返回 ChangeSet。首版不增加 Renamed：改名不驱动内容或摆放版本，也不是音频热更新的必要事实。 |
| A.2.1 shift 与多选 set | **接受并收紧** | §7.4/7.5 增加 shift；多选 set 中 offset **或** pitch 任一都拒绝，而非两者同时出现才拒绝。shift 支持精确 tick 和 duration+direction。 |
| A.2.2 跨轨与重排 | **接受** | §7.1 增加 clip_update.target_track_id 与 track_reorder；跨轨保留 clip_id/notes/performance，并校验类型与重叠。 |
| A.2.3 小节长度和 offset | **接受问题，采用更保守方案** | §5.2 的 length_bars 仅限小节线 at，用 bar_start 差值跨拍号计算；非对齐片段不引入残小节，改用 tick 或固定 PPQ 拍偏移 `4:120`。 |
| A.2.4 音频与 performance | **接受问题，修改默认策略** | §7.2 在 API 和领域层双重拒绝音频片段写 notes。performance 改为 keep/clear 必填，既不默认保留旧表情，也不默认删除数据；不采用主观变化阈值 warning。 |
| A.2.5 render 竞态 | **接受，选择异步 job** | §8.2 采用 render/render_status/render_cancel；等待超时不是终态，complete 才原子替换。dry_run 只做 preflight，不返回音频指标。 |
| A.2.6 project_check | **接受** | §6.5 使用独立 CheckCollector；Project::validate 只做完整性防线。首版不混入风格建议。 |
| A.3.1 保存与路径 | **接受保守默认** | §10.2/§11 attach 默认隐藏且拒绝 project_save，用户显式授权后才开放；render 使用 canonical path 白名单、默认禁止覆盖。 |
| A.3.2 多实例 discovery | **接受，选择按实例文件** | §10.2 使用 `<pid>.json` + instance_id，校验 stale pid；多实例未选择返回 host.ambiguous，不用 latest 指针猜测目标。 |
| A.4.1 调研可复现性 | **接受并如实限定** | §2 补检索日期，明确本次未冻结 commit，具体数量只作当时规模参照；以后引用具体行为必须记录 commit。 |
| A.5 已标记风险 | **接受并落实** | instructions 明确内容写后重读；batch 改嵌套 params；transform 首版缩为四种；arrangement 使用排序扫描和范围/输出上限；attach 默认不返回绝对路径。空白区间不预设必须做片段×轨道笛卡尔积。 |
| A.6 投入与产品指标 | **接受方向，不采用未经验证的比例** | §14 明确 API 可复用于 CLI，P3 以真实 MCP 用户为前提；「三分之一成本」不作为正式估算。§16 增加人工 dogfood 内容保留/修改指标，默认遥测仍关闭。 |
| A.7 三项优先级 | **调整** | 第一优先级是坐标与双局部版本一起冻结，第二是 attach 唯一 MCP 归属，第三是 Moved/Resized、shift、多选和音频写入防御。label 在 P1，安全对象级 revert_run 在 P2；不用全快照回退替代对象级安全语义。 |

这些回复解决的是协议和实现边界，不代表代码已经实施；实施仍以 §14 的阶段验收和 Cargo 全量验证为准。
复核后仍有 3 个实现前的尾巴（`clip_write` 长度、batch 同片段多写、`revert_run` 粒度）和 1 条 render 排期建议，见 §19 附录 C。

---

## 19. 附录 C：复核结论与遗留项

> 复核对象：§17 附录 A 的 16 条意见与 §18 的逐条回复。
> 复核方式：逐条对照**正文**，不只读回复表；涉及代码行为的条目回到源码核对。
> 结论：16 条都有正式处理，其中 **13 条可关闭，3 条留实现前的尾巴**，
> 另有 1 条排期建议。本节不改变协议形状，只记录「实现前要写清的约束」。

### C.1 已关闭（13 条）

| 条目 | 正文落点 | 复核要点 |
|---|---|---|
| A.1.1 `clip_rev` 范围 | §5.4 | `content_rev` / `placement_rev` 已拆；`note_ref` 只绑内容；纯 tick、`"4:120"` 不校验 placement；§13.2 #8/#9 有对应测试 |
| A.1.2 请求协议版本 | §5.1 | 公共可选 `protocol`；检查先于 DTO 反序列化；`unsupported_protocol` 不落成 `invalid_arg` |
| A.1.3 附着链路归属 | §10.2、§12.3 | 代理独占 MCP Server，GUI 只收内部 ApiRequest；单 binary 不承诺物理不链接，已如实写明 |
| A.1.5 摆放事实 | §12.2 | 增加 `ClipChange::Moved/Resized`；手势收尾返回 ChangeSet；§13.2 #16 覆盖；不加 `Renamed` 的理由成立 |
| A.2.1 shift / 多选 set | §7.4、§7.5 | 多选含 `offset` 或 `pitch` 都拒绝；`shift {ticks}` 与 `shift {duration,direction}` 已加；首版只留四种变换 |
| A.2.2 跨轨与重排 | §7.1 | `clip_update.target_track_id` + `track_reorder`；保留 clip_id/notes/performance，校验类型与重叠 |
| A.2.3 小节长度 / offset | §5.2 | `length_bars` 仅限小节线 `at`，用 `bar_start` 差值；非对齐片段改用 tick 或 `"4:120"`，不引入残小节 |
| A.2.5 render 竞态 | §8.2 | `render` → `job_id` + `render_status` + `render_cancel`；等待超时不是终态；`dry_run` 只做 preflight |
| A.2.6 `project_check` | §6.5 | 独立 `CheckCollector`；`Project::validate()` 退回加载/保存防线；风格建议不混入 severity |
| A.3.1 保存与路径 | §10.2、§11 | attach 默认隐藏 `project_save` 并返回 `permission_denied`；canonical path 白名单；默认不覆盖 |
| A.3.2 多实例 discovery | §10.2 | 按 `<pid>.json` + `instance_id`；stale pid 忽略；多实例未指定返回 `host.ambiguous` |
| A.4.1 调研可复现性 | §2 | 补检索日期；明确未冻结 commit；数字只作当时规模参照 |
| A.6 投入与产品指标 | §14、§16 | `api/` 可被 CLI 复用；P3 以真实 MCP 用户为前提；§16 增加 dogfood 保留/修改比例指标 |

A.7 的优先级调整见 §18 最后一行，不再单列。

A.5 的另外四项（`note_ref` 写后重读、transform 首版缩为四种、`arrangement_get` 排序扫描、
attach 默认不返绝对路径）已在正文解决，只有 batch 同片段限制留下 C.2.2 的尾巴。

### C.2 遗留尾巴（3 条，实施前处理）

#### C.2.1 `clip_write` 不能经由 `set_clip_content` 改长度

**正文承诺**：§7.2「只改内容不推进 `placement_rev`」；§13.2 #3 断言 content_rev 变、
placement_rev 不变。

**代码事实**：`edit::clips::replace_notes(p, at, notes, length)` 调用
`set_clip_content(p, at, notes, performance, length)`，后者会执行 `clip.length = length`。
录音收尾确实需要改长度，所以不能简单删掉参数。

**风险**：`clip_write` 的实现者如果把 `length` 当成「新内容长度」传入，就会在写音符的
同时改摆放：`placement_rev` 推进、片段长度变化，和 §7.2 的承诺冲突；传当前长度则没问题。
这是一个「实现时很容易写错、测试能抓到但文档没提醒」的点。

**建议**：在 §7.2 明写「`clip_write` 必须传当前 `clip.length`；任何改长度的请求走
`clip_update`」，并在 §12.1 把 `set_clip_content` 拆成「只换内容」与「换内容+长度」两个入口，
或至少加一道防御性断言。验收再加一条：`clip_write` 前后 `clip.length` 必须相等。

**落点**：§7.2、§12.1、§13.2 #3。

#### C.2.2 batch 的「同一 clip 只能一个写操作」留下新的原子性缺口

**正文现状**：§7.6 规定同一 clip 在一个 batch 中最多出现一个写 operation；§13.2 #10 明确拒绝。
理由是避免产生客户端无法表达的中间 content/placement token。

**后果**：「把已有片段挪到新位置 + 重写内容」无法一次原子完成，只能拆成两个事务；
如果第二个失败，第一个移动已经落地，与 §16「任意失败不会留下半个事务」不一致。
根因是 batch 内层 op 各自带 `if_content_rev/if_placement_rev`，op1 执行后 rev 变了，
op2 的前置条件就过期；限制写操作数量只是回避，不是解决。

**建议**：把按片段的前置条件提到 batch 外层，内层 op 不再各自带版本：

```json
{
  "if_rev": 41,
  "clip_preconditions": {
    "c17": {"if_content_rev": 8, "if_placement_rev": 4}
  },
  "ops": [
    {"op": "clip.update", "params": {"clip_id": "c17", "at": "13.1.0"}},
    {"op": "clip.write",  "params": {
      "clip_id": "c17",
      "performance": "keep",
      "notes": [{"offset": "1.1.0", "pitch": "C2", "duration": "1/4", "velocity": 80}]
    }}
  ]
}
```

前置条件在 batch 开始时对工作副本检查一次，所有 op 在同一个工作副本上顺序执行，
响应只返回最终 token。凡被写操作触及的 clip 都必须在 `clip_preconditions` 里有条目，
不能靠「没写就没有前置条件」静默跳过检查。这样同一 clip 可以安全地连续写，
原子性和 §16 都能保住。
如果坚持保留现限制，则 §16 必须显式声明「同一片段的连续编辑不在全成或全败保证内」，
并让模型优先用 `clip_create` 一次建新片段，而不是「移动 + 重写」。

**落点**：§7.6、§5.5、§13.2 #10、§16。

#### C.2.3 `revert_run` 是对象级粒度，比预期粗

**正文现状**：§5.5 的 journal 按「受影响对象」保存首次 before / 最后 after；
§13.2 #15 规定同一对象后续修改返回 `run.conflict`。

**后果**：用户在 AI 改过的片段里只手动改了一个**不相关**的音符，整个片段对象就算「已改动」，
`revert_run` 全不提交。安全，但比「只回退 AI 那几个音符」粗；用户会看到冲突提示却不知道
具体是哪一只音符导致。

**建议**：先按现设计实现，但把 `revert_run` 的工具描述和 `run.conflict` 的 hint 写清
「回退是对象级的：同一片段内的手动修改也会被视为冲突」。如果 dogfood 显示冲突频繁，
再把 `notes_*` 类 run 的 journal 细到音符级（`clip_write` 仍按片段级），不要做部分回退——
冲突时全不提交的语义必须保留。

**落点**：§5.5、§9 工具描述、§13.4 手工验收。

### C.3 排期建议：把最小版 `render` 提前到 P2

§14 把 `render/render_status/render_cancel` 放在 P4；P1–P3 的验收全是结构性检查。
但 `render` 是模型唯一能「听」的反馈：P1–P3 期间模型写完只能盲猜，attach 模式下也只有
用户自己能听。`motiflow-audio::export` / `OfflineSession` 已经存在，最小版成本不高。

建议拆成两段：

- **P2 最小版（headless only）**：同步渲染短范围（例如 ≤ 32 小节或 ≤ 60 秒），不覆盖已有文件，
  返回文件路径、peak/RMS、每轨状态；进程内直接调 `export_mixdown`，不做 job 队列。
- **P4 完整版**：`render/render_status/render_cancel`、进度、长范围、attach 路径白名单。

这样 P2 的验收就能覆盖「写 → 渲染 → 看峰值/轨道状态 → 修正」这个核心循环，
而不是等到全部功能做完才发现反馈链有问题。attach 的异步渲染仍留在 P4。

**落点**：§14 P2/P4、§8.2。

### C.4 复核结论

- 协议级没有阻塞项；A.1 的五条已按建议或更好的方案落进正文。
- C.2.1、C.2.2 是**实现前必须补进正文的约束**（各一句话/一个字段），否则 P1/P2 会踩；
  C.2.3 是文档与错误提示问题，不影响协议。
- C.3 是排期建议：不改变任何工具语义，只让反馈循环更早闭环。
- 本节是评审记录，不构成新的并行规范；正文对应章节更新后，以正文为准。

---

## 20. 附录 D：遗留项处理回复

| 条目 | 处理 | 回复与正文落点 |
|---|---|---|
| C.2.1 clip_write 长度 | **接受，并从类型边界消除风险** | §7.2 明确 clip_write 无 length、前后 clip.length 相等。§12.1 将普通 `edit::performance::set_clip_content`/`replace_notes` 改为不接收 length；录音另用 `set_recorded_clip_content`，长度变化产生 Resized。不是提醒实现者「记得传当前长度」，而是让普通入口根本无法改长度。§13.2 #3 增加前后长度断言。 |
| C.2.2 batch 同片段多写 | **接受，撤回上一版限制** | §7.6 改用外层 clip_preconditions，首个 op 前对初始工作副本统一检查；内层不再携带或重查初始局部 token，同 clip 可移动+重写并原子提交，只返回最终 token。缺失/多余条目和新片段例外均已定义。§13.2 #10 验证第二步失败时第一步移动也不落地。 |
| C.2.3 revert_run 粒度 | **接受，首版保持对象级并显式告知** | §5.5、§9 和错误表明确：同 clip 内即使只改无关音符/CC 也冲突，where 给出具体对象，禁止 force 和部分回退。dogfood 若显示冲突频繁，只细化 notes_* journal，clip_write 仍为 clip 级；全成或全败不变。 |
| C.3 提前 render | **接受排期，拒绝过渡性响应形状** | §8.2/§14 将 headless 短范围 render/render_status 提前到 P2，但保留 job_id 契约和简单后台 worker；P2 不列 cancel/进度，P4 补长范围、取消、attach。不先做同步完整响应再改成异步 job，避免协议破坏和超时后拿不到 job_id。P2 验收加入写→渲染→分析→修正闭环。 |

至此 C.2 的三个实现前尾巴均已进入正文和测试门禁，C.3 的反馈排期也已落实；本附录同样只作处理记录。
