# 仅对当前构建进程设置工具路径，已有 Rust 环境优先。
$ErrorActionPreference = 'Stop'
$originalPath = $env:Path
$originalCargoHome = $env:CARGO_HOME
$originalFlags = $env:RUSTFLAGS
Push-Location -LiteralPath $PSScriptRoot
try {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        $cache = Join-Path $env:LOCALAPPDATA 'SnipKitBuild'
        $toolchain = Join-Path $cache 'rustup\toolchains\stable-x86_64-pc-windows-gnu'
        $tools = Join-Path $cache 'mingw64\bin'
        if (-not (Test-Path -LiteralPath "$toolchain\bin\cargo.exe")) {
            throw '请安装 Rust stable 和对应的 Windows 构建工具。'
        }
        $git = Get-Command git -ErrorAction Stop
        $gitBin = Join-Path (Split-Path (Split-Path $git.Source)) 'mingw64\bin'
        $env:CARGO_HOME = Join-Path $cache 'cargo'
        $env:Path = "$toolchain\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$toolchain\bin;$env:Path;$tools;$gitBin"
        $env:RUSTFLAGS = "-C dlltool=$tools\dlltool.exe"
    }
    cargo test --locked
    if ($LASTEXITCODE -ne 0) { throw '测试未通过' }
    cargo build --locked --release
    if ($LASTEXITCODE -ne 0) { throw '构建失败' }
    New-Item -ItemType Directory -Force -Path '.\dist' | Out-Null
    Copy-Item -LiteralPath '.\target\release\snipkit.exe' -Destination '.\dist\SnipKit.exe'
    Get-Item -LiteralPath '.\dist\SnipKit.exe' | Select-Object FullName,Length
} finally {
    $env:Path = $originalPath
    $env:CARGO_HOME = $originalCargoHome
    $env:RUSTFLAGS = $originalFlags
    Pop-Location
}
