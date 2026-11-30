# Motiflow

> 2026-11 改名：原 `arranger` → `Motiflow`，工程扩展名 `motiflow` → `mtfl`。旧 `.arranger` / 旧 `.motiflow`（含旧 JSON）工程可打开，保存时会转成新的 `.mtfl` 单文件格式并保留原文件；`%APPDATA%/arranger` 配置会自动兼容/迁移。

能跑回放的 MIDI 编曲工作台。

**当前状态：0.1.0 预览版。** 核心编辑、播放、sfizz 音源、WAV/MP3/MIDI 导出和 VST3
宿主已可用；公开发布前的提交、打包与仓库配置仍在收口。
`design/autodemo.html` 的视觉稿已经用 egui 重画了一版：菜单栏、工具栏、浏览器、
编排区、检查器、钢琴卷帘、88 键键盘、状态栏。主界面的播放/暂停/停止/回开头/
跳结尾/循环/节拍器已经接真实音频引擎；播放头由音频线程拥有，UI 只读原子量。
剩下的「做成一首完整的歌还缺什么」见 [`docs/BASELINE_PLAN.md`](docs/BASELINE_PLAN.md)。

现在可以：

- 点虚拟键盘或接 MIDI 键盘实时发声；MIDI/鼠标按下的键会在 88 键上高亮，鼠标按住持续到松开；
- 电脑键盘演奏默认关闭；打开左下角“电脑键盘”开关后 `A/W/S/E/D/F/T/G/Y/H/U/J/K/O/L/P/;` 才发声，`Z/X` 或左下角 `−/+` 切八度；
- 接 `midir` 识别的 MIDI 键盘，在底部选择设备，实时监听当前选中轨；
- 选一轨按 `R` 录音：空白处新建 clip；播放头在 MIDI 片段内时把新音符/表情合并进同一片段，在音频片段内则补录对应范围；
- 标尺/卷帘时间轴：左键按下定位播放头、按住拖动**连续移动游标**；点轨道空白/片段/和弦**不定位**（只选中），避免编辑时游标乱跑；
- 两个面板的**主工作区**（编排区的段落/和弦/轨道池、卷帘的音符网格）里**中键拖动 = 横竖两向平移视口**，等于同时拽住两条滚动条；标尺、左侧键盘列、轨道表头、滚动条上不抢这个手势；
- 滚轮默认只**沿所在轴滚动**：标尺/卷帘时间轴上横向滚动，卷帘左侧键盘列上翻音域，编排区轨道区滚轨道；`Shift`+滚轮保持翻音域/滚轨道。**`Ctrl`+滚轮（或触控板捏合）才是缩放**：标尺/卷帘时间轴横向缩放（以指针位置为锚点），卷帘左侧键盘列纵向缩放（锚在指针那一行音高），轨道区/网格不缩放；
- 钢琴卷帘默认是**指针**：空白单击取消选中、拖空白框选（`Shift` 加选）、双击空白建一个吸附档长度的音符（拖右边缘改长）。顶栏「+」是**编排区和卷帘共用的创建模式开关**：打开后编排区空白单击加空白片段，卷帘里空白单击落音符、按住拖直接定长（`Shift`+拖仍框选），`Esc` 或再点「+」退出。已有音符可删/移/改长/力度/吸附/撤销；
- 卷帘底部表情车道：力度、延音 CC64、调制 CC1、表情 CC11、弯音；开关片可加/收车道、拖车道头底边改高度，空白拖动画笔、Shift+拖框选、双击事件点/力度柱输入精确值，`Delete` 删除选中事件，一次手势只占一层撤销；
- 编排区轨道下方的混音自动化：轨头 `A` 展开音量车道、`P` 展开声像车道；点空白加断点、拖断点改时间/值、双击删除，音量 10% / 声像 5% 量化，绝对小节位置，不随片段移动；有断点时播放由自动化接管，推子仍保存手动基准值；拖动/加/删断点走实时快照，不打断播放。卷帘里的 CC64/弯音由 sfizz 标准处理，CC11 由 sfizz 默认当 expression 音量，CC1 需要音源自己映射；轨道 A/P 是 post-fader 一定生效；
- 顶栏**磁铁只开关编辑吸附**，右侧 `1/16 / 1/8 / 1/4` 只切换网格；关闭后拖动保留精确位置。磁铁不会自动整理已有音符，已有选区按 `Q` 显式量化（不受吸附开关影响）；
- 卷帘里拖空白框选（`Shift` 加选；创建模式下是 `Shift`+拖、`Ctrl+Shift` 加选），`Ctrl+点击` 加减选；选中一批后拖任意一只整组一起动（整组共用一个位移，不会把和弦拖动压扁）；
- 选中的音符可 `Ctrl+C` 复制、`Ctrl+V` 粘到播放头（保持相对间距，吸附开启时对齐网格），`Delete` 一次删掉全部选中；编辑菜单里也有「复制音符/粘贴音符」；
- 卷帘顶部时间轴同样左键定位/拖动连动；时间轴上滚轮横向滚动、`Ctrl`+滚轮横向缩放；键盘列上滚轮翻音域、`Ctrl`+滚轮纵向缩放；左侧键列上下拖动换音域；
- 编排区空白拖动保留给编辑手势；卷帘主网格用于选择/框选或在创建模式下画音符，不抢作平移；
- 段落/和弦条：双击就地改名（原名全选，Enter 或点外面提交、Esc 取消），右键菜单重命名/删除，按住按小节拖动；拖动后段落长度自动重算、和弦不会压到邻居；
- 标尺下沿的循环括号可拖：两端把手改端点、中间整体平移，播放中改也立刻生效；
- 在编排区拖片段/改长、`Ctrl+C/V` 复制粘贴、右键菜单/`Delete` 删除、加轨；
- **片段边界就是播放边界**：拖短就只响前面那段，拖回来立刻恢复（数据一个 tick 都没删）；
  拖到同轨别的片段身上会被挡住——停在最后合法位置、描边变红、光标变禁止符号；
  粘贴和新建录音落点被占会直接拒绝并说明是哪一块；已有 MIDI/音频片段内则进入补录。卷帘里不发声的音符压到 40% 透明，
  标题报「N 个在片段外」；
