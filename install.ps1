<#
.SYNOPSIS
claude-ctx-guard installer for Windows PowerShell. Finds Git Bash and runs install.sh in it.

.DESCRIPTION
    irm https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.ps1 | iex
    powershell -ExecutionPolicy Bypass -File .\install.ps1 --uninstall

From CMD, Git Bash or the Run box:
    powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.ps1 | iex"

When Git Bash is missing it installs Git for Windows with winget, unless CTX_GUARD_NO_WINGET=1.
Before an interactive install it offers to get the GitHub CLI (with winget) and sign in, so the
prebuilt Rust hooks and the tray app can be checked and used instead of Python. CTX_GUARD_NO_GH=1 skips that.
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

function Test-IsInteractiveRun {
    if ($env:CI -or $env:GITHUB_ACTIONS) { return $false }
    [Environment]::UserInteractive -and -not [Console]::IsInputRedirected
}

function Test-WantsGitHubSignIn($installArgs) {
    if ($env:CTX_GUARD_NO_GH -eq '1' -or $env:CTX_GUARD_ALLOW_UNVERIFIED -eq '1') { return $false }
    foreach ($arg in $installArgs) {
        if ($arg -in '--uninstall', '--purge', '--verify', '--non-interactive') { return $false }
    }
    Test-IsInteractiveRun
}

function Find-GitHubCli {
    $gh = Get-Command gh.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($gh) { return $gh.Source }
    foreach ($root in $env:ProgramFiles, (Join-Path "$env:LOCALAPPDATA" 'Programs')) {
        if (-not $root) { continue }
        $candidate = Join-Path $root 'GitHub CLI\gh.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return $null
}

<#
.SYNOPSIS
A gh that winget just installed is not on this window's PATH yet; install.sh runs in a child
process and finds gh only through PATH.
#>
function Add-ToProcessPath($exe) {
    $folder = Split-Path -Parent $exe
    $parts = $env:Path -split ';'
    if ($parts -notcontains $folder) { $env:Path = "$folder;$env:Path" }
}

function Confirm-Step($question) {
    $answer = Read-Host "$question [Y/n]"
    return (-not $answer) -or ($answer -match '^\s*y')
}

function Install-GitHubCliWithWinget {
    if ($env:CTX_GUARD_NO_WINGET -eq '1') { return $false }
    if (-not (Get-Command winget.exe -ErrorAction SilentlyContinue)) { return $false }
    if (-not (Confirm-Step 'Install the GitHub CLI (gh) with winget?')) { return $false }
    & winget.exe install --id GitHub.cli -e --source winget --silent --accept-package-agreements --accept-source-agreements | Out-Host
    return ($LASTEXITCODE -eq 0)
}

function Find-OrInstallGitHubCli {
    $gh = Find-GitHubCli
    if ($gh) { return $gh }
    if (Install-GitHubCliWithWinget) { return Find-GitHubCli }
    return $null
}

function Test-GitHubSignedIn($gh) {
    $ErrorActionPreference = 'Continue'
    & $gh auth status --hostname github.com *> $null
    return ($LASTEXITCODE -eq 0)
}

function Connect-GitHubCli($gh) {
    if (Test-GitHubSignedIn $gh) { return }
    if (-not (Confirm-Step 'Sign in to GitHub now? gh uses it to check the downloads.')) { return }
    $login = '--hostname', 'github.com', '--web', '--git-protocol', 'https'
    Start-Process -FilePath $gh -ArgumentList (@('auth', 'login') + $login) -NoNewWindow -Wait
}

function Write-GitHubSkipped {
    Write-Host '[INFO] Without a signed-in gh the installer uses the Python hooks and skips the tray app.' -ForegroundColor Cyan
    Write-Host '       To get the faster prebuilt hooks later: winget install GitHub.cli, gh auth login, then run this again.'
}

function Initialize-GitHubForPrebuilt($installArgs) {
    if (-not (Test-WantsGitHubSignIn $installArgs)) { return }
    try {
        $gh = Find-GitHubCli
        if ($gh -and (Test-GitHubSignedIn $gh)) { Add-ToProcessPath $gh; return }
        Write-Host '[INFO] The prebuilt Rust hooks and the tray app are checked with the GitHub CLI before they are used.' -ForegroundColor Cyan
        $gh = Find-OrInstallGitHubCli
        if (-not $gh) { Write-GitHubSkipped; return }
        Add-ToProcessPath $gh
        Connect-GitHubCli $gh
        if (-not (Test-GitHubSignedIn $gh)) { Write-GitHubSkipped }
    } catch {
        Write-GitHubSkipped
    }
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
    $installArgs = @(Get-InstallArgs $given)
    Initialize-GitHubForPrebuilt $installArgs
    Write-Host "[INFO] Running install.sh in Git Bash: $bash" -ForegroundColor Cyan
    if (-not $env:CTX_GUARD_INSTALL_URL) { $env:CTX_GUARD_INSTALL_URL = $CtxGuardInstallUrl }
    $bootstrap = New-BootstrapScript
    try {
        & $bash --login ($bootstrap -replace '\\', '/') @installArgs
        $script:CtxGuardExitCode = $LASTEXITCODE
    } finally {
        Remove-Item -LiteralPath $bootstrap -Force -ErrorAction SilentlyContinue
    }
}

function Assert-InstallSucceeded($code) {
    if ($code -ne 0) {
        throw "ctx-guard install failed (exit code $code). The [FAIL] line above says what to do."
    }
}

Invoke-CtxGuardInstall $args
$global:LASTEXITCODE = $CtxGuardExitCode
# Exit only when this file is the script being run (powershell -File, or & .\install.ps1).
# Through irm ... | iex, $PSCommandPath is the caller's path, and exiting would end
# the caller's script too; the throw below is what the iex path uses instead.
$CtxGuardRunPath = $MyInvocation.MyCommand.Path
if ($CtxGuardRunPath -and ($CtxGuardRunPath -eq $PSCommandPath)) { exit $CtxGuardExitCode }
Assert-InstallSucceeded $CtxGuardExitCode
