#Requires -Version 7.4
[CmdletBinding()]
param([string]$Notes, [switch]$DryRun)

$ErrorActionPreference = 'Stop'
$repo = 'LokiForge/CodexPanes'
$api = "https://api.github.com/repos/$repo"
$files = 'Cargo.toml', 'Cargo.lock', 'macOS/Info.plist'
$packages = [ordered]@{
    'Windows-x64' = 'CodexPanes.exe'
    'macOS-arm64' = 'CodexPanes-macOS-arm64.dmg'
}

function Invoke-ReleaseGit {
    & git @args
    if ($LASTEXITCODE) { throw "git $($args[0]) failed ($LASTEXITCODE)" }
}

function Invoke-RepoApi([string]$Path, [string]$Method = 'GET', [hashtable]$Payload) {
    $options = @{ Uri = "$api/$Path"; Headers = $headers; Method = $Method; TimeoutSec = 60 }
    if ($Payload) {
        $options.ContentType = 'application/json; charset=utf-8'
        $options.Body = $Payload | ConvertTo-Json -Compress
    } else {
        $options.MaximumRetryCount = 3
        $options.RetryIntervalSec = 5
    }
    Invoke-RestMethod @options
}

function Set-ReleaseVersion([string]$Old, [string]$New, [switch]$CheckOnly) {
    $updates = @{}
    foreach ($file in $files) {
        $text = [IO.File]::ReadAllText((Join-Path $PSScriptRoot $file))
        if ($file -eq 'macOS/Info.plist') {
            $prefix = '<key>CFBundleShortVersionString</key><string>'
            $before = "$prefix$Old</string>"
            $after = "$prefix$New</string>"
            $build = [regex]'<key>CFBundleVersion</key><string>(\d+)</string>'
            if ($build.Matches($text).Count -ne 1) { throw "Invalid CFBundleVersion in $file" }
            $next = 1 + [int]$build.Match($text).Groups[1].Value
            $text = $build.Replace($text, "<key>CFBundleVersion</key><string>$next</string>")
        } else {
            $prefix = 'name = "codex-panes"' + [char]10 + 'version = "'
            $before = $prefix + $Old + '"'
            $after = $prefix + $New + '"'
        }
        if ([regex]::Matches($text, [regex]::Escape($before)).Count -ne 1) {
            throw "Version mismatch in $file (expected $Old)"
        }
        $updates[$file] = $text.Replace($before, $after)
    }
    if ($CheckOnly) { return }
    foreach ($file in $files) {
        [IO.File]::WriteAllText((Join-Path $PSScriptRoot $file), $updates[$file])
    }
}

function Wait-ReleaseBuild([string]$Commit) {
    $end = [DateTime]::UtcNow.AddMinutes(75)
    $query = "actions/workflows/build.yml/runs?branch=main&event=push&head_sha=$Commit"
    do {
        $run = (Invoke-RepoApi $query).workflow_runs | Where-Object {
            $_.head_sha -eq $Commit -and $_.head_repository.full_name -eq $repo
        } | Select-Object -First 1
        if ($run) {
            Write-Host "$($run.html_url) $($run.status) $($run.conclusion)"
            if ($run.status -eq 'completed') {
                if ($run.conclusion -ne 'success') { throw 'Build failed. Check the run and retry after fixing it.' }
                return $run.id
            }
        }
        Start-Sleep -Seconds 25
    } while ([DateTime]::UtcNow -lt $end)
    throw "Timeout waiting for build of $Commit. Run Release.ps1 again to resume."
}

