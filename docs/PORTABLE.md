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
  LICENSES\             第三方许可与署名
  使用说明.txt
dist\motiflow-<版本>-win64-portable.zip
```

常用开关：

| 参数 | 作用 |
|---|---|
| `-SkipBuild` | 不重新编译，直接打包 `target\release\motiflow.exe` |
| `-NoZip` | 只生成目录 |
| `-DynamicCrt` | 不用静态 CRT，改为把 `vcruntime140.dll` 一起带上 |
| `-IncludePianos` | 把 `vendor\pianos\`（Headroom，约 150 MB，CC-BY 4.0）打进包 |

## 打包做的事

就三步：**编译 → 把运行时文件摆到 exe 旁边 → 压 zip**。程序需要的东西和位置：

| 东西 | 位置 | 谁决定 |
|---|---|---|
| `sfizz.dll` | exe 同目录 | `motiflow-sfizz`：先看 `MOTIFLOW_SFIZZ_DLL`，再找 exe 目录，最后才找开发目录 |
| 默认工程目录 | exe 同目录 `projects\` | `storage::default_dir()`；开发时（`target/debug`）回退到仓库根 |
| 随包音色 | exe 同目录 `assets\` | `demo::search_roots()`（cwd → exe 及其祖先 → 仓库根） |
| VST3 state | 工程自己的 `.mtfl` 里 | 没有旁路目录，工程单文件即全部 |
| 设置 / 最近工程 / 音源登记表 | `%APPDATA%\motiflow` | `storage::config_dir()`；`MOTIFLOW_CONFIG_DIR` 可覆盖 |

`%APPDATA%\motiflow` 是**用户数据**，不是安装：删掉就回到初始状态，重装/换机器都不影响程序运行。
如果想让设置也跟着文件夹走（U 盘、绿色版），启动前设 `MOTIFLOW_CONFIG_DIR=<目录>` 即可，
不用改代码。

## 运行时依赖

- **VC 运行时**：默认构建（`cargo build --release`）会依赖 `VCRUNTIME140.dll`。
  打包脚本默认用 `RUSTFLAGS="-C target-feature=+crt-static"` 编译，exe 不再需要它，
  **目标机器什么都不用装**；`-DynamicCrt` 则从本机 VS 2022 的 `VC\Redist` 里复制
  `vcruntime140.dll` 放进包（那个 DLL 必须留在 exe 旁边）。
- **UCRT / 系统 DLL**：`api-ms-win-crt-*`、`dwmapi`、`dxgi` 等都是 Windows 10/11 自带，不用带。
- **sfizz.dll**：只依赖 `KERNEL32.dll`，自身没有额外运行时依赖。
- **字体**：UI 读系统的 Segoe UI / 微软雅黑 / Consolas，缺字体回退 egui 内置，不用打包。
- **VST3 插件**：不随包分发；用户自己导入 `.vst3`，插件自己的运行时/授权由插件负责。
- **大音色库**：`vendor/pianos/` 不进 git，默认也不进包。需要整包分发时用
  `-IncludePianos`，并在 `LICENSES\THIRD-PARTY.txt` 里保留 CC-BY 署名（脚本会自动写）。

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
  正式对外发就买个 Authenticode 证书，`signtool sign /fd sha256 ...`。
- **exe 旁边要有 `sfizz.dll` 和 `assets\`**：少了 DLL 所有音源轨离线，少了 assets
  只是随包 demo 音色找不到（自己导入音色照样能用）。
- **MCP 客户端**：配置里写 exe 的**绝对路径**，`args` 里直接给 `--mcp-stdio <工程>`，
  不要包一层 shell（stdout 只承载 JSON-RPC）。
- **`.mtfl` 是自包含的**：工程 + 音频素材 + VST3 state 都在一个 zip 容器里，
  整包拷走不会丢东西；丢的只会是音色库路径（SFZ 找不到时轨道标离线，不崩）。