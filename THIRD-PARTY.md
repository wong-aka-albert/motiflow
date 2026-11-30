# 许可与第三方组件（源码仓库总说明）

这个文件说明 **Motiflow 源码仓库**里各类东西的许可与来源。发布二进制（便携包）里的
完整许可与逐包清单由打包脚本生成，见 [docs/PORTABLE.md](docs/PORTABLE.md) 的「许可与署名」。

## 1. Motiflow 本体：MIT

仓库里 `crates/` 下的 8 个 crate（core / audio / sfizz / workspace / ui / app / vst3 / record）
都是项目自己的代码，**MIT**，全文见根目录 [LICENSE](LICENSE)
（`Copyright (c) 2026 Motiflow contributors`）。各 `Cargo.toml` 用
`license.workspace = true` 继承根 `[workspace.package] license = "MIT"`。

## 2. Rust 第三方依赖：不 vendored，二进制分发时按真实依赖闭包收集

正常依赖（约 260 个 crate）**不进仓库、也不逐个复制许可**：

- 版本由 `Cargo.lock` 固定，源码来自 crates.io，仓库里没有它们的代码；
- 源码仓库不复制几百份 LICENSE 文件——那会让 diff 噪声爆炸、而且随 `cargo update`
  立刻过期，反而更难审计；
- **分发二进制时必须随附许可**（MIT/Apache-2.0/BSD 都要求保留版权声明与许可全文），
  这件事由打包脚本在打便携包时做：

  ```powershell
  # scripts\package-portable.ps1 内部会调用：
  python scripts\collect-rust-licenses.py --out dist\motiflow-<版本>-win64-portable\LICENSES
  ```

  它跑 `cargo tree -p motiflow-app --edges normal`（默认 features，即真实编译进 exe 的集合），
  从 cargo registry 源码目录逐个复制 LICENSE / COPYING / NOTICE 到
  `LICENSES\RUST\<name>-<version>\`，并生成逐包清单 `LICENSES\RUST-THIRD-PARTY.txt`
  （name / version / SPDX / 上游仓库 / 文本位置）。

想在本地看依赖许可，直接跑上面那条命令到任意临时目录即可，不需要改仓库。
少数 crates.io 发布包漏掉了仓库里的许可文件（egui、AccessKit 等），这些**许可原文**
固定在 `scripts/license-overrides/`，打包时按包名复制；不依赖联网，也不会只写一个网址
糊弄。那里只有许可文本，不含任何依赖源码，不改变“依赖不 vendored”的原则。
脚本的硬性检查（缺一项就失败、不出包）：闭包里出现只能按 LGPL/GPL/AGPL 分发的 crate、
出现 LAME 绑定、任何 crate 找不到许可原文、或内嵌字体许可证抓不到。清单还为每个
registry crate 写出精确版本的 crates.io 源码包 URL，满足 MPL-2.0 的源码获取义务。

## 3. vendored 进仓库的东西

| 目录 | 内容 | 许可 | 说明 |
|---|---|---|---|
| `vendor/winit/` | winit 0.30.13 源码副本（改了 `WM_DPICHANGED` 一处） | **Apache-2.0**（`vendor/winit/LICENSE`） | 见 [vendor/winit/VENDORED.md](vendor/winit/VENDORED.md)：来源、补丁、上游 PR #4694、回退步骤 |
| `vendor/sfizz/` | sfizz 1.2.3 的官方 win64 **二进制** `bin/sfizz.dll` + 头文件 | **BSD-2-Clause**（`vendor/sfizz/LICENSE`） | 只放 DLL，不放源码；DLL 里静态链的 Abseil (Apache-2.0)、pugixml (MIT) 以及 atomic_queue / KISS FFT / dr_libs / WavPack / STK-4.3 等依赖的说明见 [vendor/sfizz/THIRD-PARTY.md](vendor/sfizz/THIRD-PARTY.md)，**许可全文**在 `vendor/sfizz/licenses/`（打包时复制成 `LICENSES/SFIZZ-*`） |
| `vendor/pianos/` | 本地音色库（Headroom Piano 等），**不进 git** | 各音色自带（Headroom 是 CC-BY 4.0） | 默认不进包；`-IncludePianos` 只打白名单目录，署名只在音色真的落盘时写 |

## 4. 音频资源与字体

| 资源 | 来源 | 许可 |
|---|---|---|
| `assets/pads/warm_pad/` | 项目内 `tools/gen_warm_pad.py` 合成，无第三方采样 | MIT（同本体），见目录内 README |
| `assets/chiptune_square/` | 项目内 `tools/gen_chiptune.py` 合成，无第三方采样 | MIT（同本体），见目录内 README |
| `crates/motiflow-audio/tests/fixtures/tiny.flac` | ffmpeg lavfi `sine` 生成，命令与 SHA-256 见目录内 README | 无第三方素材 |
| `crates/motiflow-sfizz/tests/fixtures/sine.sfz` | sfizz 内置发生器（`sample=*sine`），不读 WAV | 项目内文件 |
| egui 默认字体（编进 exe） | `epaint_default_fonts` crate 内嵌的 Hack / NotoEmoji / Ubuntu-Light / egui-icons / emoji-icon-font | **SIL OFL-1.1** / **Ubuntu-font-1.0** / MIT；字体文件不随包，但 `OFL.txt` / `UFL.txt` 等许可必须随包（打包脚本自动收集） |

## 5. MP3 编码：Apache-2.0，不是 LGPL

MP3 导出用纯 Rust 的 [`rusty_mp3`](https://crates.io/crates/rusty_mp3)（**Apache-2.0**），
默认就编进 exe，许可随便携包的 `LICENSES\RUST\` 一起分发。

历史说明：早期版本用 `mp3lame-encoder`（LAME，**LGPL**）并从默认特性里移除过。
LGPL 静态链接要求「可重新链接」+ 提供对应源码，二进制分发义务很重，所以不再使用；
如果以后有人把 LGPL 后端加回来，**默认闭包里出现 LGPL 时许可收集脚本会直接失败**，
不会悄悄产出不合规的包；真要分发那种构建，必须另行履行 LGPL 义务
（提供目标文件/源码、允许替换库）。

这条规则针对**链接进 `motiflow.exe` 的 Rust 依赖**。`sfizz.dll` 里 Faust 生成的
滤波器/效果器代码来自 LGPL 的 Faust 库，但上游给了明确例外：生成代码可按调用方
自选许可分发。因此官方 `sfizz.dll` 仍按 BSD-2 随包，Motiflow 不会因此变成 LGPL；
例外原文在 `vendor/sfizz/licenses/deps/FAUST-GRAME-EXCEPTION.txt`。

## 6. 新增依赖或资源时

1. 新增 crate：不用往仓库里拷许可，确认 `Cargo.toml` / 依赖树里的 SPDX 正确即可，
   打包脚本会抓；
2. 新增 vendored 代码或二进制：在对应目录加 `VENDORED.md` / `THIRD-PARTY.md`，
   写清版本、来源 URL、许可、改动；
3. 新增采样/字体/图片等资源：在资源目录加 README，写明「项目内生成」或来源 + 许可，
   有署名要求的一并写上；
4. 改完跑一次 `scripts\package-portable.ps1 -SkipBuild -NoZip`，看
   `LICENSES\THIRD-PARTY.txt` 与 `LICENSES\RUST-THIRD-PARTY.txt` 是否仍然对得上。