function Get-ReleasePackages([long]$RunId) {
    $artifacts = (Invoke-RepoApi "actions/runs/$RunId/artifacts").artifacts
    foreach ($platform in $packages.Keys) {
        $file = $packages[$platform]
        $artifact = @($artifacts | Where-Object { $_.name -ceq $platform -and !$_.expired })
        if ($artifact.Count -ne 1) { throw "Missing or ambiguous artifact: $platform" }
        $zip = Join-Path $dir "$platform.zip"
        $path = Join-Path $dir $file
        Invoke-WebRequest "$api/actions/artifacts/$($artifact[0].id)/zip" -Headers $headers -OutFile $zip -TimeoutSec 300 -MaximumRetryCount 2
        if ("sha256:$((Get-FileHash $zip).Hash)" -ne $artifact[0].digest) { throw "Invalid digest: $platform" }
        $archive = [IO.Compression.ZipFile]::OpenRead($zip)
        try {
            $entry = $archive.GetEntry($file)
            if ($archive.Entries.Count -ne 1 -or !$entry -or !$entry.Length) { throw "Invalid package: $platform" }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $path, $true)
        } finally {
            $archive.Dispose()
        }
        $digest = 'sha256:' + (Get-FileHash $path).Hash.ToLowerInvariant()
        Write-Host "$file $digest"
        [pscustomobject]@{ Name = $file; Path = $path; Digest = $digest }
    }
}

function Assert-ReleaseAsset($Asset, $Package) {
    if ($Asset.state -ne 'uploaded' -or $Asset.name -cne $Package.Name -or $Asset.digest -ne $Package.Digest) {
        throw "Missing or different asset: $($Package.Name). Existing files will not be replaced."
    }
}

function Publish-Packages([string]$Commit, [array]$Assets) {
    if ((Invoke-RepoApi 'commits/main').sha -ne $Commit) { throw 'main changed during the build. Review before publishing.' }
    $ref = Invoke-ReleaseGit ls-remote origin "refs/tags/$tag"
    if (!$ref) {
        Invoke-ReleaseGit push origin "$($Commit):refs/tags/$tag"
    } elseif (($ref -split '\s+')[0] -ne $Commit) {
        throw "$tag points to a different commit"
    }
    $release = (Invoke-RepoApi 'releases?per_page=100') | Where-Object tag_name -CEQ $tag
    if (!$release) {
        $release = Invoke-RepoApi 'releases' POST @{
            tag_name = $tag; target_commitish = $Commit; name = "Codex Panes $version"
            body = $body; draft = $true; prerelease = $false
        }
    }
    if (!$release.draft -or $release.prerelease -or $release.target_commitish -ne $Commit -or
        $release.body.Replace(([string][char]13),'').Trim() -cne $body.Trim()) {
        throw "Unexpected existing release for $tag. Check GitHub before retrying."
    }
    foreach ($package in $Assets) {
        $asset = $release.assets | Where-Object name -CEQ $package.Name
        if (!$asset) {
            $url = "https://uploads.github.com/repos/$repo/releases/$($release.id)/assets?name=$($package.Name)"
            $asset = Invoke-RestMethod $url -Headers $headers -Method Post -InFile $package.Path -ContentType 'application/octet-stream' -TimeoutSec 300
        }
        Assert-ReleaseAsset $asset $package
    }
    if ((Invoke-RepoApi "git/ref/tags/$tag").object.sha -ne $Commit) { throw 'Tag changed before publication' }
    $draft = Invoke-RepoApi "releases/$($release.id)"
    if (!$draft.draft -or $draft.prerelease -or $draft.tag_name -cne $tag -or
        $draft.body -cne $release.body -or $draft.assets.Count -ne $packages.Count) { throw 'Draft changed' }
    foreach ($package in $Assets) {
        Assert-ReleaseAsset ($draft.assets | Where-Object name -CEQ $package.Name) $package
    }
    $published = Invoke-RepoApi "releases/$($release.id)" PATCH @{ draft = $false; make_latest = 'true' }
    $latest = Invoke-RepoApi 'releases/latest'
    if ($latest.id -ne $published.id -or $latest.tag_name -cne $tag) { throw "Check latest release: $($published.html_url)" }
    foreach ($package in $Assets) {
        Assert-ReleaseAsset ($latest.assets | Where-Object name -CEQ $package.Name) $package
    }
    Write-Output $latest.html_url
}

