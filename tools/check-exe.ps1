# Kiểm tra .exe phát hành không phụ thuộc DLL ngoài Windows (một file .exe).
# Dùng: powershell -NoProfile -ExecutionPolicy Bypass -File .\tools\check-exe.ps1
# Trả về exit 1 nếu thấy DLL lạ, kèm danh sách.

param(
    [string]$Path = "target\release\TwinScreen.exe"
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

if (-not (Test-Path $Path)) {
    Write-Host "KHÔNG THẤY $Path" -ForegroundColor Red
    exit 1
}

$bytes = [IO.File]::ReadAllBytes((Resolve-Path $Path))
$pe = [BitConverter]::ToInt32($bytes, 0x3C)
$opt = $pe + 24
$magic = [BitConverter]::ToUInt16($bytes, $opt)
if ($magic -eq 0x20B) { $dd = $opt + 112 } else { $dd = $opt + 96 }
$impRva = [BitConverter]::ToUInt32($bytes, $dd + 8)
$numSec = [BitConverter]::ToUInt16($bytes, $pe + 6)
$optSize = [BitConverter]::ToUInt16($bytes, $pe + 20)

$secs = @()
for ($i = 0; $i -lt $numSec; $i++) {
    $o = $pe + 24 + $optSize + ($i * 40)
    $secs += [pscustomobject]@{
        VA = [BitConverter]::ToUInt32($bytes, $o + 12)
        VS = [BitConverter]::ToUInt32($bytes, $o + 8)
        RA = [BitConverter]::ToUInt32($bytes, $o + 20)
        RS = [BitConverter]::ToUInt32($bytes, $o + 16)
    }
}

function Convert-RvaToOffset([uint32]$rva) {
    foreach ($s in $secs) {
        $size = [Math]::Max($s.VS, $s.RS)
        if ($rva -ge $s.VA -and $rva -lt ($s.VA + $size)) {
            return [int]($s.RA + ($rva - $s.VA))
        }
    }
    return -1
}

$imports = @()
$off = Convert-RvaToOffset $impRva
if ($off -ge 0) {
    while ($true) {
        $nameRva = [BitConverter]::ToUInt32($bytes, $off + 12)
        if ($nameRva -eq 0) { break }
        $no = Convert-RvaToOffset $nameRva
        if ($no -lt 0) { break }
        $end = $no
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
        $imports += [Text.Encoding]::ASCII.GetString($bytes, $no, $end - $no)
        $off += 20
    }
}

# Chỉ cho phép DLL của Windows. Bắt đầu bằng "lib" (libstdc++, libgcc,
# libwinpthread) hoặc "msys" là dấu hiệu phụ thuộc MinGW và sẽ hỏng trên máy
# người dùng. Xem DECISIONS.md D030.
$bad = $imports | Where-Object { $_ -match '^(lib|msys)' }

Write-Host ("DLL phụ thuộc: " + ($imports -join ', '))
if ($bad) {
    Write-Host ("THẤT BẠI: .exe còn phụ thuộc DLL ngoài Windows: " + ($bad -join ', ')) -ForegroundColor Red
    exit 1
}

Write-Host "OK: .exe chỉ phụ thuộc DLL của Windows." -ForegroundColor Green
exit 0
