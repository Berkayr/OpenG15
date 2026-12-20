param([switch]$Purge)
$ErrorActionPreference = 'Stop'

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this uninstaller from an elevated PowerShell (Run as administrator).'
}

$programFiles = [Environment]::GetFolderPath('ProgramFiles')
$install = Join-Path $programFiles 'OpenG15'
$ui = Join-Path $install 'openg15.exe'
$data = 'C:\ProgramData\OpenG15'
. (Join-Path $PSScriptRoot 'service-paths.ps1')
Assert-ProtectedItem (Get-Item -LiteralPath $programFiles -Force) $false
Assert-ProtectedTree $install $false

function Invoke-UserCleanup([bool]$RemoveConfig) {
    # The profile is controlled by the desktop user. Use a limited token even when
    # this script is elevated, including for restore-display (which updates ui.conf).
    $uiLiteral = $ui.Replace("'", "''")
    $cleanup = @'
$ErrorActionPreference = 'Stop'
try {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or $identity.IsSystem) { exit 1 }
    $ui = '__UI__'
    $config = Join-Path $env:APPDATA 'OpenG15'
    function Check-UserTree([string]$Path) {
        $item = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
        if (-not $item) { return }
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'User configuration has a reparse point' }
        if ($item.PSIsContainer) {
            foreach ($child in Get-ChildItem -LiteralPath $Path -Force) { Check-UserTree $child.FullName }
        }
    }
    Check-UserTree $config
    if (__PURGE__) {
        if (Test-Path -LiteralPath $config) { Remove-Item -LiteralPath $config -Recurse -Force }
        exit 0
    }
    if (Test-Path -LiteralPath $ui -PathType Leaf) {
        $process = Start-Process -FilePath $ui -ArgumentList '--restore-display' -PassThru
        if (-not $process.WaitForExit(15000)) { Stop-Process -InputObject $process -Force; exit 1 }
        if ($process.ExitCode -ne 0) { exit 1 }
    } elseif ((Test-Path -LiteralPath (Join-Path $config 'ui.conf')) -and
        (Select-String -LiteralPath (Join-Path $config 'ui.conf') -Pattern '^refresh-change=' -Quiet)) { exit 1 }
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    if (Get-ItemProperty -LiteralPath $run -Name OpenG15 -ErrorAction SilentlyContinue) {
        Remove-ItemProperty -LiteralPath $run -Name OpenG15
    }
    exit 0
} catch { exit 1 }
'@
    $cleanup = $cleanup.Replace('__UI__', $uiLiteral).Replace('__PURGE__', $(if ($RemoveConfig) { '$true' } else { '$false' }))
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($cleanup))
    $taskName = 'OpenG15-user-cleanup-' + [guid]::NewGuid().ToString()
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $desktopUser = (Get-CimInstance Win32_ComputerSystem).UserName
    $logon = if ($desktopUser -eq $identity.Name) { 'Interactive' } else { 'S4U' }
    $powershell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $action = New-ScheduledTaskAction -Execute $powershell -Argument "-NoProfile -NonInteractive -EncodedCommand $encoded"
    $taskPrincipal = New-ScheduledTaskPrincipal -UserId $identity.Name -LogonType $logon -RunLevel Limited
    Register-ScheduledTask -TaskName $taskName -Action $action -Principal $taskPrincipal | Out-Null
    try {
        $previousRun = (Get-ScheduledTaskInfo -TaskName $taskName).LastRunTime
        Start-ScheduledTask -TaskName $taskName
        $deadline = (Get-Date).AddSeconds(45)
        do {
            Start-Sleep -Milliseconds 250
            $info = Get-ScheduledTaskInfo -TaskName $taskName
            $taskState = (Get-ScheduledTask -TaskName $taskName).State
        } until (($info.LastRunTime -ne $previousRun -and $taskState -notin @('Running', 'Queued')) -or (Get-Date) -ge $deadline)
        if ($info.LastRunTime -eq $previousRun -or $taskState -in @('Running', 'Queued') -or $info.LastTaskResult -ne 0) {
            throw 'Limited-token per-user cleanup failed. Run the uninstaller from the UI user''s interactive Windows session with UAC enabled and the internal panel active.'
        }
    } finally {
        Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskName $taskName -Confirm:$false
    }
}

Invoke-UserCleanup $false
$running = @()
foreach ($process in @(Get-Process -Name openg15 -ErrorAction SilentlyContinue)) {
    try {
        # Retain the process handle before checking its path to prevent PID reuse.
        $null = $process.Handle
    } catch { if ($process.HasExited) { continue }; throw }
    if ($process.Path -ne $ui) { continue }
    $running += $process
    if (-not $process.HasExited) { Stop-Process -InputObject $process -Force }
    if (-not $process.WaitForExit(10000)) { throw "Could not stop OpenG15 process $($process.Id)." }
}
if ($running.Count -gt 0) {
    # A running UI could have saved another ownership record during the first restore.
    Invoke-UserCleanup $false
}
$service = Get-Service -Name OpenG15 -ErrorAction SilentlyContinue
if ($service) {
    if ($service.Status -ne 'Stopped') {
        Stop-Service -Name OpenG15
        $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(60))
    }
}

$hasData = Test-Path -LiteralPath $data
if ($hasData) { Assert-ProtectedTree $data $true $true }
if ($hasData -and (Test-Path -LiteralPath (Join-Path $data 'power-frequency'))) {
    & (Join-Path $install 'openg15d.exe') restore-power
    if ($LASTEXITCODE -ne 0) { throw 'Could not restore the original CPU frequency limits.' }
}
if ($service) {
    & (Join-Path ([Environment]::SystemDirectory) 'sc.exe') delete OpenG15
    if ($LASTEXITCODE -ne 0) { throw 'Could not delete OpenG15 service.' }
}

$programs = [Environment]::GetFolderPath('CommonPrograms')
Assert-ProtectedItem (Get-Item -LiteralPath $programs -Force) $false $shortcutWriteRights
foreach ($name in @('OpenG15.lnk', 'OpenG15 G-Mode.lnk')) {
    $shortcut = Join-Path $programs $name
    if (Test-Path -LiteralPath $shortcut) {
        Assert-ProtectedItem (Get-Item -LiteralPath $shortcut -Force) $false $shortcutWriteRights
        Remove-Item -LiteralPath $shortcut -Force
    }
}
if (Test-Path -LiteralPath $install) {
    # The uninstaller can be launched directly from the installed program folder.
    $location = (Get-Location).Path
    if ($location -eq $install -or $location.StartsWith("$install\", [StringComparison]::OrdinalIgnoreCase)) {
        Set-Location -LiteralPath ([Environment]::GetFolderPath('ProgramFiles'))
    }
    $location = [Environment]::CurrentDirectory
    if ($location -eq $install -or $location.StartsWith("$install\", [StringComparison]::OrdinalIgnoreCase)) {
        [Environment]::CurrentDirectory = ([Environment]::GetFolderPath('ProgramFiles'))
    }
    Remove-Item -LiteralPath $install -Recurse -Force
}
if ($Purge -and $hasData) {
    # Includes the local history ring, settings and custom modes.
    Remove-Item -LiteralPath $data -Recurse -Force
}
if ($Purge) { Invoke-UserCleanup $true }
Write-Host 'OpenG15 uninstalled. Per-user cleanup applies only to the account running this script; other users'' profiles were not touched.'