- 文件菜单新建/打开/保存/另存为（`.mtfl` 单文件：工程 + MIDI + VST3 state，zip 容器），`Ctrl+N/O/S/Shift+S`；旧 `.motiflow` / `.arranger` 工程可直接打开，保存时转成新格式，不会原地改写旧文件；
- `Space` 播放/暂停；暂停会立即静音，不留 release 尾音；`Ctrl+Z/Y` 撤销/重做；
- 输出流运行中断会明确提示，并优先按名字恢复原设备、缺失时回退到可用输出；恢复后保持停止，不自动续播；
- MIDI 断连、换音色/结构重建和关窗会显式全局清音；该请求走独立原子标志，不会被饱和的普通 MIDI 队列挤掉；
- 切轨释放旧监听轨使用独立的按轨 128 键 Note Off 位图，普通事件队列塞满也不会丢松键；
- 大 SFZ 在专用后台 worker 加载，旧引擎的销毁也不阻塞 UI；加载时显示状态、合并连续编辑，完成后按最新播放/定位意图恢复；
- 播放菜单可开「录音后量化（吸附网格）」：录音预览和停止收尾都按吸附档位对齐。

拍号变化点已接 core、编辑事务、标尺 UI 和实时节拍器：拍距与小节重音都按当前位置的
`MeterMap` 计算，播放中换表、seek 和循环回跳会重新对齐；音符的 tick 调度不变。
速度点、卷帘音阶高亮、编排区多选/框选也都已接上。工程轨道树不做：编排区轨头 + 检查器已经覆盖选轨/换音源，
侧栏再列一份只是重复状态。

音源路线已从 Kontakt 改为 **sfizz + SFZ**。`motiflow-audio` 现在是多轨引擎：
core 工程模型 → 每轨 `SfizzSynth` → 512 frame 块调度 → 混音 → cpal。
**内置合成器已删除**：轨道没挂音源就不发声（`Instrument::Unloaded`，新轨道默认如此）。
音源要先导入：文件 → 导入音源…（登记路径并装到当前选中轨，不复制采样）；「导入音源目录…」
只递归建库、不替换当前音色。登记表在 `%APPDATA%/motiflow/instruments.json`；首次启动会自动登记项目内生成的
`assets/pads/warm_pad/`。headless demo 是 8 小节 4 轨：2 轨 Headroom Piano +
2 轨 warm_pad。
默认 SFZ 路径会从当前目录、exe 目录及其祖先依次解析；仅开发构建会再回退到
workspace 根，因此从 IDE 或 `target/debug` 直接启动也能找到音色。找不到 pad SFZ 时 Pad 就没有音源，
状态栏会提示去导入。UI demo 默认只给 Pad 挂 warm_pad，Drums/Bass/Lead 的内容需要先装音色才会发声；
headless 的四轨演示则全部有音源。轨道头的 `M`/`S` 已接实时引擎。

