# 基础功能补齐方案（第二版）

> 状态：P0 / A / B / C / P1–P6 与 E4 集成验收已完成；E5 首轮稳定性验收完成，剩余项见 `docs/E5_ACCEPTANCE.md`
> 依据：2026-11-01 的代码核对 + 2026-11-02 的两轮评审（`review.md`）
> 最近同步：2026-11-13（E5 四轨压力、十分钟窗口与首轮稳定性修复完成）
> 相关：`docs/MVP_PLAN.md`（产品范围）、`DEVLOG.md`（实际进度）、`AGENTS.md`（开发规范）
>
> **本版相对第一版的改动**：把「`Effect` + `App::commit`」换成「`ChangeSet` + `Session` + 静态编辑方法」；
> 跨帧引用 ID 化从「可砍」改成前置；手势不再每帧克隆整份工程；应用设置独立出工程事务；
> 工程长度改非破坏语义；试听下沉到音频线程。逐条理由见 §0.2。

## 0. 这份方案解决什么

MVP 计划里「能弹、能放、能录」的闭环已经成立，但**把一首完整的歌做出来**仍然走不通：
新建工程固定 8 小节、片段缩短后超出的音符照样发声、片段不能拆也不能跨轨搬、轨道不能排序。
本方案只补这一类「不做就没法当工具用」的东西，不扩产品边界。

判定标准（每条都对得上才是「基础完成」）：

1. 新建一个空工程，能把它做成 16 小节的曲子，中途不需要绕过任何功能；
2. 编排区看到的边界 = 听到的声音，不存在「看得到但不响 / 看不到却响了」；
3. 一个乐句能被拆、搬、复制到任意轨道，且轨道顺序可以调；
4. 所有可见控件都有真实行为；
5. **同一编辑只有一个实现**：撤销、引用修正、音频同步在一个事务里完成，UI 层不各抄一份；
6. **跨帧引用指向对象，不指向位置**：删掉一块、撤销一次、排一次轨道顺序之后，选中态还指着同一个东西。

### 0.1 现状对照

> 下表是 2026-11-01 的基线，用来说明这些阶段为什么存在；其中「提交入口两套」
> 「音符插入三条路径」「音频同步三种时机」都已在 B/C 与 2026-11-07 的收口里合并
> （见 §2 实测列）。

| 项 | 现状 | 证据 |
|---|---|---|
| 工程长度 | 固定 8 小节，界面无处可改 | `ui/data.rs::new_project` → `Project::new(120.0, 4/4, 8)` |
| 片段边界 | **不挡播放** | `core/schedule.rs::flatten_track` 只用 `clip.start + note.at`，从不读 `clip.length` |
| 同轨重叠 | 允许，两份音符同时发声 | `place_clip` 与片段拖动都不查重叠 |
| 拆分片段 | 无 | 全仓无 split 相关代码 |
| 跨轨搬片段 | 无 | `arrange.rs` 拖动分支要求 `drag.track == ti` |
| 轨道排序 | 无 | 全仓无 reorder |
| 卷帘试听 | 无 | `note_on` 只服务演奏/录音，且会写 `status_hint` |
| 编排区多选 | 无 | 选中态是单个 `editor_clip: (usize, usize)` |
| 手动量化 | 只有「录音后量化」 | `record_quantize`，没有「量化选中音符」 |
| 采样率 | 只显示不可选 | `chrome/settings.rs` 里 `{} kHz` 是文本 |
| 浏览器搜索 | 无 | `chrome/panels.rs::sidebar` 只有列表与导入 |
| **提交入口** | **两套** | `after_project_change` 只被 `undo`/`redo` 调（`ui/mod.rs:1836、1847`）；`mod.rs` 里 14 个 `push_undo` 点各写各的修正 |
| **音符插入** | **三条路径**，规则子集还不同 | 画音符 `arrange.rs:2246`、粘贴 `mod.rs:1086`、录音收尾 `mod.rs:1790` |
| **音频同步时机** | **三种约定**：立即重建 / 延后到帧末 / 只发引擎 | 全仓 17 处 `rebuild_audio()`（`mod.rs` 14、`arrange.rs` 2、`settings.rs` 1） |
| **可撤销** | mute/solo 改的是会存盘的字段，却撤不了 | `toggle_track_mute`/`toggle_track_solo`（`mod.rs:2297、2319`）没有 `push_undo` |
| **撤销深度** | 64 层硬编码、静默丢历史、无文档 | `push_undo`（`mod.rs:1821-1827`）`len > 64` 就 `remove(0)` |
| **空撤销** | 按下后位移不足一格也占一层 | `arrange.rs:771` 在 `drag_started` 无条件压栈，`849` 只拿 `changed` 决定重建 |
| **脏判断** | 每帧全量深比较 | `is_dirty`（`mod.rs:1875-1876`）= `project != saved_project`，状态栏每帧调两次（`chrome/statusbar.rs:84、96`） |
| **跨帧引用** | ✅ 已 ID 化（A 完成） | `refs.rs::EditorRefs` 存 `TrackId`/`ClipRef`；`armed_track` 不再缓存，直接由 `Track::armed` 推导 |

### 0.2 本版相对第一版的差别（以及为什么）

| 第一版 | 第二版 | 为什么 |
|---|---|---|
| `Effect` 粗分类 + `App::commit(base, effect)` | `ChangeSet` 具体事实 + `ProjectEditor::apply` | `commit` 拿不到 `from/to/left/right`，P3 的拆分和跨轨根本没法修引用 |
| ID 化列为「可砍」 | 提前到所有功能之前 | 真做完之后 `fix_refs` 的下标算术整个不存在，跨轨/排序/删除只剩「解析失败就回退」 |
| 手势每帧 `preview` 返回整份 `Project` | 手势开始一次快照，每帧只重算受影响对象 | `Project` 含嵌套 `Vec`/`String`/`PathBuf`，每帧深克隆是上百次堆分配，把局部手势变成全工程复杂度 |
| `Effect::LiveParam` 混装 mute/solo 与主输出 | 工程编辑走 `ProjectEditor`，应用设置走 `SettingsController` | 主输出/设备/采样率不在 `Project` 里，`base == project` 判不出它们变过 |
| 缩短长度时把越界片段夹短、必要时挪到最后一小节 | 缩短**不移动、不删除、不改短**数据 | 夹短是静默改用户数据，挪动还会制造重叠 |
| 试听用 UI 截止时间每帧发 Note Off | `Engine::audition(...)`，音频线程按帧数结束 | UI 卡顿会挂音；且 UI 侧 `held_notes` 判重会挡掉真实演奏 |
| 状态栏文案由 `commit` 生成 | 编辑方法返回 `Commit<T>`，文案留在调用点 | 语气是交互问题，不是领域事实；放进去会让事务函数认识状态栏 |

---

## 1. 阶段总览

| 阶段 | 内容 | 依赖 | 估时 | 出口 |
|---|---|---|---|---|
| P0 | 文档校准 + `storage.rs` 移出 `ui/` | — | 0.5 d | 文档不再与代码矛盾 |
| A | 跨帧引用 ID 化 + 时间换算接口冻结 | P0 | 2 d | 删除/撤销/重排后选中态不漂；新代码不写裸 `bars * 4` |
| B | `Session` + `ChangeSet` + 静态编辑入口 | A | 3 d | UI 里不再出现 `push_undo` / `rebuild_audio` / 可变 `project` |
| C | 手势事务（begin/update/commit/cancel） | B | 1.5 d | 拖 100 次 = 100 层撤销；Esc 回 base；不吃全工程快照 |
| P1 | 工程长度可编辑（非破坏） | C | 2 d | 能做出 16 小节以上的工程，缩小时不丢数据 |
| P2 | 片段边界=播放边界；禁止重叠 | P1 | 2 d | 拖短就是变短；拖到别人身上会被挡住 |
| P3 | 拆分 / 跨轨 / 轨道排序 | P2 | 4 d | 乐句可拆可搬，轨道可排 |
| P4 | 卷帘手感：试听 / 全选 / 量化选区 | B | 1.5 d | 点音符有声音且不会挂音 |
| P5 | 音源与设置 | B | 4 d | 音源一多还能用；48k 可选且失败能回退 |
| P6 | 速度与拍号变化点 | A,P1 | 5 d | 能做渐慢/中途变拍号 |

串行约 **25.5 个工作日**。P4、P5 与 C/P1‑P3 互不依赖，可并行。

**每阶段的完成定义（DoD）**，六条缺一不可：

1. `cargo test --workspace` 全绿；`cargo fmt --check` 干净；clippy 无**新增**警告；
2. 新增单测覆盖规则本身，不只覆盖顺路；
3. 用 computer-use 在实机上按「验收」清单走一遍，结果写进 `DEVLOG.md`；
4. 文档同步：`README.md` 功能列表、`MVP_PLAN.md` 状态格、本文件附录 D；
5. 不画假控件：新界面元素要么有行为，要么这次不做；
6. 新编辑操作不在 UI 层直接改 `project`、不自己 `push_undo` / `rebuild_audio`（B 之后适用）。

---

## 2. 长期契约（所有阶段的不变量）

> UI 只调用静态语义方法；纯编辑函数只修改工程并报告具体事实；`Session` 统一事务和撤销；
> `ProjectEditor` 统一修引用；`AudioController` 独立决定怎么同步。

配套**可 grep 的硬指标**，每阶段结束都要成立：

