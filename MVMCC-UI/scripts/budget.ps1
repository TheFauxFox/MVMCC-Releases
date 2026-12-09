# Checks the UI budgets on a release build: memory with 3 tabs of 10k chat lines each,
# and time from process start to the first frame (MVMCC logs it).
#   cargo build --release; pwsh scripts/budget.ps1
param(
    [string]$Exe = "$PSScriptRoot\..\target\release\mvmcc-ui.exe",
    [int]$Lines = 10000,
    [int]$MaxMB = 100,
    [int]$MaxStartMs = 1000,
    [int]$SettleSeconds = 5
)
$ErrorActionPreference = "Stop"

$home_ = Join-Path ([IO.Path]::GetTempPath()) "mvmcc-budget-$PID"
New-Item -ItemType Directory -Force $home_ | Out-Null
$env:MVMCC_HOME = $home_
$env:MVMCC_NO_UPDATE = "1"
$env:MVMCC_DEV_FILL = "$Lines"
$log = Join-Path $home_ "logs\latest.log"

$app = Start-Process $Exe -PassThru
try {
    $deadline = (Get-Date).AddSeconds(30)
    $startMs = $null
    while ($null -eq $startMs -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 100
        if (Test-Path $log) {
            $hit = Select-String -Path $log -Pattern "first frame after (\d+) ms" | Select-Object -First 1
            if ($hit) { $startMs = [int]$hit.Matches[0].Groups[1].Value }
        }
        if ($app.HasExited) { throw "mvmcc-ui exited with code $($app.ExitCode)" }
    }
    if ($null -eq $startMs) { throw "no first frame logged within 30 s" }
    Start-Sleep -Seconds $SettleSeconds
    $app.Refresh()
    $peakMB = [math]::Round($app.PeakWorkingSet64 / 1MB)
    $privateMB = [math]::Round($app.PrivateMemorySize64 / 1MB)
} finally {
    if (-not $app.HasExited) { Stop-Process $app -Force }
    Remove-Item Env:MVMCC_DEV_FILL, Env:MVMCC_HOME, Env:MVMCC_NO_UPDATE
}

"budget: 3 tabs x $Lines lines: peak working set $peakMB MB (max $MaxMB), private $privateMB MB; first frame $startMs ms (max $MaxStartMs)"
$failed = $false
if ($peakMB -gt $MaxMB) { "OVER: memory"; $failed = $true }
if ($startMs -gt $MaxStartMs) { "OVER: start-up"; $failed = $true }
Remove-Item -Recurse -Force $home_ -ErrorAction SilentlyContinue
if ($failed) { exit 1 }
