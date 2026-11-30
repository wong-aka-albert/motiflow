# Motiflow

**A MIDI arrangement workstation with an agent-friendly MCP server, written in Rust.**

Motiflow 是一个面向编曲和 MIDI 制作的桌面工作台：时间线编排、钢琴卷帘、SFZ/VST3 音源、录音、混音自动化和 WAV/MP3/MIDI 导出。它同时提供一个通过 stdio 工作的 MCP 服务，让编码助手可以直接读取和修改工程。

[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Status: preview](https://img.shields.io/badge/status-0.1.0%20preview-orange)](#status)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-lightgrey)](#quick-start)

![Motiflow main window](docs/images/main-window.png)

*Air on the G String 弦乐四重奏编配：编排区、段落轨、钢琴卷帘和乐器浏览器。*

## Features

- **编排区**：多轨时间线、片段移动/裁剪/拆分、循环区、速度点、拍号和调性；段落和和弦标记用于组织整首曲子。
- **钢琴卷帘**：音符选择/框选、拖动、改长、力度、量化、复制粘贴、撤销/重做；力度、延音、调制、表情和弯音车道。
- **音源**：SFZ 通过 sfizz 加载；VST3 乐器作为可选模块运行在独立音频宿主中。没有内置合成器，轨道需要先挂音源才会发声。
- **录音**：MIDI 键盘录音、麦克风和系统内录（WASAPI loopback）、预备拍、录音后量化；音频轨支持波形显示、裁剪、增益和淡入淡出。
- **混音**：每轨音量/声像/静音/独奏，主总线限幅，轨道音量与声像自动化。
- **导出**：整首/循环区/选中片段的 WAV（16/24/32f）和 320 kbps MP3，分轨 WAV，以及带速度、拍号、段落和和弦标记的 MIDI type 1。导出在后台线程运行，不依赖 ffmpeg。
- **MCP**：`motiflow --mcp-stdio` 启动无 GUI 服务；支持工程、编排、片段、轨道、音符的读取和写入，写入支持 `dry_run`、带标签的撤销和结构化错误。
- **无界面构建**：关闭 `gui` feature 后只保留 CLI、MCP、headless/offline 渲染和音频宿主。

## Quick start

当前主要验证环境是 **Windows 10/11 x64**、Rust 1.96+、MSVC 工具链。

```bash
git clone https://github.com/wong-aka-albert/motiflow.git
cd motiflow

# 开发构建（默认开启 GUI 和 VST3）
cargo run -p motiflow-app

# 发布构建
cargo build --release -p motiflow-app
# 产物：target\release\motiflow.exe

# 不开声卡，检查音频链路
cargo run -p motiflow-app -- --offline --seconds 2

# 无界面/MCP 构建：不编译 egui/eframe/rfd
cargo build -p motiflow-app --no-default-features
```

开发构建会从仓库里的 `vendor/sfizz/bin/sfizz.dll` 加载 SFZ 引擎。发布构建或单独移动 exe 时，把 `sfizz.dll` 放到 exe 同目录，或设置 `MOTIFLOW_SFIZZ_DLL`。

```powershell
# Windows 便携包：exe + sfizz.dll + 内置音色 + projects + 许可
powershell -ExecutionPolicy Bypass -File scripts\package-portable.ps1
```

便携包不需要安装，不写注册表，使用静态 CRT。细节见 [docs/PORTABLE.md](docs/PORTABLE.md)。

## MCP server

MCP 服务不打开 GUI、不初始化声卡，stdout 只承载 JSON-RPC 帧，诊断信息写 stderr。工程路径**不必写死在客户端配置里**：不传工程路径时服务以未命名空工程启动，模型可以在工具参数里指定路径。

```bash
# 空白工程启动；模型之后用 project_open / project_save 指定工程路径
motiflow --mcp-stdio

# 也可以固定从一个现有工程启动
motiflow --mcp-stdio "C:/path/to/song.mtfl"
```

客户端配置：

```json
{
  "mcpServers": {
    "motiflow": {
      "command": "C:/path/to/motiflow.exe",
      "args": ["--mcp-stdio"]
    }
  }
}
```

模型可以：

- 用 `project_open` 打开任意 `.mtfl`（路径由工具参数给出）；
- 用 `project_create` 新建工程，再用 `project_save` 把工程写到指定路径；
- 对所有工程操作使用返回的 `rev` / `note_ref` 做后续读写。

MCP 服务以启动它的用户权限读写文件，路径由客户端或模型指定。直接启动编译后的 `motiflow.exe`，不要把 `cargo run` 或交互式 shell 包在协议入口外面。当前工具覆盖 `project_get`、`arrangement_get`、`clip_get`、`project_check`、`clip_create/write/update/delete`、`track_add/update/delete/reorder`、`notes_add/update/delete`、`project_save/open/create/update`、`instrument_add` 等；完整协议和工具语义见 [docs/MCP_PLAN.md](docs/MCP_PLAN.md)。

## Architecture

```text
motiflow-app        CLI、GUI 组装、MCP stdio、audio-host 子进程
  └── motiflow-ui        eframe/egui 自绘界面
        └── motiflow-workspace  编辑事务、工程文件、音频控制、Agent API
              ├── motiflow-audio     cpal 输出/输入、混音、离线渲染
              │     └── motiflow-sfizz   sfizz C API 包装
              ├── motiflow-vst3      VST3 宿主支撑
              └── motiflow-core      时间、工程模型、调度、乐理
```

依赖方向是单向的：`app → ui → workspace → audio/core`。工程位置统一使用 `Tick`（PPQ = 960），音频线程只处理预分配数据和无锁队列；工程文件是单文件 `.mtfl` zip，里面包含工程数据、MIDI 和各 VST3 轨的插件状态。

## Documentation

- [MCP 协议与工具设计](docs/MCP_PLAN.md)
- [音频轨设计](docs/AUDIO_TRACK_DESIGN.md)
- [VST3 宿主](docs/VST3_HOST_PLAN.md) 与 [插件状态热切换](docs/VST3_STATE_HOTSWAP_PLAN.md)
- [Windows 便携打包](docs/PORTABLE.md)
- [已知缺口与验收标准](docs/GAPS.md)
- [开发规范](AGENTS.md)

## Status

**0.1.0 preview。** 这不是一个已经完成的 DAW：没有内置合成器，不支持时间拉伸，音频轨编辑仍是有限集合，MCP 还没有 GUI attach/batch/回退，插件状态的可靠性取决于插件自身实现。当前只在 Windows 上做过完整验证。可交付边界和已知缺口以 [docs/GAPS.md](docs/GAPS.md) 为准。

## Contributing

欢迎 issue 和 pull request。提交前请至少运行：

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

改架构、实时音频或 UI 交互前，先读 [AGENTS.md](AGENTS.md)。

## License

Motiflow 使用 MIT，见 [LICENSE](LICENSE)。sfizz、Rust 依赖、内置音色和 vendored 源码的许可见 [THIRD-PARTY.md](THIRD-PARTY.md)。
