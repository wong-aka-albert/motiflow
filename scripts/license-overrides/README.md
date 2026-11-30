# 上游漏发的许可副本

`scripts/collect-rust-licenses.py` 优先复制 crate 发布包里自带的 `LICENSE*` /
`COPYING*` / `NOTICE*`。少数 crate 的 crates.io 发布包没有把仓库里的许可文件打进去，
但二进制分发仍必须附带许可原文，所以这里保存固定上游版本的原文，打包时按包名映射复制。

这些文件不是改写后的“通用模板”，而是从下面列出的上游地址原样下载的副本。升级对应
crate 时，应重新核对上游 `Cargo.toml` 的 SPDX 与许可文件；若版本变化导致版权行变化，
更新本目录并在提交说明里写出来。

| 覆盖目录 | 适用 crate | 固定来源 | 说明 |
|---|---|---|---|
| `accesskit/` | `accesskit`、`accesskit_consumer`、`accesskit_windows`、`accesskit_winit` | <https://github.com/AccessKit/accesskit/tree/accesskit-v0.25.2> 的 `LICENSE-MIT` / `LICENSE-APACHE` | 发布包未带许可文件；上游 MIT 文件本身没有单独版权行，另附 `COPYRIGHT.txt` |
| `egui/` | `ecolor`、`eframe`、`egui`、`egui-wgpu`、`egui-winit`、`egui_system_font_provider`、`emath`、`epaint` | <https://github.com/emilk/egui/tree/0.37.0> 的 `LICENSE-MIT` / `LICENSE-APACHE` | 发布包未带许可文件 |
| `clipboard-win/` | `clipboard-win` | <https://github.com/DoumanAsh/clipboard-win/blob/ed27008ae5d1f10cfbb266de039f0fb35fd05a56/LICENSE> | BSL-1.0；发布包未带许可文件 |
| `com-scrape-types/` | `com-scrape-types` | <https://github.com/coupler-rs/vst3-rs/blob/b2a45f2d40e602eff5a224b41613735388868590/LICENSE-MIT> | MIT；发布包未带许可文件，另附 `COPYRIGHT.txt` |
| `dasp-sample/` | `dasp_sample` | <https://github.com/rustaudio/sample/blob/d0892971a3b72dee9b3ff0d16f94b0962605e858/LICENSE-MIT> | MIT；发布包未带许可文件 |
| `profiling/` | `profiling` | <https://github.com/aclysma/profiling/blob/da44bd1c5497c665c0f00e5d70594fc14d390b4b/LICENSE-MIT> | MIT；发布包未带许可文件 |
| `spirv/` | `spirv` | <https://github.com/gfx-rs/rspirv/blob/7e6f38e1cf4b787a4d38409272c8c9f30541f0fd/LICENSE> | Apache-2.0；发布包未带许可文件 |

下载日期：2026-11-30。所有文件按 UTF-8 文本保存；不需要在打包时联网。

## 为什么 MIT/Apache 不能只写网址

MIT 要求副本中保留版权声明与许可声明；Apache-2.0 §4(a) 要求向接收者提供许可副本。
只写一个上游 URL 在离线便携包里不满足“随分发提供”的要求，尤其 MPL-2.0 还要求能取得
对应源码。收集脚本因此：

1. 优先复制 crate 发布包内的许可文件；
2. 没有时复制本目录的固定副本；
3. 仍然没有就 **非零退出，不生成包**；
4. 在 `RUST-THIRD-PARTY.txt` 中为每个 registry crate 写出精确版本的 crates.io 源码包 URL，
   供 MPL-2.0 等源码获取义务使用。