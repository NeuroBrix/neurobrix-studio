# The slow-plan consent contract on a CPU-only machine (engine pytorch/prism/slow_plan.py): with no accelerator,
# consent is asked only for a plan estimated at an hour or more, so a small model answers without it. Expected:
#   neurobrix run without --accept-slow, no terminal on stdin -> exit 0 and an answer (not 75)
#   neurobrix serve, a request without the consent header      -> HTTP 200 and an answer (not 409)
# The consent gate itself (75 / 409, then an accepted answer) is proven on a machine with an accelerator.
param(
  [Parameter(Mandatory)] [string]$Model,
  [Parameter(Mandatory)] [int]$Port,
  [Parameter(Mandatory)] [string]$OutDir
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'consent.log'
$neurobrix = $env:NBX_E2E_NEUROBRIX
Remove-Item env:NBX_FORCE_STRATEGY -ErrorAction SilentlyContinue

Write-Step 'CPU-only: neurobrix run without --accept-slow answers (no 75)'
$runOut = Join-Path $OutDir 'consent-run.log'
$emptyStdin = [System.IO.Path]::Combine($env:RUNNER_TEMP, 'empty-stdin.txt')
New-Item -ItemType File -Force -Path $emptyStdin | Out-Null
$process = Start-Process -FilePath $neurobrix -NoNewWindow -PassThru -Wait `
  -ArgumentList @('run', '--model', $Model, '--prompt', '"Name one planet of the solar system."', '--max-tokens', '24') `
  -RedirectStandardInput $emptyStdin `
  -RedirectStandardOutput $runOut -RedirectStandardError "$runOut.err"
$code = $process.ExitCode
Get-Content $runOut, "$runOut.err" -ErrorAction SilentlyContinue | Tee-Object -FilePath $log -Append | Out-Host
"run without --accept-slow -> exit $code" | Tee-Object -FilePath $log -Append | Out-Host
Assert-True ($code -ne 75) 'The run asked for slow-plan consent on a CPU-only machine for a small model.'
Assert-True ($code -eq 0) "The run exited with $code."
Assert-True (((Get-Content $runOut -Raw) -as [string]).Trim().Length -gt 0) 'The run printed no answer.'
Invoke-Logged $log $neurobrix @('stop') | Out-Null
End-Step

Write-Step 'CPU-only: the server answers 200 without the consent header (no 409)'
$serveLog = Join-Path $OutDir 'serve-consent.log'
$server = Start-Serve $neurobrix $Model $Port $serveLog
try {
  Assert-True (Wait-Serve $server $Port 1800) 'The server did not become ready.'
  $reply = Invoke-Chat $Port $Model 'Name one planet of the solar system.' 24
  $reply.Body | Out-File -FilePath (Join-Path $OutDir 'consent-200.json') -Encoding utf8
  "HTTP $($reply.Status): $($reply.Body)" | Tee-Object -FilePath $log -Append | Out-Host
  Assert-True ($reply.Status -ne 409) 'The server asked for slow-plan consent on a CPU-only machine for a small model.'
  Assert-True ($reply.Status -eq 200) "Expected HTTP 200, got $($reply.Status)."
  $content = (($reply.Body | ConvertFrom-Json).choices[0].message.content).Trim()
  "server answer without the consent header: $content" | Tee-Object -FilePath $log -Append | Out-Host
  Assert-True ($content.Length -gt 0) 'The server answered with an empty text.'
} finally {
  Stop-Serve $neurobrix $server $Port $serveLog
}
End-Step
