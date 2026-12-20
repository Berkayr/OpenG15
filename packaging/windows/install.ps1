param([switch]$Force)
$ErrorActionPreference = 'Stop'

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this installer from an elevated PowerShell (Run as administrator).'
}

$conflicts = @(
    Get-Service | Where-Object {
        $_.Status -ne 'Stopped' -and
        ("$($_.Name) $($_.DisplayName)" -match 'AWCC|Alienware Command Center|tcc[-_]?g15')
    } | ForEach-Object { "Service: $($_.Name)" }
    Get-Process | Where-Object {
        $_.ProcessName -match 'AWCC|AlienwareCommandCenter|tcc[-_]?g15'
    } | ForEach-Object { "Process: $($_.ProcessName)" }
)
if ($conflicts.Count -gt 0) {
    $conflicts | Write-Warning
    if (-not $Force) {
        throw 'Stop or disable conflicting fan controllers before installing. Use -Force only if they cannot control the fans.'
    }
}

$source = $PSScriptRoot
if (-not (Test-Path (Join-Path $source 'openg15d.exe'))) {
    $source = Join-Path $PSScriptRoot '..\..\target\release'
}
foreach ($name in @('openg15d.exe', 'openg15.exe')) {
    if (-not (Test-Path (Join-Path $source $name) -PathType Leaf)) {
        throw "Build both release binaries or place them next to install.ps1."
    }
}

# Capture both stdout and stderr, including the native command's failure reason.
$previousPreference = $ErrorActionPreference
try {
    $ErrorActionPreference = 'Continue'
    $status = & (Join-Path $source 'openg15d.exe') status 2>&1
    $statusExit = $LASTEXITCODE
} finally {
    $ErrorActionPreference = $previousPreference
}
if ($statusExit -ne 0) {
    Write-Warning "OpenG15 hardware check failed: $($status -join [Environment]::NewLine)"
    Write-Warning 'Report your hardware: https://github.com/Berkayr/OpenG15/issues/new?template=hardware_report.yml'
    if (-not $Force) {
        throw 'Use -Force to install anyway.'
    }
}

$install = Join-Path $env:ProgramFiles 'OpenG15'
$data = 'C:\ProgramData\OpenG15'
$service = Get-Service -Name OpenG15 -ErrorAction SilentlyContinue
if ($service -and $service.Status -ne 'Stopped') {
    Stop-Service -Name OpenG15
    $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(60))
}
foreach ($directory in @($install, $data)) {
    if (Test-Path -LiteralPath $directory) {
        $item = Get-Item -LiteralPath $directory -Force
        if (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Unsafe installation directory: $directory"
        }
    } else {
        New-Item -ItemType Directory -Path $directory | Out-Null
    }
}
# Only privileged accounts may change the service's rules and settings files.
$acl = Get-Acl -LiteralPath $data
$acl.SetAccessRuleProtection($true, $false)
$acl.SetOwner([Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))
foreach ($rule in @($acl.Access)) {
    $acl.RemoveAccessRuleSpecific($rule)
}
foreach ($sid in @('S-1-5-18', 'S-1-5-32-544')) {
    $identity = [Security.Principal.SecurityIdentifier]::new($sid)
    $rule = [Security.AccessControl.FileSystemAccessRule]::new($identity, 'FullControl',
        'ContainerInherit,ObjectInherit', 'None', 'Allow')
    $acl.AddAccessRule($rule)
}
Set-Acl -LiteralPath $data -AclObject $acl
foreach ($name in @('settings', 'settings.tmp', 'modes', 'modes.tmp', 'rules', 'rules.tmp', 'rules.example', 'power-frequency', 'power-frequency.tmp', 'history')) {
    $file = Join-Path $data $name
    if (Test-Path -LiteralPath $file) {
        $item = Get-Item -LiteralPath $file -Force
        if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Unsafe service file: $file"
        }
        $fileAcl = Get-Acl -LiteralPath $file
        $fileAcl.SetAccessRuleProtection($true, $false)
        $fileAcl.SetOwner([Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))
        foreach ($rule in @($fileAcl.Access)) {
            $fileAcl.RemoveAccessRuleSpecific($rule)
        }
        foreach ($sid in @('S-1-5-18', 'S-1-5-32-544')) {
            $identity = [Security.Principal.SecurityIdentifier]::new($sid)
            $fileAcl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($identity, 'FullControl', 'Allow'))
        }
        Set-Acl -LiteralPath $file -AclObject $fileAcl
    }
}

foreach ($name in @('openg15d.exe', 'openg15.exe')) {
    Copy-Item -LiteralPath (Join-Path $source $name) -Destination $install -Force
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'rules.example') -Destination $data -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'uninstall.ps1') -Destination $install -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'openg15.ico') -Destination $install -Force
$binary = '"' + (Join-Path $install 'openg15d.exe') + '" service'
if ($service) {
    $existing = Get-CimInstance Win32_Service -Filter "Name='OpenG15'"
    $result = Invoke-CimMethod -InputObject $existing -MethodName Change -Arguments @{
        PathName = $binary
        StartMode = 'Automatic'
        StartName = 'LocalSystem'
    }
    if ($result.ReturnValue -ne 0) { throw "Could not configure OpenG15 service ($($result.ReturnValue))." }
} else {
    New-Service -Name OpenG15 -BinaryPathName $binary -DisplayName 'OpenG15' -StartupType Automatic | Out-Null
}
& sc.exe failure OpenG15 reset= 86400 actions= restart/5000/restart/5000/restart/5000
if ($LASTEXITCODE -ne 0) { throw 'Could not configure service restart.' }
& sc.exe failureflag OpenG15 1
if ($LASTEXITCODE -ne 0) { throw 'Could not configure service recovery.' }

$programs = [Environment]::GetFolderPath('CommonPrograms')
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut((Join-Path $programs 'OpenG15.lnk'))
$shortcut.TargetPath = Join-Path $install 'openg15.exe'
$shortcut.WorkingDirectory = $install
$shortcut.IconLocation = (Join-Path $install 'openg15.ico') + ',0'
$shortcut.Save()
Start-Service -Name OpenG15
Write-Host 'OpenG15 installed. Open it from the Start Menu.'