**力度分层是音色自己的事**：引擎把 MIDI 力度原样交给 sfizz，不做任何缩放；
`lovel/hivel` 由 SFZ 声明。项目自带的 `warm_pad` 是**单层** pad，只改音量；
做「pp→ff 音色变化」请用多层音色。例如 **Headroom Piano（Yamaha C3，5 层力度，
CC-BY 4.0，Bengt Nilsson / SFZ 转换 kinwie，约 150 MB）**：自行下载后放在任意本地
目录，用 文件 → 导入音源… 选 `Headroom Piano (NoFX).sfz` 即可；多层钢琴通常比内置
pad 安静，在浏览器里调该音源的增益即可（增益存在 `instruments.json`，不写工程）。

验收可复跑（会自己生成临时工程、调用产品导出、算完打印 PASS/FAIL）：

```bash
python tools/measure_velocity_layers.py                 # 默认读 vendor/pianos/headroom/，测 48/72/96/120
python tools/measure_velocity_layers.py --sfz "path/to/piano.sfz" --velocities 40,70,100,127
```

VST3 乐器走可选模块：图形界面下 cpal、SFZ、Kontakt 和所有 VST3 都跑在
`motiflow.exe --audio-host` 子进程里，主进程只做 UI/工程控制。Kontakt 崩溃只会终止
音频宿主，主界面存活并自动重启；详细协议与已知限制见
[`docs/VST3_HOST_PLAN.md`](docs/VST3_HOST_PLAN.md)。

**插件实例不随编辑销毁**：音符/片段/表情编辑走单轨时间线热更新；撤销/重做、加删轨、
重排、改工程长度走 `SyncProject`——音频流和未受影响的插件实例保持不动，只在交接的
一两毫秒里静音。换音源只换目标轨。插件状态**直接存在工程 `.mtfl` 里**
（`vst3/<track_uid>.state`）：Ctrl+S 从当前音频宿主抓 component state，和工程数据
写进同一个 zip，没有 `<工程>.motiflow-data/` sidecar；移动/改名工程只需管一个文件。
只有换设备/采样率/换源这种会销毁实例的内部重建，才把当前音色临时写进内存临时目录
交给新实例；打开工程时只从 bundle 恢复，不再回退旧 sidecar。状态带插件身份校验
（路径 hash + class ID + 版本）；插件不导出 state 时，该轨就没有可随工程恢复的
音色。删轨/换源后实例最多保留 4 个，undo 直接复用，不依赖插件能否导出 state；
VST3 UI 命令 10s 超时，宿主 60s 内崩两次会自动跳过插件状态。工程里保留了
`project_id`；检查器 VST3 轨会显示每轨“插件状态”。采样率切换会原位改 VST3/SFZ，
不销毁实例；Kontakt 不允许在活实例上改率，所以会走“保存 state → 关窗重启 →
恢复 state”的整引擎重建，期间播放头会短暂停顿，但音色会回来。
方案与实施记录见 [`docs/VST3_STATE_HOTSWAP_PLAN.md`](docs/VST3_STATE_HOTSWAP_PLAN.md)。

## 音频轨（录音 / 波形 / 混合播放 / 拖入）

主程序现在有**两种轨道**：MIDI 轨（SFZ/VST3 + 音符）和音频轨（采样片段）。
音频轨不挂音源，片段直接引用 WAV；和 MIDI 轨一起走同一个混音器、音量/声像/静音/
独奏/自动化、循环和离线渲染。

- **导入**：轨道菜单「添加音频轨」/「导入音频…」，或把音频文件直接拖到窗口里。
  WAV 直接进工程；MP3/FLAC/M4A/AAC/AIFF/OGG/CAF 在程序内解成 PCM24 WAV
  （纯 Rust，**不需要装 ffmpeg**）。已保存的工程会把素材复制到工程目录的 `audio/`，
  工程里存相对路径。
- **手动片段**：空白处**双击**直接加一小节空白片段；或点右侧编辑工具区（吸附前）的「+」进入**创建模式**，再在 MIDI 或音频轨空白处单击。落点都按鼠标位置（遵循当前吸附网格）。
  MIDI 片段没有音符，音频片段没有 WAV。同一个开关也管卷帘：创建模式下在卷帘空白处单击/拖动就是画音符
  （和编排区一样「创建与选择分开」），`Esc` 或再点「+」退出。指针模式下点轨道空白只取消选中，不建片段。
  空白区域默认无名称，只画正常片段框，可移动、裁剪、拆分和保存，不伪造内容或说明文字。
