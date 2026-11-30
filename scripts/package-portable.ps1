#Requires -Version 5.1
<#
.SYNOPSIS
    打 Motiflow 的 Windows 便携包（解压即用，不需要安装，不写注册表）。

.DESCRIPTION
    产物：
        dist\motiflow-<版本>-win64-portable\
            motiflow.exe          主程序（GUI / --mcp-stdio / 命令行导出都是它）
            sfizz.dll             SFZ 音源引擎（运行时 LoadLibrary）
            assets\               随包音色（warm_pad / chiptune_square）
            projects\             默认工程目录（exe 旁边，拷走就带着）
            LICENSES\             项目许可、sfizz 及其子依赖、Rust 依赖闭包逐包许可
            使用说明.txt
        dist\motiflow-<版本>-win64-portable.zip

    LICENSES\ 的结构（全部由脚本生成，不要手改）：
        MOTIFLOW-LICENSE.txt     项目自身的 MIT 全文
        THIRD-PARTY.txt          总索引（人类入口）
        SFIZZ-LICENSE.txt        sfizz.dll 的 BSD-2-Clause 全文
        SFIZZ-THIRD-PARTY.txt    sfizz.dll 里静态链的第三方库说明
        SFIZZ-Apache-2.0.txt     Abseil 的 Apache-2.0 标准全文
        SFIZZ-MIT-pugixml.txt    pugixml 的 MIT 全文（含版权行）
        SFIZZ-DEPS\              其他静态依赖与 Faust LGPL 例外全文
        RUST-THIRD-PARTY.txt     依赖闭包里每个 crate 的 name/version/许可/仓库
        RUST\<name>-<version>\   从 cargo registry 源码目录原样复制来的许可全文

    许可收集需要一个 Python 3 解释器（`py -3` / `python` / `python3` 任一可用即可），
    并会调用 `cargo tree` / `cargo metadata`。任何一步失败，脚本直接报错退出，
    并且删掉半成品目录——绝不产出缺许可的包。

    默认用 `-C target-feature=+crt-static` 编译：exe 不依赖 VCRUNTIME140.dll，
    拷到没装 VC 运行时的机器上双击就能跑。要沿用普通动态 CRT 构建就加 -DynamicCrt，
    脚本会把 vcruntime140.dll 一起放进包里（需要本机装了 VS 2022）。

.PARAMETER OutDir
    输出目录（相对仓库根），默认 dist。

.PARAMETER SkipBuild
    不重新编译，直接打包现成的 target\release\motiflow.exe。

.PARAMETER DynamicCrt
    不用静态 CRT，改为把 vcruntime140.dll 一起带上。

.PARAMETER IncludePianos
    把 vendor\pianos\ 里**白名单内**的音色目录打进包。目前只允许 headroom/
    （Headroom Piano，约 150 MB，CC-BY 4.0，分发时必须保留署名）；
    vendor\pianos\ 下其他子目录一律跳过并警告——来源没有明确授权的东西
    不能顺手打进发布包。只精确复制白名单目录：vendor\ 下的开发期 vendored crate
    （vendor\winit）和 vendor\sfizz 源码都不会进包。音色没真正打包成功时不写署名。

.PARAMETER NoZip
    只生成目录，不压 zip。

.PARAMETER PythonExe
    指定 Python 3 解释器路径（默认自动找 py -3 / python / python3）。

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\package-portable.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\package-portable.ps1 -SkipBuild -NoZip
#>
[CmdletBinding()]
param(
    [string]$OutDir = "dist",
    [switch]$SkipBuild,
    [switch]$DynamicCrt,
    [switch]$IncludePianos,
    [switch]$NoZip,
    [string]$PythonExe = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path (Join-Path $repo "Cargo.toml"))) {
    throw "找不到仓库根：$repo"
}

# vendor\pianos 下允许随包分发的音色目录。新增音色必须先确认许可（CC-BY 4.0 这类
# 允许再分发、要求署名的），再往这里加名字，并在下面的署名段补上作者/来源。
$pianoAllowlist = @("headroom")

