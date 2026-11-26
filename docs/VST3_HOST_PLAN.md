# Motiflow VST3 音源宿主对接方案

> 状态：2026-11-18 图形界面已切到独立音频宿主进程，Kontakt 加载、原生编辑器、
> 时间线 MIDI、非零音频和崩溃隔离均实机验证；音频宿主被强杀后主进程存活并自动重启。
> 音符/片段/表情编辑和录音收尾已改为时间线热更新，不再重载插件；仍未完成：
> 轨道增删/重排、工程长度变化和撤销/重做仍走整重建，以及 PDC、多输出。
> 调研与文档日期：2026-11-17，实机更正：2026-11-18。
>
> 目标平台：Windows x64；目标插件：VST3 乐器，最终以 Kontakt VST3 为实机验收对象。
>
> 上游文档：[`MVP_PLAN.md`](MVP_PLAN.md)、[`EXPRESSION_PLAN.md`](EXPRESSION_PLAN.md)、[`E5_ACCEPTANCE.md`](E5_ACCEPTANCE.md)、[`AGENTS.md`](../AGENTS.md)。
> 后续专项：[`VST3_STATE_HOTSWAP_PLAN.md`](VST3_STATE_HOTSWAP_PLAN.md)（state 保存/恢复、会话内热替换、工程数据目录与验收矩阵）。
>
> 本方案仍是可选模块，不改变当前 E5/E6/E7 发布线；当前实现是“基础宿主可用”，不是完整 Kontakt 生产级集成。

## 1. 决策摘要

1. **只做 VST3，不接 VST2。** 本机旧 `Kontakt 6.3.2 portable` 是已验证“能加载、能开编辑器但音频不回传宿主”的 VST2 外壳，不复活该路线。
2. 新增可选 crate **`motiflow-vst3`**，Rust 绑定选用 **`vst3` 0.3.x**（coupler-rs，MIT/Apache-2.0）。不直接采用 `vst3-host` 作为实时底座，也不采用停更且 GPL 的 `vst3-sys`。
3. 图形界面运行期采用**独立音频宿主进程**：`motiflow.exe --audio-host` 拥有 cpal、SFZ 和所有 VST3；主进程只做 UI/工程控制。进程内 `Engine` 只保留给 headless/离线渲染和宿主子进程内部。
4. 插件实例初始化、`IEditController` 和原生编辑器都必须在**同一个专用 VST3 UI 线程**上完成，该线程自己泵 Win32 消息；音频回调只持有 RT processor 并调用 `process()`，Motiflow 主 UI 线程不参与插件加载。实机对照证明：在 audio-loader 线程初始化、再到另一个线程 `createView` 会白屏；初始化与 view 同线程才正常，但也没有必要占用 Motiflow 主 UI 线程。
5. 插件编辑器使用**独立原生顶层 HWND 窗口**，不嵌进 egui/wgpu 画布；窗口消息由专用 VST3 UI 线程泵，关闭插件窗口只隐藏、不退出该线程或宿主。
6. 首版只支持：**不需要音频输入的乐器、一个主输出总线、f32、单 MIDI 通道、单轨一个实例**。立体声直接输出，单声道可复制到 L/R；多输出 Rack 不做。注意：Kontakt 实测把 32 路输出都报告为 `main`，因此“只启用 bus 0”是首版规则，不是对 bus 类型的自然推断。
7. 工程保存插件身份和二进制状态；状态放 **sidecar 文件**，不把 Kontakt state chunk 内联进 JSON 和撤销栈。
8. **时间线热更新已落地（2026-11-18）**：音符/片段/表情编辑和录音收尾只换目标轨调度表，不再重载 Kontakt；轨道增删/重排、工程长度变化和撤销/重做仍会整重建。
9. 保留现有 transport 契约：暂停/停止立即静音，seek/loop 重新 chase，同 Tick Note Off 先于 Note On，实时队列饱和不能破坏安全清音。

### 1.1 本机目标与静态核对（2026-11-17）

| 项 | 实测/核对结果 |
|---|---|
| 路径 | `%KONTAKT_VST3%\Kontakt 8\x64\VST3\Kontakt 8.vst3` |
| 文件形态 | 单文件 `.vst3` DLL，2,127,872 字节 |
| 架构 | PE32+ / x86-64（machine `0x8664`），可作为 64 位 VST3 模块 |
| VST3 入口 | 导出 `GetPluginFactory`、`InitDll`、`ExitDll` |
| 版本信息 | `Kontakt 8`，FileVersion / ProductVersion `8.10.1.0`，Native Instruments |
| 签名 | **未数字签名**（Windows `NotSigned`） |
| SHA-256 | `75cdaa3b4d187e0e2f21b9057ebd5759400a27988df11301d703922018babe4f` |
| 扫描路径 | 不在标准 `%COMMONPROGRAMFILES%\VST3` 下，必须在设置中把 `%KONTAKT_VST3%\Kontakt 8\x64\VST3` 加为自定义扫描目录 |

这解决了旧记录只找到 **VST2** 外壳的问题：当前目标确实是 **VST3 x64**，不是 VST2。

以上是文件与导出表核对；加载探针已经在独立进程中跑过，结果见 1.2。但“模块能加载”不等于“Kontakt 已可用”：发声、编辑器、CC 映射、state 和 transport 仍需逐项验收。

### 1.2 V0 加载探针结果（2026-11-17）

探针源码：`spikes/vst3-probe/`，独立进程，使用 `vst3` 0.3.0；加载时把 Kontakt 的 `x64` 目录加入 `PATH`。

```bash
cargo build --manifest-path spikes/vst3-probe/Cargo.toml
cd '%KONTAKT_VST3%/Kontakt 8/x64/VST3'
PATH='%KONTAKT_VST3%/Kontakt 8/x64:%KONTAKT_VST3%/Kontakt 8/x64/VST3:'"$PATH" \
  '<repo>/spikes/vst3-probe/target/debug/vst3-probe.exe' \
  '%KONTAKT_VST3%\Kontakt 8\x64\VST3\Kontakt 8.vst3'
```

**已验证通过：**

- `LoadLibrary`、`GetPluginFactory` 成功；工厂报告 3 个 class。
- class 0 为 `Audio Module Class / Kontakt 8`，subcategory `Instrument`；另有 `Component Controller Class` 和 `Plugin Compatibility Class`。
- `IComponent::initialize` 返回 `kResultOk`。
- 能取得并初始化 `IEditController`；`setComponentHandler`、`IComponent`/controller 双向 `IConnectionPoint::connect` 均返回 `kResultOk`。
- 0 个音频输入；1 个 Event In；**32 个 stereo 输出**，名称 `KTOut 1`…`KTOut 28`、`KT Aux1`…`KT Aux4`，每个 `channelCount=2`，且探针读到的 `busType` 全部是 `main`，不是预想的 main + aux。
- `canProcessSampleSize(kSample32)` 成功，`kSample64` 返回 `kResultFalse`。
- `setupProcessing(f32, 512, 48000)`、`setActive(true)` 成功；latency=`0`，tail=`0`。
- 一个 512 帧静音 `process()` 返回 `kResultOk`；但尚未加载音色，输出为静音，**不能据此说“能发声”**。
- `IComponent::terminate` 返回 `kResultOk`。

**探针发现的关键问题：**

1. `IAudioProcessor::setProcessing(true)` 返回 `0x80004001`（`kNotImplemented`）。因此不能把“setProcessing reset”当成所有 VST3 的通用清音前提；Kontakt 的停止/定位需要另行验证 Note Off、CC 和输出安全门方案。
2. `IEditController::getParameterCount() = 0`，component/controller 都不提供 `IMidiMapping` 或 `IMidiMapping2`（当前空 state）。因此“CC64/CC1/CC11 经 parameter mapping 下发”对 Kontakt 尚未成立；加载实际乐器后必须复查，若仍无映射，首版只能先保证 Note，不能宣称表情 CC 可用。
3. `--editor` 调用 `IEditController::createView("editor")` 在最小探针中直接段错误（退出码 139）。为排除宿主回调缺口，探针已补齐 `IComponentHandler2/3`、`IUnitHandler`、`IPlugInterfaceSupport`、默认激活 32 路输出和空的 `setComponentState`；Kontakt 仍在 `createView` 内部（`Kontakt_8_Portable+0x55023`）发生访问冲突。
4. 作为对照，`vst3-host` 仓库的 `TestSynth` 走同一个探针可以成功 `createView` 并返回 `480x320`，说明探针不是“完全不能承载 VST3 编辑器”。完整 `vst3-host` 宿主对 Kontakt 能拿到 `getSize=800x600`，但在真正打开窗口时崩溃，日志出现 `boost::dll::shared_library::load()` 失败、`cannot resolve resource: resources_ENG/lib_ENG`。**当前 `Portable` 分发件缺平台 DLL/资源**，这是 Kontakt 侧问题，不是继续加几个宿主接口能修复的。
5. 32 路输出全部报告为 `main`，且 flags 都是 default-active。探针当前按默认状态激活全部 32 路，并在 `process()` 传入 32 个输出 bus 数组；产品若只启用 bus 0，必须显式 deactivate 其余 31 路，同时仍按总线数量传数组（未激活项 `numChannels=0`、指针为空），不能只传一个 bus。

