param(
  [string]$Version = "1.10.0"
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

$distSites = Join-Path "dist" "sites"
if (Test-Path $distSites) {
  Remove-Item -Recurse -Force $distSites
}
if (Test-Path "sites") {
  $siteRoots = Get-ChildItem -Directory "sites" | Where-Object { Test-Path (Join-Path $_.FullName "site.toml") }
  foreach ($site in $siteRoots) {
    $siteOut = Join-Path $distSites $site.Name
    Write-Host ("Generating site " + $site.Name + " ...")
    & "dist/xinfu-site-windows-amd64.exe" -generate $site.FullName -out $siteOut
    if ($LASTEXITCODE -ne 0) { throw ("site generation failed for " + $site.Name) }
  }
}

Write-Host "Build complete:"
Get-ChildItem "dist/xinfu-site-*" | Where-Object { -not $_.PSIsContainer } | Select-Object Name, Length | Format-Table -AutoSize
if (Test-Path $distSites) {
  Get-ChildItem $distSites -Directory | ForEach-Object { Write-Host ("Generated site: dist/sites/" + $_.Name) }
}