| 指标 | 规划基线（2026-11-02） | B 之后目标 | 2026-11-07 实测 |
|---|---|---|---|
| `push_undo()` 调用点 | 31（`mod.rs` 14 / `arrange.rs` 13 / `panels.rs` 4） | 1（`session.rs` 内） | **0**（撤销只在 `Session` 内） |
| `rebuild_audio()` / `Engine::new` 调用点 | 17 | 1（`audio_controller.rs` 内） | **0 / 1**：`rebuild_audio` 已删，重建只走 `request_audio_rebuild` → `flush_audio`；`Engine::new` 只在 `audio_controller::open_engine`（headless CLI 也走它） |
| UI 层写 `track.clips.push` / `clip.notes.push` | 4 | 0（只出现在 `edit/*`） | **0**（`ui/data.rs` 的示例工程与 `RecordedNote` 是局部构造，不算写工程） |
| `clear_note_selection()` 调用点 | 10 | 2（`refs::repair` + 打开工程） | **11**（不再当硬指标，理由见下） |

前三条已经兑现，并由 `crates/motiflow-app/tests/architecture.rs` 固定：
`Engine::new` 单点、`src/ui` 不直接 push 片段/音符、没有 `push_undo`——
`cargo test -p motiflow-app --test architecture` 就是附录 E 的自动版。

第四条**不再是硬指标**：`selected_notes` 按 A.1 的设计不进 `EditorRefs`（换编辑目标就
没意义），清选择必然散在 App 的入口里。约束改成描述性的——只允许出现在
「换编辑目标 / 撤销重做 / 删除或替换音符」三类时机。

可见性约束（**这不是风格，是防绕过**）：

- `Session::project`、`ProjectEditor::session` 都是私有字段，不提供 `project_mut()`；
- UI 能读 `project()` 的不可变引用，写入一律走语义方法；
- `ProjectEditor` 只允许三个字段：`session` / `refs` / `audio`，不许挂 UI 状态；
- 本版不引入任何 trait，也不做命令注册表（见附录 A）。

### 2.1 卷帘的坐标系（2026-11-07 定稿）

**卷帘是「片段内部」视图，网格是工程的绝对小节**，两套坐标这样对上：

- 音符的 x = **相对片段起点**的 tick（移动片段时，音符相对片段不动）；
- 小节线、小节号、播放头 = **工程绝对小节**，位置是 `k × 小节 − 相位`，
  相位 = 片段起点在它所在小节里的偏移（`clip_phase_beats`）；
- 画音符的吸附在**绝对时间**上做：点在哪条格子线上，音符就落在哪条线上。

所以片段停在 1/16 上时，卷帘的网格会相对音符滑开——这是对的，不是 bug。
反过来（把片段起点当小节线、或让音符跟着片段框一起平移）都是错的：
前者会让网格和工程小节错开半格，后者会谎报音符的绝对时间。

> 依据：P3 把拖动改成吸附到 1/16 之后，片段可以停在任意位置；旧代码
> `tick_to_bars(clip.start).round()` 的假设当场失效，实机表现为「音轨和小节不齐、
> 卷帘没跟上」。修法与测试见 `devlog.md` 2026-11-07 那条，以及
> `the_roll_grid_stays_on_project_bars_when_a_clip_is_off_grid`。

**验收**：2026-11-07 实机，用户确认「现在的方式符合直觉」，这条设计定稿。
以后再有人觉得「音符没跟着片段动」，先读上面这段再动手。

---

# 第一部分：先把地基换掉

## P0 文档校准与文件归位（0.5 d）

**做什么**

1. `README.md` 第 31 行「仍未接」清单与事实对齐（采样率、MIDI 输入面板、浏览器搜索/拖拽、调性高亮仍缺，保留）。
2. `README.md` 第 77-78 行「未做」清单整条已过时（菜单弹层、录音量化、卷帘框选、轨道改名/删除、未保存关闭提示都做完了），改写成真正的剩余项。
3. `docs/MVP_PLAN.md` §3.1 / §5-M1「剩余」里已完成的打勾（`App::handle_close_request`、`storage::load_recent`、文件菜单「最近打开」）。
4. 把 `crates/motiflow-app/src/ui/storage.rs` 移到 `crates/motiflow-app/src/storage.rs`（`git mv` + 改 5 处引用：`main.rs`、`dialogs.rs`、`library.rs`、`chrome/settings.rs`、`chrome/statusbar.rs`）。它装着工程存盘、最近列表、音源登记、应用设置四件事，CLI 现在得通过 `ui::storage` 用它（`main.rs:159-162`）；放在 `ui/` 下，「UI 层不碰文件」这条没法执行。
5. 顺手把 `ui/data.rs` 里的增益换算（`GAIN_MIN_DB`/`GAIN_MAX_DB`/`gain_db`/`db_to_gain`/`gain_text`）提到 `crates/motiflow-app/src/gain.rs`：`storage.rs` 读 `instruments.json` 要用它，不能让 crate 根反向依赖 `ui`。`ui/data.rs` 只 re-export 仍在用的名字。
6. `AGENTS.md` 加/改四条：编辑入口只有一个、手势一次快照、跨帧状态用 ID、一条规则只写一份；并注明「现状还没做到，新代码先满足」。

**怎么验**：`rg -n "未做|仍未接|未完成" README.md docs/MVP_PLAN.md` 逐条对照代码。

---

## A 跨帧引用 ID 化 + 时间接口冻结（2 d）

**为什么排在最前**：这一阶段**不加任何功能**，但它决定后面每个功能是「多写 40 行下标修正」还是「什么都不用写」。
`DEVLOG` 里下标错位是历史高发区；P3 的跨轨与排序会把这张修正矩阵再放大一倍。

### A.1 引用模型

新增 `crates/motiflow-app/src/refs.rs`：

```rust
pub struct ClipRef {
    pub track: TrackId,
    pub clip: ClipId,
}

#[derive(Default)]
pub struct EditorRefs {
    /// 选中轨。`None` = 没有选中（空工程）。
    pub selected_track: Option<TrackId>,
    /// 钢琴卷帘正在编辑的片段。`None` 表示没有可编辑片段 —— 不再用 `(0, 0)` 充当空值。
    pub editor_clip: Option<ClipRef>,
    /// 录音期间临时放进工程的那块预览片段。
    pub record_clip: Option<ClipRef>,
    /// 位置提示，只在回退时用来找「同轨相邻块 / 同位置的下一条」。
    editor_hint: Option<usize>,
    track_hint: Option<usize>,
}
```

两处**故意不放进 `EditorRefs`**：

- `armed_track`：`Track::armed` 就是唯一事实，再缓存一份 ID 只会多一个会不同步的副本 →
  `App::armed_track_id()` 现查；
- `selected_notes`：片段内下标，换编辑目标就没意义，撤销后 `after_project_change` 也会清掉。

解析只允许在 core 里，两处：

```rust
impl Project {
    pub fn track_index(&self, id: TrackId) -> Option<usize>;
    pub fn clip_index(&self, r: ClipRef) -> Option<(usize, usize)>;
    pub fn clip_ref(&self, track: usize, clip: usize) -> Option<ClipRef>;  // 下标 → 引用，校验存在性
}
```

UI 不自己维护 ID → 下标规则；绘制与命中测试照旧用下标，**下标只在当帧存在**。

### A.2 回退规则（写死，不留"看情况"）

| 情况 | 行为 |
|---|---|
| 删掉当前编辑的片段 | 同轨「下一条，没有就上一条」；同轨空了 → 换轨回退 |
| 删掉其它片段 | 引用不变（ID 不随位置漂） |
| 删掉编辑片段所在轨道 | 落到**选中轨**的第一块（此时选中轨已修好）；没有再退到工程第一块 |
| 删掉当前选中轨 | 落到同位置的下一条（没有就上一条）；轨道全删光 → `selected_track = None` |
| 删掉录音目标 | 不猜 `record_clip = None`；录制继续，停止时按「目标不存在 → 新建一块」收尾 |
| 录音期间删掉别的片段 | 引用不变，预览块不会错位（旧实现要在 `delete_clip_at` 里手工 `-1`） |
| 解析不到 ID（旧文件/异常） | 按上面的规则回退，回不了就是 `None`；不 panic、不猜 |

**撤销/重做要把编辑目标一起还原**（实机确认的期望）：删掉正在编辑的片段 → `Ctrl+Z`，
卷帘必须回到恢复的那一块，而不是停在上一步退到的相邻块。做法是历史里存
「工程 + 引用」成对的一层（`refs::Snapshot`），撤销时两者一起换回来。

**但换回来之后必须再修一次**：旧快照里的引用可能指向当前工程里不存在的片段
（比如那次编辑先压栈、后改数据），所以 `after_project_change` 一律跑
`refs.repair()`——**不变量：`editor_clip` 要么是 `None`，要么指向存在的片段；
`selected_track` 要么是 `None`，要么指向存在的轨道**。
这两条用 `undo_and_redo_never_leave_a_dangling_target` 和
`undo_restores_the_selected_track` 固定住。

### A.3 时间换算接口冻结

`MeterMap::position(tick) -> MusicalPosition { bar, beat, tick }` **已经有**（`core/time.rs:311`），
缺的是反向与按点查询：

```rust
impl MeterMap {
    pub fn bar_index_at(&self, t: Tick) -> i64;          // = position(t).bar
    pub fn bar_start(&self, bar: i64) -> Tick;           // 反解，恒定实现用 bar * ticks_per_bar()
    pub fn ticks_per_bar_at(&self, t: Tick) -> i64;      // 当前段拍号的一小节 tick
}
```

新代码一律用这三个 + `position`，**不再新增** `bars * 4` 这类裸换算。
现存的 `ui/data.rs::bar_ticks`（`ts_at(ZERO).ticks_per_bar()`）与 `main.rs:315` 原地保留，
但新写的代码（P1 的长度字段、P2 的拖动）不许再调它们。

### A.4 要复查的位置（全部已完成）