**阶段判断：** “能加载”（module、factory、component、controller、静音 process）**通过**；“MIDI 事件实际送入插件”**通过**（见 1.3）；“Kontakt 能发声、能打开编辑器、能回放音色”**尚未通过**。下一步应先拿到正常安装且资源完整的 Kontakt 8 + 已授权音色，再做实际音色/编辑器验收；当前 `Portable` 只能用于加载路径取证。

工程与验收不得写死该绝对路径：扫描器按 class ID 识别，路径只作 hint。发布验收应另有一份通过正常安装流程安装的 Kontakt 8 VST3；带 `Portable` 字样且未签名的分发件不能作为唯一发布证据。

### 1.3 V0b：MIDI/信号通路验证（2026-11-17）

探针新增 `IEventList` 注入与计数：第 0 块发送 CC64=127、CC1=64、CC11=100、NoteOn 60/100，第 24 块发送 NoteOff 60；每块打印插件是否真的调用 `getEventCount()` / `getEvent()`，并统计 32 个 512 帧块的非零输出。

**对照插件（`vst3-host` 仓库的 TestSynth，仅用于验证宿主，不是产品依赖）：**

```bash
# 构建测试插件
cargo build --manifest-path target/vst3-host-src/test-plugin/Cargo.toml
# 用同一个探针加载
spikes/vst3-probe/target/debug/vst3-probe.exe \
  target/vst3-host-src/target/debug/vst3_host_testplug.dll
```

结果：第 0 块 `events=4, getEvent=4`，峰值 `0.167241`；32/32 块非零，总峰值 `0.167242`。这证明探针的 `IEventList`、sample offset、`ProcessData` 输出 buffer 和 Note/CC 注入链路是通的。

**Kontakt 8：**

同一探针加载 Kontakt，第 0 块也是 `events=4, getEvent=4`，第 24 块 `events=1, getEvent=1`，`process()` 返回 `kResultOk`；但 32/32 块峰值都是 `0.000000`。因此 **Kontakt 已经收到并读取了 Note/CC 事件，静音的原因不是 MIDI 没送进去，而是没有加载任何乐器。**

**NKI 直接作为 state 的试验：**

用 `--state` 把 `Alicias Keys.nki`、`Piano Uno.nki` 的字节直接交给 `IComponent::setState()` 和 `IEditController::setState()`，两者都返回 `0`，`getState()` 也返回同样的字节；等待 3 秒后再跑 32 块，输出仍为 0。结论：Kontakt 会把 NKI 字节当成不透明 state 存起来，但这不等于加载了乐器；**NKI 不是可用的 VST3 component state chunk，产品侧不做“直接读 .nki”这条捷径**。

**阶段结论：** 宿主侧 MIDI/信号链路已用真实 VST3 插件验证通过；Kontakt 的实际发声和编辑器仍被“Portable 缺平台资源 + 未加载音色”阻塞。下一步要么换正常安装的 Kontakt 8 + 已授权音色，要么先用 TestSynth 把 `motiflow-vst3` 的单元/集成测试跑起来，不能把当前结果写成“Kontakt 已支持”。

### 1.4 V0c：直接加载完整 `Kontakt 8.vst3plugin`（2026-11-17）

用户重新安装后，标准 VST3 目录出现：

```text
C:\Program Files\Common Files\VST3\Kontakt 8
  -> %KONTAKT_VST3%\Kontakt 8\x64\VST3
```

但这个目录仍是 **Portable 分发件**（`readme.txt` 明确写 portable；卸载注册表项仍为
`Kontakt 8 PORTABLE`）。同目录有两个插件文件：

| 文件 | 大小 | 结果 |
|---|---:|---|
| `VST3\Kontakt 8.vst3` | 2.1 MB | 外壳；`createView` 仍崩，未解决 |
| `x64\Kontakt 8.vst3plugin` | 176 MB | 完整插件；导出 `GetPluginFactory`，直接加载可工作 |

直接加载完整插件前需要调用可选的 `InitDll()`；探针已补上：

```text
InitDll -> true
GetPluginFactory -> 2 classes (Audio Module Class + Compatibility)
IComponent::initialize -> 0
IEditController::initialize -> 0
controller params = 4145
IUnitInfo: 16 units / 16 program lists (16 MIDI channels, 128 programs each)
IMidiMapping: true；IMidiMapping2: false (CC1/11/64/120/123、Pitch Bend 均有映射)
```

事件仍然送达：第 0 块 `getEvent=4`，第 24 块 `getEvent=1`，`process()` 返回
`kResultOk`。但**输出仍为 0**，因为完整插件默认也没有加载任何音色；把
`Alicias Keys.nki` 交给完整插件的 `setState()` 后，`getState()` 返回 0 字节，仍无音频。
这进一步确认 NKI 不能当 VST3 state chunk 用。

完整插件的 `createView("editor")` **不再崩**，返回非空 view，`canResize=1`，dummy
`IPlugFrame::setFrame` 返回 `0`；但 `getSize` 返回 `0x8000FFFF`（E_UNEXPECTED），
尺寸 `0x0`。插件二进制里引用了 `ni-platform.dll`，当前系统找不到这个文件；同时
`vst3-host` 打开窗口时日志仍是：

```text
Failed to create platform interface ... boost::dll::shared_library::load() failed
cannot resolve resource: resources_ENG
cannot resolve resource: lib_ENG
```

