# winit（vendored 源码副本）

仓库里 `vendor/winit/` 是 **winit 0.30.13 的上游 crates.io 源码**，只打了一个本地补丁。
根 `Cargo.toml` 用 `[patch.crates-io]` 把它顶替掉 crates.io 版本：

```toml
[patch.crates-io]
winit = { path = "vendor/winit" }
```

## 来源

| 项 | 值 |
|---|---|
| crate | `winit` |
| 版本 | 0.30.13（`vendor/winit/Cargo.toml` 里 `version = "0.30.13"`） |
| 上游 | <https://github.com/rust-windowing/winit> |
| 上游 tag | <https://github.com/rust-windowing/winit/releases/tag/v0.30.13> |
| 基线 | crates.io 上 `winit-0.30.13` 的发布包（registry 源码目录逐文件对比得来） |
| 许可证 | **Apache-2.0**（全文见同目录 `LICENSE`，上游仓库根也有同一份） |

## 本地改动

只改了 **一个文件**：`src/platform_impl/windows/event_loop.rs`（`WM_DPICHANGED` 的处理）。
与 crates.io 发布包的差别只有两处：

1. 处理 `WM_DPICHANGED` 时，**拖拽（live move）期间直接采用 lParam 给的 `suggested_rect`**，
   不再走上游那段 `conservative_rect` + `MonitorFromWindow` 的「把窗口挪回新 DPI 屏」逻辑；
2. 删掉随之失效的「拖拽中按鼠标在标题栏里的相对位置做横向 bias」补偿（上游那段代码在
   新的分支下已经是死代码，留着会误导后来人）。

此外还有 `use` 语句的换行整理（rustfmt 结果，无语义变化）。

为什么要改：上游把「窗口当前所在的屏」当成「新 DPI 的屏」，在跨屏拖动时会形成
「推回旧屏 → 再次 WM_DPICHANGED → 按旧 DPI 放大」的反馈环，表现为窗口越拖越大、闪烁。
修法与 Microsoft 对 `WM_DPICHANGED` 的官方指引一致，同时就是上游 PR
[rust-windowing/winit#4694](https://github.com/rust-windowing/winit/pull/4694) 的做法。

校验时可以直接和 registry 里的发布包对比（只要 `cargo fetch` 过就有）：

```bash
diff -r ~/.cargo/registry/src/*/winit-0.30.13 vendor/winit
# 差异只应该出现在 src/platform_impl/windows/event_loop.rs
```

## 什么时候可以删掉

上游发布带该修复的 **0.30.x**（或我们升到 0.31+）之后：

1. 删掉根 `Cargo.toml` 里的 `[patch.crates-io]` 那一段（连同注释）；
2. `rm -rf vendor/winit`；
3. `cargo update -p winit`，跑一遍跨屏拖拽回归。

## 与其他 vendor 目录的关系

`vendor/sfizz/` 放的是 **sfizz.dll 二进制**（不是源码，见那里的 `README.md`），
`vendor/pianos/` 是本地音色库（不进 git、默认不进包）；只有 `vendor/winit/` 是
参与编译的 vendored crate 源码，所以也只有它需要记版本与补丁。