function Write-Step {
    param([string]$Message)
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Write-File {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )
    # Windows PowerShell 5.1 的 UTF8 带 BOM，记事本/写字板都不会乱码。
    Set-Content -LiteralPath $Path -Value $Content -Encoding UTF8
}

# ---- 版本号：取 [workspace.package] 里的 version -------------------------------
$cargoToml = Get-Content -LiteralPath (Join-Path $repo "Cargo.toml") -Raw
$sectionMatch = [regex]::Match($cargoToml, '(?ms)^\[workspace\.package\](?<body>.*?)(?=^\[|\z)')
if (-not $sectionMatch.Success) {
    throw "Cargo.toml 里没有 [workspace.package] 段"
}
$versionMatch = [regex]::Match($sectionMatch.Groups["body"].Value, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) {
    throw "读不到 workspace 版本号"
}
$version = $versionMatch.Groups[1].Value

$name = "motiflow-$version-win64-portable"
$stage = Join-Path $repo (Join-Path $OutDir $name)
$binary = Join-Path $repo "target/release/motiflow.exe"

# ---- 找 Python 3（许可收集脚本要用） -----------------------------------------
function Resolve-Python {
    param([string]$Explicit)

    $candidates = @()
    if ($Explicit) {
        if (-not (Test-Path -LiteralPath $Explicit)) {
            throw "指定的 Python 不存在：$Explicit"
        }
        $candidates += , @($Explicit)
    } else {
        # py 启动器最靠谱：只有真装了 Python 才会有。没装 Python 的机器上
        # python / python3 可能是 Microsoft Store 的「应用执行别名」占位符。
        $candidates += , @("py", "-3")
        $candidates += , @("python")
        $candidates += , @("python3")
    }

    foreach ($candidate in $candidates) {
        $exe = [string]$candidate[0]
        $pre = @()
        if ($candidate.Count -gt 1) {
            $pre = @($candidate[1..($candidate.Count - 1)])
        }
        $command = Get-Command $exe -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if (-not $command) { continue }
        $output = ""
        try {
            $output = (& $command.Source @pre --version 2>&1 | Out-String).Trim()
        } catch {
            continue
        }
        if ($LASTEXITCODE -ne 0) { continue }
        if ($output -notmatch '^Python 3\.') {
            Write-Warning "$exe 不是 Python 3（$output），跳过"
            continue
        }
        return [pscustomobject]@{
            Exe     = $command.Source
            PreArgs = $pre
            Version = $output
        }
    }

    throw ("许可收集需要 Python 3：找不到 py -3 / python / python3。" +
        "装一个 Python 3（或用 -PythonExe 指定解释器）再重试；缺许可的包不能发出去。")
}

# ---- 先确认许可收集的依赖齐了，再花几分钟编译 --------------------------------
$collector = Join-Path $repo "scripts/collect-rust-licenses.py"
if (-not (Test-Path -LiteralPath $collector)) {
    throw "找不到许可收集脚本：$collector"
}
if (-not (Test-Path -LiteralPath (Join-Path $repo "LICENSE"))) {
    throw "找不到项目 LICENSE：$(Join-Path $repo 'LICENSE')（MIT 全文必须随包）"
}
$sfizzDepsPreflight = Join-Path $repo "vendor/sfizz/licenses/deps"
if (-not (Test-Path -LiteralPath $sfizzDepsPreflight)) {
    throw "找不到 $sfizzDepsPreflight（sfizz.dll 静态依赖的许可全文必须随包）"
}
if (@(Get-ChildItem -LiteralPath $sfizzDepsPreflight -File).Count -lt 10) {
    throw "$sfizzDepsPreflight 许可文件少于 10 个；疑似不完整，不出包"
}
# 许可收集要用 Python 3：放在编译之前检查，装机不全时别白等一次 release 编译。
$python = Resolve-Python -Explicit $PythonExe