`ni-platform.dll` 在 `%KONTAKT_VST3%`、标准 VST3 目录、`ProgramData`、用户 AppData 和
`D:\` 下都没有找到。**这不是 Motiflow 的宿主缺口，而是当前 Portable 包缺 NI 平台
DLL/资源。** 因此：

- 直接加载完整 `.vst3plugin` 是继续做 VST3 处理/MIDI 映射验证的可用路径；
- 编辑器仍需 `ni-platform.dll` + `resources_ENG/lib_ENG`；
- 实际音色需要正常安装版 Kontakt 8 + 已授权库，或用官方宿主生成合法 state。

**阶段结论：** 完整插件的加载、4145 参数、16 个 MIDI 单元、MIDI mapping 和事件读取
已通过；“Kontakt 实际发声、编辑器、真实音色 state”仍未通过。下一步必须先补正常
Native Instruments 平台安装，不能继续在 Portable 包上补宿主接口。

> **2026-11-17 后续更正：** `ni-platform.dll` 只是插件二进制里的字符串，不能据此
> 断定 Portable 包缺该文件；此前把它写成结论是错的。按 JUCE 结构把 host context
> 与 component handler 合成一个对象、补真实 `IMessage`/`IAttributeList` 后，探针
> 对标准 `Kontakt 8.vst3` 已能 `createView`、挂 HWND、加载音色并产生非零
> 音频；`getState` 仍返回 0 字节。产品 `motiflow-vst3` 的独立
> `IEditController::initialize` 仍触发 Kontakt 内部 double free，已按路径拒绝加载。

### 1.5 V1：产品内 Kontakt 8 实机验收（2026-11-18）

**结论：基础宿主链路已打通，不再用路径黑名单拒绝 Kontakt。** 验收对象是正常布局的
`%KONTAKT_VST3%\Kontakt 8\x64\Kontakt 8.vst3plugin`，产品入口为浏览器导入后挂到轨道，
点属性面板的“插件界面 / 打开…”。

已验证：

- 原生编辑器显示的是 Kontakt 自己的完整界面，不是白窗；可以打开 File 菜单、Load 对话框。
- 通过 Kontakt 的 Load 对话框加载
  `%KONTAKT_VST3%\Kontakt 8\Content\Presets\Piano Uno\Instruments\Piano Uno.nki` 成功。
- 关闭原生窗口只隐藏，再次点“打开…”同一实例立即恢复，界面状态保留，没有重新
  `createView`。
- 播放时间线后，日志显示每个 process 块收到 3–5 个 MIDI 事件，Piano Uno 输出峰值
  在 `0.007–0.09` 之间，证明 **Note 事件与非零音频都真的过了插件**。
- 同一进程内 `Vst3Instrument` 连续 load/drop 三轮通过；正常退出 Motiflow 退出码 0。

关键修复（以后改这块必须守住）：

1. **线程一致性**：VST3 component/controller 在专用 VST3 UI 线程初始化，原生 `IPlugView` 也在同一线程创建；音频 worker 同步等待加载结果，Motiflow 主 UI 不阻塞。
2. **消息泵**：专用 VST3 UI 线程持续泵自己的 Win32 消息；插件顶层窗口 `WM_CLOSE` 只 `ShowWindow(SW_HIDE)`。退出前显式 `shutdown_host()`，先释放实例/关闭 view，再 join 线程，避免 `ExitDll` 后仍在泵消息。
3. **关闭顺序**：退休旧音频引擎前，先在主 UI 线程 `close_vst3_editors()`（向 VST3 UI 线程发送 `removed()` + `DestroyWindow` 请求），再把引擎交给 loader 销毁。`Vst3Instrument` 本身也不能在音频/控制线程直接 drop：退休实例通过 `ReleaseInstrument` 交回 VST3 UI 线程销毁，音频宿主退出前调用 `shutdown_vst3_host()`，避免 Kontakt 的 Qt 定时器跨线程析构告警。
4. **加载流程**：`Engine::build_tracks` 在音频 worker 中调用 `motiflow_vst3::load_with_editor()`；它把请求发给 VST3 UI 线程并等待返回值。插件 I/O 不在主 UI 线程执行。

仍未解决、不能宣称完成：

- **编辑音符仍会重建音频引擎并重新加载 Kontakt 实例**；现在用 VST3 state sidecar
  在重建/退出时恢复，尚未做到时间线热更新。
- Kontakt 空实例的 `IComponent::getState()` 和 `IEditController::getState()` 都返回
  0 字节；加载音色后是否能导出非空 state 取决于 Kontakt，sidecar 为 0 字节时不会写文件。
- 多输出、PDC、参数自动化、插件级崩溃后保留已选音色（无 state 时）仍未完成。

### 1.6 V2：独立音频宿主进程与崩溃隔离（2026-11-18）

图形界面不再在 Motiflow 进程里打开声卡或加载 VST3。主程序以
`motiflow.exe --audio-host` 启动子进程；子进程加载 cpal、SFZ、Kontakt 和专用
VST3 UI 线程。主/子进程通过 `127.0.0.1` 的 JSON 行协议交换控制命令、播放位置、
电平、录音事件和插件窗口请求，**音频数据不经过 IPC**。

已验证：

- 主进程从任意工作目录启动，Kontakt 的 `createView` 仍能成功；音频宿主在加载前把
  CWD/DLL 搜索路径钉到插件模块目录。
- 导入/拖入 VST3 音源、后台加载成功后，插件编辑器自动打开；不再需要额外点
  “插件界面 / 打开…”。
- 换音源只热替换目标轨：`Command::ReplaceInstrument` 让音频宿主在块边界换掉
  单轨 `Source`，其它轨的 Kontakt 实例和原生窗口继续存活；不再整引擎重建。
  这是“第二条 Kontakt 把第一条顶掉”的修复路径。
- 原生编辑器标题带轨道名，例如 `Pad — Kontakt 8 — Motiflow`；同一个插件挂在
  多条轨上时，标题栏/任务栏能直接区分实例。关闭窗口仍只隐藏，不卸载音色。
- VST3 CC/弯音已接：加载时查询 `IMidiMapping`，`process()` 用预分配的
  `IParameterChanges`/`IParamValueQueue` 下发 CC64（延音）、CC1、CC11 和
  Pitch Bend；Kontakt 8 四项均有映射。旧版“VST3 只保证 Note”的探针结论
  已被这一实现取代。
- 运行中强制终止音频宿主（Kontakt 已加载）后，Motiflow 主进程 PID 不变，控制连接
  报告“音频宿主进程已退出”，UI 自动重启音频宿主并重新加载工程。
- 主进程正常退出码 0；音频宿主随主进程退出。
- 连续 3 次在 60 秒内崩溃会停止自动重启并提示手动检查插件，避免崩溃循环。
- `cargo test --workspace` 通过，`cargo fmt --all -- --check` 通过。

`vst3-state/` sidecar（**历史记录，已被 2026-11-24 的实现取代，见本节末尾**）：

- 在 `CloseEditors`（每次编辑重建前）、正常关闭和每 15 秒周期保存；
- 文件位于配置目录 `vst3-state/<state_key + track_id + plugin_path hash>.state`，
  `state_key` 对已保存工程使用工程路径，对未命名工程使用本次进程 id；
- 状态由 `IComponent::getState` + `IEditController::getState` 合并，恢复时分别写回；
- 崩溃最多损失最近 15 秒的插件状态；插件不暴露 state 时只能恢复插件路径。

仍未完成：

- 插件崩溃后的音频中断不可避免；当前策略是停止播放、重启宿主、保留播放位置但不自动续播。

> **2026-11-18 状态更正**：音符/片段/表情编辑和录音收尾**已经**走时间线热更新（见 1.6 前段），不会再重载 Kontakt。仍会触发整重建的路径是撤销/重做、轨道增删/重排、工程长度变化和换源（换源已走单轨热替换）。这些剩余项、state 保存/恢复的错误和存储生命周期一起拆到专项方案 [`VST3_STATE_HOTSWAP_PLAN.md`](VST3_STATE_HOTSWAP_PLAN.md)，本节保留为历史记录。
>
> **2026-11-24 状态更正（已实施）**：撤销/重做、轨道增删/重排、工程长度变化改走
> `Command::SyncProject`，音频流和未受影响的插件实例不再销毁；换源在实例进音频图前
> 恢复 state。state 存储改为 `<工程>.motiflow-data/vst3/{committed,autosave}`，
> 周期保存不再覆盖已保存状态，恢复严格按 VST3 三步顺序。Kontakt 的 `getState`
> 实机矩阵仍需在有声卡的机器上补证据。详见
> [`VST3_STATE_HOTSWAP_PLAN.md`](VST3_STATE_HOTSWAP_PLAN.md) §0.1。
>
> **2026-11-25 状态更正（已实施）**：state 已从 `.motiflow-data/` sidecar 改成
> 单文件 `.motiflow` zip 内的 `vst3/<track_uid>.state`；committed/autosave、
> staged manifest 和 txn 两阶段提交不再是产品路径。实机验证保存 → 关工程 →
> 重开后 Kontakt 音色恢复并正常发声。

## 2. 产品范围

### 2.1 首版交付目标

- 发现并列出本机 VST3 乐器；可按名称、厂商搜索。
- 双击或拖放，把一个 VST3 乐器分配到一条 MIDI 轨。
- 虚拟键盘、电脑键盘、外部 MIDI 键盘可以实时演奏。
- 时间线音符、CC64、CC1、CC11、14-bit Pitch Bend 可以回放；实际 CC 效果取决于插件映射。
- 打开插件原生编辑器，修改预设/参数后声音立即变化。
- 保存、重开、另存为后恢复插件及插件状态。
- 播放、暂停、停止、定位、循环、切监听轨、换音源、换设备和关窗不留挂音。
- 离线渲染走同一调度语义，使用 VST3 offline process mode。
- 插件缺失、状态缺失、不兼容或加载失败时，工程仍可打开和编辑，原插件引用不丢。

### 2.2 首版明确不做

- VST2、32 位插件桥接；
- 音频效果器、音频输入、侧链、MIDI 效果器；
- Kontakt 多输出 Rack、多 MIDI 通道/多音色路由；
- MPE、Note Expression、每音触后；
- 通用插件参数自动化车道、Write/Touch/Latch；
- 插件 MIDI 输出回录；
- 插件内部参数编辑接入 Motiflow undo/redo；
- 运行期插件进程隔离；
- macOS / Linux；
- 直接读取 `.nki` 或管理 Kontakt 采样库授权。

这些边界必须在 UI 上如实表达。例如只启用主立体声输出时，不能显示“已支持 Kontakt 多输出”。

## 3. 当前代码事实与结构性阻断

### 3.1 现有接入点

| 层 | 当前实现 | 位置 |
|---|---|---|
| 工程音源 | `Instrument::{Unloaded, Sfizz { sfz_path }}` | `crates/motiflow-core/src/project.rs:40-61` |
| 音频节点 | `Source::{Sfizz, Unloaded, Offline, Probe}` | `crates/motiflow-audio/src/engine.rs:806-814` |
| 每轨输出 | 两条预分配 scratch，主混音为 stereo | `engine.rs:948-949`、`:1217-1250` |
| 音源创建 | `build_tracks()` 中逐轨创建 SFZ | `engine.rs:2862-2945` |
| 引擎创建 | 唯一 `AudioController::open_engine()` 入口 | `crates/motiflow-app/src/audio_controller.rs:158-168` |
| 后台加载 | 单 `AudioLoader` worker，旧引擎也在此销毁 | `crates/motiflow-app/src/audio_loader.rs:14-105` |
| 块调度 | `MAX_BLOCK = 512`，循环/工程末尾可产生 1 帧短块 | `engine.rs:40`、`:2407-2409`；`timeline.rs:221-255` |
| 事件 | 先按 sample offset 合并到 `MidiQueue`，再渲染 | `engine.rs:717-804`、`:1085-1164` |
| CC chase | 每轨预计算四条 chase 表 | `crates/motiflow-audio/src/timeline.rs:269-325` |
| 实时事件 | 1024 槽 FIFO + CC 最终状态 + 按轨 Note Off 位图 | `crates/motiflow-audio/src/live.rs` |
| 工程保存 | `.motiflow` JSON，当前 `VERSION = 2`，原子写 manifest | `crates/motiflow-app/src/storage.rs:12-152` |
| 浏览器 | SFZ 登记、搜索、双击/拖放、按路径保存增益 | `storage.rs:247-460`；`ui/chrome/panels.rs:101-609` |

### 3.2 最大阻断：编辑会重建所有音源

`audio_controller.rs:182-206` 当前把 `notes/performance/clips/project_length` 都归为 `AudioSync::Rebuild`。`undo/redo` 返回 `replaced_everything`，同样导致整引擎重建。

这对 SFZ 已经只是“停一下再加载”；对 Kontakt 会造成：

- 画一个音符就销毁并重建所有插件；
- 插件编辑器被反复关闭；
- 未保存的插件内部状态可能丢失；
- 大型采样库反复占用加载时间和内存；
- 撤销一个音符也变成一次插件重载。

因此，**VST3 接入前必须先完成第 4 节的音源/时间线解耦**。不允许以“先接进去再说”绕过。

### 3.3 其它必须补齐的缺口

- 当前没有 `ProcessContext` 所需的连续 sample 计数、对音频线程可见的 tempo/meter 取值入口。
- 当前没有插件延迟补偿（PDC）。
- 当前 `SourceStatus` 在建轨时定格，运行期 `process()` 错误没有按轨上报通道。
- 当前 `Source` 是逐条 `dispatch(offset, command)`，而 VST3 需要一个块内 `IEventList + IParameterChanges`，必须增加 staging 生命周期。
- 当前 `all_sound_off()` 是 sfizz 同步调用；VST3 需要用 processing reset、Note Off 和输出安全门组合实现同等语义。
- 当前 `Project` 每次编辑会 clone 并比较；大二进制 state 不能直接塞进去。
- 当前 `spikes/kontakt-host` 只有 VST2 取证价值；其中音频回调的 `Mutex` 和每块 `Vec` 分配不可复用。

## 4. 前置改造：时间线与音源生命周期解耦

### 4.1 目标

把音频同步分为三类：

| 改动 | 新同步方式 | 是否重建 VST3 |
|---|---|---|
| Note / Clip / Performance 编辑 | 块边界替换受影响轨的 `TrackTimeline` 快照 | 否 |
| Track Volume/Pan/Mute/Solo/Automation | 沿用现有实时原子量/快照 | 否 |
| Tempo/Meter/Loop/Seek | 沿用现有实时表和 transport 命令 | 否 |
| 音源替换、轨道拓扑变化 | 首版仍允许结构重建 | 是，先保存状态 |
| 输出设备/采样率/缓冲变化 | 沿用 `AudioLoader` 整引擎重建 | 是，先保存状态 |

`undo/redo` 不能继续无条件等同于全量重建。需要比较前后工程，至少识别“只有时间线数据变化”的情况并走时间线更新；音源和拓扑确实变化时才结构重建。

### 4.2 时间线快照协议

- 控制/worker 线程从工程快照调用现有 `flatten_track`，预分配新的每轨时间表。
- 通过带 generation 的槽位交给音频线程；块边界用 `try_lock` 或既有无锁快照机制替换。
- 旧时间表交还控制/worker 线程释放，音频回调不 drop 大表。
- 替换时清除受影响轨尚未派发的旧事件，按当前 tick 重建事件游标并 chase。
- 被删除或缩短的旧发声音符必须可靠 Note Off/reset；不能因换了事件表留下挂音。
- 不变轨不重载音源，也不重扫事件表。
- 工程长度和 loop 边界变化同时更新 transport，不能出现新表配旧边界。

首版允许编辑时对受影响轨做一次可听见的 reset，但不允许重载 Kontakt。保持连续发声的精细编辑体验可后续优化。

### 4.3 架构约束不变

- `Engine::new` 仍只保留 `AudioController::open_engine` 一个调用点。
- 工程写入仍只走 `Session::apply` / 手势事务。
- 所有结构重建仍只走单 `AudioLoader`，generation 和 `ResumeIntent` 规则不变。
- 新增测试必须证明：普通音符编辑和这类 undo/redo 不调用音源创建/销毁。

## 5. 模块与线程架构

### 5.1 crate 分层

```text
motiflow-core
  Instrument::Vst3 { instance_id, class_id, path_hint, state_ref }
  不依赖 VST3 SDK，不知道 COM/HWND/采样率

