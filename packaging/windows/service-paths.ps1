# Files written by an elevated installer must remain inaccessible for modification by ordinary users.
$systemSid = 'S-1-5-18'
$adminsSid = 'S-1-5-32-544'
$installerSid = 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
$sidType = [Security.Principal.SecurityIdentifier]

function Assert-ProtectedItem($Item, [bool]$Private, [int64]$WriteRights = 0x500d0156) {
    if (($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $Item.LinkType -eq 'HardLink') {
        throw "Unsafe link: $($Item.FullName)"
    }
    $acl = Get-Acl -LiteralPath $Item.FullName
    $trusted = @($systemSid, $adminsSid)
    if (-not $Private) { $trusted += $installerSid }
    if ($acl.GetOwner($sidType).Value -notin $trusted) {
        throw "Untrusted owner: $($Item.FullName)"
    }
    # Default mask: write data/attributes, delete, WRITE_DAC, WRITE_OWNER and generic write/all.
    $raw = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(), 0)
    if ($null -eq $raw.DiscretionaryAcl) { throw "Missing access control list: $($Item.FullName)" }
    foreach ($rule in $raw.DiscretionaryAcl) {
        if ($rule.AceType -eq 'AccessDenied' -and -not $Private) { continue }
        if ($rule.AceType -ne 'AccessAllowed') { throw "Unexpected access rule: $($Item.FullName)" }
        if ($rule.SecurityIdentifier.Value -in $trusted) { continue }
        if (-not $Private -and $rule.SecurityIdentifier.Value -eq 'S-1-3-0' -and
            ([int]$rule.AceFlags -band [int][Security.AccessControl.AceFlags]::InheritOnly)) { continue }
        if ($Private -or ([int64]$rule.AccessMask -band $WriteRights)) {
            throw "Untrusted access rule: $($Item.FullName)"
        }
    }
    if ($Private -and -not $acl.AreAccessRulesProtected -and $Item.PSIsContainer -and
        $Item.FullName -eq 'C:\ProgramData\OpenG15') {
        throw "Service directory must have a protected ACL: $($Item.FullName)"
    }
}

# Windows can grant local accounts DELETE/DELETE_CHILD on the common Start Menu. That only lets them
# remove the shortcut; creating files, links or changing the ACL stays denied.
$shortcutWriteRights = 0x500c0116

function Assert-ProtectedTree([string]$Path, [bool]$Private, [bool]$Required = $false) {
    try { $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop }
    catch [System.Management.Automation.ItemNotFoundException] { if ($Required) { throw }; return }
    if (-not $item.PSIsContainer) { throw "Expected directory: $Path" }
    Assert-ProtectedItem $item $Private
    # Inspect every directory before descending; PowerShell 5 can follow reparse points.
    foreach ($child in Get-ChildItem -LiteralPath $Path -Force) {
        if ($child.PSIsContainer) { Assert-ProtectedTree $child.FullName $Private $true }
        else { Assert-ProtectedItem $child $Private }
    }
}

function New-PrivateDataDirectory([string]$Path) {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $acl.SetOwner([Security.Principal.SecurityIdentifier]::new($adminsSid))
    foreach ($sid in @($systemSid, $adminsSid)) {
        $identity = [Security.Principal.SecurityIdentifier]::new($sid)
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($identity, 'FullControl',
            'ContainerInherit,ObjectInherit', 'None', 'Allow'))
    }
    # Creating with a security descriptor is atomic, even under writable ProgramData.
    if (-not (Test-Path -LiteralPath $Path)) {
        if ($PSVersionTable.PSEdition -eq 'Desktop') {
            [IO.Directory]::CreateDirectory($Path, $acl) | Out-Null
        } else {
            [IO.FileSystemAclExtensions]::CreateDirectory([IO.DirectoryInfo]::new($Path), $acl)
        }
    }
    Assert-ProtectedTree $Path $true $true
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) { throw "Missing service directory: $Path" }
    if (-not (Get-Acl -LiteralPath $Path).AreAccessRulesProtected) { throw "Unprotected service directory: $Path" }
}
