# Loaded by codex_pair after creating the server ProcessStartInfo and client arguments.
# The report is an ASCII allowlist. Never copy stderr, environment or argv to it.
$token = $env:NOENDING_WAKE_TOKEN
Remove-Item Env:NOENDING_WAKE_TOKEN
$p.EnvironmentVariables.Remove('NOENDING_WAKE_TOKEN')
$p.UseShellExecute = $false
$p.WorkingDirectory = (Get-Location).ProviderPath
$p.RedirectStandardInput = $true
$p.RedirectStandardOutput = $true
$p.RedirectStandardError = $true
function Write-StartupRecord([string]$line) {
    [IO.File]::AppendAllText($report, $line + "`n", [Text.Encoding]::ASCII)
}

for ($attempt = 1; $attempt -le 2; $attempt++) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $server = $null
    $port = 0
    $reason = 'spawn'
    $osCode = 0
    $code = '-'
    try {
        $server = [Diagnostics.Process]::Start($p)
        $reason = 'read'
        $server.StandardInput.Close()
        $server.BeginOutputReadLine()
        while ($true) {
            $left = 12000 - [int]$clock.ElapsedMilliseconds
            if ($left -le 0) { $reason = 'timeout'; break }
            $line = $server.StandardError.ReadLineAsync()
            if (!$line.Wait($left)) { $reason = 'timeout'; break }
            if ($null -eq $line.Result) { $reason = 'eof'; break }
            $text = $line.Result.Trim()
            if ($text -cmatch '^listening on: ws://127\.0\.0\.1:([1-9][0-9]{0,4})$') {
                if ([int]$Matches[1] -gt 65535) { $reason = 'address'; break }
                if ($server.HasExited) { $reason = 'exited'; break }
                $drain = $server.StandardError.BaseStream.CopyToAsync([IO.Stream]::Null)
                $port = [int]$Matches[1]
                break
            }
            if ($text -cmatch '^listening on:') { $reason = 'address'; break }
            if ($text -match '\(os error ([0-9]{1,5})\)') { $osCode = [int]$Matches[1] }
        }
    } catch {
        $e = $_.Exception.GetBaseException()
        if ($e -is [ComponentModel.Win32Exception]) { $osCode = $e.NativeErrorCode }
    }
    if ($port) { break }

    # Never start another process while the failed server might still be alive.
    if ($null -ne $server) {
        try {
            if (!$server.WaitForExit(250)) { $server.Kill() }
            if (!$server.WaitForExit(2000)) { throw 'stop' }
            $code = $server.ExitCode
        } catch { $reason = 'stop' }
        $server.Dispose()
    }
    Write-StartupRecord "fail $attempt $reason $($clock.ElapsedMilliseconds) $code $osCode"
    if ($attempt -eq 2 -or $reason -eq 'stop') {
        throw "Codex 本地事件服务未就绪 ($reason, exit=$code, os=$osCode)"
    }
    Start-Sleep -Milliseconds 350
}

# Single handoff. A client may already have submitted the initial instruction.
Write-StartupRecord "ready $($server.Id) $port"
$p.EnvironmentVariables['NOENDING_WAKE_TOKEN'] = $token
$p.RedirectStandardInput = $false
$p.RedirectStandardOutput = $false
$p.RedirectStandardError = $false
$p.Arguments = '--remote ws://127.0.0.1:' + $port + ' ' + $clientArgs
$client = [Diagnostics.Process]::Start($p)
$client.WaitForExit()
exit $client.ExitCode
