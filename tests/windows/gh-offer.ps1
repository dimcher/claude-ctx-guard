<#
.SYNOPSIS
Runs install.ps1's GitHub CLI offer against fake winget.exe and gh.exe and checks what it called.
The prompts are answered by Confirm-Step, replaced below; the real browser sign-in is not run.
#>
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

$ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $repo 'install.ps1'), [ref]$null, [ref]$null)
$ast.FindAll({ $args[0] -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false) |
    ForEach-Object { . ([scriptblock]::Create($_.Extent.Text)) }

function Test-IsInteractiveRun { $true }
function Confirm-Step($question) { $script:Asked += , $question; return $script:Answer }
function Write-GitHubSkipped { $script:Skipped = $true }

function Test-HoldsCli($folder) {
    if (-not $folder) { return $false }
    try {
        return (Test-Path -LiteralPath (Join-Path $folder 'gh.exe')) -or (Test-Path -LiteralPath (Join-Path $folder 'winget.exe'))
    } catch {
        return $false
    }
}

function Build-FakeCli($folder) {
    New-Item -ItemType Directory -Force -Path $folder | Out-Null
    $source = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'FakeCli.cs')
    $exe = Join-Path $folder 'fake-cli.exe'
    Add-Type -TypeDefinition $source -OutputAssembly $exe -OutputType ConsoleApplication
    return $exe
}

function Reset-Case($name, $answer) {
    $case = Join-Path $script:Root $name
    $bin = Join-Path $case 'bin'
    New-Item -ItemType Directory -Force -Path $bin, (Join-Path $case 'local'), (Join-Path $case 'programs') | Out-Null
    Copy-Item -LiteralPath $script:FakeExe -Destination (Join-Path $bin 'winget.exe')
    $env:LOCALAPPDATA = Join-Path $case 'local'
    $env:ProgramFiles = Join-Path $case 'programs'
    $env:FAKE_CLI_LOG = Join-Path $case 'calls.log'
    $env:FAKE_GH_SIGNED_IN = Join-Path $case 'signed-in'
    $env:Path = (@($bin) + $script:CleanPath) -join ';'
    $script:Asked = @()
    $script:Answer = $answer
    $script:Skipped = $false
    return $bin
}

function Get-Calls {
    if (-not (Test-Path -LiteralPath $env:FAKE_CLI_LOG)) { return @() }
    return @(Get-Content -LiteralPath $env:FAKE_CLI_LOG)
}

function Assert-That($ok, $message) {
    if (-not $ok) { throw "$message. Calls: $((Get-Calls) -join ' | '). Asked: $($script:Asked -join ' | ')" }
}

function Test-InstallsAndSignsIn {
    Reset-Case 'yes-to-both' $true | Out-Null
    Initialize-GitHubForPrebuilt @()
    $calls = @(Get-Calls)
    Assert-That ($calls.Count -eq 4) 'expected winget install, status, login, status'
    Assert-That ($calls[0] -like 'winget install --id GitHub.cli -e *') 'winget did not install GitHub.cli first'
    Assert-That ($calls[2] -eq 'gh auth login --hostname github.com --web --git-protocol https') 'gh auth login was not the web sign-in'
    Assert-That ($calls[3] -eq 'gh auth status --hostname github.com') 'the sign-in was not checked afterwards'
    Assert-That ($script:Asked.Count -eq 2) 'expected the install and the sign-in questions'
    Assert-That (-not $script:Skipped) 'it said the prebuilt hooks were skipped'
    $ghFolder = Join-Path $env:LOCALAPPDATA 'Programs\GitHub CLI'
    Assert-That (($env:Path -split ';') -contains $ghFolder) 'the new gh folder is not on PATH'
}

function Test-NoToTheInstall {
    Reset-Case 'no-to-install' $false | Out-Null
    Initialize-GitHubForPrebuilt @()
    Assert-That (@(Get-Calls).Count -eq 0) 'winget ran after a no'
    Assert-That ($script:Asked.Count -eq 1) 'expected only the install question'
    Assert-That $script:Skipped 'it did not say the prebuilt hooks were skipped'
}

function Test-NoToTheSignIn {
    $bin = Reset-Case 'no-to-sign-in' $false
    Copy-Item -LiteralPath $script:FakeExe -Destination (Join-Path $bin 'gh.exe')
    Initialize-GitHubForPrebuilt @()
    Assert-That (@(@(Get-Calls) -like 'gh auth login*').Count -eq 0) 'gh auth login ran after a no'
    Assert-That ($script:Asked.Count -eq 1) 'expected only the sign-in question'
    Assert-That $script:Skipped 'it did not say the prebuilt hooks were skipped'
}

function Test-AlreadySignedIn {
    $bin = Reset-Case 'signed-in' $false
    Copy-Item -LiteralPath $script:FakeExe -Destination (Join-Path $bin 'gh.exe')
    Set-Content -LiteralPath $env:FAKE_GH_SIGNED_IN -Value 'yes'
    Initialize-GitHubForPrebuilt @()
    $calls = @(Get-Calls)
    Assert-That ($calls.Count -eq 1 -and $calls[0] -eq 'gh auth status --hostname github.com') 'expected one status check'
    Assert-That ($script:Asked.Count -eq 0) 'it asked a question while already signed in'
    Assert-That (-not $script:Skipped) 'it said the prebuilt hooks were skipped'
}

foreach ($name in 'CI', 'GITHUB_ACTIONS', 'CTX_GUARD_NO_WINGET', 'CTX_GUARD_NO_GH', 'CTX_GUARD_ALLOW_UNVERIFIED') {
    Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue
}
$script:Root = Join-Path ([IO.Path]::GetTempPath()) ("ctx-guard-gh-offer-" + [guid]::NewGuid())
$script:FakeExe = Build-FakeCli (Join-Path $script:Root 'build')
$script:CleanPath = @($env:Path -split ';' | Where-Object { $_ -and -not (Test-HoldsCli $_) })

Test-InstallsAndSignsIn
Test-NoToTheInstall
Test-NoToTheSignIn
Test-AlreadySignedIn
Write-Host 'gh offer: 4 cases passed'
