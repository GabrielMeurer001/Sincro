<#
.SYNOPSIS
    Empacota o Sincro em formato portátil (ZIP) para Windows 11 x64.
    Não empacota instalador do Radmin nem runtimes web/Node/Python.
#>
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { throw "Falha no cargo build --release" }

    $DistDir = Join-Path $Root "dist\Sincro-win64"
    $ZipPath = Join-Path $Root "dist\Sincro-0.1.0-win64.zip"
    if (Test-Path $DistDir) { Remove-Item -Recurse -Force $DistDir }
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    Copy-Item (Join-Path $Root "target\release\sincro.exe") $DistDir
    Copy-Item (Join-Path $Root "target\release\sincro-probe.exe") $DistDir
    if (Test-Path -LiteralPath "README.md") {
        Copy-Item -LiteralPath "README.md" -Destination $DistDir
    }
    if (Test-Path -LiteralPath "docs\radmin-setup.md") {
        Copy-Item -LiteralPath "docs\radmin-setup.md" -Destination (Join-Path $DistDir "COMO-USAR-RADMIN.md")
    }

    if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
    Compress-Archive -Path "$DistDir\*" -DestinationPath $ZipPath
    Write-Host "Pacote portátil gerado em: $ZipPath"
} finally {
    Pop-Location
}