| 位置 | 结果 |
|---|---|
| `selected_track` | ✅ `EditorRefs::selected_track: Option<TrackId>`；读走 `selected_track()/selected_track_index()/selected_track_id()`，写只走 `set_selected_track(index)` |
| `editor_clip` | ✅ `Option<ClipRef>`；`editor_index()` 当帧解析，空值不再用 `(0, 0)` |
| `record_clip` | ✅ `Option<ClipRef>`；`delete_clip_at` 里的下标前移逻辑整段删除 |
| `armed_track` | ✅ **字段删除**：`Track::armed` 是唯一事实，`armed_track_id()/armed_track_index()` 现查，不再有副本可不同步 |
| `audio.project.tracks[index].id` | ✅ 三处都改成直接读 `selected_track_id()`（B 阶段再统一走 `Session::project()`） |
| `shift_after_remove` | ✅ 删除（连同测试）：引用迁移后没有使用者，不留两套 |

### A.5 测试（`crates/motiflow-app/src/refs.rs`，均已落地）

- `repair_picks_the_next_clip_in_the_same_track`（删当前片段 → 落到相邻块，不是第一块）；
- `undo_style_restore_keeps_the_same_clip`（删别的片段不动编辑目标）；
- `undo_restores_the_editor_target_after_delete`（实机报过的那一步：唯一一块删掉再撤销）；
- `undo_and_redo_never_leave_a_dangling_target`（来回按，目标要么指向存在的块要么是 `None`）；
- `redo_brings_back_the_post_delete_state`；
- `deleting_the_edited_track_falls_back_to_the_selected_track`；
- `deleting_the_selected_track_selects_the_next_one` / `deleting_the_last_selected_track_selects_the_previous_one`；
- `deleting_another_track_keeps_the_selection`（删前面的轨，选中的对象不变）；
- `deleting_every_track_clears_the_refs`；
- `track_reorder_keeps_every_ref_pointing_at_the_same_objects`（排序后 ID 不变）；
- `deleting_the_record_clip_clears_it` / `deleting_another_clip_keeps_the_record_target`；
- `undo_restores_the_selected_track`；
- `unresolved_refs_are_none_not_panic`；
- `bar_start_roundtrips_with_position`（`core/time.rs`）。

### A.6 实机验收

1. 删掉正在编辑的片段 → 卷帘切到相邻块，不是跳回第一块；
2. 删掉后按 `Ctrl+Z` → 卷帘回到原片段；连按 `Ctrl+Y/Z` 若干次也不许指空；
3. 删掉**别的**轨道 → 选中态、arm、卷帘都还指着原来那条；
4. 删掉**选中**那条轨道 → 选中落到同位置的下一条；编辑目标跟着选中轨的第一块；
5. 录音时删掉同一轨更早的片段 → 预览块还是那一块，收尾不会写进别的片段；
6. 拖轨道排序 → **排序功能在 P3**，引用层已由 `track_reorder_keeps_every_ref_pointing_at_the_same_objects` 固定，实机验收挪到 P3 一并做。

### A.7 风险

- 纯重构，没有功能收益 → **必须先把 A.5 的测试写好再动**，否则改坏了看不出来；
- `Option<ClipRef>` 替换 `(usize, usize)` 会让「空值」的语义第一次明确，`editor_clip == (0,0)` 这类判断要全部清掉。

---

## B 事务与事实：Session + ChangeSet + 静态编辑入口（3 d）

**目标一句话**：UI 里再也看不到 `push_undo()`、`rebuild_audio()`、以及对 `project` 的可变访问。

### B.1 模块结构（不新增 crate）

```text
crates/motiflow-app/src/
  session.rs              Project、undo/redo、保存点 state_id、字节预算
  editor.rs               ProjectEditor：唯一工程写入口
  audio_controller.rs     Engine 生命周期、音频快照、ChangeSet 同步
  settings_controller.rs  非工程设置（设备/采样率/主输出/缓冲/节拍器音量）
  refs.rs                 EditorRefs + repair（A 阶段已建）
  edit/
    mod.rs                ChangeSet / EditError / ClipRef 约束
    notes.rs              音符纯编辑
    clips.rs              片段纯编辑
    tracks.rs             轨道纯编辑
    project.rs            工程长度、循环
    gesture.rs            手势计算（不含 egui）
  ui/ ...                 只读状态、产生调用、展示结果
```

依赖方向：`ui → editor → {session, audio_controller, edit}`，`edit/*` 只依赖 `motiflow-core`。

### B.2 `ChangeSet`：描述事实，不描述策略

```rust
#[derive(Clone, Debug, Default)]
pub struct ChangeSet {
    pub notes: Vec<NoteChange>,
    pub clips: Vec<ClipChange>,
    pub tracks: Vec<TrackChange>,
    pub project_length: bool,
    pub tempo_map: bool,
    pub meter_map: bool,
    pub loop_range: bool,
}

/// 只在音符下标确实失效时才 push —— 不失效就不出现，免得每个编辑函数都要判一次。
pub struct NoteChange {
    pub clip: ClipId,
    pub selection_invalidated: bool,
}

pub enum ClipChange {
    Added { at: ClipRef },
    Removed { from: ClipRef },
    Resized { at: ClipRef },
    Moved { clip: ClipId, from: TrackId, to: TrackId },
    Split { source: ClipRef, left: ClipId, right: ClipId },
}

pub enum TrackChange {
    Added { id: TrackId },
    Removed { id: TrackId },
    Reordered,
    MixChanged { id: TrackId },
}
```

`ChangeSet` 里**不出现** `ClearSelection`、`RebuildAudio` 这类指令：那是解释，不是事实。

### B.3 纯编辑函数

```rust
pub fn insert_notes(p: &mut Project, at: ClipRef, notes: &[Note])
    -> Result<(Range<usize>, ChangeSet), EditError>;
pub fn delete_notes(p: &mut Project, at: ClipRef, indices: &[usize]) -> Result<ChangeSet, EditError>;
pub fn finalize_recording_clip(p: &mut Project, at: ClipRef, notes: Vec<Note>) -> Result<ChangeSet, EditError>;
pub fn move_clip_to_track(p: &mut Project, clip: ClipRef, target: TrackId, new_start: Tick)
    -> Result<ChangeSet, EditError>;
pub fn split_clip(p: &mut Project, at: ClipRef, cut: Tick, new_id: ClipId)
    -> Result<ChangeSet, EditError>;
pub fn set_project_length(p: &mut Project, length: Tick) -> Result<(LengthReport, ChangeSet), EditError>;
```

五条硬性要求：

1. 目标不存在 / 重叠 / 越界 → `EditError`，不静默 `false`；
2. `EditError` 实现 `Display`，**`Display` 就是给用户看的那句话**（UI 不写 match 表）；
3. 函数不压 undo、不改选择、不碰音频、不写状态栏；
4. 返回的 `ChangeSet` 必须与实际改动一致（测试里断言）；
5. 出错不得留下部分修改——由 `Session` 的工作副本兜底（见 B.4），不靠每个函数自觉。

### B.4 `ProjectEditor::apply`：唯一的提交点

```rust
/// UI 拿到的唯一成果：有没有真的变，以及这次操作的返回值。
pub struct Commit<T> {
    pub changed: bool,
    pub value: T,
}

pub struct ProjectEditor {
    session: Session,
    refs: EditorRefs,
    audio: AudioController,
}

impl ProjectEditor {
    pub fn split_clip(&mut self, at: ClipRef, cut: Tick) -> Result<Commit<()>, EditError> {
        let new_id = self.session.next_clip_id();
        self.apply(|p| edit::clips::split_clip(p, at, cut, new_id).map(|c| ((), c)))
    }

    /// 私有：UI 不能拿它执行任意闭包。
    fn apply<T>(&mut self, op: impl FnOnce(&mut Project) -> Result<(T, ChangeSet), EditError>)
        -> Result<Commit<T>, EditError>
    {
        let (value, changes) = self.session.apply(op)?;   // 工作副本 + 换入 + 压撤销 + state_id
        if !changes.is_empty() {
            self.refs.repair(&changes, self.session.project());
            self.audio.apply(&changes);                    // 同一帧多次变化合并成一次
        }
        Ok(Commit { changed: !changes.is_empty(), value })
    }
}
```

`Session::apply` 固定做这几步（顺序不能改）：

1. `let mut work = self.project.clone();`
2. `let (value, changes) = op(&mut work)?;` — 出错直接 `?`，`self.project` 从未被碰过；
3. `work == self.project` → `changed = false`：不占历史、不动 `state_id`、不同步音频；
4. 否则 `std::mem::replace(&mut self.project, work)`，**旧值进 undo 栈**（不多克隆一份），分配新 `state_id`；
5. `redo_stack.clear()`；按字节预算裁剪；
6. 更新 `dirty`（比较 `state_id`，见 B.6）。

撤销/重做走同一条路：`Session::undo()` 换入旧工程，并用**反向 `ChangeSet`**（`Added↔Removed`、`Split` 展开成两个 `Removed/Added`）
走 `refs.repair` + `audio.apply`——**撤销也要报事实**，否则卷帘里的音符选择会指向另一批音符。
简化做法：`undo/redo` 一律发 `notes: [{clip: 当前编辑片段, selection_invalidated: true}]`，
因为整份快照换入后下标不可信。这条比逐个反向更稳，先这么办。

### B.5 撤销、保存点、内存预算

- 粒度：一次 `apply` = 一层；一次手势 = 一层（C 阶段）；
- 空操作、失败不占历史；
- 新手势/新编辑清空 redo；
- 层数上限 200，估算总量目标 256 MB，任一超限从最老裁剪，**至少保留最近一层**（单层可以超预算）；
- 裁剪发生时才置 `undo_trimmed`，状态栏提示一次，直到下次保存/打开/再次裁剪；
- **保存点被裁掉后 `dirty` 永久为真**，直到再次保存（不能因为"回到差不多的状态"就清星号）；
- `Project::undo_weight()` 按嵌套容器 `capacity()` + 字符串/路径堆容量估算，只做预算，不假装精确；
  只在提交时算一次，不进每帧路径；
