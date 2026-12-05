# Write the job summary and a stat_runs record (stat_run.json) from the step
# outputs in -OutDir. Runs whatever the outcome: a missing output reads "not reached".
param([Parameter(Mandatory)] [string]$OutDir)
# Each Actions step is its own process: the shared helpers (Get-Leg) come from common.ps1, dot-sourced first;
# its 'Stop' preference is then relaxed, since the summary must write its record on every failure path.
. "$PSScriptRoot/common.ps1"
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Continue'
# The summary runs on every failure path, also before any step created the output folder.
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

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
$studioSetupAt = Read-Match 'studio-first-run.log' 'engine setup completed at \(unix s\): (\d+)'
$rcEngine = $null
$info = Join-Path $OutDir 'engine-info.json'
if (Test-Path $info) { try { $rcEngine = (Get-Content $info -Raw | ConvertFrom-Json).engine } catch { } }
$nbxgrammarVersion = Read-Match 'engine.log' 'nbxgrammar version: (.*)'
$update = Read-Match 'update-check.log' '(release check: .*)'
$answerFile = Join-Path $OutDir 'answer.txt'
$answer = if (Test-Path $answerFile) { (Get-Content $answerFile -Raw).Trim() } else { $null }
$constrainedFile = Join-Path $OutDir 'answer-json-schema.txt'
$constrainedAnswer = if (Test-Path $constrainedFile) { (Get-Content $constrainedFile -Raw).Trim() } else { $null }
$nibuxVersion = Read-Match 'nibux.log' '^(nibux \S+)$'
$nibuxResult = Read-Match 'nibux.log' 'nibux result: (.*)'
$nibuxAnswer = $null
if ($nibuxResult) { try { $nibuxAnswer = ($nibuxResult | ConvertFrom-Json).answer } catch { } }
$consentRun = Read-Match 'consent.log' 'run without --accept-slow -> exit (\d+)'
$consentHttp = Read-Match 'consent.log' '^(HTTP \d+):'
$consentAnswer = Read-Match 'consent.log' 'server answer without the consent header: (.*)'

$constrainedAnswerRow = if ($null -ne $constrainedAnswer) { $constrainedAnswer -replace '\r?\n', ' ' } else { $null }

$rows = [ordered]@{
  'Studio installer' = (Or-Missing $(if ($installer) { "$(Split-Path $installer -Leaf) ($installerSha)" }))
  'Studio first-run engine (installed by Studio via PIP_FIND_LINKS when set, else PyPI)' = (Or-Missing $studioEngine)
  'Studio ran the engine setup itself (neurobrix setup, unix s)' = (Or-Missing $studioSetupAt)
  'Engine under test (the RC, installed in the test venv with PIP_FIND_LINKS)' = (Or-Missing $rcEngine)
  'nbxgrammar (installed in the test venv)' = (Or-Missing $nbxgrammarVersion)
  'Update check against PyPI' = (Or-Missing $update)
  "CPU answer ($env:MODEL)" = (Or-Missing $answer)
  "CPU constrained json_schema answer ($env:MODEL)" = (Or-Missing $constrainedAnswerRow)
  'nibux' = (Or-Missing $nibuxVersion)
  "nibux answer ($env:NIBUX_MODEL)" = (Or-Missing $nibuxAnswer)
  'CPU-only consent contract: run without --accept-slow, exit (0 expected, not 75)' = (Or-Missing $consentRun)
  'CPU-only consent contract: server without the header (HTTP 200 expected, not 409)' = (Or-Missing $consentHttp)
  'CPU-only consent contract: server answer' = (Or-Missing $consentAnswer)
}
$leg = try { Get-Leg } catch { [pscustomobject]@{ Arch = "leg not named ($_)"; Runner = 'unknown' } }
$md = @("## Windows $($leg.Arch) end to end (CPU)", '', '| Check | Result |', '| --- | --- |')
foreach ($key in $rows.Keys) { $md += "| $key | $($rows[$key] -replace '\|', '\|') |" }
$md += ''
$md += "Run: $env:RUN_URL"
$md -join "`n" | Out-File -FilePath $env:GITHUB_STEP_SUMMARY -Append -Encoding utf8

$record = [ordered]@{
  tag = 'rc-0312'
  machine = "GitHub $($leg.Runner) runner, $($leg.Arch) (CPU only)"
  arch = $leg.Arch
  studio_commit = $env:STUDIO_SHA
  run = $env:RUN_URL
  model = $env:MODEL
  nibux_model = $env:NIBUX_MODEL
  studio_installer = $installer
  studio_installer_sha256 = $installerSha
  studio_first_run_engine = $studioEngine
  studio_engine_setup_completed_at = $studioSetupAt
  engine_under_test = $rcEngine
  nbxgrammar = $nbxgrammarVersion
  update_check = $update
  answer = $answer
  constrained_json_schema_answer = $constrainedAnswer
  nibux = $nibuxVersion
  nibux_answer = $nibuxAnswer
  cpu_only_run_without_accept_slow_exit = $consentRun
  cpu_only_serve_without_header = $consentHttp
  cpu_only_serve_answer = $consentAnswer
  rc = $(if ($studioSetupAt -and $answer -and $constrainedAnswer -and $nibuxAnswer -and $consentRun -eq '0' -and $consentHttp -eq 'HTTP 200' -and $consentAnswer) { 0 } else { 1 })
}
$record | ConvertTo-Json -Depth 3 | Out-File -FilePath (Join-Path $OutDir 'stat_run.json') -Encoding utf8
Get-Content (Join-Path $OutDir 'stat_run.json') | Out-Host
