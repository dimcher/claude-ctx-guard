param([switch]$StripPath)

$ErrorActionPreference = 'Stop'
$bash = 'C:\Program Files\Git\bin\bash.exe'
$settingsPath = Join-Path $env:PROBE_HOME '.claude\settings.json'
if (-not (Test-Path $settingsPath)) { "no settings.json at $settingsPath"; exit 1 }

$settings = Get-Content -Raw -Encoding utf8 $settingsPath | ConvertFrom-Json
$work = Join-Path $env:RUNNER_TEMP 'probe-hooks'
New-Item -ItemType Directory -Force -Path $work | Out-Null
$transcript = Join-Path $work 'transcript.jsonl'
Set-Content -Path $transcript -Value '' -NoNewline

function New-Payload($eventName, $matcher) {
    $tool = if ($matcher -match 'Read') { 'Read' } else { 'Bash' }
    $toolInput = if ($tool -eq 'Read') { @{ file_path = $settingsPath } } else { @{ command = 'echo probe' } }
    $body = [ordered]@{
        session_id      = 'probe-session'
        transcript_path = $transcript
        cwd             = $env:GITHUB_WORKSPACE
        hook_event_name = $eventName
        tool_name       = $tool
        tool_input      = $toolInput
        tool_response   = @{ stdout = 'probe'; stderr = ''; interrupted = $false }
        prompt          = 'probe prompt'
        source          = 'startup'
        trigger         = 'manual'
    }
    $body | ConvertTo-Json -Compress -Depth 5
}

function Invoke-Hook($command, $payload) {
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $bash
    $info.ArgumentList.Add('-c')
    $info.ArgumentList.Add($command)
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.UseShellExecute = $false
    $info.EnvironmentVariables.Remove('HOME')
    if ($StripPath) {
        $keep = $env:Path -split ';' | Where-Object { $_ -and $_ -notmatch 'Python|hostedtoolcache|\\.cargo|rustup|WindowsApps' }
        $info.EnvironmentVariables['Path'] = $keep -join ';'
    }
    $proc = [System.Diagnostics.Process]::Start($info)
    $proc.StandardInput.Write($payload)
    $proc.StandardInput.Close()
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit(30000)) { $proc.Kill(); return @{ code = 'TIMEOUT'; out = ''; err = '' } }
    @{ code = $proc.ExitCode; out = $out.Result; err = $err.Result }
}

$bad = 0
foreach ($eventProp in $settings.hooks.PSObject.Properties) {
    foreach ($group in $eventProp.Value) {
        foreach ($hook in $group.hooks) {
            if ($hook.type -ne 'command') { continue }
            $payload = New-Payload $eventProp.Name $group.matcher
            $r = Invoke-Hook $hook.command $payload
            $mark = if ($r.code -eq 0) { 'ok ' } else { $bad++; 'BAD' }
            "$mark [$($eventProp.Name) / $($group.matcher)] exit=$($r.code)  $($hook.command)"
            if ($r.err) { '    stderr: ' + ($r.err.Trim() -replace "`r?`n", "`n    stderr: ") }
            if ($r.code -ne 0 -and $r.out) { '    stdout: ' + ($r.out.Trim() -replace "`r?`n", "`n    stdout: ") }
        }
    }
}
"hooks with a non-zero exit or timeout: $bad"
