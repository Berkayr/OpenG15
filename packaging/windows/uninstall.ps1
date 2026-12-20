param([switch]$Purge)
$ErrorActionPreference = 'Stop'

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this uninstaller from an elevated PowerShell (Run as administrator).'
}

$install = Join-Path $env:ProgramFiles 'OpenG15'
$ui = Join-Path $install 'openg15.exe'
$userConfig = Join-Path $env:APPDATA 'OpenG15'

function Restore-Display {
    # The elevated shell must belong to the same user and interactive desktop as the UI.
    $process = Start-Process -FilePath $ui -ArgumentList '--restore-display' -PassThru
    if (-not $process.WaitForExit(15000)) {
        Stop-Process -InputObject $process -Force
        throw 'Display restoration did not finish.'
    }
    return ($process.ExitCode -eq 0)
}

$restored = $true
if (Test-Path -LiteralPath $ui -PathType Leaf) {
    $restored = Restore-Display
} elseif ((Test-Path -LiteralPath (Join-Path $userConfig 'ui.conf')) -and
    (Select-String -LiteralPath (Join-Path $userConfig 'ui.conf') -Pattern '^refresh-change=' -Quiet)) {
    throw 'The UI executable is missing while an owned display change remains. Reinstall OpenG15 before uninstalling from the interactive desktop.'
}
$running = @(Get-Process -Name openg15 -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -eq $ui })
foreach ($process in $running) {
    if (-not $process.HasExited) { Stop-Process -InputObject $process -Force }
    if (-not $process.WaitForExit(10000)) { throw "Could not stop OpenG15 process $($process.Id)." }
}
if ((-not $restored -or $running.Count -gt 0) -and (Test-Path -LiteralPath $ui -PathType Leaf)) {
    # A running UI could have saved another ownership record during the first restore.
    $restored = Restore-Display
}
if (-not $restored) {
    throw 'Could not restore the owned display mode. Rerun as administrator from the UI user''s interactive Windows session with the internal panel active.'
}

# Also handle an incomplete installation where the UI executable is already gone.
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if (Get-ItemProperty -LiteralPath $run -Name OpenG15 -ErrorAction SilentlyContinue) {
    Remove-ItemProperty -LiteralPath $run -Name OpenG15
}

$service = Get-Service -Name OpenG15 -ErrorAction SilentlyContinue
if ($service) {
    if ($service.Status -ne 'Stopped') {
        Stop-Service -Name OpenG15
        $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(60))
    }
}

if (Test-Path -LiteralPath 'C:\ProgramData\OpenG15\power-frequency') {
    & (Join-Path $install 'openg15d.exe') restore-power
    if ($LASTEXITCODE -ne 0) { throw 'Could not restore the original CPU frequency limits.' }
}
if ($service) {
    & sc.exe delete OpenG15
    if ($LASTEXITCODE -ne 0) { throw 'Could not delete OpenG15 service.' }
}

$shortcut = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'OpenG15.lnk'
if (Test-Path -LiteralPath $shortcut) { Remove-Item -LiteralPath $shortcut -Force }
if (Test-Path -LiteralPath $install) {
    # The uninstaller can be launched directly from the installed program folder.
    $location = (Get-Location).Path
    if ($location -eq $install -or $location.StartsWith("$install\", [StringComparison]::OrdinalIgnoreCase)) {
        Set-Location -LiteralPath $env:ProgramFiles
    }
    $location = [Environment]::CurrentDirectory
    if ($location -eq $install -or $location.StartsWith("$install\", [StringComparison]::OrdinalIgnoreCase)) {
        [Environment]::CurrentDirectory = $env:ProgramFiles
    }
    Remove-Item -LiteralPath $install -Recurse -Force
}
if ($Purge -and (Test-Path -LiteralPath 'C:\ProgramData\OpenG15')) {
    # Includes the local history ring, settings and custom modes.
    Remove-Item -LiteralPath 'C:\ProgramData\OpenG15' -Recurse -Force
}
if ($Purge -and (Test-Path -LiteralPath $userConfig)) {
    Remove-Item -LiteralPath $userConfig -Recurse -Force
}
Write-Host 'OpenG15 uninstalled. Per-user cleanup applies only to the account running this script; other users'' profiles were not touched.'