motiflow-vst3                 [新增，Windows x64，可选]
  模块加载、class 枚举、宿主回调、Component/Controller 生命周期
  RT EventList/ParameterChanges/ProcessData 的预分配封装
  状态 IBStream、MIDI mapping、原生 editor facade
  unsafe FFI 只留在这一层

motiflow-audio                [feature = "vst3"]
  Source::Vst3(Vst3Processor)
  块调度、事件归并、ProcessContext、PDC、混音、offline

motiflow-app                  [feature = "vst3"]
  扫描任务、插件登记、浏览器、Session/存盘、编辑器入口、错误展示
  不直接暴露 Steinberg 原始接口给自绘 UI
```

建议 feature：

- `motiflow-audio/vst3` → 启用 optional `motiflow-vst3`；
- `motiflow-app/vst3` → 启用 audio feature 和编辑器/扫描集成；
- 实验期默认关闭；默认 workspace 构建不启动插件扫描、不加载任何 VST3 DLL；
- CI 另跑 `--features vst3` 的编译与无第三方插件测试。

### 5.2 线程模型

```text
Motiflow UI 进程
  Session / egui / 菜单 / 工程保存协调
  RemoteEngine：只发命令、读状态，不加载插件
             │ loopback TCP JSON 行协议（控制/位置/电平/录音）
             ▼
motiflow.exe --audio-host 子进程
  AudioLoader worker ── 建/拆引擎、预分配、退休资源
  VST3 UI/控制线程（专用消息泵）
    IComponent 非 RT 方法、IEditController、getState/setState
    IComponentHandler、IPlugFrame、IPlugView、原生 HWND
             │ 创建完成后转移 RT processor 所有权
             ▼
  cpal 音频线程
    Source::Vst3：begin_block → 写事件/参数 → process → 混音

独立扫描进程
  moduleinfo/工厂枚举/超时与崩溃隔离，不碰主进程音频和 UI
