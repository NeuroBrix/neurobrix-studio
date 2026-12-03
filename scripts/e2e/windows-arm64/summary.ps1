# Write the job summary and a stat_runs record (stat_run.json) from the step
# outputs in -OutDir. Runs whatever the outcome: a missing output reads "not reached".
param([Parameter(Mandatory)] [string]$OutDir)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Continue'

function Read-Match([string]$File, [string]$Pattern) {
  $path = Join-Path $OutDir $File
  if (-not (Test-Path $path)) { return $null }
  $hit = Select-String -Path $path -Pattern $Pattern | Select-Object -Last 1
  if ($hit) { return $hit.Matches[0].Groups[1].Value.Trim() }
  return $null
}
function Or-Missing($Value) { if ($Value) { $Value } else { 'not reached' } }

$installer = $env:STUDIO_INSTALLER
$installerSha = if ($installer -and (Test-Path $installer)) { (Get-FileHash -Algorithm SHA256 $installer).Hash.ToLowerInvariant() } else { $null }
$studioEngine = Read-Match 'studio-first-run.log' '"engine"\s*:\s*"([^"]+)"'
$rcEngine = $null
$info = Join-Path $OutDir 'engine-info.json'
if (Test-Path $info) { try { $rcEngine = (Get-Content $info -Raw | ConvertFrom-Json).engine } catch { } }
$update = Read-Match 'update-check.log' '(release check: .*)'
$answerFile = Join-Path $OutDir 'answer.txt'
$answer = if (Test-Path $answerFile) { (Get-Content $answerFile -Raw).Trim() } else { $null }
$nibuxVersion = Read-Match 'nibux.log' '^(nibux \S+)$'
$nibuxResult = Read-Match 'nibux.log' 'nibux result: (.*)'
$nibuxAnswer = $null
if ($nibuxResult) { try { $nibuxAnswer = ($nibuxResult | ConvertFrom-Json).answer } catch { } }
$consentRun = Read-Match 'consent.log' '(strategy \S+ -> exit 75)'
$consentHttp = Read-Match 'consent.log' '^(HTTP \d+):'
$consentNibux = Read-Match 'consent.log' 'nibux exec without --accept-slow -> exit (\d+)'

$rows = [ordered]@{
  'Studio installer' = (Or-Missing $(if ($installer) { "$(Split-Path $installer -Leaf) ($installerSha)" }))
  'Studio first-run engine (Studio installs the latest from PyPI by itself; not the RC)' = (Or-Missing $studioEngine)
  'Engine under test (the RC, installed in the test venv with PIP_FIND_LINKS)' = (Or-Missing $rcEngine)
  'Update check against PyPI' = (Or-Missing $update)
  "TinyLlama CPU answer ($env:MODEL)" = (Or-Missing $answer)
  'nibux' = (Or-Missing $nibuxVersion)
  "nibux answer ($env:NIBUX_MODEL)" = (Or-Missing $nibuxAnswer)
  'Consent: neurobrix run' = (Or-Missing $consentRun)
  'Consent: server' = (Or-Missing $consentHttp)
  'Consent: nibux exec exit' = (Or-Missing $consentNibux)
}
$md = @('## Windows ARM64 end to end (CPU)', '', '| Check | Result |', '| --- | --- |')
foreach ($key in $rows.Keys) { $md += "| $key | $($rows[$key] -replace '\|', '\|') |" }
$md += ''
$md += "Run: $env:RUN_URL"
$md -join "`n" | Out-File -FilePath $env:GITHUB_STEP_SUMMARY -Append -Encoding utf8

$record = [ordered]@{
  tag = 'rc-0312'
  machine = 'GitHub windows-11-arm runner (CPU only)'
  studio_commit = $env:STUDIO_SHA
  run = $env:RUN_URL
  model = $env:MODEL
  nibux_model = $env:NIBUX_MODEL
  studio_installer = $installer
  studio_installer_sha256 = $installerSha
  studio_first_run_engine = $studioEngine
  engine_under_test = $rcEngine
  update_check = $update
  answer = $answer
  nibux = $nibuxVersion
  nibux_answer = $nibuxAnswer
  consent_run = $consentRun
  consent_http = $consentHttp
  consent_nibux_exit = $consentNibux
  rc = $(if ($answer -and $nibuxAnswer -and $consentRun -and $consentHttp -eq 'HTTP 409' -and $consentNibux -eq '75') { 0 } else { 1 })
}
$record | ConvertTo-Json -Depth 3 | Out-File -FilePath (Join-Path $OutDir 'stat_run.json') -Encoding utf8
Get-Content (Join-Path $OutDir 'stat_run.json') | Out-Host
