param([switch]$Remove)
$ErrorActionPreference = 'Stop'
$name = 'InstantCompute'
if ($Remove) {
    Stop-ScheduledTask -TaskName $name
    Unregister-ScheduledTask -TaskName $name -Confirm:$false
    exit
}
$ic = (Get-Command ic.exe).Source
$config = Join-Path $HOME '.config\instantcompute\runner.local.json'
& $ic serve $config --check
if ($LASTEXITCODE -ne 0) { throw 'Invalid configuration' }
$user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$action = New-ScheduledTaskAction -Execute $ic -Argument ('serve "' + $config + '"')
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 10 -RestartInterval (New-TimeSpan -Minutes 1)
Register-ScheduledTask -TaskName $name -Action $action -Trigger $trigger -Settings $settings -User $user
Start-ScheduledTask -TaskName $name
