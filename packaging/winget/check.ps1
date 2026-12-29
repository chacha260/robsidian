# winget に登録するファイルを、本物の winget で確かめる（CI 用）: 書式の検査、入れる、外す。
#   check.ps1 <インストーラー> <版>
param([Parameter(Mandatory)][string]$Setup, [Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $false

function Check($ok, $what) {
    if (-not $ok) { throw "NG: $what" }
    Write-Host "ok: $what"
}
function Winget {
    & winget @args --disable-interactivity | Out-Host
    Check ($LASTEXITCODE -eq 0) "winget $args"
}

$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$dir = "$env:LOCALAPPDATA\Programs\Robsidian"
$name = Split-Path $Setup -Leaf
$bash = "$env:ProgramFiles\Git\bin\bash.exe"
Push-Location $root
try {
    # 申請するもの
    & $bash packaging/winget/manifests.sh $Version target/winget $Setup
    Check ($LASTEXITCODE -eq 0) "ファイルを作れる"
    Winget validate --manifest target\winget
    # まだ公開していないので、同じ中身で、インストーラーの場所だけをこのマシンにしたもの
    & $bash packaging/winget/manifests.sh $Version target/winget-local $Setup "http://127.0.0.1:8123/$name"
    $server = Start-Process python -ArgumentList "-m http.server 8123 --bind 127.0.0.1" -PassThru
    try {
        Check (-not (Test-Path $dir)) "まだ入っていない"
        Winget settings --enable LocalManifestFiles
        Winget install --manifest target\winget-local --silent --accept-package-agreements
        Check (Test-Path "$dir\robsidian.exe") "入った"
        # ProductCode が合っていないと、入っているものを見つけられない
        Winget uninstall --manifest target\winget-local --silent
        for ($i = 0; $i -lt 60 -and (Test-Path $dir); $i++) { Start-Sleep -Milliseconds 500 }
        Check (-not (Test-Path $dir)) "外れた"
    } finally {
        Stop-Process -Id $server.Id
    }
} finally {
    Pop-Location
}
