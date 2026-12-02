<#
.SYNOPSIS
    Packages the NeuroBrix Studio release binary into an unsigned Microsoft Store MSIX package.

.DESCRIPTION
    Builds an MSIX archive for Microsoft Store submission (Store ID 9PN7J2XD0BV1) using
    the Windows SDK makeappx.exe utility. The resulting .msix is intentionally unsigned
    because the Microsoft Store signs the package during certification.
#>
[CmdletBinding()]
param(
    [string]$BinaryPath = "src-tauri/target/release/neurobrix-studio.exe",
    [string]$IconsDir = "src-tauri/icons",
    [string]$ManifestTemplate = "packaging/msix/AppxManifest.xml.tmpl",
    [string]$TauriConfigPath = "src-tauri/tauri.conf.json",
    [string]$Version = "",
    [string]$OutputDir = "src-tauri/target/release/bundle/msix"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($Version)) {
    if (-not (Test-Path -LiteralPath $TauriConfigPath)) {
        throw "Tauri config not found at '$TauriConfigPath'."
    }
    $config = Get-Content -LiteralPath $TauriConfigPath -Raw | ConvertFrom-Json
    $Version = [string]$config.version
}

if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "Expected semantic version X.Y.Z, got '$Version'."
}
if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)$') {
  throw "Invalid semantic version '$Version'; expected MAJOR.MINOR.PATCH."
}
$Major = [int]$Matches[1]
$Minor = [int]$Matches[2]
$Patch = [int]$Matches[3]
# Microsoft Store requires a non-zero first component (Major >= 1) and revision 0.
# Mapping storeMajor = Major + 1 (e.g. 0.1.2 -> 1.1.2.0, 1.0.0 -> 2.0.0.0) stays
# strictly monotonically increasing across pre-1.0 and 1.0+ releases.
$StoreMajor = $Major + 1
foreach ($part in @($StoreMajor, $Minor, $Patch)) {
  if ($part -lt 0 -or $part -gt 65535) {
    throw "MSIX version component out of UInt16 range (0..65535): $part"
  }
}
$MsixVersion = "$StoreMajor.$Minor.$Patch.0"

if (-not (Test-Path -LiteralPath $BinaryPath)) {
    throw "Release binary not found at '$BinaryPath'. Build with 'pnpm tauri build --config src-tauri/tauri.store.conf.json --no-bundle' first."
}
if (-not (Test-Path -LiteralPath $ManifestTemplate)) {
    throw "AppxManifest template not found at '$ManifestTemplate'."
}

function Resolve-MakeAppx {
    $cmd = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $kitsRoot = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    if (Test-Path -LiteralPath $kitsRoot) {
        $candidates = Get-ChildItem -Path $kitsRoot -Directory |
            Sort-Object {
                try { [version]$_.Name } catch { [version]"0.0.0.0" }
            } -Descending
        foreach ($dir in $candidates) {
            $exe = Join-Path $dir.FullName "x64\makeappx.exe"
            if (Test-Path -LiteralPath $exe) {
                return $exe
            }
        }
    }
    throw "Could not locate Windows SDK makeappx.exe."
}

$MakeAppx = Resolve-MakeAppx
Write-Host "Using makeappx.exe: $MakeAppx"

$RequiredAssets = @(
    "StoreLogo.png",
    "Square44x44Logo.png",
    "Square71x71Logo.png",
    "Square150x150Logo.png",
    "Square310x310Logo.png"
)

$StagingDir = Join-Path ([System.IO.Path]::GetTempPath()) ("nbx-studio-msix-" + [System.Guid]::NewGuid().ToString("N"))
$AssetsOutDir = Join-Path $StagingDir "Assets"

try {
    New-Item -ItemType Directory -Path $AssetsOutDir -Force | Out-Null
    Copy-Item -LiteralPath $BinaryPath -Destination (Join-Path $StagingDir "neurobrix-studio.exe") -Force

    foreach ($asset in $RequiredAssets) {
        $src = Join-Path $IconsDir $asset
        if (-not (Test-Path -LiteralPath $src)) {
            throw "Required Store visual asset missing: '$src'."
        }
        Copy-Item -LiteralPath $src -Destination (Join-Path $AssetsOutDir $asset) -Force
    }

    $manifestRaw = Get-Content -LiteralPath $ManifestTemplate -Raw
    $manifestRendered = $manifestRaw.Replace("__VERSION__", $MsixVersion)
    $manifestPath = Join-Path $StagingDir "AppxManifest.xml"
    [System.IO.File]::WriteAllText($manifestPath, $manifestRendered, [System.Text.UTF8Encoding]::new($false))

    New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
    $OutputPath = Join-Path $OutputDir "NeuroBrix-Studio_${Version}_x64_store.msix"

    & $MakeAppx pack /d $StagingDir /p $OutputPath /o
    if ($LASTEXITCODE -ne 0) {
        throw "makeappx pack failed with exit code $LASTEXITCODE."
    }

    $item = Get-Item -LiteralPath $OutputPath
    Write-Host ("Created Microsoft Store MSIX package: {0} ({1:N0} bytes)" -f $item.FullName, $item.Length)
}
finally {
    if (Test-Path -LiteralPath $StagingDir) {
        Remove-Item -LiteralPath $StagingDir -Recurse -Force
    }
}
