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
            LICENSES\             第三方许可与署名
            使用说明.txt
        dist\motiflow-<版本>-win64-portable.zip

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
    把 vendor\pianos\ 一起打进包。Headroom Piano 约 150 MB，且是 CC-BY 4.0，
    分发时必须保留署名（脚本会写进 LICENSES\THIRD-PARTY.txt）。
    只精确复制 vendor\pianos 这一个目录：vendor\ 下的开发期 vendored crate
    （vendor\winit）和 vendor\sfizz 源码都不会进包。音色没真正打包成功时不写署名。

.PARAMETER NoZip
    只生成目录，不压 zip。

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
    [switch]$NoZip
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path (Join-Path $repo "Cargo.toml"))) {
    throw "找不到仓库根：$repo"
}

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

# ---- 编译 ---------------------------------------------------------------------
if (-not $SkipBuild) {
    # 编译要临时改两个环境变量，而它们属于**进程环境**：在交互式会话里跑完脚本
    # 之后 cargo 接着用的还是同一个环境。所以先把原值记下来（包括「原本就没设置」），
    # 在 finally 里恢复——cargo 报错、Ctrl+C 都不会把会话里的 RUSTFLAGS 弄丢或弄脏。
    $envSnapshot = @{}
    foreach ($key in @("RUSTFLAGS", "CARGO_PROFILE_RELEASE_STRIP")) {
        $envSnapshot[$key] = [System.Environment]::GetEnvironmentVariable(
            $key,
            [System.EnvironmentVariableTarget]::Process
        )
    }
    try {
        if ($DynamicCrt) {
            Write-Step "编译 release（动态 CRT）"
            Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
        } else {
            Write-Step "编译 release（静态 CRT，不依赖 VC 运行时）"
            $env:RUSTFLAGS = "-C target-feature=+crt-static"
        }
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

Copy-Item -LiteralPath $binary -Destination (Join-Path $stage "motiflow.exe")
Copy-Item -LiteralPath (Join-Path $repo "vendor/sfizz/bin/sfizz.dll") -Destination (Join-Path $stage "sfizz.dll")

# 随包音色：UI 的 warm_pad 和 chiptune 示例都从 exe 旁 assets\ 解析。
Copy-Item -LiteralPath (Join-Path $repo "assets") -Destination (Join-Path $stage "assets") -Recurse

New-Item -ItemType Directory -Path (Join-Path $stage "projects") | Out-Null
Write-File -Path (Join-Path $stage "projects/README.txt") -Content @"
这个目录是 Motiflow 的默认工程目录（文件 → 另存为 默认落在这里）。
工程是单个 .mtfl 文件：MIDI + 音频素材 + VST3 state 都在里面，拷走一个文件就够。
"@

# 只有真正把 vendor\pianos 打进包才写 Headroom 的 CC-BY 署名（见下面 LICENSES 段）。
$pianosIncluded = $false
if ($IncludePianos) {
    $pianosSrc = Join-Path $repo "vendor/pianos"
    if (Test-Path $pianosSrc -PathType Container) {
        Write-Step "打包 vendor\pianos（约 150 MB，注意 CC-BY 署名）"
        # 只精确复制 vendor\pianos：不要复制 vendor\ 根，否则 vendor\winit 的
        # 整棵 Rust 源码树（以及将来新增的 vendored crate）会跟着进发布包。
        $vendorStage = Join-Path $stage "vendor"
        New-Item -ItemType Directory -Path $vendorStage -Force | Out-Null
        Copy-Item -LiteralPath $pianosSrc -Destination $vendorStage -Recurse -ErrorAction Stop
        # 以实际落盘结果为准：署名只跟着真正打进包的音色走。
        $pianosIncluded = Test-Path (Join-Path $stage "vendor/pianos") -PathType Container
        if (-not $pianosIncluded) {
            Write-Warning "vendor\pianos 没复制到 $stage\vendor\pianos，按未打包处理（不写 Headroom 署名）"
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

# ---- 许可与署名 ---------------------------------------------------------------
New-Item -ItemType Directory -Path (Join-Path $stage "LICENSES") | Out-Null
Copy-Item -LiteralPath (Join-Path $repo "vendor/sfizz/LICENSE") -Destination (Join-Path $stage "LICENSES/sfizz-LICENSE.txt")

$thirdParty = @"
Motiflow 便携包 — 第三方组件与署名
====================================

sfizz.dll  (SFZ 采样器引擎)
  - 许可证：BSD-2-Clause，全文见 LICENSES\sfizz-LICENSE.txt
  - 上游：https://github.com/sfztools/sfizz

assets\pads\warm_pad\  和  assets\chiptune_square\
  - 项目内用 tools\gen_warm_pad.py / tools\gen_chiptune.py 生成的采样与 SFZ
  - 不含第三方采样，随仓库分发

"@
if ($pianosIncluded) {
    $thirdParty += @"
vendor\pianos\headroom\  (Headroom Piano, Yamaha C3)
  - 许可证：CC-BY 4.0
  - 作者：Bengt Nilsson（采样）/ kinwie（SFZ 转换）
  - 分发时必须保留本署名与该音色目录里的 LICENSE / README

"@
}
Write-File -Path (Join-Path $stage "LICENSES/THIRD-PARTY.txt") -Content $thirdParty

# ---- 使用说明 -----------------------------------------------------------------
$guide = @"
Motiflow $version — Windows 便携版（x64）
=======================================

解压即用：双击 motiflow.exe。不用安装，不写注册表。

目录说明
  motiflow.exe         主程序：GUI、命令行导出、MCP stdio 服务都是它
  sfizz.dll            SFZ 音源引擎；删了它所有音源轨都会离线
  projects\            默认工程目录（新建/另存为默认落在这里）
  assets\              随包音色（warm_pad、chiptune_square）
  LICENSES\            第三方许可与署名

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

# ---- 打 zip -------------------------------------------------------------------
if (-not $NoZip) {
    $zip = Join-Path $repo (Join-Path $OutDir "$name.zip")
    Write-Step "压缩 $name.zip"
    if (Test-Path $zip) {
        Remove-Item -LiteralPath $zip -Force
    }
    Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip -CompressionLevel Optimal
}

# ---- 汇总 ---------------------------------------------------------------------
$exeSize = [math]::Round((Get-Item (Join-Path $stage "motiflow.exe")).Length / 1MB, 1)
Write-Host ""
Write-Step "完成"
Write-Host ("    目录: {0}" -f $stage)
if (-not $NoZip) {
    $zipSize = [math]::Round((Get-Item (Join-Path $repo (Join-Path $OutDir "$name.zip"))).Length / 1MB, 1)
    Write-Host ("    zip : {0} ({1} MB)" -f (Join-Path $repo (Join-Path $OutDir "$name.zip")), $zipSize)
}
Write-Host ("    exe : {0} MB" -f $exeSize)
Write-Host "    自检: 双击 motiflow.exe，或跑 motiflow.exe --offline --seconds 2 看 peak/rms"