# Import the model, serve it on the CPU and get one answer: printed, and
# asserted non-empty. The server is stopped at the end.
param(
  [Parameter(Mandatory)] [string]$Model,
  [Parameter(Mandatory)] [int]$Port,
  [Parameter(Mandatory)] [string]$OutDir
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'answer.log'
$neurobrix = $env:NBX_E2E_NEUROBRIX

Write-Step "Import $Model"
Assert-True ((Invoke-Logged $log $neurobrix @('import', $Model, '--accept-license')) -eq 0) "Could not import $Model."
Assert-ContainerVersion $log $neurobrix $Model
End-Step

Write-Step "Serve $Model on the CPU and ask one question"
$serveLog = Join-Path $OutDir 'serve.log'
$server = Start-Serve $neurobrix $Model $Port $serveLog
try {
$ready = Wait-Serve $server $Port 1800
if (-not $ready) {
  Get-Content $serveLog, "$serveLog.err" -ErrorAction SilentlyContinue | Out-Host
  Fail 'The server did not become ready.'
}
$started = Get-Date
$reply = Invoke-Chat $Port $Model 'What is the capital of France? Answer in one sentence.' 48
$seconds = [math]::Round(((Get-Date) - $started).TotalSeconds, 1)
$reply.Body | Out-File -FilePath (Join-Path $OutDir 'answer.json') -Encoding utf8
Assert-True ($reply.Status -eq 200) "The chat request returned HTTP $($reply.Status): $($reply.Body)"
$content = (($reply.Body | ConvertFrom-Json).choices[0].message.content).Trim()
"answer ($seconds s): $content" | Tee-Object -FilePath $log -Append | Out-Host
$content | Out-File -FilePath (Join-Path $OutDir 'answer.txt') -Encoding utf8
Assert-True ($content.Length -gt 0) 'The model answered with an empty text.'
} finally {
  Stop-Serve $neurobrix $server $Port $serveLog
}
End-Step