- 差分压缩不做，直到有性能数据证明快照本身是瓶颈。

### B.6 dirty 用状态编号

```rust
current_state: u64,
saved_state: Option<u64>,
next_state: u64,
```

新提交分配新 id；undo/redo 恢复对应 id；保存成功 `saved_state = Some(current_state)`；
`dirty = saved_state != Some(current_state)`；新建/打开工程重置历史与编号。

这样「编辑 → 保存 → 撤销 → 重做回到保存点」能正确清掉 `*`，不必每帧和 `saved_project` 做全工程比较。

### B.7 `AudioController`：只在这里解释 `ChangeSet`

持有 `Engine` + 音频快照（**引擎实际加载了什么**），外部不能直接改。映射表：

| `ChangeSet` 内容 | 现在 | 以后可换 |
|---|---|---|
| `notes` 非空 | 重建 | 替换单轨 timeline |
| `clips` 非空 | 重建 | 热替换片段调度 |
| `tracks` 含增删/排序 | 重建 | 增量调整 |
| `project_length` | 重建 | 原子更新 length |
| `TrackChange::MixChanged` | `set_track_mix` | 不变 |
| `loop_range` | `set_loop_range` | 不变 |
| `tempo_map` / `meter_map` 恒定时 | 现有实时 setter | TempoMap 控制消息 |

关键点：

- 编辑函数**不返回**「要不要重建」，那是音频层按事实决定；
- 同一帧多次结构变化先合并，`flush()` 最多重建一次；
- 录音期间结构变化只置 `stale`，停止录音后统一补齐；
- 重建成功后才换快照；实时参数变化只更新快照对应字段；
- UI 不再持有 `audio.project`（`AudioState` 结构体删掉 `project` 字段，快照归 controller）。

### B.8 `SettingsController`

设备、缓冲、主输出、限幅、节拍器音量、采样率——**不进工程 undo**，也不进 `ChangeSet`。
唯一职责：调引擎 API + 失败回退（P5 的采样率靠它），写入 `storage::Settings`。

### B.9 先迁这四个操作

按「风险低、覆盖全」选：**轨道改名、删除音符、粘贴音符、删除片段**。
迁完这四条，`apply` 的四类路径（结构不变 / 下标失效 / 片段增删 / 纯标量）都被走了一遍。

### B.10 测试

`Session` / `ProjectEditor`：

- `noop_does_not_push_undo_or_change_state`；
- `failed_edit_does_not_push_undo_and_leaves_project_unchanged`；
- `one_apply_produces_exactly_one_undo_entry`；
- `dirty_returns_false_when_redo_reaches_savepoint`；
- `dirty_stays_true_after_savepoint_is_trimmed`；
- `undo_trimmed_is_reported_once`；
- `undo_emits_changeset_that_invalidates_note_selection`；
- `deleted_selection_falls_back_deterministically`（A 阶段的，回归）。

`edit/*`：

- `invalid_edit_leaves_project_unchanged`；
- `changeset_matches_actual_mutation`（每个函数一条：改了什么就报什么）。

音频：

- `structural_changes_coalesce_into_one_rebuild`；
- `recording_defers_rebuild_until_stop`；
- `audio_snapshot_updates_only_after_successful_sync`。

### B.11 风险

- **迁移期两套并存**：漏改一条路径没有编译错误。缓解：debug 断言（音频快照与工程的 `(TrackId, ClipId)` 集合一致，不一致 `trace!` + 状态栏）+ 把 §2 的三条 grep 写进 `AGENTS.md`，每阶段跑一次；
- **`ProjectEditor` 变成新上帝对象**：字段上限 3，方法只能是「一行转调 `apply`」；
- **`Session::apply` 每次编辑克隆一份工程**：这是有意的（换掉"出错不留部分修改"的纪律负担），代价已由 undo 快照摊掉——成功时旧值直接进栈，不多克隆。

---

## C 手势事务（1.5 d）

### C.1 三个接口

```rust
pub struct GestureTransaction {
    base: Project,
    base_state: u64,
    kind: GestureKind,   // 各手势自己的原始值与吸附参数
}

Session::begin_gesture() -> GestureTransaction;
Session::commit_gesture(tx, changes: ChangeSet) -> Commit<()>;
Session::cancel_gesture(tx);          // 不返回 ChangeSet：直接换回 base
```

规则：

- `begin`：**一次**工程快照（不是每帧）；
- `update`：直接改当前工程的受影响对象，不压 undo、不提 `state_id`；
- `commit`：`base == current` → 无操作（不占历史）；否则一层 undo；
- `cancel`：换回 `base`，不占历史；实时参数由 `AudioController::restore_from(&tx.base)` 恢复；
- **手势未提交时，撤销/重做/打开/新建一律先 `cancel_gesture` 再执行**——否则 base 与当前工程的关系说不清；
- 手势期间目标被删（比如快捷键删掉了正在拖的片段）→ 立即 cancel，之后不再解析旧 ID。

### C.2 片段拖动的每帧规则

```rust
struct ClipGesture {
    clip: ClipRef,
    original_start: Tick,
    original_length: Tick,
    original_project_length: Tick,
    pointer_start: Pos2,
    last_valid_start: Tick,
    last_valid_length: Tick,
}
```

每帧：

1. 由 `original_* + delta` 算候选值（**不在当前值上累加**）；
2. 用目标轨其它片段检查重叠；
3. 合法 → 写入并更新 `last_valid_*`；
4. 非法 → 工程保留最后合法值，只在 UI 画红色候选框；
5. 自动延长由 `original_project_length` 与候选结尾算，不累加；
6. 松手提交最后合法值。

**统一规则：松手停在最后合法位置，只有 Esc 回 base。**（第一版在这一点上自相矛盾过。）

### C.3 迁移顺序

片段拖动（`arrange.rs:771`）→ 音符拖动（`2113`）→ 画音符（`2246`）→ 段落（`393`）/和弦（`583`）→ 循环括号/推子（实时参数组）。

每个手势四个接口都要有，不接受只实现 `commit` 的半成品。

### C.4 实时参数手势

音量/声像/循环是另一类：preview **可以**实时下发到引擎（不重建），撤销只在松手产生一层；
取消时必须按 base 把参数推回引擎——这条要有测试，否则会出现「界面回原位、声音没回」。

### C.5 测试与性能验收

- `one_gesture_produces_exactly_one_undo_entry`；
- `sub_snap_movement_produces_no_history`；
- `cancel_gesture_restores_base_without_history`；
- `overlapping_move_keeps_last_valid_preview`；
- `preview_is_idempotent`（同一 base + 同一 delta 连算两次结果相同）；
- `cancel_live_gesture_restores_engine_params`；
- 性能：构造 30 轨 / 2 万音符工程，连续 preview 100 帧——**未受影响的片段不被重写**，且每帧分配次数不随全工程音符数线性增长；实测帧时间写进 `DEVLOG`。

### C.6 实机验收

1. 连拖 100 次可逐次撤销，撤销层数正好 100；
2. 挪 2 像素松开 → 不产生历史；
3. 拖动中按 Esc → 回原位、无历史；
4. 播放中拖片段：不卡，松手听到新位置；
5. 拖音量推子时听得到变化，拖动中按 Esc → 声音回到原值。

---

# 第二部分：功能阶段

## P1 工程长度可编辑（2 d，非破坏语义）

### 1.1 规则

`Project::length` **只决定走带范围与默认循环范围**，不是数据边界：

1. 缩短长度：**不移动、不删除、不改短**任何片段/段落/和弦；
2. 工程结尾之外的内容保留，标记为「范围外」；
3. 范围外内容**不参与走带与离线渲染**——在 `schedule` 层按 `project.length` 裁（与 P2 的片段窗口裁剪一起做）；
4. 重新延长时，范围外内容自然恢复；
5. 整首循环 `(0, old)` 跟随新长度；自定义循环与新长度求交，交集为空 → 关闭循环并提示；
6. 长度下限一小节；上限 2048 小节；
7. **改长度不再调用 `retime_sections()`**：它会把段落起点夹进 `total - 1` 并按工程长度重算段长，
   等于搬数据。段落/和弦是有自己 `start`/`length` 的显式块（`project.rs:135-151`，且**不参与调度**），
   改长度时一律不动，越界的照 1.3 画成范围外；增删段落、拖动段落时仍按现在的规则重排。

> **为什么不夹短**（推翻第一版）：夹短是静默改用户数据；把越界片段挪到最后一小节还会制造重叠，
> 直接和 P2 的「禁止重叠」打架。非破坏的代价是要画「范围外」，见 1.3。
>
> **退路**：若「范围外」的视觉来不及，改成**拒绝缩短并报告数量**（「有 3 块片段在第 4 小节之后，先删掉或移走」）。
> 两条都比静默搬动好；**不许**既不提示又改数据。

### 1.2 实现

```rust
impl Project {
    /// 改长度并把段落重排；不碰片段数据。返回被"解放"或"收回"的范围。
    pub fn set_length(&mut self, length: Tick) -> LengthReport;
}
pub struct LengthReport { pub out_of_range_clips: usize, pub out_of_range_chords: usize }
```

UI：`edit::project::set_length(&mut Project, bars) -> Result<(LengthReport, ChangeSet), EditError>`，
`ChangeSet { project_length: true, .. }`；文案由调用点用 `LengthReport` 拼。

### 1.3 UI

- **入口**：工具栏「调性」右边一个字段（宽 78），显示 `16 小节`，点击就地输入；
  复用 `ValueEdit`，加 `kind: ValueField { Bpm, Bars }`，`commit_value` 按 kind 分派；
  解析 `trim` → 去尾部「小节」→ `parse::<i64>()`，范围 `1..=2048`，非法时提示且不改数据。
