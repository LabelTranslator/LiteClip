# Publishes a new LiteClip release locally and pushes to GitHub.
# Everyone's installed LiteClip picks it up automatically!
#   .\release.ps1 2.0.1 "Fix something cool"
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Notes = ""
)
$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
$repo = "LabelTranslator/LiteClip"
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version must look like 2.0.1" }

$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:USERPROFILE\.local\tools\mingw64\bin;$env:PATH"

# 1. Stamp Cargo.toml version and build release LiteClip.exe
$cargoPath = Join-Path $root "Cargo.toml"
$raw = Get-Content $cargoPath -Raw
$updated = [regex]::Replace($raw, '(?m)^version\s*=\s*"\d+\.\d+\.\d+"', "version = `"$Version`"", 1)
[System.IO.File]::WriteAllText($cargoPath, $updated, (New-Object System.Text.UTF8Encoding($false)))

Push-Location $root
try {
    cargo build --release -p liteclip-app
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    Pop-Location
}

$exe = Join-Path $root "target\release\LiteClip.exe"
if (-not (Test-Path $exe)) { throw "Built exe not found at $exe" }

# 2. Commit, tag, and push to GitHub (tag on HEAD prevents duplicate CI release)
git -C $root add Cargo.toml Cargo.lock
git -C $root commit -m "Release v$Version"
git -C $root tag "v$Version"
git -C $root push origin main --tags

# 3. Publish GitHub Release as Latest
if (-not $Notes) { $Notes = "LiteClip $Version" }
gh release create "v$Version" $exe --repo $repo --title "LiteClip $Version" --notes $Notes --latest
if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }

Write-Output "Released v$Version!"
Write-Output "Download page: https://liteclip.labeltranslator.com"
Write-Output "Direct exe:    https://github.com/$repo/releases/latest/download/LiteClip.exe"
