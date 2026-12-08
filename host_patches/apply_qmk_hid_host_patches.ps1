param(
    [string]$QmkHostRoot = (Join-Path $env:USERPROFILE "dev\qmk-hid-host")
)

# Copies every file under host_patches\qmk-hid-host (Cargo.toml and src\...)
# over the matching file in the qmk-hid-host checkout.

$ErrorActionPreference = "Stop"

$patchRoot = Join-Path $PSScriptRoot "qmk-hid-host"

if (-not (Test-Path $patchRoot)) {
    throw "Patch source not found: $patchRoot"
}

if (-not (Test-Path (Join-Path $QmkHostRoot "src"))) {
    throw "Target src folder not found: $QmkHostRoot\src"
}

$files = Get-ChildItem -Path $patchRoot -Recurse -File
foreach ($file in $files) {
    $relPath = $file.FullName.Substring($patchRoot.Length + 1)
    $dst = Join-Path $QmkHostRoot $relPath
    $dstDir = Split-Path -Parent $dst

    if (-not (Test-Path $dstDir)) {
        New-Item -ItemType Directory -Path $dstDir -Force | Out-Null
    }

    Copy-Item -Path $file.FullName -Destination $dst -Force
    Write-Host "Patched $relPath"
}

Write-Host "All qmk-hid-host patches applied to $QmkHostRoot"
