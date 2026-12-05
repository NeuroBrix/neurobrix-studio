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

$responseFormat = @{
  type = 'json_schema'
  json_schema = @{
    name = 'capital'
    strict = $true
    schema = @{
      type = 'object'
      properties = @{
        city = @{ type = 'string' }
      }
      required = @('city')
      additionalProperties = $false
    }
  }
}
$constrainedStarted = Get-Date
$constrainedReply = Invoke-Chat $Port $Model 'What is the capital of France?' 48 @{} $responseFormat
$constrainedSeconds = [math]::Round(((Get-Date) - $constrainedStarted).TotalSeconds, 1)
$constrainedReply.Body | Out-File -FilePath (Join-Path $OutDir 'answer-json-schema.json') -Encoding utf8
Assert-True ($constrainedReply.Status -ne 501) "The constrained json_schema request returned HTTP 501 (nbxgrammar unavailable): $($constrainedReply.Body)"
Assert-True ($constrainedReply.Status -eq 200) "The constrained json_schema request returned HTTP $($constrainedReply.Status): $($constrainedReply.Body)"
$constrainedContent = (($constrainedReply.Body | ConvertFrom-Json).choices[0].message.content).Trim()
"constrained json_schema answer ($constrainedSeconds s): $constrainedContent" | Tee-Object -FilePath $log -Append | Out-Host
$constrainedContent | Out-File -FilePath (Join-Path $OutDir 'answer-json-schema.txt') -Encoding utf8
try {
  $parsed = $constrainedContent | ConvertFrom-Json
} catch {
  Fail "The constrained json_schema answer is not valid JSON: $constrainedContent"
}
Assert-True ($null -ne $parsed -and $parsed -is [System.Management.Automation.PSCustomObject]) "The constrained json_schema answer is not a JSON object: $constrainedContent"
$props = @($parsed.PSObject.Properties | ForEach-Object { $_.Name })
Assert-True ($props.Count -eq 1 -and $props[0] -eq 'city') "The constrained json_schema answer must have strictly the 'city' property: $constrainedContent"
Assert-True ($parsed.city -is [string] -and $parsed.city.Trim().Length -gt 0) "The constrained json_schema 'city' property is not a non-empty string: $constrainedContent"
} finally {
  Stop-Serve $neurobrix $server $Port $serveLog
}
End-Step
