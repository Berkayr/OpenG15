param([switch]$Purge)
$ErrorActionPreference = 'Stop'

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this uninstaller from an elevated PowerShell (Run as administrator).'
}

$service = Get-Service -Name OpenG15 -ErrorAction SilentlyContinue
if ($service) {
    if ($service.Status -ne 'Stopped') {
        Stop-Service -Name OpenG15
        $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(60))
    }
    & sc.exe delete OpenG15
    if ($LASTEXITCODE -ne 0) { throw 'Could not delete OpenG15 service.' }
}

$install = Join-Path $env:ProgramFiles 'OpenG15'
$shortcut = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'OpenG15.lnk'
if (Test-Path -LiteralPath $shortcut) { Remove-Item -LiteralPath $shortcut -Force }
if (Test-Path -LiteralPath $install) { Remove-Item -LiteralPath $install -Recurse -Force }
if ($Purge -and (Test-Path -LiteralPath 'C:\ProgramData\OpenG15')) {
    Remove-Item -LiteralPath 'C:\ProgramData\OpenG15' -Recurse -Force
}
Write-Host 'OpenG15 uninstalled.'
