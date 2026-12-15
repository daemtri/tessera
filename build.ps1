param(
  [string]$Version = "1.0.0"
)

$ErrorActionPreference = "Stop"

New-Item -ItemType Directory -Force -Path "dist" | Out-Null
$ldflags = "-s -w -X main.version=$Version"

$targets = @(
  @{ os = "windows"; arch = "amd64"; out = "dist/xinfu-site-windows-amd64.exe" },
  @{ os = "linux";   arch = "amd64"; out = "dist/xinfu-site-linux-amd64" },
  @{ os = "linux";   arch = "arm64"; out = "dist/xinfu-site-linux-arm64" }
)

$oldGoos = $env:GOOS
$oldGoarch = $env:GOARCH
$oldCgo = $env:CGO_ENABLED

try {
  $env:CGO_ENABLED = "0"
  foreach ($t in $targets) {
    $env:GOOS = $t.os
    $env:GOARCH = $t.arch
    Write-Host ("Building " + $t.out + " ...")
    & go build -trimpath -ldflags $ldflags -o $t.out .
    if ($LASTEXITCODE -ne 0) { throw ("go build failed for " + $t.out) }
  }
} finally {
  $env:GOOS = $oldGoos
  $env:GOARCH = $oldGoarch
  $env:CGO_ENABLED = $oldCgo
}

Write-Host "Build complete:"
Get-ChildItem "dist/xinfu-site-*" | Where-Object { -not $_.PSIsContainer } | Select-Object Name, Length | Format-Table -AutoSize
