#Requires -Version 5.1
# Gera a versão portátil para Windows x64 com o runtime C incorporado.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$PreviousFlags = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS
Push-Location $Root
try {
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static"
    cargo build --locked --release --workspace --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar o Sincro" }

    $Version = ((cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages | Where-Object name -eq "sincro-app").version
    if (!$Version) { throw "Versão do Sincro ausente" }
    $Exe = Join-Path $Root "target\x86_64-pc-windows-msvc\release\sincro.exe"
    $Binary = [IO.File]::ReadAllBytes($Exe)
    $PeOffset = [BitConverter]::ToInt32($Binary, 60)
    if ([BitConverter]::ToUInt16($Binary, $PeOffset + 4) -ne 0x8664) { throw "Executável não é x64" }
    if ([Text.Encoding]::ASCII.GetString($Binary) -match '(VCRUNTIME|MSVCP)140\w*\.dll') {
        throw "O executável ainda referencia o runtime dinâmico do Visual C++"
    }

    $Dist = Join-Path $Root "dist"
    New-Item -ItemType Directory -Force -Path $Dist | Out-Null
    Copy-Item -LiteralPath $Exe -Destination $Dist
    Remove-Item -LiteralPath (Join-Path $Dist "sincro.exe.sig") -ErrorAction SilentlyContinue
    $ZipPath = Join-Path $Dist "Sincro-$Version-win64.zip"
    Compress-Archive -LiteralPath $Exe, "packaging\LEIA-ME.txt", "packaging\Opus-LICENSE.txt", "LICENSE-APACHE", "LICENSE-MIT", "crates\sincro-app\assets\fontes\OFL-Baloo2.txt", "crates\sincro-app\assets\fontes\OFL-Nunito.txt" -DestinationPath $ZipPath -Force
    Write-Host "Pacote portátil gerado em $ZipPath"
    Get-FileHash -LiteralPath $Exe -Algorithm SHA256
} finally {
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = $PreviousFlags
    Pop-Location
}