- **范围外可见**：片段画 `TEXT_FAINT` 虚线边 + 40% 填充；卷帘里对应音符同样 40% 透明度；
- **状态栏**：`工程长度 → 4 小节 · 3 块片段在范围外，不参与走带`；
- **自动延长**：走手势事务（C.2 第 5 步），一次手势一层撤销。
  **只增不减、只认正在拖的那一块**：拖出去长度跟着长，拖回来长度不缩——
  缩回去等于替用户改一个他已经看见变过的数字；要缩短只有长度字段一条路。
  别的片段留在范围外是手动缩短的结果，不该被一次无关的拖动撑回来。

### 1.4 要复查的读取点

| 位置 | 要确认的事 |
|---|---|
| `core/schedule.rs::flatten_track` | 签名要加长度参数：现在是 `flatten_track(track: &Track)`（`schedule.rs:37`），改成 `(track, length: Tick)`；调用点 4 处：`engine.rs:1470`、`schedule.rs:70`、3 个测试。否则 `render_offline` 会渲染范围外内容 |
| `ui/data.rs::project_bars` | 长度 0 时返回 1，不除零 |
| `ui/arrange.rs` 的 `bars` / `scroll_x` 上限 / 缩放 | 缩短后 `scroll_x` 夹回，否则编排区一片空白 |
| `ui/mod.rs::place_clip` | 已有夹取逻辑（`1187-1210`：起点夹到 `bars-1`、长度夹到 `max_len`），语义不变，只把 `data::bar_ticks` 换成 meter-aware 接口 |
| `Project::retime_sections`（`278-291`） | 只在段落增删/拖动时调用，**改长度时不许调**（否则会把段落搬进范围） |
| `Project::add_section` / `add_chord` | 越界仍返回 `None` |
| `recording_clip_from_events` | 录音仍按 `project_bars` 截断 |
| `set_loop_range` | 循环与新长度求交 |
| `AudioState.engine` | 引擎 `length` 是建引擎时的快照，靠 `ChangeSet{project_length}` 重建 |

### 1.5 测试

core：

- `shrinking_length_does_not_relocate_clips`（8→2 小节，片段位置与长度一个 tick 都不变）；
- `extending_restores_out_of_range_clips`；
- `out_of_range_notes_are_not_scheduled`；
- `loop_intersects_new_length`、`loop_turns_off_when_disjoint`；
- `chords_and_sections_never_move_on_shrink`。

app：

- `length_field_rejects_illegal_input`（`abc` / `0` / `9999`）；
- `drag_length_only_grows_and_never_pulls_the_length_back`（`ui/data.rs`）。

> 仓库里没有驱动 egui 手势的测试台（`tests/` 只有 `architecture.rs`），
> 「拖动一次只占一层撤销」这条只能靠实机验收；长度规则本身锁在纯函数上。

### 1.6 实机验收

1. 新建 → 改 16 小节 → 第 12 小节拖一块片段 → 保存重开：16 小节、片段在原处；
2. 改回 4 小节 → 片段**不动**、变成虚线灰显、不发声、状态栏报数量；
3. 再改回 16 → 灰显消失、发声恢复；
4. 拖片段尾巴出末尾：工程自动变长；把片段拖回来：长度**保持不变**（手动改长度字段才缩）；
5. `Ctrl+Z` 一次回到拖动之前。

**验收状态（2026-11-07，GUI）**

- ② 通过：长度字段 8 → 4，状态栏「工程长度 → 4 小节 · **2 块片段在范围外**，不参与走带 ·
  循环区间跟到新长度」，超出第 4 小节的内容（Pad 后半段、Lead 整块）虚线变暗；
- ③ 通过：编辑菜单「撤销」一次，长度回 8、虚线消失、片段一个 tick 都没动；
- ⑤ 通过（等价）：一次撤销就回到改长度之前，撤销箭头随即变灰（只占一层）；
- ①④ **通过**（2026-11-07 用户手动）：扎根在「必须真机」那一栏——本环境的合成拖拽
  进不了 egui 的拖动阈值，所以这两条由人过：拖到第 12 小节后存盘重开位置不变，
  拖尾巴出末尾工程自动变长、拖回来长度不缩。存盘/重开另有一份
  `target/accept/demo.motiflow` 的对照（内容一致）。
- 「不发声」这半条由单测 `out_of_range_clip_is_not_scheduled` 兜，GUI 验了视觉与计数。

### 1.7 风险

- 「范围外」不画，P1 就会亲手制造 P2 要消灭的「看得到不响」——这一条不可省；
- `schedule` 加 `length` 上限会影响离线渲染测试的期望值，改之前先跑一遍现有测试确定基线。

---

## P2 片段边界 = 播放边界；禁止重叠（2 d）

### 2.1 播放裁剪

`motiflow-core/src/schedule.rs::flatten_track`（约 15 行，签名加一个长度参数）：

```rust
// P1 之前：pub fn flatten_track(track: &Track) -> Vec<TimedEvent>
pub fn flatten_track(track: &Track, length: Tick) -> Vec<TimedEvent> {
    for clip in &track.clips {
        let clip_end = clip.start + clip.length;
        for note in &clip.notes {
            let at = clip.start + Tick(note.at.0.max(0));
            if at >= clip_end || at >= length { continue; }
            let end = (at + Tick(note.length.0.max(1))).min(clip_end).min(length);
            if end <= at { continue; }
            // push NoteOn(at) / NoteOff(end)
        }
    }
}
```

| 情况 | 行为 |
|---|---|
| 音符整只在片段内 | 照常发声 |
| 尾巴越过片段末尾 | 裁到片段末尾 |
| 起点在片段末尾或之后 | 不发声，数据保留 |
| 片段拖回原长度 | 立刻恢复——数据从来没被删 |

### 2.2 重叠检测

```rust
impl Track {
    /// 与 `[start, end)` 重叠的片段。`ignore` 排除拖动中的自己。半开区间：首尾相接不算。
    pub fn clip_overlapping(&self, start: Tick, end: Tick, ignore: Option<ClipId>) -> Option<ClipId>;
}
```

会产出片段的入口都要过这道检查：`place_clip`（粘贴/再制，冲突返回 `EditError`）、片段拖动 `Move`、
`ResizeStart/End`、录音开始（arm 轨播放头所在小节被占 → 拒绝并提示）、跨轨拖（目标轨）。
拆分天然不重叠，不查。

录音还有第二处：录着录着越拉越长会撞上后面那块 → 预览和收尾的长度都**夹到下一块的起点**
（`clamp_to_next_clip`），不制造重叠；被夹掉的音符留在数据里，把片段拖长就回来。

**录音为什么选「拒绝」**：覆盖要定义「旧片段被削掉哪段、撤销怎么合并」，MVP 阶段边界太多；
状态栏给可操作提示（「第 5 小节已有「Bass 1」，先删除或换一轨」）。take/overdub 留给正式录音。

### 2.2.1 挡住，还是挤开邻居（本阶段只做挡住）

| 方案 | 行为 | 代价 |
|---|---|---|
| A 挡住（本阶段出口） | 不写入，片段停在最后合法位置，描边变红 | 单实体：每帧只从 `ClipGesture` 的原始值重算，邻居只读 |
| B 挤开/裁短邻居 | 邻居被顶开或裁短，像 Logic | 多实体：邻居原始长度得进手势结构，规则写进 `edit::gesture` |

P2 以 A 为出口；B 紧跟一版，写成 `edit::gesture::squeeze_neighbors(&mut Project, &ClipGesture) -> ChangeSet`
+ 单测（`squeezing_trims_the_neighbor`、`squeeze_keeps_at_least_one_bar`），排期不够就砍。

**A 的已知短板**（免得当 bug 报）：两块片段首尾相接时，后一块往前挪不动——得先把它拖短。

### 2.3 UI 反馈

- 拖动冲突：描边 `REC` 红、光标 `NotAllowed`、不写入、停在最后合法位置；松手无变化 → 不占撤销层；
- 粘贴冲突：`EditError` 的 `Display` 直接进状态栏（写明是谁占了）；
- 打开工程时若发现旧重叠：状态栏提示「有 N 处片段重叠，会同时发声」。

### 2.4 让裁剪可见

- 卷帘里越界音符 40% 透明度；
- 卷帘顶部或状态栏「N 个音符在片段外，不发声」。

### 2.5 测试

core：`notes_outside_clip_are_silent`、`note_tail_is_cut_at_clip_end`、`note_at_exact_clip_end_is_silent`、
`overlap_detection_ignores_touching_edges`、`overlap_detection_skips_the_ignored_clip`、
`out_of_range_clip_is_not_scheduled`。

app：`add_rejects_a_clip_that_overlaps_an_existing_one`（`edit/clips.rs`）、
`dragging_onto_a_neighbour_is_blocked_and_writes_nothing`、`dragging_back_out_of_the_conflict_applies_again`、
`touching_edges_are_not_a_conflict`、`resize_that_grows_into_the_neighbour_is_blocked`（`ui/arrange.rs`，
直接测 `apply_clip_drag` 这个纯函数）。

> 「松手无变化不占撤销层」不在单测里：拖动走 egui 手势，本仓库没有驱动 UI 的测试台。
> 逻辑上由 `Session::commit` 在没有任何写入时返回 `false` 保证（`commit_gesture` 据此跳过重建）。

### 2.6 实机验收

1. 8 小节片段拖成 2 小节：只有前 2 小节响；拖回 8 小节：后 6 小节恢复；
2. 拖到别人身上：红框、停在最后合法位置、状态栏说明；
3. 打开有重叠的旧工程：不崩，能播，提示数量。

**验收状态（2026-11-07，GUI）**

- ③ 通过：把 demo 存一份，给 Pad 轨再加一块 `[960, 31760)`（与原块 `[0, 30720)` 重叠），
  打开后状态栏「已打开：… · **有 1 处片段重叠，会同时发声**」，两块并排画出来、不崩；
  按 ▶ 播放，轨迹里 `voices=9..15`，停止后 `voices=0`。
