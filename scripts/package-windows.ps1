# Builds a self-contained Windows `PhencordInstaller-windows-<arch>.exe` (with embedded icon,
# no console window, and bundled phencord.dll + phencord.exe) plus `phencord-windows-<arch>.zip`.
param(
    [string]$Target = ""
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Dist = Join-Path $Root "dist"
New-Item -ItemType Directory -Force -Path $Dist | Out-Null

$CargoToml = Get-Content (Join-Path $Root "Cargo.toml") -Raw
if ($CargoToml -match '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    throw "Failed to read workspace version from Cargo.toml"
}

if (-not $Target) {
    $Arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64" } else { "x86_64" }
    $TargetDir = Join-Path $Root "target\release"
    $TargetArgs = @()
} else {
    $Arch = if ($Target -like "aarch64*") { "aarch64" } else { "x86_64" }
    $TargetDir = Join-Path $Root "target\$Target\release"
    $TargetArgs = @("--target", $Target)
}

Push-Location $Root
try {
    Write-Host "Building Phencord loader & launcher v$Version (windows-$Arch)..."
    & cargo build --release @TargetArgs -p phencord-loader -p phencord-launcher
    if ($LASTEXITCODE -ne 0) { throw "cargo build loader/launcher failed ($LASTEXITCODE)" }

    $LoaderDll = Join-Path $TargetDir "phencord.dll"
    $LauncherExe = Join-Path $TargetDir "phencord.exe"
    if (-not (Test-Path $LoaderDll -PathType Leaf)) { throw "Missing $LoaderDll" }
    if (-not (Test-Path $LauncherExe -PathType Leaf)) { throw "Missing $LauncherExe" }

    Write-Host "Building self-contained PhencordInstaller-windows-$Arch.exe..."
    $env:PHENCORD_EMBED_LOADER_PATH = $LoaderDll
    $env:PHENCORD_EMBED_LAUNCHER_PATH = $LauncherExe
    try {
        & cargo build --release @TargetArgs -p phencord-installer
        if ($LASTEXITCODE -ne 0) { throw "cargo build phencord-installer failed ($LASTEXITCODE)" }
    } finally {
        Remove-Item Env:PHENCORD_EMBED_LOADER_PATH -ErrorAction SilentlyContinue
        Remove-Item Env:PHENCORD_EMBED_LAUNCHER_PATH -ErrorAction SilentlyContinue
    }

    $InstallerExe = Join-Path $TargetDir "phencord-installer.exe"
    if (-not (Test-Path $InstallerExe -PathType Leaf)) { throw "Missing $InstallerExe" }

    $StandaloneOut = Join-Path $Dist "PhencordInstaller-windows-$Arch.exe"
    Copy-Item -Path $InstallerExe -Destination $StandaloneOut -Force

    $ZipOut = Join-Path $Dist "phencord-windows-$Arch.zip"
    if (Test-Path $ZipOut) { Remove-Item $ZipOut -Force }
    Compress-Archive -Path $InstallerExe, $LauncherExe, $LoaderDll -DestinationPath $ZipOut -Force

    Write-Host "Packaged:"
    Write-Host "  Standalone: $StandaloneOut"
    Write-Host "  Archive:    $ZipOut"
} finally {
    Pop-Location
}
