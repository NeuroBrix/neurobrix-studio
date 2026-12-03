# The slow-plan consent path. A last-resort offload strategy always requires
# consent, with or without an accelerator; NBX_FORCE_STRATEGY (the engine's own
# deterministic strategy selection) forces one. Expected:
#   neurobrix run without --accept-slow  -> exit 75
#   neurobrix serve, request without consent -> HTTP 409 slow_plan_consent_required
#   nibux exec without --accept-slow     -> exit 75
param(
  [Parameter(Mandatory)] [string]$Model,
  [Parameter(Mandatory)] [int]$Port,
  [Parameter(Mandatory)] [string]$OutDir
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'consent.log'
$neurobrix = $env:NBX_E2E_NEUROBRIX
$offloadStrategies = @('cpu_offload', 'zero3', 'layer_streaming')

Write-Step 'Consent: neurobrix run stops with 75'
$forced = $null
foreach ($strategy in $offloadStrategies) {
  $env:NBX_FORCE_STRATEGY = $strategy
  $code = Invoke-Logged $log $neurobrix @('run', '--model', $Model, '--prompt', 'Hello', '--max-tokens', '4')
  "strategy $strategy -> exit $code" | Tee-Object -FilePath $log -Append | Out-Host
  if ($code -eq 75) { $forced = $strategy; break }
}
Assert-True ($null -ne $forced) "No offload strategy produced the consent exit (75); see consent.log."
Set-Output 'NBX_E2E_SLOW_STRATEGY' $forced
End-Step

Write-Step "Consent: the server answers 409 ($forced forced)"
$env:NBX_FORCE_STRATEGY = $forced
$serveLog = Join-Path $OutDir 'serve-slow.log'
$server = Start-Serve $neurobrix $Model $Port $serveLog
try {
  Assert-True (Wait-Serve $server $Port 1800) 'The slow-plan server did not become ready.'
  $reply = Invoke-Chat $Port $Model 'Hello' 4
  $reply.Body | Out-File -FilePath (Join-Path $OutDir 'consent-409.json') -Encoding utf8
  "HTTP $($reply.Status): $($reply.Body)" | Tee-Object -FilePath $log -Append | Out-Host
  Assert-True ($reply.Status -eq 409) "Expected HTTP 409, got $($reply.Status)."
  $payload = $reply.Body | ConvertFrom-Json
  Assert-True ($payload.error -eq 'slow_plan_consent_required') "Unexpected 409 payload: $($reply.Body)"
End-Step

Write-Step 'Consent: nibux exec stops with 75'
  $project = Join-Path $env:RUNNER_TEMP 'nibux-consent'
  New-Item -ItemType Directory -Force -Path $project | Out-Null
  Push-Location $project
  $code = Invoke-Logged (Join-Path $OutDir 'nibux-consent.log') $env:NBX_E2E_NIBUX @('exec', 'Say hello.',
    '--base-url', "http://127.0.0.1:$Port/v1", '--model', $Model, '--output-format', 'json',
    '--tools', 'minimal', '--max-tokens', '16', '--max-turns', '1', '--context-tokens', '4096')
  Pop-Location
  "nibux exec without --accept-slow -> exit $code" | Tee-Object -FilePath $log -Append | Out-Host
  Assert-True ($code -eq 75) "nibux exec exited with $code, expected 75."
} finally {
  Stop-Serve $neurobrix $server $Port $serveLog
  Remove-Item env:NBX_FORCE_STRATEGY -ErrorAction SilentlyContinue
}
End-Step
