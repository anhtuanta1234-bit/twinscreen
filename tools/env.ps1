# Đặt môi trường build cho TwinScreen trên máy này.
# Dùng:  . .\tools\env.ps1   (dấu chấm ở đầu để chạy trong shell hiện tại)
#
# Lý do tồn tại (xem DECISIONS.md D003): máy này thiếu MSVC linker + Windows SDK, nên dùng toolchain
# GNU + mingw-w64. msvcrt của mingw tách tham số theo dấu cách, nên mọi đường dẫn của
# RUSTUP_HOME / CARGO_HOME / gcc phải KHÔNG có dấu cách.

[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$env:RUSTUP_HOME = 'C:\twinscreen-rust\rustup'
$env:CARGO_HOME  = 'C:\twinscreen-rust\cargo'

$pathParts = @(
    'C:\twinscreen-rust\cargo\bin',
    'C:\mingw64\bin'
) + ($env:PATH -split ';' | Where-Object { $_ -and $_ -notmatch 'MinGW' })

$env:PATH = ($pathParts -join ';')

$env:CARGO_TERM_COLOR = 'always'

Write-Host "TwinScreen env: rustup=$env:RUSTUP_HOME"
& cargo --version
