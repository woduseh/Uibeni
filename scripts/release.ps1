param(
  [string]$Version = '',
  [string]$NotesFile = '',
  [switch]$InstallOnly,
  [switch]$SkipChecks,
  [switch]$DryRun,
  [string]$BinDir = (Join-Path $env:LOCALAPPDATA 'Uisuite\bin')
)

$ErrorActionPreference = 'Stop'

$AppId = 'uibeni'
$AppTitle = 'Uibeni'
$CliExeName = 'uibeni.exe'
$StudioExeName = 'uibeni-studio.exe'
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

function Run-Step([string]$Label, [scriptblock]$Action) {
  Write-Output "==> $Label"
  & $Action
  if ($LASTEXITCODE -ne 0) {
    throw "Step failed ($LASTEXITCODE): $Label"
  }
}

function Get-CurrentCargoVersion([string]$CargoTomlPath) {
  $raw = Get-Content $CargoTomlPath -Raw
  $m = [regex]::Match($raw, '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
  if (-not $m.Success) { throw "Could not find [workspace.package] version in $CargoTomlPath" }
  return $m.Groups[1].Value
}

function Verify-McpBinary([string]$ExePath, [string]$ExpectedVersion) {
  $verOut = (& $ExePath --version).Trim()
  if ($LASTEXITCODE -ne 0) { throw "--version failed for $ExePath" }
  if ($ExpectedVersion -and $verOut -ne "$AppId $ExpectedVersion") {
    throw "Version mismatch for ${ExePath}: expected '$AppId $ExpectedVersion', got '$verOut'"
  }
  [Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
  [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
  $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
  $initReq = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"release-verify","version":"1.0"}}}'
  $resp = ($initReq | & $ExePath mcp) | ConvertFrom-Json
  if ($LASTEXITCODE -ne 0) { throw "MCP initialize failed for $ExePath" }
  $mcpVer = $resp.result.serverInfo.version
  if ($ExpectedVersion -and $mcpVer -ne $ExpectedVersion) {
    throw "MCP serverInfo.version mismatch: expected '$ExpectedVersion', got '$mcpVer'"
  }
  $hasInstr = [bool]$resp.result.instructions
  Write-Output "Verified $ExePath -> $verOut (MCP protocol=$($resp.result.protocolVersion), instructions=$hasInstr)"
}

function Install-Binaries([string]$ReleaseDir, [string]$TargetBinDir, [string]$ExpectedVersion) {
  New-Item -ItemType Directory -Path $TargetBinDir -Force | Out-Null

  # Clean unlocked .old leftovers from previous runs
  Get-ChildItem -Path $TargetBinDir -Filter "$AppId*.exe.old*" -ErrorAction SilentlyContinue | ForEach-Object {
    Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue
  }

  foreach ($exe in @($CliExeName, $StudioExeName)) {
    $old = $null
    $src = Join-Path $ReleaseDir $exe
    $dst = Join-Path $TargetBinDir $exe
    if (-not (Test-Path $src)) { throw "Missing built binary: $src" }
    if (Test-Path $dst) {
      $old = "$dst.old"
      if (Test-Path $old) {
        try {
          Remove-Item $old -Force -ErrorAction Stop
        } catch {
          $baseOld = "$dst.old.$(Get-Date -Format 'yyyyMMddHHmmss').$PID"
          $old = $baseOld
          $counter = 1
          while (Test-Path $old) {
            $old = "$baseOld.$counter"
            $counter++
          }
        }
      }
      Move-Item -Path $dst -Destination $old -Force
    }
    Copy-Item -Path $src -Destination $dst -Force
    if ($old -and (Test-Path $old)) {
      Remove-Item $old -Force -ErrorAction SilentlyContinue
    }
    $hash = (Get-FileHash $dst -Algorithm SHA256).Hash.ToLowerInvariant().Substring(0, 12)
    Write-Output "Installed $dst (sha256:$hash)"
  }

  Verify-McpBinary (Join-Path $TargetBinDir $CliExeName) $ExpectedVersion
}