Push-Location -LiteralPath $PSScriptRoot
try {
    Invoke-ReleaseGit status
    if ((Invoke-ReleaseGit branch --show-current) -cne 'main' -or (Invoke-ReleaseGit status --porcelain)) {
        throw 'Commit the intended changes on main first. The working tree must be clean.'
    }
    foreach ($url in @((Invoke-ReleaseGit remote get-url origin), (Invoke-ReleaseGit remote get-url --push origin))) {
        if ($url -notmatch '^(https://github\.com/|git@github\.com:)LokiForge/CodexPanes(\.git)?$') { throw 'Unexpected origin' }
    }
    Invoke-ReleaseGit pull --ff-only origin main
    $token = $env:GH_TOKEN ?? $env:GITHUB_TOKEN
    if (!$token) {
        $credential = "url=https://github.com/$repo.git" + [char]10 + [char]10 | git credential fill
        $token = ($credential -match '^password=' | Select-Object -First 1) -replace '^password=', ''
    }
    if (!$token) { throw 'Set GH_TOKEN with Contents write and Actions read access.' }
    $headers = @{ Authorization = "Bearer $token" }
    $latest = Invoke-RepoApi 'releases/latest'
    if ($latest.tag_name -cnotmatch '^v(\d+\.\d+\.\d+)$') { throw 'Invalid latest release tag' }
    $old = [version]$Matches[1]
    $version = "$($old.Major).$($old.Minor).$($old.Build + 1)"
    $tag = "v$version"
    $message = "Release Codex Panes $version"
    $headCommit = Invoke-ReleaseGit rev-parse HEAD
    $previous = (Invoke-RepoApi "commits/$($latest.tag_name)").sha
    if ($headCommit -eq $previous) {
        Write-Output "Already published: $($latest.html_url)"
        return
    }
    Invoke-ReleaseGit merge-base --is-ancestor $previous HEAD
    if ((Invoke-ReleaseGit log -1 --format=%s) -ceq $message) {
        Set-ReleaseVersion $version $version -CheckOnly
        $Notes = (Invoke-ReleaseGit log -1 --format=%b) -join [char]10
        if ([string]::IsNullOrWhiteSpace($Notes)) { throw 'Missing release notes in version commit.' }
        Write-Host "Resuming $tag at $headCommit"
    } else {
        if ([string]::IsNullOrWhiteSpace($Notes)) { throw 'Provide release notes with -Notes.' }
        if (Invoke-ReleaseGit ls-remote origin "refs/tags/$tag") { throw "$tag already exists" }
        Invoke-ReleaseGit log --oneline "$previous..HEAD"
        Write-Host "$old -> $version"
        Set-ReleaseVersion "$old" $version -CheckOnly:$DryRun
        if (!$DryRun) {
            Invoke-ReleaseGit diff --check -- @files
            Invoke-ReleaseGit diff -- @files
            Invoke-ReleaseGit commit --only -m $message -m $Notes -- @files
            $headCommit = Invoke-ReleaseGit rev-parse HEAD
        }
    }
    $body = @"
$($Notes.Trim())

## 安装和更新

已安装的用户可以在分栏设置中点击「检查更新」→「更新并重启」。

- **Windows 10 / 11 x64**　下载 CodexPanes.exe，放在固定目录后打开。程序未签名。
- **Mac · Apple 芯片，macOS 13 及以上**　下载 CodexPanes-macOS-arm64.dmg，将应用拖到「应用程序」。应用使用临时签名，未经 Apple 公证。

[使用指南](https://github.com/$repo/blob/$tag/docs/usage.md) · [Mac 安装说明](https://github.com/$repo/blob/$tag/macOS/README.md)

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
"@
    $body = $body.Replace(([string][char]13),'')
    Write-Host $body
    if ($DryRun) { return }
    Invoke-ReleaseGit push origin "$($headCommit):refs/heads/main"
    $runId = Wait-ReleaseBuild $headCommit
    $dir = Join-Path $PSScriptRoot "dist/releases/$tag/$runId"
    New-Item -Path $dir -ItemType Directory -Force | Out-Null
    $assets = @(Get-ReleasePackages $runId)
    Publish-Packages $headCommit $assets
} finally {
    Pop-Location
}
