# Windows 便携版打包

目标：打一个**解压即用、不需要安装**的包，直接发给别人：拷过去、双击 `motiflow.exe` 就能用。
不写注册表、不装服务、不带安装器。

## 一条命令

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package-portable.ps1
```

产物：

```
dist\motiflow-<版本>-win64-portable\
  motiflow.exe          GUI / --mcp-stdio / 命令行导出都是它
  sfizz.dll             SFZ 音源引擎（运行时 LoadLibrary）
  assets\               随包音色（warm_pad、chiptune_square）
  projects\             默认工程目录（exe 旁边）
  LICENSES\             许可与署名（见下面「许可与署名」）
  使用说明.txt
dist\motiflow-<版本>-win64-portable.zip
```

常用开关：

| 参数 | 作用 |
|---|---|
| `-SkipBuild` | 不重新编译，直接打包 `target\release\motiflow.exe` |
| `-NoZip` | 只生成目录 |
| `-DynamicCrt` | 不用静态 CRT，改为把 `vcruntime140.dll` 一起带上，并在总索引里补 Microsoft 可分发代码说明 |
| `-IncludePianos` | 把 `vendor\pianos\` 里**白名单内**的音色（目前只有 `headroom`，约 150 MB，CC-BY 4.0）打进包 |
| `-PythonExe` | 指定 Python 3 解释器（默认自动找 `py -3` / `python` / `python3`） |

## 许可与署名

`LICENSES\` 全部由脚本生成，别手改：

```
LICENSES\
  MOTIFLOW-LICENSE.txt      项目自身的 MIT 全文（仓库根 LICENSE 原样拷贝）
  THIRD-PARTY.txt           总索引：项目 MIT / Rust crates / 内嵌字体 / sfizz 及其子依赖
                            /（可选）Headroom CC-BY 4.0 /（DynamicCrt 时）vcruntime140 说明
  SFIZZ-LICENSE.txt         sfizz.dll 的 BSD-2-Clause 全文
  SFIZZ-THIRD-PARTY.txt     sfizz.dll 里静态链的第三方库说明（来源、用途、校验）
  SFIZZ-Apache-2.0.txt      Abseil 的 Apache-2.0 标准全文（Apache-2.0 要求许可副本随二进制）
  SFIZZ-MIT-pugixml.txt     pugixml 的 MIT 全文 + Copyright (c) 2006-2023 Arseny Kapoulkine
  SFIZZ-DEPS\               其余静态依赖全文：atomic_queue、KISS FFT、dr_libs、WavPack、
                            STK-4.3、Faust LGPL 例外等，逐组件一个文件
  RUST-THIRD-PARTY.txt      依赖闭包里每个 crate 的 name / version / SPDX / 上游仓库 / 文本位置
  RUST\<name>-<version>\    从 cargo registry 源码目录复制来的 LICENSE / COPYING / NOTICE
