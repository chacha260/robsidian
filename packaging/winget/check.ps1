# winget に登録するファイルを、本物の winget で確かめる（CI 用）: 書式の検査、入れる、外す。
#   check.ps1 <インストーラー> <版>
param([Parameter(Mandatory)][string]$Setup, [Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $false

function Check($ok, $what) {
    if (-not $ok) { throw "NG: $what" }
    Write-Host "ok: $what"
}
# 何が起きたかを見られるように、開いている窓・動いているもの・記録を書き出す
function Show-State {
    Get-Process | Where-Object MainWindowTitle | Format-Table Id, ProcessName, MainWindowTitle | Out-Host
    Get-CimInstance Win32_Process | Where-Object Name -Match "robsidian|setup|winget|\.tmp$" |
        Format-List ProcessId, ParentProcessId, Name, CommandLine | Out-Host
    $logs = "$env:LOCALAPPDATA\Packages\Microsoft.DesktopAppInstaller_8wekyb3d8bbwe\LocalState\DiagOutputDir"
    Get-ChildItem $logs -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -Last 2 |
        ForEach-Object { Write-Host "== $($_.Name)"; Get-Content $_ -Tail 60 | Out-Host }
}
# PowerShell は大文字と小文字を区別しないので、関数を Winget にすると自分を呼んでしまう
function Invoke-Winget {
    $p = Start-Process winget.exe -ArgumentList $args -NoNewWindow -PassThru
    $p.Handle | Out-Null # これを読んでおかないと、終了コードが取れない
    $ended = $p.WaitForExit(120000)
    if (-not $ended -or $p.ExitCode -ne 0) { Show-State }
    if (-not $ended) { $p.Kill($true) }
    Check $ended "winget $args が時間内に終わる"
    Check ($p.ExitCode -eq 0) "winget $args の終了コード（$($p.ExitCode)）"
}

Check (Get-Command winget.exe -ErrorAction SilentlyContinue) "winget がある"
# 署名の無いファイルを開く前の確認の窓を、この中でだけ出さない（押す人がいないので止まってしまう）
$env:SEE_MASK_NOZONECHECKS = "1"
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$dir = "$env:LOCALAPPDATA\Programs\Robsidian"
$name = Split-Path $Setup -Leaf
$bash = "$env:ProgramFiles\Git\bin\bash.exe"
Push-Location $root
try {
    # 申請するもの
    & $bash packaging/winget/manifests.sh $Version target/winget $Setup
    Check ($LASTEXITCODE -eq 0) "ファイルを作れる"
    Invoke-Winget validate --manifest target\winget
    # まだ公開していないので、同じ中身で、インストーラーの場所だけをこのマシンにしたもの
    & $bash packaging/winget/manifests.sh $Version target/winget-local $Setup "http://127.0.0.1:8123/$name"
    $server = Start-Process python -ArgumentList "-m http.server 8123 --bind 127.0.0.1" -PassThru
    try {
        $up = $false
        for ($i = 0; $i -lt 40 -and -not $up; $i++) {
            try {
                Invoke-WebRequest "http://127.0.0.1:8123/$name" -Method Head -TimeoutSec 2 | Out-Null
                $up = $true
            } catch { Start-Sleep -Milliseconds 250 }
        }
        Check $up "インストーラーを取ってこられる"
        Check (-not (Test-Path $dir)) "まだ入っていない"
        Invoke-Winget settings --enable LocalManifestFiles
        Invoke-Winget install --manifest target\winget-local --silent --accept-package-agreements --accept-source-agreements --disable-interactivity
        Check (Test-Path "$dir\robsidian.exe") "入った"
        # ProductCode が合っていないと、入っているものを見つけられない
        Invoke-Winget uninstall --manifest target\winget-local --silent --accept-source-agreements --disable-interactivity
        for ($i = 0; $i -lt 60 -and (Test-Path $dir); $i++) { Start-Sleep -Milliseconds 500 }
        Check (-not (Test-Path $dir)) "外れた"
    } finally {
        Stop-Process -Id $server.Id -ErrorAction SilentlyContinue
    }
} finally {
    Pop-Location
}