```

### 5.3 为什么不是 `Arc<Mutex<PluginInstance>>`

VST3 本来就区分 processor 与 controller：

- 音频线程只持有 `Vst3Processor`，包含 `IAudioProcessor` 和预分配 RT 数据；`Send`，不要求 `Sync`。
- VST3 UI/控制线程持有 component/controller 控制句柄和原生编辑器。
- 两者通过 VST3 规定的 processor/controller 连接协作，不在宿主侧用一把互斥锁包住 `process()` 和 GUI。
- 宿主回调只投递消息/写无锁状态；`restartComponent`、`resizeView` 等实际处理回到 VST3 UI/控制线程。
- 卸轨时先停音频并取回 RT processor，再按顺序关闭 view、停 processing、停用 component、断开连接、terminate/release。
- 旧 RT 节点不得在音频回调里 drop；退休到控制线程。模块采用进程生命周期缓存，运行中不 `FreeLibrary`。

### 5.4 VST3 UI/控制线程

该线程是插件的 UI 上下文，不是 eframe 的 UI 线程：

- 初始化 OLE，使用 Per Monitor V2 DPI 上下文；
- 同时拥有 Windows 消息泵和宿主命令队列；
- 所有 `IEditController` 方法、component 状态读写和 view 生命周期在此执行；
- `AudioLoader` 可以等待该线程返回创建结果，Motiflow UI 不等待；
- 一个共享控制线程足以保证单线程生命周期，避免每个插件各建一套消息泵；加载慢时其它插件编辑器会排队，但主 UI 仍可用。

**V0 必须用目标 Kontakt 验证此线程模型。** 如果目标版本实际要求进程主线程，需在集成前调整，不得把 spike 成功默认成产品可行。

## 6. VST3 绑定与宿主接口

### 6.1 选型

采用 `vst3` 0.3.x，并锁定精确版本：

- MIT OR Apache-2.0；
- 提供生成的 `Steinberg::*` 接口及 `ComPtr/ComRef/ComWrapper/Class`；
- 可实现宿主侧 callback，不需要本地 clang 生成绑定。

`vst3-host` 可作为对象组织和进程隔离的参考，但不直接作为生产依赖：其公开 README 明确说明 Windows 缺少交互实测，默认音频路径存在锁，RT 路径也未完整审计。

不采用 `vst3-sys + com`：维护停滞、绑定链陈旧，且该 `vst3-sys` 为 GPL-3.0-or-later。

Steinberg VST3 SDK **3.8 起为 MIT**。若构建过程引入 SDK 文件，固定 3.8+ 并保留许可；VSTGUI/mda 等例外文件按各自许可处理。本方案不引入任何 VST2 头文件。

### 6.2 宿主回调最小集合

`motiflow-vst3` 需要实现或提供：

- `IHostApplication`、`IMessage`、`IAttributeList`；
- `IComponentHandler`，按需补 `IComponentHandler2`；
- `IPlugInterfaceSupport`；
- `IEventList`、`IParameterChanges`、`IParamValueQueue`；
- `IPlugFrame`；
- 可 seek 的内存/文件 `IBStream`；
- 按插件查询结果支持 `IMidiMapping` / `IMidiMapping2`、`IMidiLearn` 所需宿主转发；
- `IProcessContextRequirements` 的查询与上下文填表。

所有宿主 callback 都禁止 Rust panic 穿过 FFI；callback 内捕获 panic 并返回错误码只是防 unwind，**不是插件崩溃隔离**。

### 6.3 实例创建与销毁顺序

创建主路径：

1. 加载 module，枚举并核对 class ID、instrument category 和 x64 架构。
2. 创建 component；初始化宿主 context。
3. 创建/取得 edit controller；分离对象时建立双向 `IConnectionPoint`。
4. 设置 `IComponentHandler`，查询 MIDI mapping、process context requirements、bus 和 sample size。
5. 设置 realtime/offline `IoMode` 和 `ProcessSetup { kSample32, maxSamplesPerBlock = 512, sampleRate }`。
6. 只启用一个主输出 bus，协商 speaker arrangement；不接受时读回实际 arrangement，不能假定调用成功。
7. 恢复 component/controller state。
8. `setActive(true)`，预分配 RT 缓冲，查询 latency/tail。
9. `setProcessing(true)`，把 RT processor 交给引擎。

销毁主路径：

1. 停止音频并取回 RT processor；禁止新 `process()`。
2. 关闭编辑器：解除 attach、`setFrame(null)`、`removed()`、释放 view。
3. `setProcessing(false)` → `setActive(false)`。
4. 断开 connection point，terminate component/controller。
5. 释放全部接口；module 保持进程级缓存，不在运行中卸载。

所有状态、总线和 controller 调用遵守 VST3 UI 线程约束；只有 `process()` 及符合规范的 `setProcessing()` 走音频线程。

## 7. 插件发现、登记与分配

### 7.1 扫描

- 默认扫描 `%COMMONPROGRAMFILES%\\VST3` 及用户显式添加的目录；不全盘扫描。
- 优先读取 bundle 的 `moduleinfo.json`，避免仅为列出名称就加载所有 DLL。
- 需要实际加载才能确认的条目，在独立 helper 进程做工厂枚举/短探针。
- 每个候选有超时和退出码；helper 崩溃只把该 module 标为扫描失败，不影响 Motiflow。
- 失败条目按 module 路径 + 文件时间/大小记录，避免每次启动反复崩溃；用户可显式重试。
- 扫描结果写独立 `vst3-plugins.json`，原子保存；不塞进 `settings.json`。
- `settings.json` 只保存额外扫描目录等偏好。

### 7.2 插件身份

```text
PluginDescriptor
  class_id        # 16 字节 class ID 的规范字符串，主身份
  name
  vendor
  version
  bundle_path     # 定位提示，不是唯一身份
  module_arch     # 首版只接受 x86_64
  category        # 首版只接受 instrument
```

工程打开时的解析顺序：保存的 class ID → 有效 path hint → 当前登记中同 class ID 的插件。重复 class ID 时使用确定性的版本/路径规则，不依赖目录枚举顺序。

### 7.3 浏览器与轨道

- 浏览器增加 `SFZ / VST3` 分组，搜索、双击、拖放和最近使用复用现有交互。
- 新增 `BrowserItem::{Sfz, Vst3}`，不强行把 VST3 塞进只含 `PathBuf` 的 SFZ `Entry`。
- 音源增益仍是音源属性，不进 `Track`；增益键扩展为 `Sfz(path)` 或 `Vst3(class_id)`。
- 分配仍走 `edit::tracks::set_instrument` → `Session::apply` → `ChangeSet` → 统一音频同步。
- 插件加载状态进入检查器和状态栏；失败不能只留下“无声”。
- VST3 的声部数没有通用 API；状态栏显示 `—` 或宿主维护的“活动音符数”，不能冒充插件真实 voice count。

## 8. 实时调度与事件翻译

### 8.1 块级 staging

现有 `Source::dispatch()` 保留统一事件入口，VST3 节点内部按以下生命周期工作：

```text
begin_block(frames, process_context)
  清空预分配 EventList / ParameterChanges 的逻辑长度
  清零主输出缓冲

dispatch(sample_offset, command)
  Note On/Off → IEventList
  CC/Bend     → 经 MIDI mapping 写入 IParameterChanges

process()
  填 ProcessData / AudioBusBuffers / ProcessContext
  调用 IAudioProcessor::process
  检查返回值；失败则本块静音并发布原子错误码