- ①② **通过**（2026-11-07 用户手动）：拖短只剩前 2 小节响、拖到别人身上红框 + 停在
  最后合法位置 + 状态栏说明——这两条要真拖，本环境的合成拖拽进不了 egui 的拖动阈值。
- 「松手无变化不占撤销层」等拖动细节由 C 阶段的实机项一起覆盖（同样已手动过完）。

### 2.7 风险

- 裁剪后旧数据会突然少音 → 靠 2.4 兜住；
- 重叠检查别把「反拖」逻辑搞坏：冲突时**不更新** `last_valid_*`，否则一点一点挪会卡死。

---

## P3 拆分 / 跨轨 / 轨道排序（4 d）

这一阶段吃 A/B 的红利：**三处操作都不再手写下标修正**。

### 3.1 拆分片段

入口：编辑菜单「拆分片段」、片段右键、`Ctrl+E`（避开电脑键盘演奏的 `A–;` 与录音 `R`）。

规则：

1. `cut` 按 `snap_beats` 取整，必须严格落在 `(start, end)` 内，否则 `EditError`；
2. 左块：`length = cut - start`，`id` 不变；右块：`start = cut`、`length = end - cut`、`id = new_id`；
3. 音符三分类（`cut_rel = cut - clip.start`）：`note.end <= cut_rel` 留左；`note.at >= cut_rel` 进右（`at -= cut_rel`）；跨界两边各留一段，各至少 1 tick；
4. 返回 `ChangeSet { clips: [Split { source, left, right }], .. }`；
5. `refs.repair` 按 `Split` 把编辑目标切到 `right`（用户通常在播放头处切、然后编后半）。

实现提示：先按 `at` 排序再一次遍历分拣进两个 `Vec`，不要 `retain` + 二次遍历。

测试：`split_moves_whole_notes_to_the_right_half`、`split_cuts_crossing_note_into_two`、
`split_rejects_tick_outside_clip`、`split_ids_are_unique`、`split_reports_left_and_right_ids`。

### 3.2 跨轨拖片段

- `ClipGesture` 加 `target_track: TrackId`；
- 每帧：指针 y → 轨道行号 → 解析成 `TrackId`（**存 ID，不存行号**）；
- 目标轨与当前拖动区间重叠 → 保持上一个合法轨、画红；
- 松手且目标轨不同：`edit::clips::move_clip_to_track` 返回 `Moved { clip, from, to }`；
  `refs.repair` 通过 `ClipId` 重新解析位置，编辑目标跟着过去。

测试：`moving_a_clip_to_another_track_keeps_its_notes_and_id`、`cross_track_move_reports_source_and_target`、
`cross_track_drop_rejects_overlap`。

### 3.3 轨道排序

- 手势：轨道头名称行纵向拖动超过 `TRACK_H / 2`；拖动中画 2px `ACCENT` 插入线，原头半透明；
- 落位：`edit::tracks::move_track(from, to)` → `TrackChange::Reordered`；
- **ID 化之后，引用一个都不用改**：选中轨、编辑片段、arm、录音目标全是 ID；
  只剩两件事要跟着重排：`meters.tracks`（按新顺序重建）和音频重建（混音顺序变了）；
- 测试：`track_reorder_keeps_all_id_refs`、`reorder_updates_meters_order`。

### 3.4 实机验收

1. 播放头处拆一块：两块音符加起来与拆前一致，接缝听不出来；
2. 把 Bass 的片段拖到 Drums 轨：播放正常、卷帘跟着切过去；
3. 把 Bass 拖到 Drums 上方：顺序变了，选中态/卷帘/arm 都还指着同一轨（这是 A 阶段的验收单，在这里复测）。

**验收状态（2026-11-07）**

- 第 1 条**已实测**：编辑菜单「拆分片段」→ Pad 块在第 5040 tick（= 21 × 1/16 格）断成两块，
  左块 30 → 25 音符、右块拿到新 ID 且卷帘跟到「第 2-8 小节 · 27 拍」，
  撤一次即合回（`split: … 拆成 3 + 5`、`rebuild: OK` 见轨迹日志）。
- 第 2、3 条**通过**（2026-11-07 用户手动）：跨轨拖 Bass 片段到 Drums 轨、把 Bass 拖到
  Drums 上方，引用层都还指着同一批对象（这两条要真拖，本环境的合成拖拽进不了
  egui 的拖动阈值）。

> 2026-11-07 复审（`review.md` 第四轮）修掉三条：非整小节片段拖动丢精度（高）、
> 复制/再制把长度量化成整小节（中）、`replace_project` 没清 `track_drag`（低）。
> 修复后**再制**在 GUI 实测过（2 拍的块再制出来还是 2 拍），拖动仍旧只有单测——原因同上。
>
> 第五轮复审又指出：相邻片段存在时再制必然重叠失败（落点取的是「下一块的起点」）。
> 已改成「从源块末尾往后找第一个空位」，并在 GUI 复现过原失败场景：
> Lead 拆成 `[15360, 21120)` + `[21120, 23040)`，再制左半 → 落在 23040（第 7 小节）、6 拍、5 个音符。

### 3.5 风险

- 拆分跨界音符会产生短于吸附步长的音符 → 统一 `max(1 tick)`，不额外吸附；
- 跨轨拖动时若目标轨在拖动期间被删（快捷键）→ 按 C.1 直接 cancel。

---

## P4 卷帘手感：试听 / 全选 / 量化选区（1.5 d）

### 4.1 试听（音频负责结束）

```rust
impl Engine {
    /// 控制线程把 duration 换算成帧数，音频线程到点发 Note Off。
    pub fn audition(&self, track: TrackId, key: u8, velocity: u8, duration: std::time::Duration);
}
```

- 固定容量的 audition 表；满了先结束最老的一条，规则固定；
- 音频线程按 sample 计数结束，**UI 卡顿也不会挂音**；
- 同轨同键做来源计数（真实按住 vs 试听），避免试听的 Note Off 掐掉真实演奏；
- stop / 切轨 / 换引擎仍走统一的 all-sound-off；
- 触发点：卷帘单击音符、左侧键列点击、落笔画完一个音；
- 时长：`min(音符长度换算成秒, 0.5s)`，用 `TempoMap::secs_per_tick_at`。

这一条不需要通用音频命令框架，只是一个明确的引擎 API + 内部调度状态。

### 4.2 全选

`Ctrl+A`：`selected_notes = (0..clip.notes.len()).collect()`，条件是「卷帘打开 + 没有文本焦点」；
菜单「编辑 → 全选音符」同步；顺手核对 `Ctrl+C/V/Delete` 的让位逻辑用同一套判据。

### 4.3 量化选区

- core：`quantize_selected(notes: &mut [Note], selected: &BTreeSet<usize>, grid: Tick)`；
- 量化后 `at` 夹进 `[0, clip.length - 1 tick]`、`length` 夹到不越界（P2 之后越界即静音）；
- 编辑函数返回 `ChangeSet { notes: [] }`——**音符下标不失效，选择保留**（这正是 `NoteChange` 只在失效时出现的价值）；
- 入口：编辑菜单「量化选中音符」+ `Ctrl+Q`；无选中时量化整块；
- 状态栏「已量化 N 个音符到 1/16」。

### 4.4 测试

- `quantize_selected_only_touches_selected_indices`；
- `quantized_notes_stay_inside_the_clip`；
- `quantize_keeps_note_selection`；
- `audition_note_off_is_driven_by_audio_frames`；
- `audition_does_not_stop_held_notes`（来源计数）。

> 实现时落到更贴切的层次（2026-11-07）：前三条在 core / `edit::notes`，
> 后两条在 `motiflow_audio::audition`——`note_off_is_driven_by_frames`（纯帧数表，
> 不碰声卡就能断言「到第几帧收尾」）和 `held_keys_are_remembered_separately`。
> 走 `--offline` 渲染断言 NoteOff 帧号需要把试听注入离线路径，收益不大：
> 试听的收尾逻辑全在表里，离线和实时共用同一张表。

### 4.5 验收

点音符：响、自动停、`Space` 停止后不挂音；UI 卡 0.5 秒（用 debug 断点模拟）回来不挂音；
`Ctrl+A` 后拖任意一只整组动；量化后整齐且没跑出片段，选择还在。

**验收状态（2026-11-07，GUI）**

- **试听**：卷帘里点一只音符 → 轨迹 `audition: track=TrackId(3) key=55 vel=72 ticks=3696 → 0.500s`
  + `voices=1`；半秒后下一次画帧读到 `voices=0`，说明 Note Off 是**音频线程按帧数**发的，不是 UI 收的。
- **全选**：编辑菜单「全选音符」→ 状态栏「已全选 30 个音符」，重开菜单选择还在。
- **量化**：编辑菜单「量化选中音符」→「已量化选中 30 个音符到 1/16（Ctrl+Z 可撤销）」。
- **待真机（要人手）**：`Space` 停止后不挂音、UI 卡 0.5 秒回来不挂音、`Ctrl+A` / `Q`
  快捷键本身（本环境的合成按键进不了 egui）、量化后拖任意一只整组动。
  「量化后跑不出片段」由 `quantized_notes_stay_inside_the_clip` 兜。

> **已知风险（不是 P4 的 bug）**：渲染后端 `egui-wgpu 0.37` / `wgpu 30` 在
> `Queue::write_buffer_with` 拿不到暂存缓冲时**直接 panic**
> （`Failed to create staging buffer for index data …`），没有设备丢失恢复。
> 实机遇到过一次（应用已连续跑 40 分钟、期间反复截屏），复测时内存 40 秒稳定在
> 459 MB、没有泄漏，判断是驱动层面的设备丢失/OOM。真要处理得加 device-lost 重建，
> 或者升级到 egui 0.38+——都超出 P4 范围，先记录在案。
>
> 顺手做掉的防御：卷帘的网格线加了**像素密度下限**（小节线 2px、八分线 4px、
> 标签 26px），缩到很小的时候不再画上几千条线段。

