//! Motiflow 的非 UI 应用服务与基础设施。
//!
//! 这里放「和画面无关」的一切：工程模型之上的编辑事务、`.mtfl` 工程文件、
//! 音频引擎的创建/后台加载、MIDI 输入、音源库与设置、以及面向 Agent 的 API。
//! 硬约束：
//!
//! - **不许依赖 UI 运行时**：没有 `eframe` / `egui` / `rfd` / `rmcp` / `tokio`。
//!   Agent API 是纯同步的请求/响应，MCP 只是二进制侧的薄传输层。
//! - **不许直接碰音频线程内部状态**：只通过 `motiflow_audio` 的命令队列和原子量交互。
//! - `Engine::new` 只有一个调用点（[`audio_controller::open_engine`]），
//!   `Session` 是唯一的工程写入口。
//!
//! 二进制（`motiflow-app`）持有 MCP 传输层、`--audio-host` 子进程和（可选）GUI 组装；
//! 界面本身在 `motiflow-ui`。两边都只通过本 crate 的公开 API 读写工程与音频。
//! **本 crate 不许反过来依赖界面**：命令行摘要要用的纯计算（例如
//! [`project_metrics`]）放在这里，而不是让二进制去调 `motiflow-ui` 的数据 helper。

pub mod api;
pub mod audio_client;
pub mod audio_controller;
pub mod audio_loader;
pub mod demo;
pub mod edit;
pub mod export_job;
pub mod gain;
pub mod library;
pub mod midi;
pub mod project_bundle;
// 工程长度/内容折成小节的纯计算：命令行和 UI 共用一份（crate 根不许反向依赖 UI）。
pub mod project_metrics;
pub mod refs;
pub mod session;
pub mod settings_controller;
pub mod storage;