- **录音 / 补录**：选中音频轨（或先按 R 准备），按 R 开始/停止；右击轨头或打开检查器，
  从下拉菜单明确选择「麦克风 / 系统内录（WASAPI loopback）」。设置里的输入设备同样
  使用下拉选择，并提供 0/1/2 小节预备拍
  和 ±100ms 延迟补偿。预备拍只敲节拍器、不推进播放头，也不录进片段；录音期间显示
  红色区域和实时峰值历史，停止后作为一个可撤销片段落进工程。播放头位于已有片段内时
  改为同片段补录：只替换本次录制范围，保留前后采样与目标声道数，生成新 WAV、不覆盖
  原文件，整个补录一步撤销。预备拍中再按 R 直接取消，不会留下半段文件。
- **波形**：从源文件算真实峰值，每个像素列汇总该列覆盖的全部峰值桶，不抽查列首、
  不做自动正常化；裁剪后仍按源文件域取波形，不把采样横向拉伸。检查器「波形」
  提供每轨 ×1/2/4/8/16/32 视觉缩放（默认 ×1，仅影响显示，片段右下角标倍率）。
  新音频轨与主输出默认 0 dB，单声道素材在中央声像左右等幅，不额外衰减 3 dB。
- **编辑**：拖中间移动、拖两端裁剪（左裁剪改源起点）、`Ctrl+E` 拆分、复制/粘贴/
  再制、`Ctrl+Z` 撤销；检查器里可调片段增益和淡入/淡出。
- **播放**：音频按秒钉在时间轴上，改 BPM 只改变它占的 tick 长度，不拉伸采样；
  循环、seek、离线渲染和主输出限幅都走同一条路径。
- **导出**：文件 →「导出音频…」，面板里从上到下就是四个决定：
  - 源：主输出 / 分轨（`00_Mix.wav` + 每轨 `NN_轨名.wav`，预主总线）；
  - 范围：整首 / 循环区 / **选中片段**，外加收尾余量；
  - 格式：WAV（16/24/32f）/ MP3（320k；编码器是纯 Rust 依赖，编在程序里，
    不调用外部工具，也不链接 LAME 这类原生库）；
  - 输出：文件名 + 目录直接填，点「导出」就开始，不弹另存为；目标已存在时
    弹一次「取消 / 另存为 -001 / 覆盖」确认；
  采样率 44.1/48/96 kHz；这些选项会记住，下次打开还原。
  导出在后台线程渲染，状态栏显示进度和「取消」；先写 `<目标>.part`，成功后才替换，
  取消/失败不会损坏已有文件。主输出增益与限幅沿用播放设置，所以导出就是听到的混音。
  命令行同一套代码：`--render out.wav`、`--render-stems <dir>`、`--export-midi out.mid`。

已知边界（v1 刻意没做）：

- 补录是当前片段内的覆盖式范围替换，不是多 take 分层/comping；没有交叉淡化/
  自动淡化，不做时间拉伸或变调；
- 录音单段上限 10 分钟；桌面端和 `motiflow-record` 共用同一套采集
  (`capture::record`) 和同一个 PCM24 WAV 写盘函数；采集在内存完成、停止后统一写盘；
- 音频片段增删/裁剪后走整引擎重建（会有一小段加载间隙），MIDI 音符编辑仍热更新；
- 分轨固定 WAV；分轨每轨重建一次离线会话（Kontakt 级音源会重复加载，属已知优化项）；
- 不提供 FLAC 导出（纯 Rust 编码器 flacenc 在「最后一块变短」时写出的流我们自己
  的解码器读不回来，不能拿它出厂）；FLAC **导入**照常支持；
- 导入不支持 WMA/Opus/AC3 这类冷门格式（symphonia 不解，也不再调 ffmpeg）；
- MIDI 导出写 type 1（速度/拍号/段落/和弦标记、CC/弯音），但注释层（1.3）还没做，
  注释暂时不会出现在 markers 里；音频轨整条跳过并在导出后报告。

`motiflow-record` 这个独立验证工具仍然保留，用来单独测麦克风/内录链路：

```bash
cargo run -p motiflow-record -- --seconds 8                 # 麦克风 → take-<时间>.wav
cargo run -p motiflow-record -- --seconds 8 --loopback      # 内录系统正在播放的声音
cargo run -p motiflow-record -- --list-inputs
```

- 麦克风走 cpal，内录走 **WASAPI loopback**（默认输出设备，不需要「立体声混音」）。
- xrun 只提示不中断；录音期间没有音频回调分配/加锁。
- 工程里的音频统一为 PCM WAV；新录音写单声道 PCM24，补录和导入保留目标/原声道数。
- **识别实验（YIN 转录）已移除**：对真实素材效果不达标，不再保留。

当前验证环境是 Windows 10/11 x64 + Rust 1.96；打包脚本另需 Python 3。