# ---- 编译 ---------------------------------------------------------------------
if (-not $SkipBuild) {
    # 编译要临时改两个环境变量，而它们属于**进程环境**：在交互式会话里跑完脚本
    # 之后 cargo 接着用的还是同一个环境。所以先把原值记下来（包括「原本就没设置」），
    # 在 finally 里恢复——cargo 报错、Ctrl+C 都不会把会话里的 RUSTFLAGS 弄丢或弄脏。
    $envSnapshot = @{}
    foreach ($key in @("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_PROFILE_RELEASE_STRIP")) {
        $envSnapshot[$key] = [System.Environment]::GetEnvironmentVariable(
            $key,
            [System.EnvironmentVariableTarget]::Process
        )
    }
    try {
        # 发布 exe 不该带构建机的用户名/源码绝对路径。Rust 的 panic 位置会把
        # `C:\Users\<name>\.cargo\...` 和仓库路径写进字符串；用 remap 在编译期换掉。
        # 用 CARGO_ENCODED_RUSTFLAGS（US 分隔）而不是 RUSTFLAGS，路径里有空格也不会被拆错。
        $rustArgs = @()
        if ($DynamicCrt) {
            Write-Step "编译 release（动态 CRT，路径已脱敏）"
        } else {
            Write-Step "编译 release（静态 CRT，不依赖 VC 运行时，路径已脱敏）"
            $rustArgs += @("-C", "target-feature=+crt-static")
        }
        if ($env:USERPROFILE) {
            $rustArgs += "--remap-path-prefix=$($env:USERPROFILE)=build-home"
        }
        $rustArgs += "--remap-path-prefix=$repo=motiflow-src"
        $env:CARGO_ENCODED_RUSTFLAGS = ($rustArgs -join ([char]0x1F))
        Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
        # 去掉符号表：便携包不需要 debuginfo，几十 MB 的差距。
        $env:CARGO_PROFILE_RELEASE_STRIP = "symbols"
        Push-Location $repo
        try {
            & cargo build --release --locked -p motiflow-app
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build 失败（退出码 $LASTEXITCODE）"
            }
        } finally {
            Pop-Location
        }
    } finally {
        foreach ($key in $envSnapshot.Keys) {
            # $null = 原本没有这个变量；SetEnvironmentVariable 传 $null 正好把它删掉。
            [System.Environment]::SetEnvironmentVariable(
                $key,
                $envSnapshot[$key],
                [System.EnvironmentVariableTarget]::Process
            )
        }
    }
}

if (-not (Test-Path $binary)) {
    throw "找不到 $binary；先跑一次不带 -SkipBuild 的打包，或 cargo build --release -p motiflow-app"
}

# ---- 找 vcruntime140.dll（只有 -DynamicCrt 才需要） ---------------------------
function Find-X64RuntimeDll {
    param([Parameter(Mandatory = $true)][string]$FileName)
    $candidates = @()
    if ($env:VCToolsRedistDir) {
        $candidates += $env:VCToolsRedistDir
    }
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $install = & $vswhere -latest -products * -property installationPath 2>$null
        if ($install) {
            $candidates += (Join-Path $install "VC\Redist\MSVC")
        }
    }
    foreach ($root in $candidates) {
        if (-not (Test-Path $root)) { continue }
        $hit = Get-ChildItem -LiteralPath $root -Filter $FileName -Recurse -File -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\' } |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1
        if ($hit) { return $hit.FullName }
    }
    return $null
}

