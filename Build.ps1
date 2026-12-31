$ErrorActionPreference = 'Stop'
$delivery = Join-Path $PSScriptRoot 'Delivery'
$plugin = Join-Path $delivery 'plugins\codex-panes'
$target = Join-Path $plugin 'bin'
New-Item -ItemType Directory -Path $target -Force | Out-Null
Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'PluginSource') -Force | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination $delivery -Recurse -Force
}
dotnet publish (Join-Path $PSScriptRoot 'CodexPanes.csproj') -c Release --no-self-contained -o $target --nologo
if ($LASTEXITCODE -ne 0) { throw 'Publish failed.' }
$zip = Join-Path $PSScriptRoot 'CodexPanes-Windows.zip'
$tempZip = Join-Path $PSScriptRoot 'CodexPanes-Windows.build.zip'
if (Test-Path -LiteralPath $tempZip) { throw 'Previous build archive exists.' }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($delivery, $tempZip)
Move-Item -LiteralPath $tempZip -Destination $zip -Force
Write-Output $zip