```

`vendor/sfizz/licenses/` 下的全文是 **vendored 的源文件**（随仓库提交），
不是运行时抓的：`package-portable.ps1` 只做复制，缺文件直接失败——这些许可都要求
随二进制分发许可副本，不能只给 URI。Faust 生成代码的 LGPL 例外原文也在这里，
避免把“sfizz 用 Faust”误读成 Motiflow 必须按 LGPL 分发。

Rust 那一段不是手写的：`scripts\collect-rust-licenses.py` 跑
`cargo tree -p motiflow-app --edges normal`（默认 features，即便携包实际编译的形态），
按结果去 registry 源码目录抓每个包的许可文件，并做几项硬性检查：

- 闭包里出现只能按 LGPL / GPL / AGPL 分发的 crate → **直接失败**（双许可如
  `Apache-2.0 OR GPL-2.0-only` 只要宽松分支可选就通过）；
- 出现 LAME 绑定（`mp3lame-*`）→ **直接失败**（MP3 导出用纯 Rust 的 `rusty_mp3`，Apache-2.0）；
- 任何一个 crate 没有可复制的许可全文 → **直接失败**。crates.io 发布包漏发许可文件的
  egui、AccessKit 等固定副本在 `scripts/license-overrides/`，来源与版本见那里的 README；
- 内嵌字体 crate 在闭包里但没抓到 OFL/UFL 文本 → **直接失败**；
- `cargo tree` / `cargo metadata` / Python 任何一步出错 → 脚本报错退出，
  并把半成品 `dist\...` 目录删掉，**绝不产出缺许可的包**。

因此打包机需要 **Python 3**（外加照常的 cargo）。清单会为每个 registry crate 写出精确版本
的 crates.io 源码包 URL；MPL-2.0 的 Symphonia 等依赖因此能给接收者明确的源码获取方式。

## 打包做的事

就三步：**编译 → 把运行时文件摆到 exe 旁边 → 压 zip**。程序需要的东西和位置：

| 东西 | 位置 | 谁决定 |
|---|---|---|
| `sfizz.dll` | exe 同目录 | `motiflow-sfizz`：先看 `MOTIFLOW_SFIZZ_DLL`，再找 exe 目录；仅开发构建才回退源码树 |
| 默认工程目录 | exe 同目录 `projects\` | `storage::default_dir()`；开发时（`target/debug`）回退到仓库根 |
| 随包音色 | exe 同目录 `assets\` | `demo::search_roots()`（cwd → exe 及其祖先；仅开发构建再回退仓库根） |
| VST3 state | 工程自己的 `.mtfl` 里 | 没有旁路目录，工程单文件即全部 |
| 设置 / 最近工程 / 音源登记表 | `%APPDATA%\motiflow` | `storage::config_dir()`；`MOTIFLOW_CONFIG_DIR` 可覆盖 |

`%APPDATA%\motiflow` 是**用户数据**，不是安装：删掉就回到初始状态，重装/换机器都不影响程序运行。
如果想让设置也跟着文件夹走（U 盘、绿色版），启动前设 `MOTIFLOW_CONFIG_DIR=<目录>` 即可，
不用改代码。

## 运行时依赖

- **VC 运行时**：默认构建（`cargo build --release`）会依赖 `VCRUNTIME140.dll`。
  打包脚本默认用静态 CRT（等价于 `-C target-feature=+crt-static`）编译，exe 不再需要它，
  **目标机器什么都不用装**；`-DynamicCrt` 则从本机 VS 2022 的 `VC\Redist` 里复制
  `vcruntime140.dll` 放进包（那个 DLL 必须留在 exe 旁边）。
- **构建路径脱敏**：打包脚本还用 `--remap-path-prefix` 把构建机的用户目录和源码根
  替换成 `build-home` / `motiflow-src`，避免 Rust panic 位置字符串把
  `C:\Users\<name>` 之类的绝对路径带进发布 exe。
- **UCRT / 系统 DLL**：`api-ms-win-crt-*`、`dwmapi`、`dxgi` 等都是 Windows 10/11 自带，不用带。
- **sfizz.dll**：只依赖 `KERNEL32.dll`，自身没有额外运行时依赖。
- **字体**：UI 优先读系统字体（Segoe UI / 微软雅黑 / Consolas），缺字体时回退到编译进
  exe 的 egui 默认字体（Hack / NotoEmoji / Ubuntu-Light / egui-icons / emoji-icon-font）。
  **字体文件本身不必随包**（它们已经在 exe 里，而且系统字体本来就不由我们分发），
  但这几份字体许可必须随包：`LICENSES\RUST\epaint_default_fonts-<版本>\fonts\`
  里的 `OFL.txt`（SIL OFL 1.1）、`UFL.txt`（Ubuntu Font Licence 1.0）、
  `Hack-Regular.txt`、`emoji-icon-font-mit-license.txt` 由许可收集脚本自动复制，
  收集不到就直接打包失败。
- **MP3 导出**：编码器是纯 Rust 的 `rusty_mp3`（Apache-2.0），编进 exe 里，许可随
  `LICENSES\RUST\` 分发；**不再链接 LGPL 的 LAME**。谁把 LAME 加回默认依赖闭包，
  许可收集脚本会直接报错，不会产出包。
- **VST3 插件**：不随包分发；用户自己导入 `.vst3`，插件自己的运行时/授权由插件负责。
- **大音色库**：`vendor/pianos/` 不进 git，默认也不进包。需要整包分发时用
  `-IncludePianos`：脚本只复制白名单里的 `headroom/`，其他子目录跳过并警告
  （没有明确来源的音色不能顺手发出去）；CC-BY 4.0 署名只在音色目录**真的落盘**时
  写进 `LICENSES\THIRD-PARTY.txt`，链接固定指向
  <https://creativecommons.org/licenses/by/4.0/>。

## 验证（每次打包都跑一遍）

```powershell
cd dist\motiflow-<版本>-win64-portable
.\motiflow.exe --offline --seconds 2                    # 不开声卡渲染，peak/rms 必须非零
.\motiflow.exe --offline --seconds 2 --sfz Z:\nope.sfz  # 强制钢琴离线：只剩 assets\ 的两条 pad 轨，peak 仍须非零
.\motiflow.exe --list-devices                           # 能看到输出设备
```

`--offline` 的 demo 里两条 Headroom 轨会因为没带钢琴库而离线，这是正常的；
两条 warm_pad 轨必须出声（第二条命令就是专门验证这一点）。`--list-patches` 首次是空的：
随包音色是**第一次开 GUI** 时自动登记的，CLI 只读登记表。再确认 exe 没有 VC 运行时依赖：

```powershell
dumpbin /dependents .\motiflow.exe | findstr /i vcruntime   # 静态 CRT 构建应该没有输出
```

MCP 客户端链路可以这样冒烟（不依赖 GUI）：

```powershell
'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}' |
    .\motiflow.exe --mcp-stdio
```

## 分发注意

- **没有代码签名**：别的机器首次运行会被 SmartScreen 拦一次（更多信息 → 仍要运行）。
  正式分发时可使用 Authenticode 证书进行签名，`signtool sign /fd sha256 ...`。
- **`LICENSES\` 必须跟着走**：`THIRD-PARTY.txt` 是总索引，`RUST\` 里是每个 Rust 依赖的
  许可全文，`MOTIFLOW-LICENSE.txt` 是项目自己的 MIT。删掉它就不是合规分发了。
  源码仓库里**没有**这几百份许可（`THIRD-PARTY.md` 有说明），只有打包脚本才生成。
- **exe 旁边要有 `sfizz.dll` 和 `assets\`**：少了 DLL 所有音源轨离线，少了 assets
  只是随包 demo 音色找不到（自己导入音色照样能用）。
- **MCP 客户端**：配置里写 exe 的**绝对路径**，`args` 里直接给 `--mcp-stdio <工程>`，
  不要包一层 shell（stdout 只承载 JSON-RPC）。
- **`.mtfl` 是自包含的**：工程 + 音频素材 + VST3 state 都在一个 zip 容器里，
  整包拷走不会丢东西；丢的只会是音色库路径（SFZ 找不到时轨道标离线，不崩）。