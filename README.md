# Motiflow

**使用 Rust 编写的桌面 MIDI 编曲工作台，内置面向 AI Agent 的 MCP 服务。**

Motiflow 提供多轨时间线编排、钢琴卷帘、SFZ/VST3 音源加载、MIDI 与音频录制、混音自动化以及 WAV/MP3/MIDI 导出。同时内置基于 stdio 的 MCP 服务，让 AI 助手能够直接读取和编辑工程。

[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Status: 0.1.0 preview](https://img.shields.io/badge/status-0.1.0%20preview-orange)](#当前状态)
[![Platform: Windows 10/11 x64](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-lightgrey)](#快速开始)

![Motiflow 主界面](docs/images/main-window.png)

## 主要功能

- **编排区**：多轨时间线、片段移动/裁剪/拆分、循环区、速度曲线、拍号与调性；支持段落和和弦标记来组织曲式结构。
- **钢琴卷帘**：音符选择/框选、拖动、改长、力度编辑、量化、复制粘贴与撤销/重做；提供力度、延音（CC64）、调制（CC1）、表情（CC11）和弯音控制轨。
- **音源**：通过 sfizz 加载 SFZ 采样音色；可选启用 VST3 乐器，并运行在独立音频宿主子进程中。程序不内置合成器，轨道需要挂载音源后才会发声。
- **录音与音频轨**：支持 MIDI 键盘录音、麦克风录音与系统内录（WASAPI loopback），提供预备拍与录音后量化；音频轨支持波形显示、裁剪、增益与淡入淡出。
- **混音与自动化**：每轨音量、声像、静音与独奏，主总线限幅，以及轨道音量与声像自动化。
- **导出**：支持按整首、循环区或选中片段导出 WAV（16/24/32f）和 320 kbps MP3，支持分轨 WAV 导出，以及包含速度、拍号、段落与和弦标记的 MIDI Type 1 导出；导出在后台线程运行，不依赖 ffmpeg。
- **MCP 服务**：通过 `motiflow --mcp-stdio` 启动无界面服务，支持读取和编辑工程、编排、轨道、片段和音符；写入操作支持 `dry_run` 预览、带标签的撤销，并返回结构化错误。
- **无界面构建**：关闭 `gui` feature 后可仅编译 CLI、MCP、离线/无界面渲染和独立音频宿主，不引入任何图形界面依赖。

## 快速开始

当前验证环境：**Windows 10/11 x64**、Rust 1.96（MSVC 工具链）。

```powershell
git clone https://github.com/wong-aka-albert/motiflow.git
cd motiflow

# 开发构建（默认开启 gui 与 vst3）
cargo run -p motiflow-app

# 发布构建（产物：target\release\motiflow.exe）
cargo build --release -p motiflow-app

# 不开声卡，验证离线音频链路
cargo run -p motiflow-app -- --offline --seconds 2

# 纯命令行 / MCP 构建（同时关闭 gui 与 vst3，不编译 egui/eframe/rfd）
# 如需无界面但保留 VST3 宿主，可追加 --features vst3
cargo build -p motiflow-app --no-default-features
```

开发构建会直接从仓库里的 `vendor/sfizz/bin/sfizz.dll` 加载 SFZ 引擎；单独移动或分发 `motiflow.exe` 时，请将 `sfizz.dll` 放到可执行文件同目录，或设置环境变量 `MOTIFLOW_SFIZZ_DLL`。

首次启动会自动登记随仓库附带的 `assets/pads/warm_pad/` 音色；也可以通过菜单「文件 → 导入音源…」导入本地 `.sfz` 或 `.vst3` 音源，在左侧浏览器双击即可挂到当前选中轨。

```powershell
# 生成 Windows 便携包（exe + sfizz.dll + 内置音色 + 许可文件）
powershell -ExecutionPolicy Bypass -File scripts\package-portable.ps1
```

便携包免安装、不写注册表、使用静态 CRT，细节见 [docs/PORTABLE.md](docs/PORTABLE.md)。

## MCP 服务

MCP 服务不打开 GUI、不初始化声卡，stdout 仅承载 JSON-RPC 帧，诊断日志输出到 stderr。工程路径**不必写死在客户端配置里**：未传路径时服务以未命名空工程启动，AI 助手可以通过工具参数打开或保存任意工程。

```powershell
# 以空白工程启动，后续通过 project_open / project_save 指定路径
motiflow --mcp-stdio

# 也可以直接加载一个现有工程启动
motiflow --mcp-stdio "C:/path/to/song.mtfl"
```

客户端配置示例：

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

接入后，AI 助手可以：

- 用 `project_open` 打开本地 `.mtfl` 工程；
- 用 `project_create` 新建工程，再用 `project_save` 写入指定路径；
- 基于每次操作返回的 `rev` 与 `note_ref` 进行受控的后续读写。

注意事项：

- **直接启动编译产物**：配置中直接指向 `motiflow.exe`，不要用 `cargo run` 或交互式 shell 包装 stdio 入口，避免非协议输出污染 stdout。
- **文件访问权限**：MCP 服务以启动用户的权限读写客户端或模型传入的路径。

当前工具覆盖 `project_get`、`arrangement_get`、`clip_get`、`project_check`、`clip_create/write/update/delete`、`track_add/update/delete/reorder`、`notes_add/update/delete`、`project_save/open/create/update`、`instruments_list`、`instrument_add` 等；完整协议与语义见 [docs/MCP_PLAN.md](docs/MCP_PLAN.md)。

## 架构

```text
motiflow-app              CLI、GUI 组装、MCP stdio、audio-host 子进程
  └── motiflow-ui         eframe/egui 自绘界面（可选 gui feature）
        └── motiflow-workspace  编辑事务、工程文件、音频控制、Agent API
              ├── motiflow-audio      cpal 输出/输入、混音、离线渲染
              │     ├── motiflow-sfizz  sfizz C API 包装
              │     └── motiflow-vst3   VST3 宿主支撑（可选 vst3 feature）
              └── motiflow-core       时间、工程模型、调度、乐理
```

另包含独立的录音验证工具 `motiflow-record`（不参与主程序依赖链）。

核心约束：依赖方向严格单向（`app → ui → workspace → audio/core`）；工程时间统一采用 `Tick`（PPQ = 960）；音频线程只处理预分配缓冲与无锁队列；工程文件为单文件 `.mtfl` zip，内含工程数据、MIDI 以及各轨 VST3 插件状态。

## 相关文档

- [MCP 协议与工具设计](docs/MCP_PLAN.md)
- [音频轨设计](docs/AUDIO_TRACK_DESIGN.md)
- [VST3 宿主](docs/VST3_HOST_PLAN.md) 与 [插件状态热切换](docs/VST3_STATE_HOTSWAP_PLAN.md)
- [Windows 便携打包](docs/PORTABLE.md)
- [开发规范](AGENTS.md)

## 当前状态

**0.1.0 preview。** Motiflow 目前仍处于早期预览阶段，不是一个完整的成熟 DAW：没有内置合成器，暂不支持时间拉伸，音频轨目前仅支持基础编辑；MCP 暂不支持附着到运行中的 GUI、批量事务或撤销回滚；VST3 插件状态的保存与恢复可靠性仍取决于插件自身实现。当前仅在 Windows 10/11 x64 上做过完整验证。

## 参与贡献

欢迎提交 issue 与 pull request。提交前请至少运行：

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

涉及架构分层、实时音频或 UI 交互改动前，请先阅读 [AGENTS.md](AGENTS.md)。

## 许可证

Motiflow 采用 MIT 许可证发布，全文见 [LICENSE](LICENSE)。sfizz、Rust 依赖、内置音色与随仓附带的第三方源码许可说明见 [THIRD-PARTY.md](THIRD-PARTY.md)。
