# インストーラーを本当に動かして、入れる・上書きする・外すところまで確かめる（CI 用）。
#   check-installer.ps1 <インストーラー>
# 今のユーザーに入れて外すので、手元で動かすと、入れてある Robsidian は外れる
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = "Stop"

function Check($ok, $what) {
    if (-not $ok) { throw "NG: $what" }
    Write-Host "ok: $what"
}
function UserPath {
    (Get-Item "HKCU:\Environment").GetValue("Path", "", "DoNotExpandEnvironmentNames")
}
function Run($file, $arguments) {
    $p = Start-Process $file -ArgumentList $arguments -Wait -PassThru
    Check ($p.ExitCode -eq 0) "$(Split-Path $file -Leaf) $arguments"
}

$Setup = (Resolve-Path $Setup).Path
$dir = "$env:LOCALAPPDATA\Programs\Robsidian"
$menu = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Robsidian.lnk"
$link = "HKCU:\Software\Classes\robsidian"
Check (-not (Test-Path $dir)) "まだ入っていない"

$before = UserPath
$silent = "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART"
Run $Setup "$silent /TASKS=path"
Check (Test-Path "$dir\robsidian.exe") "robsidian.exe がある"
Check (Test-Path $menu) "スタートメニューにある"
& "$dir\rob.exe" --help | Out-Null
Check ($LASTEXITCODE -eq 0) "rob が動く"
$added = UserPath
Check (@($added -split ";" | Where-Object { $_ -eq $dir }).Count -eq 1) "PATH に足した"
Check ($added.StartsWith($before)) "PATH の元の項目が残っている"

# 上書き（新しい版に入れ替えるとき）
Run $Setup "$silent /TASKS=path"
Check ((UserPath) -eq $added) "PATH を二重に足さない"

# 設定でリンクを登録した後に外す
New-Item "$link\shell\open\command" -Force -Value "`"$dir\robsidian.exe`" `"%1`"" | Out-Null
Run "$dir\unins000.exe" $silent
# 外す処理は、別のプログラムに引き継がれて少し後に終わる
for ($i = 0; $i -lt 60 -and (Test-Path $dir); $i++) { Start-Sleep -Milliseconds 500 }
Check (-not (Test-Path $dir)) "フォルダが消えた"
Check (-not (Test-Path $menu)) "スタートメニューから消えた"
Check (-not (Test-Path $link)) "リンクの登録が消えた"
Check ((UserPath).TrimEnd(";") -eq $before.TrimEnd(";")) "PATH が元に戻った"
