# sfizz.dll 里静态链接的第三方库

`vendor/sfizz/bin/sfizz.dll` 是 sfizz 1.2.3 的**官方 win64 release 构建**
（来源与 SHA-256 见同目录 `README.md`）。sfizz 本体是 BSD-2-Clause
（全文 `LICENSE`），但它把下面这些库**静态编进了 DLL**，所以随包分发时
它们的版权与**许可全文**都要一起给出。

除了两个大依赖单独放在 `licenses/` 顶层，其余许可全文放在
`licenses/deps/`。打包脚本会把它们复制进便携包的 `LICENSES/`：

| 本文件 | 包内文件 |
|---|---|
| `licenses/Apache-2.0.txt` | `LICENSES/SFIZZ-Apache-2.0.txt` |
| `licenses/MIT-pugixml.txt` | `LICENSES/SFIZZ-MIT-pugixml.txt` |
| `licenses/deps/*` | `LICENSES/SFIZZ-DEPS/*` |

本文件本身也会被复制成 `LICENSES/SFIZZ-THIRD-PARTY.txt`（作为索引）。

## 1. Abseil (abseil-cpp)

- 用途：sfizz 内部的基础工具库（字符串、容器、时间等），静态链接。
- 许可证：**Apache License 2.0**
- 许可全文：**`licenses/Apache-2.0.txt`**（Apache-2.0 标准全文，取自
  <https://www.apache.org/licenses/LICENSE-2.0.txt>，含 APPENDIX 示例段）
  包内：`LICENSES/SFIZZ-Apache-2.0.txt`
- 参考地址：<https://github.com/abseil/abseil-cpp/blob/master/LICENSE>
- 版权：Copyright 2017 The Abseil Authors
- 上游：<https://github.com/abseil/abseil-cpp>

Apache-2.0 第 4(a) 条要求把许可副本随分发给出，所以这里必须放**全文**而不是链接。
Abseil 没有 NOTICE 文件（上游仓库根和 DLL 里都没有），因此没有额外的 attribution
notice 需要转发。

## 2. pugixml

- 用途：sfizz 的 SFZ/XML 解析，静态链接。
- 许可证：**MIT**
- 许可全文：**`licenses/MIT-pugixml.txt`**（MIT 全文 + pugixml 的版权行）
  包内：`LICENSES/SFIZZ-MIT-pugixml.txt`
- 参考地址：<https://github.com/zeux/pugixml/blob/master/LICENSE.md>
- 版权：Copyright (c) 2006-2023 Arseny Kapoulkine
- 上游：<https://github.com/zeux/pugixml>

MIT 要求「版权声明与许可声明包含在所有副本或实质部分中」，同样必须给全文。
年份区间用的是 sfizz 1.2.3 同时期（2023）的写法；pugixml 上游现在把年份滚动到
更晚（例如 2006-2026），文本本身没变。

## 3. 其他静态依赖

sfizz 官方 README 列出的 primary dependencies，加上 1.2.3 的
`cmake/SfizzDeps.cmake` 里实际参与静态链接的组件。这里采取**宁可多列**的策略：
即使某个组件在 Windows 构建中被优化掉或实际未调用，也把上游许可全文放进包，
避免漏掉通知。

| 组件 | 用途 | 许可证 | 包内全文 |
|---|---|---|---|
| atomic_queue | 无锁队列 | MIT | `LICENSES/SFIZZ-DEPS/ATOMIC-QUEUE-MIT.txt` |
| ghc::filesystem | 文件系统路径 | MIT | `LICENSES/SFIZZ-DEPS/GHC-FILESYSTEM-MIT.txt` |
| hiir | 重采样滤波器设计 | WTFPL-2.0 | `LICENSES/SFIZZ-DEPS/HIIR-WTFPL-2.0.txt` |
| KISS FFT | FFT | BSD-3-Clause | `LICENSES/SFIZZ-DEPS/KISS-FFT-BSD-3-CLAUSE.txt` |
| Surge tuning | 音准/调律 | MIT | `LICENSES/SFIZZ-DEPS/SURGE-TUNING-MIT.txt` |
| cephes | 贝塞尔函数（i0） | 作者许可（BSD 兼容） | `LICENSES/SFIZZ-DEPS/CEPHES-PERMISSION.txt` |
| cpuid / platform | CPU 特性检测 | BSD-3-Clause | `LICENSES/SFIZZ-DEPS/CPUID-BSD-3-CLAUSE.txt` |
| dr_libs | WAV/FLAC 解码 | Unlicense 或 MIT-0 | `LICENSES/SFIZZ-DEPS/DR-LIBS-UNLICENSE-OR-MIT-0.txt` |
| WavPack | WavPack 解码 | BSD-3-Clause | `LICENSES/SFIZZ-DEPS/WAVPACK-BSD-3-CLAUSE.txt` |
| stb_vorbis | Ogg Vorbis 解码 | MIT | `LICENSES/SFIZZ-DEPS/STB-VORBIS-MIT.txt` |
| st_audiofile | 音频文件封装 | BSD-2-Clause | `LICENSES/SFIZZ-DEPS/ST-AUDIOFILE-BSD-2-CLAUSE.txt` |
| spline | 样条插值 | BSD-3-Clause | `LICENSES/SFIZZ-DEPS/SPLINE-BSD-3-CLAUSE.txt` |
| SIMDe | SIMD 兼容层（头文件） | MIT | `LICENSES/SFIZZ-DEPS/SIMDE-MIT.txt` |
| libaiff | AIFF 解码 | MIT | `LICENSES/SFIZZ-DEPS/LIBAIFF-MIT.txt` |
| jsl | JSON（头文件） | BSL-1.0 | `LICENSES/SFIZZ-DEPS/JSL-BSL-1.0.txt` |
| ThreadPool | 线程池头文件 | zlib | `LICENSES/SFIZZ-DEPS/THREADPOOL-ZLIB.txt` |
| STK-4.3 | Faust analyzers 里的包络算法 | STK-4.3（MIT 风格） | `LICENSES/SFIZZ-DEPS/STK-4.3.txt` |

## 4. Faust 生成代码

sfizz 的滤波器与效果器是 Faust 生成的 C++；生成文件头写的是
`license: "BSD-2-Clause"`（fverb、sfz filters 等），与 sfizz 本体同一套 BSD-2 文本。
Faust 标准库本身是 GRAME 的 LGPL-2.1-or-later，但带有明确例外：用 Faust 编译出的
**生成代码可以按调用方自选许可分发**，包括闭源/商业许可。因此官方 DLL 里的生成
代码按 sfizz 的 BSD-2 分发，不把 Motiflow 拉进 LGPL。

这个例外文本在 `licenses/deps/FAUST-GRAME-EXCEPTION.txt`；STK 部分的许可见
`licenses/deps/STK-4.3.txt`。

## 说明

- 我们只是**原样使用 sfizz 官方 DLL**，没有改 sfizz 源码，也没有单独再分发
  这些库的源码；动态链接的 `sfizz.dll` 可由用户自行替换。
- 校验方式：DLL 的符号表里能看到 `absl` / `pugi` / `faust` 命名空间，和 sfizz
  构建脚本里的静态依赖一致；`grep -aic absl vendor/sfizz/bin/sfizz.dll` 非零。
- 完整的上游依赖清单见 sfizz 仓库的 `cmake/` 与 `external/`：
  <https://github.com/sfztools/sfizz>；所有全文都标了上游文件名，便于复核。
- 如果将来把 sfizz.dll 换成自己编译的版本，请按那次实际链接的库更新本文件
  与 `licenses/` 下的全文（`package-portable.ps1` 缺文件会直接失败）。