<#
.SYNOPSIS
Checks install.ps1's ending: it exits only when install.ps1 itself is the script
being run. Through irm ... | iex (or any other Invoke-Expression), $PSCommandPath
is the caller's path, and exiting would end the caller's script too; the throw
is what that path uses instead.
#>
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$installPs1 = Join-Path $repo 'install.ps1'

$ast = [System.Management.Automation.Language.Parser]::ParseFile($installPs1, [ref]$null, [ref]$null)
if ($null -eq $ast) { throw 'install.ps1 did not parse' }

# The top-level statements after the functions are the ending under test.
$tail = @(
    $ast.EndBlock.Statements |
        Where-Object { $_ -isnot [System.Management.Automation.Language.FunctionDefinitionAst] } |
        ForEach-Object { $_.Extent.Text }
) -join [Environment]::NewLine
if (-not $tail) { throw 'no top-level statements found in install.ps1' }

$work = Join-Path ([System.IO.Path]::GetTempPath()) ('ctxguard-iex-exit-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    # The ending with the install itself stubbed out: the stub fails or succeeds
    # depending on CTX_TEST_CODE, exactly like the real pair does.
    $tailFile = Join-Path $work 'tail.ps1'
    @(
        '$script:CtxGuardExitCode = 1'
        'function Invoke-CtxGuardInstall { $script:CtxGuardExitCode = [int]$env:CTX_TEST_CODE }'
        'function Assert-InstallSucceeded { if ([int]$env:CTX_TEST_CODE -ne 0) { throw "ctx-guard install failed (exit code $env:CTX_TEST_CODE)." } }'
        $tail
    ) | Set-Content -LiteralPath $tailFile -Encoding ascii

    $runner = Join-Path $work 'runner.ps1'
    Copy-Item -LiteralPath $tailFile -Destination $runner

    # Run as a file: the ending must still exit with the install's code.
    $env:CTX_TEST_CODE = '7'
    & powershell -NoProfile -ExecutionPolicy Bypass -File $runner
    $fileCode = $LASTEXITCODE
    if ($fileCode -ne 7) { throw "run as a file did not exit with the install code (got $fileCode, want 7)" }

    # Invoke-Expression inside a caller: the caller must survive the ending.
    $caller = Join-Path $work 'caller.ps1'
    @(
        '$env:CTX_TEST_CODE = ''7'''
        'try { iex (Get-Content -Raw -LiteralPath $PSScriptRoot\tail.ps1) } catch { Write-Output ''CAUGHT'' }'
        'Write-Output ''MARKER'''
    ) | Set-Content -LiteralPath $caller -Encoding ascii
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $caller
    $joined = $out -join "`n"
    if ($joined -notmatch 'CAUGHT') { throw "iex of a failing install did not throw: $joined" }
    if ($joined -notmatch 'MARKER') { throw "the caller's script ended before its own next line: $joined" }

    # Same, but the install succeeds: nothing throws, MARKER still prints.
    $ok = Join-Path $work 'caller-ok.ps1'
    @(
        '$env:CTX_TEST_CODE = ''0'''
        'iex (Get-Content -Raw -LiteralPath $PSScriptRoot\tail.ps1)'
        'Write-Output ''MARKER'''
    ) | Set-Content -LiteralPath $ok -Encoding ascii
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $ok
    $joined = $out -join "`n"
    if ($joined -notmatch 'MARKER') { throw "a successful iex ended the caller: $joined" }

    Write-Host 'iex-exit-in-caller: all cases passed'
}
finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}