```
cargo run -p motiflow-app                          # 开窗口，看 UI demo
cargo run -p motiflow-app -- --list-devices        # 选输出设备（默认可能是 HDMI）
cargo run -p motiflow-app -- --headless --device 1 --seconds 5
cargo run -p motiflow-app -- --offline --seconds 2 # 不开声卡，渲染并报告 peak/rms
cargo run -p motiflow-app -- --mcp-stdio song.mtfl # 启动 MCP stdio 服务（读取 + 首批写入）
cargo run -p motiflow-app -- --render out.wav      # 导出 WAV（可加工程路径、--render-bits/--render-range/--render-tail）
cargo run -p motiflow-app -- --render-stems stems/ # 分轨导出：00_Mix.wav + 每轨一个文件
cargo run -p motiflow-app -- --export-midi out.mid # 导出 MIDI（type 1，含段落/和弦标记）
cargo test --workspace                             # 全量单元、集成、架构与文档测试
cargo build -p motiflow-app --no-default-features   # 无界面构建：CLI/MCP/headless/--audio-host
```

`--no-default-features` 关掉的是 `gui` feature：`motiflow-ui` / `eframe` / `egui` / `rfd` /
`winit` 都不在依赖树里，只剩 CLI、MCP stdio、`--audio-host` 和 `--offline`/`--headless`
音频链路；这种构建不带参数启动会明确报「这个构建没有图形界面」而不是静默退出。
默认构建仍是 `default = ["vst3", "gui"]`，双击 exe 有窗口。

`--headless` 会真正打开声卡；`--offline` 适合 CI/排查设备问题。没有
`vendor/pianos/headroom/` 时，headless 的两条 SFZ 轨会标成离线，内置轨仍能跑。
UI 的 pad 音色在仓库内，不依赖 Headroom。

