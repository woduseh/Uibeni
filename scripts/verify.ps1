param(
  [switch]$Release
)

$ErrorActionPreference = 'Stop'
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

function Run-VerifyStep([string]$Label, [scriptblock]$Action) {
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  Write-Output "==> $Label"
  & $Action
  if ($LASTEXITCODE -ne 0) {
    throw "Step failed ($LASTEXITCODE) after $($sw.Elapsed.TotalSeconds.ToString('0.0'))s: $Label"
  }
  Write-Output ("    ok ({0:0.0}s)" -f $sw.Elapsed.TotalSeconds)
}

Push-Location $RepoRoot
try {
  $total = [System.Diagnostics.Stopwatch]::StartNew()
  Run-VerifyStep 'Frontend check (biome + tsc)' { npm.cmd run check }
  Run-VerifyStep 'Frontend tests (vitest)' { npm.cmd run test:web }
  Run-VerifyStep 'Frontend build (vite)' { npm.cmd run build:web }
  Run-VerifyStep 'Rust fmt (--check)' { cargo fmt --all -- --check }
  Run-VerifyStep 'Rust clippy (-D warnings)' { cargo clippy --workspace --all-targets -- -D warnings }
  Run-VerifyStep 'Rust tests (--workspace)' { cargo test --workspace }
  if ($Release) {
    Run-VerifyStep 'Rust release build (--workspace --release)' { cargo build --workspace --release }
  }
  Write-Output ("ALL CHECKS PASSED ({0:0.0}s)" -f $total.Elapsed.TotalSeconds)
} finally {
  Pop-Location
}