---

## P5 音源与设置（4 d）

### 5.1 浏览器搜索

`EditorRefs` 之外加 `App.browser_query: String`；侧栏顶部输入框（撑满、高 24），`Esc` 清空、`Ctrl+F` 聚焦；
过滤「名字或路径 `to_lowercase().contains()`」，输入即时过滤；空结果画一行「没有匹配的音源」。

### 5.2 拖拽分配

egui drag-and-drop payload：拖起时 `data_mut(|d| d.insert_temp(Id::new("sfz_drag"), path))`；
落点：轨道头（`app.track_heads`）、检查器音色槽；命中调 `editor.assign_instrument(track_id, instrument)`；
拖动中落点高亮 `ACCENT`；失败说明原因。

### 5.3 检查器替换音源

音色槽右侧「替换」按钮 → `dialogs::pick_instrument()`；取消不做任何事；
选中后走 `editor.assign_instrument` → `ChangeSet { tracks: [MixChanged] }` → 重建。
缺文件的音源条目标红（浏览器已有此逻辑，复用同一判断）。

> **实现偏差（2026-11-08）**：没做「音色槽右侧的『替换』按钮」——那个 34px 按钮钉在行右端，
> 正好压住右对齐的音色名，而且点它直接弹文件框，把「换音色」当成「导入文件」。
> 改成**整行点开已导入音源列表**（选一个就装到这条轨），「从文件导入…」降为菜单末项。
> 详见下面 5.6 的验收状态和 `devlog.md` 2026-11-08 那条。

### 5.4 采样率

- `storage::Settings` 加 `sample_rate: Option<u32>`；
- 选项：默认 / 44100 / 48000 / 96000，复用「缓冲」那排 chip（`settings.rs:223-251`）；
- 切换走 `SettingsController::set_sample_rate`：成功即保存，**`UnsupportedConfig` 时回退到上一个可用值**并提示
  （本机 `一个虚拟/板载声卡输出端点` 就是失败样例，正好拿来测）；
- 采样率不在 `Project` 里，所以不产生撤销层——这也是它必须独立于工程事务的原因。

### 5.5 MIDI 输入归位 + 节拍器音量

- 把底部键盘区的设备枚举抽成 `chrome::midi_device_list(app, ui, rect)`，设置面板复用；底部保留；
- `Settings.metro_gain: f32`（0..=1，默认 0.5）→ `Engine::set_metronome_gain`；
- 节拍器音量做成设置面板里一行小推子，与主输出同款；改动走 `SettingsController`，不进 undo。

### 5.6 验收

导入 10 个以上音源后搜索能过滤；拖到轨道头能挂上；切 96 kHz 失败能回退并说明；
节拍器音量可听得出变化；改这些设置后 `Ctrl+Z` 不会撤销它们（工程没变）。

**验收状态（2026-11-08）**

- **搜索**：`Ctrl+F` 拿焦点 → 打字 → 按名字或**路径**过滤（同名音色靠路径区分），
  标题显示「命中/总数」，搜不到时画一行「没有匹配的音源」，`Esc` 清空并交还焦点。
  测试：`browser_search_filters_by_name_and_path_and_esc_clears`。
- **拖拽分配**：浏览器行拖起 → 轨头 / 检查器「音色」行高亮 → 松手装到**落点那条轨**
  （不是选中轨）。测试：`dragging_an_instrument_onto_a_track_head_assigns_it`。
- **替换音源**（2026-11-08 改）：检查器「音色」这一行**整行可点**，点开是
  **已导入音源的列表**（当前那个打勾），选一个 → `drop_instrument` 装到这条轨；
  菜单最后是「从文件导入…」（原生文件对话框，取消什么都不做），当前挂着音源时
  多一项「卸载音源」。**不再**在行右端钉一个「替换」按钮——它 34px 宽、固定在
  `slot.right()-24`，正好压在右对齐的音色名上（实机 `warm_替换`），而且把
  「换音色」变成了每次都要过一遍文件框。文件不在时这条和浏览器一样标红。
  测试：`the_instrument_row_opens_the_imported_list`。
- **采样率**：默认 / 44.1k / 48k / 96k 四档 chip；切失败回退到上一个可用值并说明
  （`select_sample_rate`），成功才落盘。**96 kHz 失败回退只有真声卡能验**，待人工。
- **节拍器音量**：设置面板一行推子（双击回 50%），走 `Engine::set_metronome_gain`；
  线性增益有单测（`gain_scales_the_click`：0 = 静音、1 = 0.5 的两倍）。
- **MIDI 设备列表**抽成 `chrome::keyboard::midi_device_rows`，底部弹层和设置面板共用一份。
- **不进撤销层**：测试 `audio_settings_do_not_enter_the_undo_stack`（改采样率 +
  节拍器音量之后 `can_undo()` 仍是 false）。

未做（要人手）：96 kHz 失败回退的真机验证、节拍器音量的**听感**。

---

## P6 速度与拍号变化点（5 d，可砍）

### 6.1 数据（已完成）

- `TempoMap` / `MeterMap` 都支持插入、覆盖、删除后续点与只读 `points()`；首段从 tick 0 开始。
- `MeterMap` 维护后续 `start_bar` 连续性，段间隔不足一小节时向上取整；严格校验反序列化数据。
- 小节位置、起点和 tick 区间换算都由完整表解释；删除点不移动音符、片段或速度点。

### 6.2 音频线程（已完成）

- `Transport` 持有 `TempoMap`，每段开头按当前 tick 计算推进速率；拍号表不进入音符调度。
- `Metronome` 持有完整 `MeterMap`，拍距和小节重音跟随当前位置；跨点、seek、开关循环与回跳重新对齐。
- 两张表都由控制线程预分配 `Arc`，以 generation + `try_lock` 在块边界热替换；旧表交还控制线程释放。
- `ChangeSet::{tempo_map, meter_map}` 只走实时同步，不重建采样器；变拍前后的音符渲染逐采样一致。

### 6.3 UI（已完成）

- 标尺右键可设/删速度点和拍号点，标记可点击修改；顶栏只改 tick 0，保留全部后续点。
- 编排区与卷帘使用同一套连续小节坐标；每个屏幕小节等宽，但不代表固定 PPQ 拍数。
- 片段/音符跨变拍拖动、粘贴、拆分、录音、播放头与循环均走 `MeterMap`；循环区间限制在工程内。
- 拍号只能建在小节线；首段编辑、建点、删点各自形成独立 undo 层，工程可存盘重开。
- 改首段或删点不会移动/重吸后续拍号点与循环端点；后续点独占新小节号，可能留下短小节，
  循环端点也可能不再位于新小节线上。需要新网格对齐时由用户显式重设循环。

### 6.4 兼容与事务（已完成）

- 编辑统一走 `Session::apply` / 手势事务和 `ChangeSet`；音频快照同步完整表，不直接写引擎内部状态。
- `.motiflow` 保存全部速度/拍号点；旧 `.arranger` 可打开，另存为或 Ctrl+S 都写同名
  `.motiflow` 新格式并切换当前路径，旧文件不被改写。

### 6.5 测试与验收（2026-11-13 通过）

- core/edit/音频覆盖分段换算、删点重排、实时换表、拍距/重音、seek 与循环回跳；旧表连续替换安全回收。
- App 集成测试把多拍号点、速度点、循环、首段修改、真实 App 存盘重开、删点和 undo/redo 串成同一工程；
  旧 `.arranger → .motiflow` 另存为与 Ctrl+S 迁移均有测试，打开入口另覆盖手势/录音收尾、失败和重叠提示。
- 真实窗口完成建点、首段修改、编排区/卷帘检查、跨点播放、末尾 seek 循环回跳和删点 undo/redo；
  最终读盘为 100→90 BPM、3/4 + 6/8 + 3/4、48 个音符。
- 全工作区 424 项（423 通过 / 1 ignored）；offline peak 0.043、RMS 0.0062，headless device 1
  播放 5 秒正常，停止后电平和声部均为 0。

---

## 附录 A：明确不做（本轮）

- 音频轨 / 音频录制 / 音频导出 / 波形显示；
  > 本轮基线仍然不做。`motiflow-record` 只是录音链路的验证工具（只写 wav，不进口）；
  > 音频轨方案见 `docs/AUDIO_RECORDING_PLAN.md`，在 `feature/audio-recording` 分支单独推进。
- 自动化包络、MPE、MIDI CC 录制；
- VST3 宿主、多输出 Rack、Kontakt；
- pattern 引用（「改一处全变」的共享片段）；
- 编排区多选/框选（P3 按单选设计，多选另开一轮）；
- **命令注册表、反射、插件发现、通用序列化命令、宏回放、事件溯源**；
- 巨型 `Command` 枚举或 dispatcher；
- 反向命令式撤销、差分压缩、复杂 COW 结构——没有性能数据之前不做；
- 允许 UI 通过 `project_mut()` 绕过事务；
- macOS / Linux。

---

## 附录 B：排期与依赖

```
P0 ──▶ A ──▶ B ──┬──▶ C ──▶ P1 ──▶ P2 ──▶ P3
                 ├──▶ P4
                 └──▶ P5
P6 依赖 A + P1（时间接口与长度语义先到位）
```

| 阶段 | 估时 | 建议顺序 |
|---|---|---|
| P0 | 0.5 d | 立刻 |
| A | 2 d | 第一个动代码（纯重构，先写测试） |
| B | 3 d | A 之后 |
| C | 1.5 d | B 之后 |
| P1 | 2 d | C 之后 |
| P2 | 2 d | P1 之后 |
| P3 | 4 d | P2 之后 |
| P4 | 1.5 d | B 之后任意时候 |
| P5 | 4 d | B 之后任意时候 |
| P6 | 5 d | 最后，可砍 |

