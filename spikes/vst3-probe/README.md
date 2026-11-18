# VST3 加载/信号探针

独立进程的最小 VST3 探头，用于验证：

- 模块、工厂、component/controller 能否加载；
- 总线/参数/MIDI 映射是什么；
- 能否通过 `IEventList` 送入 Note/CC，并通过 `process()` 得到非零音频；
- component/controller state 能否往返；
- `createView("editor")` 在某个插件上是否还活着。

不接音频设备，不写工程，不实现完整宿主。它是取证/回归工具，不是产品代码。

## 运行

优先直接加载完整插件（比 2MB 的 `Kontakt 8.vst3` 外壳完整；探针会先调用
可选的 `InitDll`）：

```bash
cargo build --manifest-path spikes/vst3-probe/Cargo.toml

cd '%KONTAKT_VST3%/Kontakt 8/x64'
PATH='%KONTAKT_VST3%/Kontakt 8/x64:%KONTAKT_VST3%/Kontakt 8/x64/VST3:'"$PATH" \
  '<repo>/spikes/vst3-probe/target/debug/vst3-probe.exe' \
  '%KONTAKT_VST3%\Kontakt 8\x64\Kontakt 8.vst3plugin'
```

旧 Portable 外壳的取证命令仍可用，但 `createView` 会崩：

```bash
cd '%KONTAKT_VST3%/Kontakt 8/x64/VST3'
PATH='%KONTAKT_VST3%/Kontakt 8/x64:%KONTAKT_VST3%/Kontakt 8/x64/VST3:'"$PATH" \
  '<repo>/spikes/vst3-probe/target/debug/vst3-probe.exe' \
  '%KONTAKT_VST3%\Kontakt 8\x64\VST3\Kontakt 8.vst3'
```

探针默认发送 32 个 512 帧块：第 0 块 CC64=127、CC1=64、CC11=100、NoteOn 60/100，
第 24 块 NoteOff 60。每块打印 `getEventCount`/`getEvent` 调用次数和输出峰值。

## 可选参数

```text
--editor          额外调用 IEditController::createView("editor")
--state <file>    把文件字节直接交给 IComponent/IEditController 的 setState
```

`--state` 只用于实验。把 `.nki` 直接当 VST3 state 注入，Kontakt 会接受并原样返回，但
不会因此加载乐器。

## 对照插件

`vst3-host` 仓库的 TestSynth 能证明探针的事件/音频链路本身是通的：

```bash
cargo build --manifest-path target/vst3-host-src/test-plugin/Cargo.toml
spikes/vst3-probe/target/debug/vst3-probe.exe \
  target/vst3-host-src/target/debug/vst3_host_testplug.dll
```

期望：第 0 块 `events=4, getEvent=4`，峰值约 `0.167`；32/32 块非零。

## 已知结论

- 完整 `Kontakt 8.vst3plugin` 能加载，并报告 4145 个参数、16 个 MIDI 单元和
  MIDI mapping；事件也读到了，但默认没有音色，所以输出全 0。这不是 MIDI 没送到。
- NKI 不是可用的 component state chunk：完整插件收到 NKI 字节后 `getState()` 返回
  0 字节，也不能靠 `setState` 直接加载。
- 完整插件的 `createView` 能返回 view，但 `getSize` 返回 `0x8000FFFF`；插件引用的
  `ni-platform.dll` 当前不存在，`resources_ENG/lib_ENG` 也缺失。2MB 外壳仍会直接崩。
  TestSynth 在同一个探针里可以正常 `createView`（`480x320`），所以这是 Kontakt 包
  缺平台资源，不是探针完全没有编辑器能力。
- 编辑器/实机音色验收必须换正常安装的 Kontakt 8（Native Access 安装，而不是 Portable
  包），并加载已授权音色。