```

约束：

- 所有队列、事件、参数点、通道指针和输出内存在创建/重建时预分配。
- `numSamples` 必须支持 `1..=512`，不能假定每块固定 512。
- 保持现有事件 sample offset 和稳定顺序；同 Tick Note Off 先于 Note On。
- 不在音频线程分配字符串、读取文件、打开编辑器、加阻塞锁或释放插件。
- 第三方插件内部是否完全 RT-safe 无法由宿主保证；宿主只能保证自己的封装，并在验收中测量目标插件。

### 8.2 Note On / Note Off

- 使用 VST3 `NoteOnEvent` / `NoteOffEvent`，首版 `channel = 0`、事件总线 0。
- MIDI velocity 转为规范化浮点，MIDI Note On velocity 0 仍按 Note Off 处理。
- `Event.sampleOffset` 使用当前块内帧偏移；现场事件设置相应的 live 标志。
- 优先用运行期稳定 note ID 配对 Note On/Off；活动 note 表在创建时预分配。
- 若首版暂用 pitch/noteId 简化，必须先用同音重叠、延音和同 Tick 重触发测试证明不劣于现有语义；不能静默吞掉重复音高的 Note Off。

### 8.3 CC 与 Pitch Bend：参数映射是目标路径，但 Kontakt 尚未验证

> **2026-11-17 探针修正：** Kontakt 8.10.1 在当前空 state 下 `getParameterCount()=0`，component/controller 都没有 `IMidiMapping` 或 `IMidiMapping2`。因此下面只是 VST3 标准目标路径，**不是 Kontakt 已验证能力**。必须先加载实际乐器后复查；若仍无映射，首版的 Kontakt 只能保证 Note 事件，CC64/CC1/CC11/弯音不得写成已支持。

VST3 乐器的标准 CC 输入不是“把原始 MIDI CC 塞进 `IEventList`”：

1. 对输入 bus 0、channel 0 查询 `IMidiMapping::getMidiControllerAssignment`。
2. 得到 `ParamId` 后，把 CC64/CC1/CC11 和 Pitch Bend 写入对应 `IParameterChanges` 队列。
3. 参数点按 sample offset 排序，遵循 VST3 的隐式块首值和跳变双点规则。
4. 现有 1/64 拍中间补点只负责产生工程曲线，不替插件发明映射。
5. 同一参数同一 offset 的冲突采用明确的后值规则；Note On/Off 不参与这种合并。
6. 插件未提供某个 CC 的映射时，数据仍保存和回放，但检查器标注“该控制器未映射”；不能写成“录音失败”或假称已发声。

首版不自行猜测参数 ID，不把参数 Vec 下标当 `ParamId`，不把 `LegacyMIDICCOutEvent` 当成乐器 MIDI 输入。

### 8.4 插件 GUI 参数变化

插件通过 `IComponentHandler::{beginEdit, performEdit, endEdit}` 通知宿主：

- 回 VST3 UI/控制线程更新参数缓存和工程 dirty；
- 不重建引擎，不把每次通知写成一个 Clip CC 事件；
- 首版不生成 Motiflow undo 层；
- `restartComponent(kLatencyChanged/kIoChanged/kReloadComponent/...)` 按类型投递到控制线程，禁止在插件回调里当场重配音频。

## 9. ProcessContext 与 transport

音频线程为每个实际 process segment 填上下文，而不是 UI 每帧估一个位置：

| VST3 字段 | Motiflow 来源 |
|---|---|
| `projectTimeMusic` | 当前 `tick / PPQ`，PPQ = 960 |
| `projectTimeSamples` | `TempoMap` 的累计时间换算 × sample rate；变速时不能用当前 BPM 乘整首 tick |
| `continousTimeSamples` | 音频线程单调渲染帧计数，循环回绕不倒退 |
| `tempo` | 当前 segment 的 `TempoMap::bpm_at` |
| `timeSigNumerator/Denominator` | 当前 segment 的 `MeterMap::ts_at` |
| `barPositionMusic` | 当前小节起点 tick / PPQ |
| `cycleStartMusic/cycleEndMusic` | 当前 loop 两端 tick / PPQ |
| `state` | Playing / Recording / CycleActive 及 tempo/timeSig 等有效位 |

- 块跨 loop 时仍先拆分，再分别给上下文和事件。
- seek 后 `projectTimeMusic/projectTimeSamples` 跳到目标位置，连续 sample 计数保持单调。
- 速度/拍号表沿用 generation + 块边界换表，旧表回控制线程释放。
- 实时使用 `kRealtime`；离线使用 `kOffline`，但仍提供 Playing、tempo、timeSig 和连续位置，保证插件琶音器/同步功能有一致输入。
- `kPrefetch` 只有插件通过 `IPrefetchableSupport` 明确允许时才启用。

## 10. 停止、定位、循环与清音

VST3 没有与 `sfizz_all_sound_off` 完全等价的单一调用。`Source::Vst3::all_sound_off()` 采用组合协议：

1. 丢弃本块尚未派发的旧 staging 事件。
2. 对活动音符发 Note Off，并准备 Sustain Off、Pitch Bend Center。
3. 若插件实现了 processing reset，则在符合 VST3 实时约定的边界执行 `setProcessing(false)` 再恢复，用它重置内部 delay/voice 状态。**Kontakt 8.10.1 实测 `setProcessing(true)` 返回 `kNotImplemented`，不能把这一机制当成通用前提。**
4. 本块启用宿主输出安全门，保证旧输出不会漏到主总线；V0b 要验证 Kontakt 在只有 Note Off/CC reset 时是否真的不再出声。
5. 按当前位置重新 chase；恢复播放不能只重发音符。

分场景规则：

| 场景 | 规则 |
|---|---|
| Pause / Stop | 立即静音，不保留 release tail；现场监听随后仍可重新发声 |
| Seek | 清旧声音和旧事件，按新位置 chase；不从音符中部补响起音 |
| Loop wrap | 使用 loop start 重置游标和 chase，不使用回绕后的错误扫描基准 |
| 切监听轨 | 只释放旧轨实时键和控制状态，不误杀该轨时间线音符 |
| 换音源/设备/关窗 | 先全局清音，再退休实例；编辑器先于 component 销毁 |
| 普通 Note Off | 保留正常 release，不调用全局 reset |

`setProcessing()` 的 RT 行为依赖插件遵守 VST3 契约。V0 和每个发布插件都要做短块、挂音和耗时验收；对不满足契约的插件标为不兼容，不在宿主音频线程加锁补救。

全局清音仍走独立原子标志；VST3 staging 饱和不能挤掉安全 reset。`process()` 返回错误时只写固定错误码/序号原子量，详细字符串在非实时线程生成。

## 11. 工程与插件状态

### 11.1 逻辑模型

```text
Instrument::Vst3 {
  instance_id: PluginInstanceId,   # 每次分配产生的稳定身份
  class_id: String,                # 插件主身份
  path_hint: PathBuf,              # 本机定位提示
  state_ref: Option<Vst3StateRef>, # 指向 sidecar，不包含字节本体
}

Vst3StateRef {
  relative_path: PathBuf,
  byte_len: u64,
  revision: u64,
}
```

工程格式升级到下一版本。旧版本工程没有 VST3 轨，继续按现有兼容路径打开；含 VST3 的新工程被旧程序拒绝时必须有明确版本提示，不能静默变成 `Unloaded`。

### 11.2 为什么状态不内联 JSON

- `Session::apply` 会 clone 和比较 `Project`；大 chunk 会进入每次编辑成本。
- 撤销预算当前只按工程字段估算，内联字节会放大 200 层撤销栈。
- Kontakt state 可能远大于普通 JSON 工程。
- VST3 state 本来就是二进制流，base64/JSON 字节数组只增加体积和拷贝。

采用单文件 zip 容器，state 作为独立 entry，不内联进工程元数据：

```text
song.motiflow (zip)
  bundle.version
  project.bin              # bincode 工程元数据
  midi/<clip>.bin          # 音符/CC/弯音
  vst3/<track_uid>.state   # 插件 state 信封
