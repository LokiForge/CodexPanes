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
$stage = Join-Path $dist 'Windows-plugin'
$archive = Join-Path $dist 'CodexPanes-Windows-plugin.zip'
$source = Join-Path $PSScriptRoot 'PluginSource'
$bin = 'plugins\codex-panes\bin'
New-Item -ItemType Directory -Path $dist -Force | Out-Null

# Do not follow a linked output directory or merge an earlier package into the ZIP.
foreach ($directory in @($target, $dist)) {
    $item = Get-Item -LiteralPath $directory -Force
    if (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a local build directory: $directory"
    }
}
if (Test-Path -LiteralPath (Join-Path $source $bin)) {
    throw 'PluginSource should not include build outputs. Remove the plugin bin folder before packaging.'
}
if (Test-Path -LiteralPath $stage) {
    # Preserve the previous stage in Cargo's ignored build directory, never delete it.
    $old = Get-Item -LiteralPath $stage -Force
    $backup = Join-Path $target ("Windows-plugin-" + [guid]::NewGuid().ToString('N'))
    if (-not $old.PSIsContainer -or ($old.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $old.FullName -ne [IO.Path]::GetFullPath((Join-Path $PSScriptRoot 'dist\Windows-plugin')) -or
        [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($backup)) -ne [IO.Path]::GetFullPath($target)) {
        throw 'Unexpected plugin stage or backup location.'
    }
    Move-Item -LiteralPath $old.FullName -Destination $backup
}

Copy-Item -LiteralPath $release -Destination $standalone -Force
Copy-Item -LiteralPath $source -Destination $stage -Recurse -Force
$pluginBin = Join-Path $stage $bin
New-Item -ItemType Directory -Path $pluginBin -Force | Out-Null
Copy-Item -LiteralPath $standalone -Destination $pluginBin
foreach ($path in @('.agents\plugins\marketplace.json', 'plugins\codex-panes\.codex-plugin\plugin.json',
                    'plugins\codex-panes\skills\open-panes\SKILL.md', 'plugins\codex-panes\bin\CodexPanes.exe')) {
    if (-not (Test-Path -LiteralPath (Join-Path $stage $path) -PathType Leaf)) {
        throw "Incomplete Windows plugin: $path"
    }
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$tempZip = Join-Path $dist ("CodexPanes-Windows-plugin-" + [guid]::NewGuid().ToString('N') + '.zip')
[IO.Compression.ZipFile]::CreateFromDirectory($stage, $tempZip)
Move-Item -LiteralPath $tempZip -Destination $archive -Force
Write-Output $standalone
Write-Output $archive
