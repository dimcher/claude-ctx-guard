<#
.SYNOPSIS
claude-ctx-guard installer for Windows PowerShell. Finds Git Bash and runs install.sh in it.

.DESCRIPTION
    irm https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.ps1 | iex
    powershell -ExecutionPolicy Bypass -File .\install.ps1 --uninstall

From CMD, Git Bash or the Run box:
    powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.ps1 | iex"

When Git Bash is missing it installs Git for Windows with winget, unless CTX_GUARD_NO_WINGET=1.
Arguments go to install.sh. Under "irm | iex" there are none; set CTX_GUARD_INSTALL_ARGS
(for example "--uninstall": `set` in CMD, $env: in PowerShell) instead. CTX_GUARD_INSTALL_URL replaces the install.sh address.
Git Bash is found from CLAUDE_CODE_GIT_BASH_PATH, git on PATH, the Git for Windows registry key,
then the usual install folders. System32's bash.exe starts WSL and is never used.
#>

$CtxGuardInstallUrl = 'https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.sh'

function Get-GitBashFromGit {
    $git = Get-Command git.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $git) { return @() }
    $folder = Split-Path -Parent $git.Source
    $up1 = Split-Path -Parent $folder
    $up2 = Split-Path -Parent $up1
    @((Join-Path $up1 'bin\bash.exe'), (Join-Path $up2 'bin\bash.exe'))
}

function Get-GitBashFromRegistry {
    foreach ($key in 'HKLM:\SOFTWARE\GitForWindows', 'HKCU:\SOFTWARE\GitForWindows') {
        $item = Get-ItemProperty -Path $key -ErrorAction SilentlyContinue
        if ($item -and $item.InstallPath) { Join-Path $item.InstallPath 'bin\bash.exe' }
    }
}

function Get-GitBashFromDefaults {
    foreach ($root in $env:ProgramFiles, ${env:ProgramFiles(x86)}, (Join-Path "$env:LOCALAPPDATA" 'Programs')) {
        if ($root) { Join-Path $root 'Git\bin\bash.exe' }
    }
}

function Test-IsWslLauncher($path) {
    $system = [Environment]::GetFolderPath('System')
    $path.StartsWith($system, [StringComparison]::OrdinalIgnoreCase)
}

function Find-GitBash {
    $candidates = @($env:CLAUDE_CODE_GIT_BASH_PATH) + (Get-GitBashFromGit) + (Get-GitBashFromRegistry) + (Get-GitBashFromDefaults)
    foreach ($candidate in $candidates) {
        if (-not $candidate) { continue }
        if (Test-IsWslLauncher $candidate) { continue }
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return $null
}

function Install-GitWithWinget {
    if ($env:CTX_GUARD_NO_WINGET -eq '1') { return $false }
    if (-not (Get-Command winget.exe -ErrorAction SilentlyContinue)) { return $false }
    Write-Host '[INFO] Git Bash not found: installing Git for Windows with winget...' -ForegroundColor Cyan
    & winget.exe install --id Git.Git -e --source winget --silent --accept-package-agreements --accept-source-agreements | Out-Host
    return ($LASTEXITCODE -eq 0)
}

function Find-OrInstallGitBash {
    $bash = Find-GitBash
    if ($bash) { return $bash }
    if (Install-GitWithWinget) { return Find-GitBash }
    return $null
}

function Write-NoGitBash {
    Write-Host '[FAIL] Git Bash was not found. claude-ctx-guard and Claude Code both need it.' -ForegroundColor Red
    Write-Host 'Install Git for Windows, open a new PowerShell window, then run this again:'
    Write-Host '  winget install --id Git.Git -e --source winget'
    Write-Host 'Or download it from https://git-scm.com/download/win'
    Write-Host 'If Git is installed somewhere else, set CLAUDE_CODE_GIT_BASH_PATH to its bin\bash.exe.'
}

function New-BootstrapScript {
    $path = Join-Path ([IO.Path]::GetTempPath()) ("ctx-guard-install-{0}.sh" -f [Guid]::NewGuid().ToString('N'))
    $body = @(
        'set -euo pipefail',
        'curl -fsSL --proto =https,file "$CTX_GUARD_INSTALL_URL" | bash -s -- "$@"'
    ) -join "`n"
    [IO.File]::WriteAllText($path, $body + "`n", (New-Object Text.UTF8Encoding $false))
    return $path
}

function Get-InstallArgs($given) {
    if ($given -and $given.Count -gt 0) { return @($given) }
    if ($env:CTX_GUARD_INSTALL_ARGS) { return @($env:CTX_GUARD_INSTALL_ARGS -split '\s+' | Where-Object { $_ }) }
    return @()
}

function Invoke-CtxGuardInstall($given) {
    $ErrorActionPreference = 'Stop'
    $script:CtxGuardExitCode = 1
    $bash = Find-OrInstallGitBash
    if (-not $bash) {
        Write-NoGitBash
        return
    }
    Write-Host "[INFO] Running install.sh in Git Bash: $bash" -ForegroundColor Cyan
    if (-not $env:CTX_GUARD_INSTALL_URL) { $env:CTX_GUARD_INSTALL_URL = $CtxGuardInstallUrl }
    $bootstrap = New-BootstrapScript
    try {
        & $bash --login ($bootstrap -replace '\\', '/') @(Get-InstallArgs $given)
        $script:CtxGuardExitCode = $LASTEXITCODE
    } finally {
        Remove-Item -LiteralPath $bootstrap -Force -ErrorAction SilentlyContinue
    }
}

function Write-InstallFailure($code) {
    if ($code -ne 0) {
        Write-Error "ctx-guard install failed (exit code $code). The [FAIL] line above says what to do." -ErrorAction Continue
    }
}

Invoke-CtxGuardInstall $args
$global:LASTEXITCODE = $CtxGuardExitCode
if ($PSCommandPath) { exit $CtxGuardExitCode }
Write-InstallFailure $CtxGuardExitCode