### Windows 便携版

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package-portable.ps1
```

产出 `dist\motiflow-<版本>-win64-portable\` 和同名 zip：解压双击 `motiflow.exe` 就能用，
不用安装、不写注册表。包里带 `sfizz.dll`、随包音色 `assets\` 和默认工程目录 `projects\`；
exe 是静态 CRT 构建，目标机器不需要另装 VC 运行时。细节（含 `-DynamicCrt` /
`-IncludePianos` 两个开关和验证步骤）见 [`docs/PORTABLE.md`](docs/PORTABLE.md)。

### MCP stdio 服务（P0 + P1 核心写入）

`motiflow --mcp-stdio [工程.mtfl]` 在不打开 GUI、不初始化声卡的情况下提供 MCP stdio
服务；省略工程路径时读取一个未命名的空工程。读取工具为 `project_get`、
`arrangement_get`、`clip_get`、`instruments_list` 和 `project_check`。位置支持
1-based 的 `bar.beat.tick` 或 `{"tick":...}`；`clip_get` 默认每页 512 只音符，最多 4096，
游标必须原样传回。业务协议为 `motiflow/1`，可省略 `protocol`，不支持的版本会返回
`unsupported_protocol` 而不是字段错误。`project_check` 省略 `range` 时检查全部片段，
包括因工程缩短而完全落在工程边界外的内容；传入 `range` 时才按范围裁剪。
`arrangement_get` 将同片段的逐音符 warning 聚合为带 `count` 的摘要，详细定位仍由
`project_check` 提供。

P1 核心写入已开放：`clip_create` 一次创建片段与音符；`clip_write` 整块重写并显式选择
`performance:"keep"|"clear"`；`clip_update` 改名、移动、改长和跨同类型轨。写工具都支持
`dry_run`、带标签的一层撤销和结构化 report；dry-run 对已有对象返回真实局部 revision，
新建/预览产生的局部 token 为 `null`，不会发放预览内容的新 token。`clip_write` 拒绝音频
内容写入、越界音符与隐式改长；普通内容替换的底层入口也不再接收 length。ClipId 持久单调，
删除和撤销后不复用。`clip_update` 保留 ClipId、notes 和 performance；摆放/跨轨必须同时带
`if_rev` 与 `if_placement_rev`，重叠、类型错误和工程越界整批拒绝，不会隐式延长工程。真实
音频纯移动保留源帧并按新位置速度重算 tick 长度；显式改长固定 source_frame、调整右缘源
窗口，超出素材末尾会拒绝而不是静默夹取。缩短 MIDI 片段时，API 拒绝把已有音符截出边界，
领域层仍保留非破坏数据语义。

`track_add` 创建 MIDI/音频轨并返回新 `track_id`（空工程建片段前的第一步）；MIDI 轨可选
`instrument_id`（只能取 `instruments_list` 的返回值），音频轨必须省略。本机音色可以直接导入：
`instrument_add` 登记 `.sfz`/`.vst3` 路径并返回 `instrument_id`，路径必须真实存在，重复导入幂等；
它写的是本机登记表，不改工程、不推进 rev。`track_update`
一次命令合并改名、静音、独奏、录音准备、音量（0..1）、声像（-1..1）、颜色和换音源，
至少提供一个字段，越界拒绝不夹取。`track_delete` 删除整条轨道连同片段，`clip_delete`
删除片段；两者是破坏性操作，必须带当前 `if_rev`。`track_reorder`
按稳定 `track_id` 移到显式零基 `to_index`，越界不夹取；`notes_add` 批量
追加音符并返回新 `note_ref`；`notes_update/delete` 支持 `all`、`refs` 和 `filter` 三种
互斥 selection。`note_ref` 绑定当前 `content_rev`，过期或伪造引用会得到 `stale_ref`；多选
`offset/pitch` 被拒绝，避免压平重叠或和弦。`project_save` 是显式副作用：不占撤销、不改
rev，先写 `.mtfl` 再重读比对，`verified:true` 才算完成；省略 `path` 时保存当前工程，未
命名工程必须给路径，另存到已有文件默认拒绝覆盖。保存会复用现有音频素材相对路径和 VST3
state 容器规则。

`project_open` 在同一 server 进程内切换到另一个 `.mtfl` 工程：当前工程有未保存修改时
返回 `project.unsaved` 拒绝，只有显式 `discard_changes:true` 才放弃；切换后旧 rev、
`note_ref` 与撤销栈全部作废，需要重新 `project_get` 再操作。

工具的 text 块在摘要后携带完整 JSON 载荷（超过 16 KB 截断并提示缩小查询范围），
因为部分 MCP 客户端只把 text 块交给模型、丢弃 structuredContent；track_id、clip_id、
note_ref 这类链式调用必需的数据不能只放在结构化字段里。

**stdout 只承载 MCP JSON-RPC 帧**，诊断只写 stderr；客户端应直接启动编译后的
`motiflow`/`motiflow.exe`，不要把交互式 shell 命令包在协议入口外面。P1 仍是单命令模式：
`batch`/idempotency、run 回退、渲染反馈、GUI attach 和时间轴/标记工具属于 P2 及后续阶段；
完整设计见 [`docs/MCP_PLAN.md`](docs/MCP_PLAN.md)。

> 输出设备兼容性以实测为准：验收时用的两种 Windows 输出设备（HDMI 与虚拟/板载声卡）都能
> 打开并播放；采样率覆盖 48 kHz（其中 HDMI 另测了 96 kHz）。实机听音仍需确认当前输出
> 设备的通道与音量。

开发文档：

- [MVP 方案](docs/MVP_PLAN.md)
- [基础功能补齐方案](docs/BASELINE_PLAN.md)
- [E0–E7 执行计划](docs/EXECUTION_PLAN.md)
- [表情功能补全方案（M5）](docs/EXPRESSION_PLAN.md)
- [音频轨设计稿（录音/波形/混合播放/拖入）](docs/AUDIO_TRACK_DESIGN.md)
- [操作演示原型（HTML，53 步；音频轨从第 47 步起）](design/autodemo.html)
- [音频轨演示：录音 / 波形 / 混合播放 / 拖入（第 47 步）](design/autodemo.html?step=47)
- [Windows 便携版打包](docs/PORTABLE.md)
- [缺口清单（P0/P1/P2，带证据与关掉标准）](docs/GAPS.md)
- [开发规范](AGENTS.md)

## License

MIT，见仓库根目录的 [`LICENSE`](LICENSE)。vendored 源码、依赖与音频素材的许可见
[`THIRD-PARTY.md`](THIRD-PARTY.md)。

## UI demo 的边界

- **字体**：直接读 Windows 的 Segoe UI / 微软雅黑 / Consolas，缺字体时回退 egui 内置。
  这是目前最接近浏览器观感的一步；中文小字号不再靠系统兜底。
- **自绘**：几乎不用 egui 现成控件。按钮、字段、滑杆、滚动条、轨道、片段、卷帘
  全部是 `Painter` 画出来的，颜色/尺寸逐条对应 `design/autodemo.html` 的 CSS 变量。
- **没有 shader**：渐变用 `Mesh`，发光/阴影用 `epaint::RectShape::with_blur_width`，
  这套界面够用。真要抠高斯模糊再加。
- **目标不是像素 1:1**：浏览器和 egui 的字形、行高、抗锯齿不同，追求像素级会陷进
  永远调不完的字距。目标是「同款」：远看和 `design/autodemo.html` 一致，近看能认出是 egui 的实现。
- **已接**：卷帘音阶高亮、编排区 Ctrl/Shift 多选与 Shift+拖框选、实时节拍器完整拍号表；
  剩下的按 [`docs/BASELINE_PLAN.md`](docs/BASELINE_PLAN.md) 排期。

## 分层

| crate | 职责 | 硬约束 |
|---|---|---|
| `motiflow-core` | 时间模型、乐理、工程数据 | **零第三方依赖**、不碰 IO、不知道采样率存在 |
| `motiflow-sfizz` | sfizz C API 包装（SFZ 采样器） | 不碰 UI/音频设备，只负责加载/MIDI/渲染 |
| `motiflow-audio` | cpal 输出、块调度、多轨 sfizz/混音、离线渲染 | 唯一允许知道「采样率」和「秒」的地方 |
| `motiflow-workspace` | 编辑事务与 `Session`、`.mtfl` 工程文件、音频控制/后台加载、MIDI 输入、音源库与设置、Agent API、`project_metrics` | 不许依赖 `eframe`/`egui`/`rfd`/`rmcp`/`tokio`；不碰音频线程内部状态 |
| `motiflow-ui` | 全部 eframe/egui 自绘界面（菜单/控件/主题、编排区/卷帘/车道、弹层、测试台）和系统原生文件对话框 | 公开入口只有 `App`（`new`/`open_project`/`eframe::App`）；只经 workspace 的公开 API 读写工程 |
| `motiflow-app` | 二进制：CLI、GUI 组装、MCP stdio 传输、`--audio-host` 子进程、console/logging | 不画界面（`Painter` 只在 ui crate）；不碰音频线程内部状态，只发无锁事件/读原子量 |
| `motiflow-record` | 录音验证工具：麦克风/系统内录 → wav | 不碰工程；只写音频文件 |

依赖方向单向：`motiflow-app` → `motiflow-ui` → `motiflow-workspace` → `motiflow-audio` / `motiflow-core`；
反向依赖由 `crates/motiflow-app/tests/architecture.rs`（扫描三个 crate）拦住。

## UI 选型：egui

判据不是「哪个库最流行」，而是**这个应用的重心**：编曲工作台 90% 的像素是自绘的
（钢琴卷帘、时间轴、电平表、将来的波形），标准控件只有工具栏那几个。所以要看的是
「canvas 好不好画」，而不是「控件全不全」。

| 库 | 版本 | 下载量 | 为什么不选 |
|---|---|---|---|
| **egui / eframe** | 0.37 | **28.9M** | ✅ immediate mode 天然匹配拖拽类交互；`Painter` 直接当 canvas |
| iced | 0.14 | 3.1M | retained + Elm，拖一个音符要过几十条 Message，中间态没处放；且 2025-12 后未更新 |
| slint | 1.18 | 2.25M | 声明式 DSL，循环画几千个矩形是逆着范式走；GPL/商业双许可 |
| gpui | 0.2 | 410K | API 未稳定、几乎无文档，踩坑只能读 Zed 源码 |
| vizia | 0.4 | **6.9K** | **专为音频插件设计，但生态已停摆——越垂直越容易死** |
| floem / freya / makepad | — | <50K | 量级太小，floem 已停更 |

上面这套选型和自绘约定都落在 `motiflow-ui`：`eframe`/`egui`/`rfd` 只在这个 crate
（二进制只有 `gui` feature 的组装会碰到 `eframe`），`motiflow-workspace` 和
`--no-default-features` 构建都不带这些依赖。

### 实测：能扛多少音符

在 2560×1600 窗口、视口内全部可见的条件下（这是 M1 spike 的实测数据；旧的 `--stress N`
入口已经随 UI demo 替换掉了，数据本身仍然成立）：

| 视口内音符 | UI 构建 | FPS | 帧时间 |
|---|---|---|---|
| 20 | 0.41 ms | 62.1 | 16.1 ms |
| 5,000 | 0.56 ms | 59.9 | 16.7 ms |
| 20,000 | 1.03 ms | 37.2 | 26.9 ms |
| 50,000 | 1.97 ms | 12.7 | 78.7 ms |

**关键结论：瓶颈不在绘制代码，在 egui 的 tessellation。**
5 万个音符时自己的 UI 构建只花 1.97 ms，但帧时间 78.7 ms——差值 ~76 ms 全花在
egui 把 `Shape` 转成三角形网格的阶段（发生在 `ui()` 返回之后，所以不在上表计时里）。

实用含义：
- 视口内 **5000 个音符以内稳定 60fps**，而一屏能看清的音符实际不超过 1000~3000
  → **完全够用**
- 但别做「全曲缩略图一次画几万个音符」，那会掉到 30fps 以下
- 真需要时的优化顺序：① 静态音符烘焙成 `Mesh` 缓存复用 ② 关 tessellation 的抗锯齿
  ③ 自己包一层 wgpu 直绘

## 已经踩过的坑（都留了回归测试或注释）

| 坑 | 症状 | 修法 |
|---|---|---|
| 回绕时用回绕后的 `tick_pos` 当扫描基准 | 每圈开头少一拍声音 | 基准必须是 `loop_start` |
| 事件游标写死成 0 | 循环不从 0 开始时，区间外的音符被误触发 | 游标用 `partition_point(loop_start)` |
| 测试 SFZ 只有一个 `key=60`，却发 note 69 | 渲染结果 peak=0，误以为引擎坏了 | 测试音符必须落在 `key/lokey/hikey` 范围内 |
| **egui 0.37 API 大改** | 照旧教程写 `App::update(ctx, frame)` 直接编译失败 | 改成 `App::ui(&mut Ui, frame)`；`TopBottomPanel`/`SidePanel` 合并为 `Panel`；panel 的 `show()` 接 `&mut Ui` 而非 `&Context` |
| 以为中文字体要手动加载 | 白写一套字体加载代码，还会污染西文/图标字形 | 0.37 起 eframe 的 `system_fonts`（默认开启）自动从系统找字，**什么都不用做** |
| cpal 0.18 改了 API | `config` 按值传、错误统一成 `cpal::Error`、`SampleRate` 就是 `u32` | 见 `engine.rs` |
| `write!(f, ...)` 里 Formatter 名 `f` 被模式绑定的 `f` 遮蔽 | 编译报「cannot write into &SampleFormat」 | 绑定改名 |

## 下一步

详细计划见 [`docs/MVP_PLAN.md`](docs/MVP_PLAN.md)，正在执行的补齐方案见
[`docs/BASELINE_PLAN.md`](docs/BASELINE_PLAN.md)，阶段进度见
[`docs/EXECUTION_PLAN.md`](docs/EXECUTION_PLAN.md)。验收记录保存在本地，不随仓库分发。

- **M1 剩余**：无（速度点与拍号变化点均已接音频，块边界安全换表）。
- **M2**：已完成（真实 MIDI 键盘 4 小节录音验收、录音量化、卷帘框选/复制粘贴、轨道改名/删除）。
- **M3 剩余**：无（采样率、MIDI 输入、浏览器搜索/拖拽分配、调性音阶高亮都已接）。
- **M4** 已完成 4 轨压力、输出恢复、可靠清音、切轨饱和保护和大 SFZ 后台加载；
  自评确认 MIDI 与已测操作无爆音/挂音。性能采集按验收决定延后，详见本地验收记录（不随仓库分发）。
- **导出**：已完成（整首/循环区/选中片段；PCM16/24/32f WAV 与 320k MP3；
  单文件与分轨；MIDI type 1 含标记；后台进度与取消）。不依赖 ffmpeg，MP3 由程序内的
  纯 Rust 编码器完成，见 `docs/GAPS.md`。
- **M5a/M5b/X4**：已完成（力度 / CC64 / CC1 / CC11 / 14-bit 弯音进工程、录音、调度和车道 UI；
  轨道音量/声像自动化进编排区车道、音频求值、存盘与撤销），见 `docs/EXPRESSION_PLAN.md`。
- **基础功能补齐**：P0/A/B/C/P1/P2/P3/P4/P5 已完成（文档校准、跨帧引用 ID 化、`Session` + `ChangeSet`、
  手势事务与引擎/写入收口、工程长度非破坏编辑、片段边界=播放边界与同轨禁止重叠、
  拆分片段/跨轨拖动/轨道排序、卷帘试听/全选/量化选区、浏览器搜索与拖拽分配/采样率/节拍器音量）；
  P6 速度点、拍号 core/edit、标尺 UI、实时节拍器与 E4 集成验收已完成。附录 D 是阶段进度表，
`docs/EXECUTION_PLAN.md` 记录 E0–E7 执行清单；E5 自评保存在本地，不随仓库分发；当前代码状态以测试和
当前工作树为准。

音源主线是 sfizz + SFZ；VST3 作为可选插件格式已经支持，Kontakt 等第三方插件需用户自行安装并遵守其授权。
SoundFont 不作为主线；内置合成器已删除，没有挂音源的轨道不发声（`Instrument::Unloaded`）。