# ---- 组装目录 -----------------------------------------------------------------
Write-Step "整理 $name"
if (Test-Path $stage) {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
New-Item -ItemType Directory -Path $stage | Out-Null

try {
    Copy-Item -LiteralPath $binary -Destination (Join-Path $stage "motiflow.exe")
    Copy-Item -LiteralPath (Join-Path $repo "vendor/sfizz/bin/sfizz.dll") -Destination (Join-Path $stage "sfizz.dll")

    # 随包音色：UI 的 warm_pad 和 chiptune 示例都从 exe 旁 assets\ 解析。
    Copy-Item -LiteralPath (Join-Path $repo "assets") -Destination (Join-Path $stage "assets") -Recurse

    New-Item -ItemType Directory -Path (Join-Path $stage "projects") | Out-Null
    Write-File -Path (Join-Path $stage "projects/README.txt") -Content @"
这个目录是 Motiflow 的默认工程目录（文件 → 另存为 默认落在这里）。
工程是单个 .mtfl 文件：MIDI + 音频素材 + VST3 state 都在里面，拷走一个文件就够。
"@

    # 只有真正把 vendor\pianos 里白名单内的音色打进包，才写对应的 CC-BY 署名。
    $includedPianos = @()
    if ($IncludePianos) {
        $pianosSrc = Join-Path $repo "vendor/pianos"
        if (Test-Path $pianosSrc -PathType Container) {
            Write-Step "打包 vendor\pianos（白名单：$($pianoAllowlist -join ', ')；Headroom 约 150 MB，注意 CC-BY 署名）"
            $vendorStage = Join-Path $stage "vendor/pianos"
            New-Item -ItemType Directory -Path $vendorStage -Force | Out-Null
            foreach ($child in Get-ChildItem -LiteralPath $pianosSrc -Directory) {
                if ($pianoAllowlist -notcontains $child.Name) {
                    Write-Warning "vendor\pianos\$($child.Name) 不在允许分发的音色白名单里，跳过（不打包、不署名）"
                    continue
                }
                # 逐个白名单目录精确复制：不要复制 vendor\ 根，否则 vendor\winit 的整棵
                # Rust 源码树（以及将来新增的 vendored crate）会跟着进发布包。
                Copy-Item -LiteralPath $child.FullName -Destination $vendorStage -Recurse -ErrorAction Stop
                $landed = Join-Path $vendorStage $child.Name
                if (Test-Path $landed -PathType Container) {
                    $includedPianos += $child.Name
                } else {
                    Write-Warning "vendor\pianos\$($child.Name) 没复制到 $landed，按未打包处理（不写署名）"
                }
            }
            foreach ($loose in Get-ChildItem -LiteralPath $pianosSrc -File) {
                Write-Warning "vendor\pianos\$($loose.Name) 是音色目录之外的文件，跳过"
            }
            if ($includedPianos.Count -eq 0) {
                Write-Warning "vendor\pianos 下没有白名单内的音色被打了进去，按未打包处理（不写 Headroom 署名）"
            }
        } else {
            Write-Warning "vendor\pianos 不存在，跳过（不写 Headroom 署名）"
        }
    }

    if ($DynamicCrt) {
        $runtime = Find-X64RuntimeDll -FileName "vcruntime140.dll"
        if (-not $runtime) {
            throw "找不到 x64 的 vcruntime140.dll；装 VS 2022 的 VC 运行时，或去掉 -DynamicCrt 改用静态 CRT"
        }
        Write-Step "带上 $runtime"
        Copy-Item -LiteralPath $runtime -Destination (Join-Path $stage "vcruntime140.dll")
    }

    # ---- 许可与署名 -----------------------------------------------------------
    Write-Step "整理 LICENSES"
    $licenseDir = Join-Path $stage "LICENSES"
    New-Item -ItemType Directory -Path $licenseDir | Out-Null

    # 1) 项目自身的 MIT
    $projectLicense = Join-Path $repo "LICENSE"
    if (-not (Test-Path -LiteralPath $projectLicense)) {
        throw "找不到项目 LICENSE：$projectLicense（MIT 全文必须随包）"
    }
    Copy-Item -LiteralPath $projectLicense -Destination (Join-Path $licenseDir "MOTIFLOW-LICENSE.txt")

    # 2) sfizz.dll：BSD-2-Clause 全文 + 它静态链进来的第三方库（说明 + 许可全文）
    $sfizzLicense = Join-Path $repo "vendor/sfizz/LICENSE"
    $sfizzThirdParty = Join-Path $repo "vendor/sfizz/THIRD-PARTY.md"
    # Abseil 是 Apache-2.0、pugixml 是 MIT：两种许可都要求把**全文**随二进制分发，
    # 只给链接不够，所以这两个文件是硬依赖（缺了就不出包）。
    $sfizzSubLicenses = @(
        @{ Source = "vendor/sfizz/licenses/Apache-2.0.txt"; Target = "SFIZZ-Apache-2.0.txt" },
        @{ Source = "vendor/sfizz/licenses/MIT-pugixml.txt"; Target = "SFIZZ-MIT-pugixml.txt" }
    )
    if (-not (Test-Path -LiteralPath $sfizzLicense)) {
        throw "找不到 $sfizzLicense（sfizz.dll 的许可全文必须随包）"
    }
    if (-not (Test-Path -LiteralPath $sfizzThirdParty)) {
        throw "找不到 $sfizzThirdParty（sfizz.dll 静态链的第三方说明必须随包）"
    }
    Copy-Item -LiteralPath $sfizzLicense -Destination (Join-Path $licenseDir "SFIZZ-LICENSE.txt")
    Copy-Item -LiteralPath $sfizzThirdParty -Destination (Join-Path $licenseDir "SFIZZ-THIRD-PARTY.txt")
    foreach ($entry in $sfizzSubLicenses) {
        $source = Join-Path $repo $entry.Source
        if (-not (Test-Path -LiteralPath $source)) {
            throw ("找不到 $source（sfizz.dll 静态链的 Abseil/pugixml 许可全文必须随包，" +
                "Apache-2.0 与 MIT 都要求随二进制分发许可副本）")
        }
        Copy-Item -LiteralPath $source -Destination (Join-Path $licenseDir $entry.Target)
    }
    # sfizz 里还静态链了 atomic_queue / KISS FFT / dr_libs / WavPack / STK 等。
    # 这些许可证多要求随二进制附带声明，整目录复制；少文件就失败，避免漏项。
    $sfizzDeps = Join-Path $repo "vendor/sfizz/licenses/deps"
    if (-not (Test-Path -LiteralPath $sfizzDeps)) {
        throw "找不到 $sfizzDeps（sfizz.dll 静态依赖的许可全文必须随包）"
    }
    $sfizzDepFiles = @(Get-ChildItem -LiteralPath $sfizzDeps -File)
    if ($sfizzDepFiles.Count -lt 10) {
        throw "sfizz 依赖许可目录只有 $($sfizzDepFiles.Count) 个文件；疑似不完整，不出包"
    }
    $sfizzDepsDest = Join-Path $licenseDir "SFIZZ-DEPS"
    New-Item -ItemType Directory -Path $sfizzDepsDest | Out-Null
    foreach ($file in $sfizzDepFiles) {
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $sfizzDepsDest $file.Name)
    }

    # 3) Rust 依赖闭包的逐包许可（由 Python 脚本按真实依赖闭包生成）
    Write-Step "收集 Rust 依赖许可（$($python.Version) → LICENSES\RUST）"
    $collectorArgs = @()
    $collectorArgs += $python.PreArgs
    $collectorArgs += $collector
    $collectorArgs += @("--out", $licenseDir, "--repo", $repo)
    Push-Location $repo
    try {
        & $python.Exe @collectorArgs
        $collectorExit = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    if ($collectorExit -ne 0) {
        throw ("许可收集失败（scripts/collect-rust-licenses.py 退出码 $collectorExit）；" +
            "不生成缺许可的包。上面几行有 cargo/python 的原始报错。")
    }
    $rustIndex = Join-Path $licenseDir "RUST-THIRD-PARTY.txt"
    $rustSummaryPath = Join-Path $licenseDir "RUST/summary.json"
    if (-not (Test-Path -LiteralPath $rustIndex) -or -not (Test-Path -LiteralPath $rustSummaryPath)) {
        throw "许可收集没产出 RUST-THIRD-PARTY.txt / RUST\summary.json；不生成缺许可的包"
    }
    $rustSummary = Get-Content -LiteralPath $rustSummaryPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $rustCrateCount = [int]$rustSummary.crates
    $rustFileCount = [int]$rustSummary.license_files
    $rustMissingText = [int]$rustSummary.missing_text
    $fontLicenseFiles = @($rustSummary.font_license_files | Where-Object { $_ })
    $mp3Crates = @($rustSummary.mp3_crates | Where-Object { $_ })
    if ($rustCrateCount -le 0) {
        throw "许可清单里没有任何 crate；不生成缺许可的包"
    }
    if ($rustMissingText -ne 0) {
        throw "许可清单里有 $rustMissingText 个 crate 缺许可全文；不生成缺许可的包"
    }
    if ($fontLicenseFiles.Count -eq 0) {
        # exe 里编译进了 egui 的默认字体（OFL-1.1 / Ubuntu-font-1.0），字体文件不用打包，
        # 但这几份许可必须随包。收集不到就是闭包/registry 缓存不对。
        throw "没收集到内嵌字体的 OFL/UFL 许可文本；不生成缺许可的包"
    }
    Write-Host ("    Rust crates: {0} 个，许可文本 {1} 份，缺文本 {2} 个" -f `
            $rustCrateCount, $rustFileCount, $rustMissingText)
    $fontLicenseList = ($fontLicenseFiles | ForEach-Object { $_.Replace("/", "\") }) -join "`r`n     "
    if ($mp3Crates.Count -gt 0) {
        $mp3Note = "本包带 MP3 导出，涉及的 crate（许可全文随包，见 RUST\ 下对应目录）：" +
            "`r`n     " + ($mp3Crates -join "`r`n     ") + "`r`n   编码用纯 Rust 实现，不链接 LGPL 的 LAME。"
        $guideMp3 = ("  MP3 导出用的是纯 Rust 编码器（Apache-2.0 一类宽松许可，" +
            "许可全文见 LICENSES\RUST\），`r`n  不链接 LGPL 的 LAME，可以随包分发。")
    } else {
        $mp3Note = "这个包没有编 MP3 导出相关的 crate。"
        $guideMp3 = "  这个包没有编 MP3 导出。"
    }

    # 4) 总索引
    $thirdParty = @"
Motiflow 便携包 — 第三方组件与署名（总索引）
============================================

本文件是索引：逐包许可全文在 LICENSES\ 下的子目录与 *-LICENSE.txt 里。
Rust 那一段由 scripts\collect-rust-licenses.py 按真实依赖闭包生成，不要手改。

1. Motiflow 本体（motiflow.exe）
   许可证：MIT
   全文：LICENSES\MOTIFLOW-LICENSE.txt
   Copyright (c) 2026 Motiflow contributors

2. Rust crates（默认构建依赖闭包，共 $rustCrateCount 个，许可文本 $rustFileCount 份）
   逐包清单：LICENSES\RUST-THIRD-PARTY.txt
   许可全文：LICENSES\RUST\<name>-<version>\
   所有 crate 都随包附了许可原文；上游 crates.io 包漏发许可的（egui、AccessKit 等）
   已在源码仓库 scripts\license-overrides\ 固定副本，清单里逐条标了文本来源。
   每条还列了精确版本的 crates.io 源码包 URL（MPL-2.0 依赖的源码获取方式）。
   $mp3Note

3. 内嵌字体（egui / epaint 默认字体）
   exe 里编译进了 Hack、NotoEmoji、Ubuntu-Light、egui-icons、emoji-icon-font 等字体，
   许可为 SIL OFL-1.1 / Ubuntu-font-1.0 / MIT。字体文件本身不必随包分发
   （UI 优先用系统字体，缺字体时回退内嵌字体），但字体许可必须随包：
     $fontLicenseList
   许可原文：https://openfontlicense.org/ （OFL 1.1）
             https://ubuntu.com/legal/font-licence （Ubuntu Font Licence 1.0）

4. sfizz.dll（SFZ 采样器引擎）
   - sfizz 1.2.3，BSD-2-Clause，全文：LICENSES\SFIZZ-LICENSE.txt
   - 上游：https://github.com/sfztools/sfizz
   - DLL 里静态链了多个第三方库，许可全文全部随包（不是只给链接）：
     · Abseil (abseil-cpp) — Apache-2.0
       Copyright 2017 The Abseil Authors
       全文：LICENSES\SFIZZ-Apache-2.0.txt（Apache-2.0 标准全文）
     · pugixml — MIT
       Copyright (c) 2006-2023 Arseny Kapoulkine
       全文：LICENSES\SFIZZ-MIT-pugixml.txt
     · atomic_queue、ghc::filesystem、hiir、KISS FFT、Surge tuning、cephes、
       cpuid、dr_libs、WavPack、stb_vorbis、st_audiofile、spline、SIMDe、
       libaiff、jsl、ThreadPool、STK-4.3 等
       全文：LICENSES\SFIZZ-DEPS\（逐组件一个文件）
     · Faust 生成代码按上游 LGPL 例外随 sfizz 的 BSD-2 分发，例外文本：
       LICENSES\SFIZZ-DEPS\FAUST-GRAME-EXCEPTION.txt
   - 来源、用途与校验方式：LICENSES\SFIZZ-THIRD-PARTY.txt

5. 随包音色（assets\）
   assets\pads\warm_pad\  和  assets\chiptune_square\
   - 项目内用 tools\gen_warm_pad.py / tools\gen_chiptune.py 生成，不含第三方采样
   - 与 Motiflow 本体同许可（MIT）

"@

    if ($includedPianos -contains "headroom") {
        $thirdParty += @"
6. vendor\pianos\headroom\（Headroom Piano, Yamaha C3）
   - 许可证：CC-BY 4.0，全文：https://creativecommons.org/licenses/by/4.0/
     （音色目录里也带了一份：vendor\pianos\headroom\LICENSE）
   - 采样：Bengt Nilsson     SFZ 转换：kinwie
   - 分发时必须保留本署名与音色目录里的 LICENSE / README.md

"@
    }

    if ($DynamicCrt -and (Test-Path (Join-Path $stage "vcruntime140.dll"))) {
        $thirdParty += @"
7. vcruntime140.dll（Microsoft Visual C++ Redistributable）
   - 本包用 -DynamicCrt 打的，按 Microsoft 的「Microsoft Visual Studio 可分发代码」
     条款随附该 DLL。
   - Microsoft 的条款全文不随本包，官方说明：
     https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files
     本机 VS 安装目录下的 redist.txt（VC\Redist\MSVC\<版本>\）里也有全文。

"@
    }
    Write-File -Path (Join-Path $licenseDir "THIRD-PARTY.txt") -Content $thirdParty

    # ---- 使用说明 -------------------------------------------------------------
    $guide = @"
Motiflow $version — Windows 便携版（x64）
=======================================

解压即用：双击 motiflow.exe。不用安装，不写注册表。

目录说明
  motiflow.exe         主程序：GUI、命令行导出、MCP stdio 服务都是它
  sfizz.dll            SFZ 音源引擎；删了它所有音源轨都会离线
  projects\            默认工程目录（新建/另存为默认落在这里）
  assets\              随包音色（warm_pad、chiptune_square）
  LICENSES\            许可与署名：THIRD-PARTY.txt 是总索引，
                       RUST-THIRD-PARTY.txt + RUST\ 是每个 Rust 依赖的许可全文

要不要装什么
  不用装。exe 是静态 CRT 构建，没有 VC 运行时分发依赖；Windows 10/11 x64 直接跑。
  （用 -DynamicCrt 打的包会多一个 vcruntime140.dll，那个必须留在 exe 旁边。）

程序会写哪些地方
  工程默认写在 exe 旁的 projects\（MOTIFLOW_PROJECT_DIR=<目录> 可改）。
  设置、最近工程、音源登记表在 %APPDATA%\motiflow（MOTIFLOW_CONFIG_DIR=<目录> 可改），
  这只是数据目录，不是安装：删掉就回到初始状态。

命令行
  motiflow.exe --list-devices            列出输出设备
  motiflow.exe --offline --seconds 2     不开声卡渲染一段，看 peak/rms
  motiflow.exe --render out.wav          导出 WAV（--render-bits 16|24|32f）
  motiflow.exe --render-stems stems\     分轨导出
  motiflow.exe --export-midi out.mid     导出 MIDI
  motiflow.exe --help                    完整参数

$guideMp3

MCP stdio 服务（给 AI 客户端用）
  客户端直接启动这个 exe，不要套 shell：
    motiflow.exe --mcp-stdio "D:\music\song.mtfl"
  Claude Desktop 一类的配置里写绝对路径：
    {
      "mcpServers": {
        "motiflow": {
          "command": "D:\\motiflow-portable\\motiflow.exe",
          "args": ["--mcp-stdio", "D:\\music\\song.mtfl"]
        }
      }
    }
  stdout 只走 JSON-RPC，诊断都在 stderr。

音色库
  随包只有两个小音色。要 Headroom Piano 这类大库：把解压好的目录放到
  vendor\pianos\headroom\，然后 文件 → 导入音源… 选 .sfz；
  或者用 文件 → 导入音源目录… 扫你放音色的目录。
  音色库本身不进包、也不复制采样，工程里只记 SFZ 路径。

VST3 乐器
  便携包只是不带插件；把 .vst3 放哪都行，导入时选到它即可。
  插件自带的运行时/授权由插件自己负责。

已知限制
  - 未做代码签名：其他机器上首次运行会被 SmartScreen 拦一次（更多信息 → 仍要运行）。
  - 放在 Program Files 这类只读目录里时，projects\ 会写不进去；
    便携包就放用户目录或 U 盘。
"@
    Write-File -Path (Join-Path $stage "使用说明.txt") -Content $guide
} catch {
    # 半成品（尤其缺许可的）绝不能留在 dist\ 里被误发出去。
    Write-Warning "打包失败：删掉半成品 $stage"
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
    throw
}

# ---- 打 zip -------------------------------------------------------------------
if (-not $NoZip) {
    $zip = Join-Path $repo (Join-Path $OutDir "$name.zip")
    Write-Step "压缩 $name.zip"
    try {
        if (Test-Path $zip) {
            Remove-Item -LiteralPath $zip -Force
        }
        Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip -CompressionLevel Optimal
        $sha = [System.Security.Cryptography.SHA256]::Create()
        $stream = [System.IO.File]::OpenRead($zip)
        try {
            $hashBytes = $sha.ComputeHash($stream)
        } finally {
            $stream.Dispose()
            $sha.Dispose()
        }
        $hash = -join ($hashBytes | ForEach-Object { $_.ToString("x2") })
        # 校验和文件必须是纯 ASCII（不能带 UTF-8 BOM），否则 sha256sum -c 会认不出。
        [System.IO.File]::WriteAllText(
            "$zip.sha256",
            ("{0}  {1}`n" -f $hash, "$name.zip"),
            [System.Text.Encoding]::ASCII
        )
    } catch {
        if (Test-Path -LiteralPath $zip) {
            Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath "$zip.sha256") {
            Remove-Item -LiteralPath "$zip.sha256" -Force -ErrorAction SilentlyContinue
        }
        throw
    }
}

# ---- 汇总 ---------------------------------------------------------------------
$exeSize = [math]::Round((Get-Item (Join-Path $stage "motiflow.exe")).Length / 1MB, 1)
$licenseCount = (Get-ChildItem -LiteralPath (Join-Path $stage "LICENSES") -Recurse -File | Measure-Object).Count
Write-Host ""
Write-Step "完成"
Write-Host ("    目录: {0}" -f $stage)
if (-not $NoZip) {
    $zipSize = [math]::Round((Get-Item (Join-Path $repo (Join-Path $OutDir "$name.zip"))).Length / 1MB, 1)
    Write-Host ("    zip : {0} ({1} MB)" -f (Join-Path $repo (Join-Path $OutDir "$name.zip")), $zipSize)
}
Write-Host ("    exe : {0} MB" -f $exeSize)
Write-Host ("    许可: {0} 个文件（LICENSES\THIRD-PARTY.txt 是总索引）" -f $licenseCount)
Write-Host "    自检: 双击 motiflow.exe，或跑 motiflow.exe --offline --seconds 2 看 peak/rms"
