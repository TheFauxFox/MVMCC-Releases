# Registers a daily Windows scheduled task that runs runner/update.ts.
# Remove it with:  Unregister-ScheduledTask -TaskName "MVMCC update" -Confirm:$false
#
#   register-update-task.ps1                    runs while you are signed in
#   register-update-task.ps1 -Unattended        runs whether anyone is signed in or not
#
# Unattended asks for the Windows account to run as and stores its password with the
# task. That account must have the tools installed (see update-machine.md) and a
# GH_TOKEN environment variable, because the GitHub CLI's saved sign-in is not
# reachable from a task nobody is signed in for.
param([string]$At = "18:00", [switch]$Unattended)

$ci = Split-Path -Parent $PSScriptRoot
$log = Join-Path $ci "results\update\last-run.log"
New-Item -ItemType Directory -Force (Split-Path -Parent $log) | Out-Null

$node = (Get-Command node).Source
$command = "& '$node' --experimental-strip-types runner/update.ts *> '$log'"
$action = New-ScheduledTaskAction -Execute (Get-Command pwsh).Source `
    -Argument "-NoProfile -WindowStyle Hidden -Command `"$command`"" -WorkingDirectory $ci
$trigger = New-ScheduledTaskTrigger -Daily -At $At
# A PC that was off at that time runs it when it is next on.
$settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -ExecutionTimeLimit (New-TimeSpan -Hours 2)
$task = @{ TaskName = "MVMCC update"; Action = $action; Trigger = $trigger; Settings = $settings; Force = $true }

if ($Unattended) {
    $who = Get-Credential -Message "Windows account the update task runs as"
    Register-ScheduledTask @task -User $who.UserName -Password $who.GetNetworkCredential().Password -RunLevel Limited
} else {
    Register-ScheduledTask @task
}
