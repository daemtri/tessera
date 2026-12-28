param(
  [switch]$DebugMode
)

$ErrorActionPreference = "Stop"
Set-Location -LiteralPath $PSScriptRoot

if ($DebugMode) {
  & cargo build --locked
  $cargoProfile = "debug"
} else {
  & cargo build --release --locked
  $cargoProfile = "release"
}
if ($LASTEXITCODE -ne 0) {
  throw "cargo build failed"
}

New-Item -ItemType Directory -Force -Path "dist" | Out-Null

if ($env:OS -eq "Windows_NT") {
  $exe = "target/$cargoProfile/tessera.exe"
  $dest = "dist/tessera-windows-amd64.exe"
} else {
  $exe = "target/$cargoProfile/tessera"

  $osRaw = (& uname -s)
  if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($osRaw)) {
    throw "failed to determine OS with uname"
  }
  switch ($osRaw.Trim().ToLowerInvariant()) {
    "linux" { $os = "linux" }
    "darwin" { $os = "macos" }
    default { $os = $osRaw.Trim().ToLowerInvariant() }
  }

  $archRaw = (& uname -m)
  if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($archRaw)) {
    throw "failed to determine architecture with uname"
  }
  switch ($archRaw.Trim().ToLowerInvariant()) {
    "x86_64" { $arch = "amd64" }
    "amd64" { $arch = "amd64" }
    "aarch64" { $arch = "arm64" }
    "arm64" { $arch = "arm64" }
    default { $arch = $archRaw.Trim().ToLowerInvariant() }
  }

  $dest = "dist/tessera-$os-$arch"
}

if (-not (Test-Path -LiteralPath $exe)) {
  throw "built binary not found: $exe"
}

Copy-Item -Path $exe -Destination $dest -Force
Write-Host "Built $dest"
