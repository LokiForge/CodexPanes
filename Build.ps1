param([switch]$SkipBuild)

$ErrorActionPreference = 'Stop'
$target = Join-Path $PSScriptRoot 'target'
$release = Join-Path $target 'release\CodexPanes.exe'

if (-not $SkipBuild) {
    # Resolve Cargo.toml, Cargo.lock and the static MSVC CRT config from this repo.
    $toolchain = $env:RUSTUP_TOOLCHAIN
    Push-Location -LiteralPath $PSScriptRoot
    try {
        if (-not $toolchain) { $env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc' }
        cargo build --release --locked
        if ($LASTEXITCODE -ne 0) { throw 'Cargo release build failed.' }
    } finally {
        $env:RUSTUP_TOOLCHAIN = $toolchain
        Pop-Location
    }
}
if (-not (Test-Path -LiteralPath $release -PathType Leaf)) {
    throw 'Missing target/release/CodexPanes.exe. Build with stable x86_64-pc-windows-msvc first.'
}

$dist = Join-Path $PSScriptRoot 'dist'
$standalone = Join-Path $dist 'CodexPanes.exe'
New-Item -ItemType Directory -Path $dist -Force | Out-Null
foreach ($directory in @($target, $dist)) {
    $item = Get-Item -LiteralPath $directory -Force
    if (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a local build directory: $directory"
    }
}
Copy-Item -LiteralPath $release -Destination $standalone -Force
Write-Output $standalone