砍的时候从后往前：P6 → P5 的采样率/MIDI 归位 → P4 → P2 的「挤开邻居」（B 方案）。
**A/B 不砍**：砍了它们，后面每加一个功能都要重付一次"抄一遍规则"的税。

---

## 附录 C：本方案会改到的文件

| 文件 | 阶段 | 改动 |
|---|---|---|
| `crates/motiflow-app/src/refs.rs`（**新增**） | A | `ClipRef`、`EditorRefs`、`repair` |
| `crates/motiflow-app/src/session.rs`（**新增**） | B | 工程、undo/redo、`state_id`、字节预算、`apply` |
| `crates/motiflow-app/src/editor.rs`（**新增**） | B | `ProjectEditor`、`Commit<T>`、私有 `apply` |
| `crates/motiflow-app/src/audio_controller.rs`（**新增**） | B | `Engine` 生命周期、音频快照、`ChangeSet` 解释 |
| `crates/motiflow-app/src/settings_controller.rs`（**新增**） | B | 设备/采样率/主输出/节拍器音量 |
| `crates/motiflow-app/src/edit/{mod,notes,clips,tracks,project,gesture}.rs`（**新增**） | B C | `ChangeSet`、`EditError`、纯编辑函数、手势计算 |
| `crates/motiflow-app/src/ui/mod.rs` | A B C P1 P3 P4 | 删 `push_undo`/`rebuild_audio`/`pub project`；`ValueField::Bars`；试听入口 |
| `crates/motiflow-app/src/ui/arrange.rs` | C P1 P2 P3 | 5 个手势改 begin/update/commit/cancel；重叠判定；插入线；拆分入口 |
| `crates/motiflow-app/src/storage.rs` | P0 P5 | 从 `ui/storage.rs` 移出；`Settings.sample_rate`、`metro_gain` |
| `crates/motiflow-app/src/ui/data.rs` | A P1 | `bar_ticks` 改走 meter-aware 接口；越界可见性 |
| `crates/motiflow-core/src/project.rs` | A P1 P2 | `track_index`/`clip_index`/`clip_ref`；`set_length`+`LengthReport`；`clip_overlapping`；`undo_weight` |
| `crates/motiflow-core/src/time.rs` | A P6 | `bar_index_at`/`bar_start`/`ticks_per_bar_at`；`MeterMap::insert` |
| `crates/motiflow-core/src/schedule.rs` | P1 P2 | 按片段窗口 + 工程长度裁剪 |
| `crates/motiflow-core/src/quantize.rs` | P4 | `quantize_selected` |
| `crates/motiflow-audio/src/engine.rs` / `timeline.rs` | P4 P6 | `audition` 表；`set_tempo_map`；`set_metronome_gain` |
| `crates/motiflow-app/src/ui/chrome/{toolbar,dialogs,panels,settings}.rs` | P1 P4 P5 | 长度字段、`ValueEdit` 分派、搜索/拖拽/试听、采样率与节拍器音量 |
| `AGENTS.md` | P0 A B | 两条规范 + 三条 grep 指标 |
| `README.md` / `docs/MVP_PLAN.md` / `DEVLOG.md` | 每阶段 | 状态同步 |

---

## 附录 D：阶段状态

| 阶段 | 状态 | 完成日期 | 备注 |
|---|---|---|---|
| P0 文档校准 | ✅ 已完成 | 2026-11-02 | 含 `storage.rs` 移出 `ui/`、新增 `gain.rs` |
| A 引用 ID 化 | ✅ 已完成 | 2026-11-03 | 编辑目标/选中轨/录音目标全部 ID 化；`armed_track` 改为现查 `Track::armed`；撤销连引用一起还原 |
| B Session/ChangeSet | ✅ 已完成 | 2026-11-07 | `Session` / `ChangeSet` / `Commit` / `edit/*` / `audio_controller::plan` 已落地。**偏差**：没建 `editor.rs` / `ProjectEditor`，写入口是 `Session::apply` + `App` 的手势方法（复核接受）。2026-11-07 收口：`rebuild_audio` 删除、`Engine::new` 单点、UI 写工程归零，由 `tests/architecture.rs` 固定 |
| C 手势事务 | ✅ 已完成 | 2026-11-07 | 事务 + `Txn` 句柄，手势/录音互斥。`review.md` 5.1 的低优先级残留（中键释放会提前结束 egui drag）**2026-11-08 已收**：手势记 owner Id，主键还按着就继续跟手，见 devlog 同日第一条 |
| P1 工程长度 | ✅ 已完成 | 2026-11-07 | 非破坏：缩短不动数据、范围外虚线灰显、状态栏计数；长度字段 + 循环夹进新长度（夹成空档退回整首，**不再清成 `None`**）；拖动自动延长只增不减，且**只在片段实际终点越界时**发生（见 devlog 当日修正） |
| P2 片段边界/重叠 | ✅ 已完成 | 2026-11-07 | 播放按片段窗口裁剪；同轨禁止重叠走「挡住」（方案 A）：拖动停在最后合法位置 + 红框 + `NotAllowed`，粘贴/录音落点被占直接拒绝；录音越录越长夹到下一块起点；卷帘 40% 淡显 + 计数。**未做**：挤开邻居（本来就可砍） |
| P3 拆分/跨轨/排序 | ✅ 已完成 | 2026-11-07 | 拆分走 `edit::clips::split_clip` + `snapped_cut`（相对片段起点吸附、必须严格落在内部），右块拿新 ID、编辑目标跟到右块；跨轨拖动在 `apply_clip_drag` 里一次做完（目标轨重叠就挡住），`ClipDrag` 改存 `ClipId`/`TrackId`；轨道排序拖动中只画插入线、松手才 `move_track`。**偏差**：`move_track` 收 `TrackId` + 目标行号，不收两个下标（拖动期间删轨不会搬错轨）；`Meters::reorder` 跟着重排。**复审修复（第四轮）**：`ClipDrag` 改成精确 tick（半小节块不再一拖就跳回小节线），复制/粘贴/再制不再量化长度，`replace_project` 清 `track_drag` 且拖动中拦一次性命令 |
| P4 卷帘手感 | ✅ 已完成 | 2026-11-07 | 试听（Note Off 由音频按帧数发，UI 卡也不挂音）/ 全选 / 量化选区；实机验收已过 |
| P5 音源与设置 | ✅ 已完成 | 2026-11-08 | 搜索 / 拖拽分配 / 采样率 / 节拍器音量。**5.3 已改**：检查器「音色」行不再放「替换」按钮（那个按钮正好压在音色名上，且点了直接弹文件框），改成整行点开**已导入音源列表**，选一个就装到这条轨，「从文件导入…」降为菜单末项 |
| P6 速度/拍号 | ✅ 已完成 | 2026-11-13 | core/edit、标尺建改删、完整 UI 时间坐标、undo、存盘、实时节拍器与 E4 集成验收均完成；含真实窗口跨点播放/循环回跳和旧 `.arranger` 另存为验证 |

> **App 级 RawInput 测试台（2026-11-08 已落地）**：`crates/motiflow-app/src/ui/bench.rs`。
> 自己造 `egui::Context`、自己拼 `RawInput`，按帧喂进 `App::frame_ui`——绕开 winit，
> 拖动的手势语义终于能进 `cargo test`。已固化的验收项：拖片段（一层撤销 / 2px 不动 /
> Esc 取消）、跨轨拖动、拖尾巴出末尾、拖到邻居身上停在边界、拆分后半块不跳小节线、
> 连拖 100 次 = 100 层撤销、轨头重排后引用不变、拖动中 Delete 被拒、
> `Ctrl+A`/`Q`、量化后整组拖动。还剩**只能人耳/眼睛**的：播放中拖动、
> Space 不挂音、UI 卡 0.5 秒、拖短片段后「只有前几小节响」。
>
> 备注（2026-11-07）：B 的两条硬指标已在收口里兑现——`Engine::new` 只在
> `audio_controller::open_engine`，UI 不再直接 push 片段/音符（见 §2 实测列）。
> 这三条现在由 `cargo test -p motiflow-app --test architecture` 守住。
> **实机验收已全部过完（2026-11-07，用户手动）**：C 的五条（连拖 100 次逐次撤销、
> 2 像素不产生历史、拖动中 Esc、播放中拖片段、推子 Esc 回原值）、P1 ①④、P2 ①②、
> P3 ②③，加上本轮三个修复（再制找空位、跨轨拖动不再闪 ID 冲突红字、卷帘按绝对小节对齐）。
> 本环境的合成拖拽触发不了 egui 的拖动阈值，所以这些只能人工过；`review.md` 第四轮列的
> 「App 级 RawInput 测试台」仍未做——做了之后这批就能变成 `cargo test`。

---

## 附录 E：每阶段收尾自查

**自动化（必须绿）**：

```bash
cargo test -p motiflow-app --test architecture
```

它扫描源码并固定三条不变量：

- `Engine::new` 只有一个调用点（`audio_controller.rs`）；
- `src/ui/` 里没有 `track.clips.push` / `clip.notes.push`；
- 全仓没有 `push_undo`。

手工核对仍然保留（这类语义测试覆盖不了）：

```bash
rg -n "clear_note_selection\(\)" crates/motiflow-app/src  # 只允许换目标/撤销/删音符三类时机
rg -n "Option<usize>" crates/motiflow-app/src             # 不该出现新的跨帧选中态
```

再加两条语义自查：

- 新编辑操作是否有对应的 `ChangeSet` 断言测试（`changeset_matches_actual_mutation` 家族）；
- 新增的 `edit/*` 函数是否先校验后动手、失败不改工程。