Push-Location $RepoRoot
try {
  $cargoToml = Join-Path $RepoRoot 'Cargo.toml'
  $currentVersion = Get-CurrentCargoVersion $cargoToml

  if ($InstallOnly) {
    $targetVersion = $currentVersion
    if (-not $SkipChecks) {
      Run-Step 'Frontend check' { npm.cmd run check }
    }
    Run-Step 'Frontend build' { npm.cmd run build:web }
    if (-not $SkipChecks) {
      Run-Step 'Rust clippy' { cargo clippy --workspace --all-targets -- -D warnings }
      Run-Step 'Rust tests' { cargo test --workspace }
    }
    Run-Step 'Incremental release build' { cargo build --workspace --release }
    $relDir = Join-Path $RepoRoot 'target\release'
    Verify-McpBinary (Join-Path $relDir $CliExeName) $targetVersion
    if ($DryRun) {
      Write-Output "DRY RUN: would install $AppId $targetVersion into $BinDir"
      return
    }
    Install-Binaries $relDir $BinDir $targetVersion
    Write-Output "DONE: Installed $AppTitle $targetVersion to $BinDir"
    return
  }

  if (-not $Version) {
    throw "Specify -Version X.Y.Z (or use -InstallOnly)."
  }
  if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "Invalid semver version: $Version"
  }
  $tag = "v$Version"

  if (-not $DryRun) {
    if (-not $NotesFile -or -not (Test-Path $NotesFile)) {
      throw "Provide an existing -NotesFile path for GitHub Release notes."
    }
    $NotesFile = (Resolve-Path $NotesFile).Path
  }

  $branch = (git rev-parse --abbrev-ref HEAD).Trim()
  if ($branch -ne 'main') {
    throw "Release must run on 'main' branch (current: $branch)."
  }
  $dirty = (git status --porcelain)
  if ($dirty) {
    throw "Working tree is not clean. Commit or stash changes before releasing."
  }
  $localTag = (git tag -l $tag)
  if ($localTag) {
    throw "Tag $tag already exists locally."
  }
  $remoteTag = (git ls-remote --tags origin "refs/tags/$tag")
  if ($remoteTag) {
    throw "Tag $tag already exists on origin."
  }

  if ($DryRun) {
    Write-Output "DRY RUN PLAN:"
    Write-Output "  Repo:    $RepoRoot ($branch)"
    Write-Output "  Version: $currentVersion -> $Version (tag $tag)"
    Write-Output "  BinDir:  $BinDir"
    if (-not $SkipChecks) {
      Run-Step 'Frontend check' { npm.cmd run check }
      Run-Step 'Frontend build' { npm.cmd run build:web }
      Run-Step 'Rust clippy' { cargo clippy --workspace --all-targets -- -D warnings }
      Run-Step 'Rust tests' { cargo test --workspace }
    }
    Write-Output "DRY RUN PASS"
    return
  }

  $bumped = $false
  if ($Version -ne $currentVersion) {
    Write-Output "==> Bump version $currentVersion -> $Version"
    $bumpPy = @"
import json, pathlib, re

root = pathlib.Path(r'$RepoRoot')
ver = '$Version'

cargo_path = root / 'Cargo.toml'
cargo_txt = cargo_path.read_text(encoding='utf-8')
cargo_new, n = re.subn(
    r'(?ms)(^\[workspace\.package\].*?^version\s*=\s*")[^"]+(")',
    lambda m: m.group(1) + ver + m.group(2),
    cargo_txt,
    count=1,
)
assert n == 1, 'Failed to bump Cargo.toml'
cargo_path.write_text(cargo_new, encoding='utf-8', newline='\n')

for fname in ('package.json', 'package-lock.json'):
    p = root / fname
    data = json.loads(p.read_text(encoding='utf-8'))
    data['version'] = ver
    if 'packages' in data and '' in data['packages']:
        data['packages']['']['version'] = ver
    p.write_text(json.dumps(data, indent=2, ensure_ascii=False) + '\n', encoding='utf-8', newline='\n')
"@
    $bumpPy | python -
    if ($LASTEXITCODE -ne 0) { throw "Version bump script failed" }
    cargo metadata --format-version 1 > $null
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed while updating Cargo.lock" }
    $bumped = $true
  }

  if (-not $SkipChecks) {
    Run-Step 'Frontend check' { npm.cmd run check }
  }
  Run-Step 'Frontend build' { npm.cmd run build:web }
  if (-not $SkipChecks) {
    Run-Step 'Rust clippy' { cargo clippy --workspace --all-targets -- -D warnings }
    Run-Step 'Rust tests' { cargo test --workspace }
  }

  Run-Step 'Incremental release build' { cargo build --workspace --release }
  $relDir = Join-Path $RepoRoot 'target\release'
  $cliExe = Join-Path $relDir $CliExeName
  $studioExe = Join-Path $relDir $StudioExeName
  Verify-McpBinary $cliExe $Version

  if ($bumped) {
    Run-Step 'Commit version bump' {
      git add Cargo.toml Cargo.lock package.json package-lock.json
      git commit -m "chore: bump version to $Version"
    }
  }

  Run-Step "Create annotated tag $tag" { git tag -a $tag -m "$AppTitle $tag" }
  Run-Step 'Push main and tag' {
    git push origin main
    git push origin $tag
  }

  $pkgDir = Join-Path $env:TEMP "$AppId-release-$tag-pkg"
  if (Test-Path $pkgDir) { Remove-Item $pkgDir -Recurse -Force }
  New-Item -ItemType Directory -Path $pkgDir | Out-Null
  try {
    $zipName = "$AppId-$tag-windows-x64.zip"
    $zipPath = Join-Path $pkgDir $zipName
    Compress-Archive -Path @($cliExe, $studioExe) -DestinationPath $zipPath -CompressionLevel Optimal

    $zipInfo = Get-Item $zipPath
    $cliInfo = Get-Item $cliExe
    $studioInfo = Get-Item $studioExe
    $zipHash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $cliHash = (Get-FileHash $cliExe -Algorithm SHA256).Hash.ToLowerInvariant()
    $studioHash = (Get-FileHash $studioExe -Algorithm SHA256).Hash.ToLowerInvariant()

    $sumsContent = "$zipHash  $zipName`n$cliHash  $CliExeName`n$studioHash  $StudioExeName`n"
    $sumsPath = Join-Path $pkgDir 'SHA256SUMS.txt'
    [System.IO.File]::WriteAllText($sumsPath, $sumsContent, (New-Object System.Text.UTF8Encoding($false)))
    $sumsInfo = Get-Item $sumsPath

    $table = @(
      '| File | Size | SHA-256 |',
      '|---|---|---|',
      "| ``$zipName`` | $($zipInfo.Length.ToString('N0')) B ($([Math]::Round($zipInfo.Length / 1MB, 2).ToString('0.00')) MiB) | ``$zipHash`` |",
      "| ``$CliExeName`` (inside zip) | $($cliInfo.Length.ToString('N0')) B ($([Math]::Round($cliInfo.Length / 1MB, 2).ToString('0.00')) MiB) | ``$cliHash`` |",
      "| ``$StudioExeName`` (inside zip) | $($studioInfo.Length.ToString('N0')) B ($([Math]::Round($studioInfo.Length / 1MB, 2).ToString('0.00')) MiB) | ``$studioHash`` |",
      "| ``SHA256SUMS.txt`` | $($sumsInfo.Length.ToString('N0')) B | Attached directly to this release |"
    ) -join "`n"

    $rawNotes = [System.IO.File]::ReadAllText($NotesFile, [System.Text.Encoding]::UTF8)
    $finalNotes = $rawNotes.Replace('{{SHA256_TABLE}}', $table)
    $finalNotesPath = Join-Path $pkgDir 'release-notes.md'
    [System.IO.File]::WriteAllText($finalNotesPath, $finalNotes, (New-Object System.Text.UTF8Encoding($false)))

    Run-Step "Publish GitHub Release $AppTitle $tag" {
      gh release create $tag $zipPath $sumsPath --title "$AppTitle $tag" --notes-file $finalNotesPath
    }
    Write-Output "=== SHA256SUMS ==="
    Write-Output $sumsContent
  } finally {
    Remove-Item $pkgDir -Recurse -Force -ErrorAction SilentlyContinue
  }

  Install-Binaries $relDir $BinDir $Version
  Write-Output "DONE: Released $AppTitle $tag and installed to $BinDir"
} finally {
  Pop-Location
}
