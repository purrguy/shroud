param(
    [string]$ShroudPath = (Join-Path $PSScriptRoot "shroud.exe"),
    [string[]]$Folders = @(
        (Join-Path $env:USERPROFILE "Pictures"),
        (Join-Path $env:USERPROFILE "Videos"),
        (Join-Path $env:USERPROFILE "Downloads")
    ),
    [int]$IntervalSeconds = 30
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $ShroudPath)) {
    throw "shroud.exe not found at '$ShroudPath'. Build it with: cargo build --release -p shroud-cli --no-default-features"
}

$quotedFolders = ($Folders | ForEach-Object { '"' + $_ + '"' }) -join ' '
$arguments = "watch $quotedFolders --backup --interval $IntervalSeconds"

$action = New-ScheduledTaskAction -Execute (Resolve-Path -LiteralPath $ShroudPath) -Argument $arguments
$trigger = New-ScheduledTaskTrigger -AtLogOn
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable
Register-ScheduledTask -TaskName "ShroudWatcher" -Action $action -Trigger $trigger -Settings $settings -Description "Shroud local metadata sanitizer watcher" -Force | Out-Null

Write-Host "Registered ShroudWatcher. It will run at logon:"
Write-Host "  $ShroudPath $arguments"
Write-Host "Remove it with: Unregister-ScheduledTask -TaskName ShroudWatcher -Confirm:`$false"
