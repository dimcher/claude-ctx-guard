param(
    [Parameter(Mandatory = $true)][ValidateSet('Add', 'Remove')][string]$Action,
    [Parameter(Mandatory = $true)][string]$Dir
)

$ErrorActionPreference = 'Stop'

function Open-UserEnvironment {
    [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
}

function Get-PathEntries($key) {
    $raw = $key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    @("$raw" -split ';' | Where-Object { $_ -ne '' })
}

<#
.SYNOPSIS
Keeps the value's kind: a REG_EXPAND_SZ Path written back as REG_SZ would stop expanding entries such as %USERPROFILE%\bin.
#>
function Get-PathKind($key) {
    if ($key.GetValueNames() -contains 'Path') { return $key.GetValueKind('Path') }
    [Microsoft.Win32.RegistryValueKind]::ExpandString
}

function Test-SameDir($entry) {
    $expanded = [Environment]::ExpandEnvironmentVariables($entry)
    $expanded.TrimEnd('\') -ieq $Dir.TrimEnd('\')
}

function Save-PathEntries($key, $entries) {
    $key.SetValue('Path', ($entries -join ';'), (Get-PathKind $key))
    Send-EnvironmentChanged
}

<#
.SYNOPSIS
Tells Explorer the user environment changed, so a CMD or PowerShell window opened from it afterwards sees the new Path.
#>
function Send-EnvironmentChanged {
    Add-Type -Namespace CtxGuard -Name NativeMethods -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
    $result = [UIntPtr]::Zero
    [void][CtxGuard.NativeMethods]::SendMessageTimeout([IntPtr]0xffff, 0x1A, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$result)
}

function Add-Dir($key) {
    $entries = Get-PathEntries $key
    if (@($entries | Where-Object { Test-SameDir $_ }).Count -gt 0) { return 'present' }
    Save-PathEntries $key (@($entries) + $Dir)
    'added'
}

function Remove-Dir($key) {
    $entries = Get-PathEntries $key
    $kept = @($entries | Where-Object { -not (Test-SameDir $_) })
    if ($kept.Count -eq $entries.Count) { return 'absent' }
    Save-PathEntries $key $kept
    'removed'
}

$key = Open-UserEnvironment
try {
    if ($Action -eq 'Add') { Add-Dir $key } else { Remove-Dir $key }
} finally {
    $key.Close()
}
