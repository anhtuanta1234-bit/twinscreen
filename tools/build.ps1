# Kiểm tra xanh cho một task (mục 0 quy tắc 2).
# Dùng: .\tools\build.ps1  [-Release]

param(
    [switch]$Release
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
. "$PSScriptRoot\env.ps1"
Set-Location (Split-Path $PSScriptRoot -Parent)

function Invoke-Step {
    param([string]$Name, [scriptblock]$Body)
    Write-Host "`n=== $Name ===" -ForegroundColor Cyan
    & $Body
    if ($LASTEXITCODE -ne 0) {
        Write-Host "THẤT BẠI: $Name (exit $LASTEXITCODE)" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Invoke-Step 'cargo fmt --check' { cargo fmt --all --check }
Invoke-Step 'cargo clippy' { cargo clippy --workspace --all-targets -- -D warnings }
Invoke-Step 'cargo test' { cargo test --workspace }

if ($Release) {
    Invoke-Step 'cargo build --release' { cargo build --workspace --release }
    Invoke-Step 'kiểm tra .exe một file' {
        & "$PSScriptRoot\check-exe.ps1" -Path "target\release\TwinScreen.exe"
        if (-not $?) { exit 1 }
    }
}

Write-Host "`nTẤT CẢ XANH" -ForegroundColor Green