```

每个 state blob 包含宿主 envelope、class ID、component state 长度/字节和可选 controller state。恢复时重置流位置，按 component state → controller component state/controller state 的规定顺序恢复；对允许返回 `kResultFalse` 的 `setComponentState` 按 SDK 规则处理。

**state 在 zip 内独立存放，不进入 `Project` 的 clone/比较和 undo 预算，也不再有 `.motiflow-data/` sidecar。** 分享工程只需一个 `.motiflow`，但目标机器仍需安装相应插件和采样库。

### 11.3 保存事务

- 保存时在 VST3 UI/控制线程抓最新 state，和 `project.bin`/MIDI chunk 一起写临时
  zip；`sync_all` 后原子 rename 替换目标，半份文件不会覆盖旧工程。
- 保存期间继续发生的编辑使工程保持 dirty；保存点只对抓取时的快照生效。
- Save As 写一个新的单文件，不复制采样内容。
- 结构重建/设备重建/卸轨前先捕获当前 state 到内存 handoff，避免重载后回到旧预设。
- 首版插件内部 knob/preset 编辑**不进 Motiflow undo/redo**；音源分配和轨道编辑仍按现有规则撤销。

### 11.4 缺失与失败

| 情况 | 行为 |
|---|---|
| 插件缺失 | 轨道标 Missing 并静音；保留 class ID、path hint 和 state ref |
| state 文件缺失 | 标 State Missing；不未经确认用默认预设替代 |
| 插件升级后 state 不兼容 | 保留原 blob，显示插件版本和恢复错误 |
| 单个插件加载失败 | 其它轨继续工作；工程仍可编辑和保存 |
| 用户再次保存缺失插件工程 | 原插件身份和未读取的 state ref 不得被清空 |

## 12. 原生编辑器

### 12.1 窗口形态

> **2026-11-17 探针事实：** 2.1MB 的 `Kontakt 8.vst3` 外壳 `createView` 仍段错误；176MB 的完整 `Kontakt 8.vst3plugin` 直接加载后 `createView` 返回非空 view、`canResize=1`，dummy `IPlugFrame::setFrame` 返回 `0`，但 `getSize` 返回 `0x8000FFFF`（E_UNEXPECTED）。插件引用 `ni-platform.dll`，当前 Portable 包和系统里都没有；`vst3-host` 打开窗口也报 `boost::dll::shared_library` 失败及 `resources_ENG/lib_ENG` 缺失。因此先按本节实现 HWND/`IPlugFrame` 宿主，同时用正常安装的 Kontakt 8 验收；当前不能宣称 Kontakt 编辑器可用。

首版使用独立顶层 Win32 窗口：

- 从 `App::new` 的 eframe `CreationContext` 获取主 HWND，仅用于 owner、定位和层级；
- 插件 view 通过 `IPlugView::attached(parent_hwnd, "HWND")` 挂到 VST3 UI/控制线程创建的原生窗口；
- 不把 HWND 嵌入 wgpu 渲染区域，避免裁剪、Z-order、输入和 DPI 双重问题；
- 每个 `instance_id` 最多一个 editor；重复点击只聚焦已有窗口；
- 编辑器按稳定 `TrackId + PluginInstanceId` 关联，不保存 Vec 下标。

### 12.2 消息、尺寸和 DPI

- 消息泵只服务 VST3 UI/控制线程，不能复用 spike 中泵走当前线程全部消息的写法来处理 eframe 主线程。
- 实现 `IPlugFrame::resizeView`；通过 `PostMessage` 回到控制线程处理，避免 resize 回调重入。
- 按 `canResize/getSize/checkSizeConstraint/onSize` 协商窗口。
- 支持 `IPlugViewContentScaleSupport::setContentScaleFactor`；窗口跨显示器和 `WM_DPICHANGED` 时更新。
- 插件和宿主不能各自重复缩放同一内容；目标 Kontakt 的 DPI 行为需实机确认。
- 插件无 editor 时显示明确提示；首版不为了凑界面做假参数面板。

### 12.3 生命周期

打开：确认实例 Ready → 创建 native window → `createView("editor")` → 检查 HWND 支持 → `setFrame` → `attached` → 设置尺寸/DPI。

关闭/换工程/卸轨/退出：先关闭 view，再销毁实例。结构重建需要暂时关闭 editor；成功后可根据原窗口状态重开，失败则保留错误且不引用旧指针。

旧 `spikes/kontakt-host/src/editor_window.rs` 只可借鉴 Win32 建窗和尺寸代码；VST2 `editor.idle()`、`Arc<Mutex<PluginInstance>>`、音频回调锁与分配均不进入产品实现。

## 13. 延迟、尾音与离线渲染

### 13.1 插件延迟补偿（PDC）

“能发声”阶段可以先显示 latency，但**发布为 Kontakt 可用前必须完成 PDC**：

- activated 后读取 `getLatencySamples()`，收到 `kLatencyChanged` 后重新读取。
- 每轨维护由控制线程预分配的整数 sample 延迟线；低延迟轨补偿到全工程最大插件延迟。
- 音频线程只复用环形缓冲；latency 变化的重分配在非实时线程完成后切换。
- stop/seek/loop/换设备清空补偿历史，避免旧工程位置的声音漏入新区间。
- 与音频同时间的 Track A/P 自动化必须和样本一起补偿；推荐“自动化增益/声像 → PDC 延迟 → 需要立即生效的 mute/清音安全门 → 主混音”。
- 节拍器也要与补偿后的轨道对齐，主输出限幅器继续保持现有无 look-ahead 设计。
- 现场监听经过同一轨补偿路径时，UI 应显示实际增加的总延迟；低延迟监听模式另立工作包。

### 13.2 Tail

- `getTailSamples()` 用于报告和离线策略，不改变 Motiflow 现有 Stop/Pause 立即静音规则。
- 当前 `--offline --seconds N` 仍严格渲染请求长度，不因 tail 无限延长。
- 将来做导出时，对有限 tail 增加尾音区间；对 infinite tail 必须有用户长度或“静音检测 + 上限”，不能无限循环。

### 13.3 离线渲染

- 复用 core 调度、块拆分和 `Renderer`，但新建独立 offline 插件实例，不与实时实例并发存取 state。
- `setIoMode(kOffline)`、`ProcessSetup.kOffline`，不创建编辑器。
- 从保存事务取得的同一 state revision 恢复。
- 支持最后一个短块和 loop 区间；当前 offline 会遵循工程 loop 的行为保持不变。
- 离线失败要返回明确错误，不能回退成 `Unloaded` 后仍报告渲染成功。
- 不用实时墙钟等待驱动 offline；是否允许 prefetch 由插件接口决定。

## 14. 错误、状态与实时安全

### 14.1 状态模型

扩展 `SourceStatus`，至少区分：

```text
Loading / Ready / MissingPlugin / MissingState / Unsupported
MappingUnavailable / ProcessingError / Offline { reason }
```

`TrackStatus` 可展示厂商、插件名、版本、主输出格式、latency 和 CC 映射能力。创建期错误可以带字符串；音频期错误先用 `AtomicI32 + generation` 发布，UI 再格式化。

### 14.2 安全边界

- 主进程运行第三方代码，插件崩溃/死锁可能带走宿主；首版明确登记这一限制。
- 扫描进程隔离不等于运行期隔离；不能把扫描不崩溃写成“插件崩溃不影响工程”。
- `catch_unwind` 只防 Rust callback unwind，不处理访问冲突、C++ 异常或插件死锁。
- 运行期进程隔离需要共享内存音频、RT 同步、状态代理和 Windows 跨进程编辑器，单独立项。
- 第三方 `process()` 的内部行为不可控，Motiflow 只能承诺宿主封装无分配/无阻塞，并用目标插件实测补齐证据。

## 15. 分阶段实施

估时是 1 名熟悉 Rust/Windows 的开发者、已有可测试 VST3 乐器的前提；不含运行期进程隔离。

| 阶段 | 内容 | 估时 | 出口 |
|---|---|---:|---|
| V0 | 独立 VST3 spike：加载、stereo process、事件、CC mapping、state、专用 UI 线程与 HWND editor | 3～5 人日 | **进行中**：module/factory/component/controller/静音 process、Note/CC 事件注入、TestSynth 非零输出、state 往返已通过；完整 Kontakt 插件可加载并报告 4145 参数/16 单元/MIDI mapping，但无音色、编辑器受 `ni-platform.dll` 缺失阻塞；外壳 `createView` 仍崩。专用 UI 线程和 HWND editor 未做 |
| V1 | 时间线热更新、undo/redo 同步分类、旧表退休；音源不再随普通编辑重建 | 5～8 人日 | 音符/Clip/CC 编辑及其 undo/redo 不创建/销毁音源；现有 transport 回归不退化 |
| V2 | `motiflow-vst3` 产品封装、`Source::Vst3`、ProcessContext、清音和运行期错误 | 5～8 人日 | CLI/测试工程可分配 VST3，实时演奏和回放正确；短块/循环/停止通过 |
| V3 | 独立扫描进程、插件登记、浏览器分组、分配和缺失状态 | 3～5 人日 | 扫描失败不拖崩主程序；用户无需手改 JSON 即可挂插件 |
| V4 | sidecar state、保存/另存为、dirty/revision、原生编辑器和结构重建状态恢复 | 5～8 人日 | 改预设 → 保存 → 退出 → 重开可恢复；编辑器与 DPI 生命周期通过 |
| V5 | PDC、offline、设备重建、压力和兼容性加固 | 5～8 人日 | 非零延迟插件对齐；offline/实时语义一致；设备/循环/关窗无挂音 |
| V6 | Kontakt VST3 实机验收与发布文档 | 2～4 人日 | 第 16 节 Kontakt 矩阵全部有真实证据 |
| **合计** | | **28～46 人日** | 约 6～9 周；插件兼容问题另计 |

V3 可在 V0 的扫描接口稳定后与 V1/V2 部分并行。V4 完成前只能叫实验功能；V5/V6 完成前不能宣称“Kontakt 已可用于发布”。

## 16. 验证与验收矩阵

### 16.1 前置改造回归

- 普通音符、Clip、CC、弯音编辑不重建音源。
- 上述编辑的 undo/redo 不重建音源。
- 播放中换时间表不漏音、不聚发、不留旧 Note On。
- 现有 loop 热改、seek、stop 位置、暂停 release 切断、切监听轨、饱和队列清音测试继续通过。
- 旧时间表和大 buffer 只在非音频线程释放。

### 16.2 VST3 自动化与测试插件

需要两个确定性夹具：

1. 已知可用的 VST3 乐器，验证真实 SDK 兼容。
2. 自制/可控探针插件，能记录事件 offset、参数队列、ProcessContext，并可配置固定 latency/tail；不能只用无声 mock 证明混音正确。

覆盖：

- 44.1/48/96 kHz，64/128/512 等设备缓冲经现有 512 块拆分后均正确。
- process 块长为 512、非 2 的幂短块以及 1 帧。
- Note On/Off、同音重叠、同 Tick 重触发、力度 1/127。
- CC64/CC1/CC11、完整 14-bit 弯音、chase、未映射 CC。
- 参数点顺序、跳变、块首隐式值和同 offset 冲突。
- tempo/meter 变化、loop context、seek 后 project/continuous sample 计数。
- Stop/Pause/Loop/Seek/换设备/关窗的静音与旧尾音隔离。
- 非零 latency 的多轨样本对齐及 latency 运行期变化。
- state 二进制 roundtrip、插件升级失败、缺 plugin/state、Save As。
- editor 开关/重开/resize/100%/150%/200% DPI/跨屏/主程序退出。
- 扫描 helper 超时、崩溃、Unicode 路径、重复 class ID、损坏 bundle。
- offline 与 realtime 对同一确定性夹具输出一致；非确定性乐器不强行做逐样本相等。

### 16.3 Kontakt VST3 实机矩阵

以下均是待实测项，不是本方案预设的 Kontakt 技术事实：

- 实际安装的 Kontakt 版本、VST3 bundle 路径、x64 class ID。
- 主输出 bus、aux bus 数量与 arrangement；首版只验证主 stereo。
- `kSample32`、sample rate、1～512 帧短块。
- `IMidiMapping` 对 CC64/CC1/CC11/Bend 的实际映射和可听结果。
- latency、tail 及其运行期通知。
- 原生 editor HWND、resize、DPI、OLE 拖放和专用 UI 线程兼容性。
- 载入一个实际音色库，实时演奏 → 录音 → 停止 → 回放。
- 修改预设/参数 → 保存 → 关进程 → 重开，声音和设置恢复。
- seek、连续 loop、切监听轨、换音源、换输出、关窗无挂音。
- offline 渲染有非零输出且事件位置正确。
- 至少一个 Kontakt + 现有 SFZ 混合工程，再做四轨目标压力场景；记录真实 CPU、内存、加载时间和输出设备。
- 缺插件或缺音色库时工程可编辑，错误不被“打开成功”覆盖。

真实 Kontakt 未安装/未授权时，对应项保持阻塞，不能用其它插件的结果代替。

### 16.4 每个实施阶段的通用门禁

- `cargo fmt --all`；
- `cargo test --workspace`；
- `cargo test --workspace --features vst3`（功能引入后）；
- `cargo test -p motiflow-app --test architecture`；
- `cargo clippy --workspace --all-targets` 不增加新警告；
- 音频改动跑 offline，真实设备路径另行记录；
- 不用“能编译”“扫描到 DLL”或“编辑器能开”代替“音频与状态闭环通过”。

## 17. 实施时的文档与依赖同步

真正开始实施时同步修改：

- `AGENTS.md`：把“不做 VST3”改为“当前主线不做，VST3 仅走可选模块”；补 `motiflow-vst3` 依赖白名单、VST3 UI 线程和 RT 生命周期规则。
- `README.md`：只在功能真实落地后修改能力说明和构建 feature；链接本方案。
- `docs/MVP_PLAN.md` / `docs/EXECUTION_PLAN.md`：保留当前发布线的非目标，并链接后续模块，不能倒改历史验收口径。
- `docs/EXPRESSION_PLAN.md`：补充 CC/Bend 到 VST3 经 `IMidiMapping` 转换的边界，不把 M5 的“不做 VST3”改写成已交付。
- `devlog.md`：按实际实施和验证追加，不写计划性“完成”。

## 18. 主要风险与决策边界

| 风险 | 应对 |
|---|---|
| 普通编辑导致 Kontakt 反复重载 | V1 是硬前置，不完成就不集成 VST3 |
| 专用 VST3 UI 线程与某插件不兼容 | V0 先验证 Kontakt；失败则调整线程方案，不进入主工程 |
| CC 没有映射 | 明示未映射；不伪造 MIDI 输入通路 |
| 插件处理崩溃/死锁 | 首版登记进程内限制；扫描隔离；运行期隔离另行立项 |
| state 大且保存昂贵 | sidecar + revision + 非 UI 写盘；不进 undo 深拷贝 |
| 插件升级破坏 state | class ID 解析、保留旧 blob、明确错误，不自动清空 |
| 非零 latency 多轨错位 | V5 PDC 是发布阻塞项 |
| `setProcessing/reset` 行为差异 | 短块与清音实测；宿主安全门兜底；不兼容插件明确列出 |
| 原生编辑器与 eframe 抢消息/焦点 | 独立线程和顶层 HWND；不共用主线程消息泵 |
| 绑定或许可变化 | 锁定 `vst3` 精确版本；审查生成绑定来源；SDK 只用 3.8+ 并保留许可 |
| 把测试乐器通过当成 Kontakt 通过 | V6 独立验收，不用替代证据 |

## 19. 参考资料

### Steinberg 官方

- [VST3 Licensing](https://steinbergmedia.github.io/vst3_dev_portal/pages/VST+3+Licensing/Index.html)
- [Host Requirements](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/Host+Requirements/Index.html)
- [Audio Processor Call Sequence](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/Workflow+Diagrams/Audio+Processor+Call+Sequence.html)
- [Edit Controller Call Sequence](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/Workflow+Diagrams/Edit+Controller+Call+Sequence.html)
- [Bus Arrangement Setting Sequence](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/Workflow+Diagrams/Bus+Arrangement+Setting+Sequence.html)
- [MIDI 与 VST3 映射](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/About+MIDI/Index.html)
- [ProcessSetup](https://steinbergmedia.github.io/vst3_doc/vstinterfaces/structSteinberg_1_1Vst_1_1ProcessSetup.html)
- [VST3 Event](https://steinbergmedia.github.io/vst3_doc/vstinterfaces/structSteinberg_1_1Vst_1_1Event.html)
- [IPlugViewContentScaleSupport](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/Change+History/3.6.6/IPlugViewContentScaleSupport.html)
- [Hosting FAQ](https://steinbergmedia.github.io/vst3_dev_portal/pages/FAQ/Hosting.html)

### Rust 生态

- [`vst3` 0.3.0](https://crates.io/crates/vst3) / [文档](https://docs.rs/vst3/0.3.0/vst3/) / [coupler-rs/vst3-rs](https://github.com/coupler-rs/vst3-rs)
- [`vst3-host`](https://github.com/HelgeSverre/rust-vst3-host)：只作架构参考，采用前需重新审计其实时与 Windows 限制
- [`vst3-sys`](https://github.com/RustAudio/vst3-sys)：不采用
- [Steinberg VST3 SDK](https://github.com/steinbergmedia/vst3sdk)

---

本次新增设计文档和独立探针 `spikes/vst3-probe/`；没有修改 Motiflow 产品代码，没有运行主工作区构建/测试。探针已完成 Kontakt 外壳与完整 `.vst3plugin` 的加载、Note/CC 事件注入、4145 参数/16 单元/MIDI mapping 和 state 往返检查；TestSynth 对照证明事件与音频输出链路可用。完整 Kontakt 仍因未加载音色而没有音频，编辑器受 `ni-platform.dll` 缺失阻塞，必须在 V0/V6 用正常安装的 Kontakt 8 和真实音色重新验收。
