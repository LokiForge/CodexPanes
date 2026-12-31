$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Codex Panes requires Windows.'
}

$exe = [IO.Path]::GetFullPath((Join-Path -Path $PSScriptRoot -ChildPath '..\..\..\bin\CodexPanes.exe'))
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw "The packaged executable is missing: $exe"
}

Start-Process -FilePath $exe -WorkingDirectory ([IO.Path]::GetDirectoryName($exe))
Write-Output 'Launch requested for Codex Panes.'
