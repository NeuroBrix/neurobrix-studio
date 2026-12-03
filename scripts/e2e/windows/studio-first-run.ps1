# Start the installed Studio with no engine on the machine: Studio must install
# the latest engine by itself (its start-up maintenance) into its own
# environment, run that engine's own `neurobrix setup`, record both in its
# settings, then keep running. The window is closed afterwards.
param(
  [Parameter(Mandatory)] [string]$StudioExe,
  [Parameter(Mandatory)] [string]$OutDir,
  # Studio allows 30 min for the engine install and 60 min for its setup: the wait covers both, with start-up.
  [int]$TimeoutMinutes = 100
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'studio-first-run.log'

Write-Step 'Studio first run: automatic engine install'
$dataDir = Join-Path $env:APPDATA 'es.neurobrix.studio'
$managed = Join-Path $dataDir 'engine-env\Scripts\neurobrix.exe'
$settings = Join-Path $dataDir 'settings.json'
"python on PATH: $((Get-Command python -ErrorAction SilentlyContinue).Source)" | Tee-Object -FilePath $log | Out-Host
$studio = Start-Process -FilePath $StudioExe -PassThru
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
$stored = $null
$setupAt = $null
while ((Get-Date) -lt $deadline -and -not $studio.HasExited) {
  if ((Test-Path $managed) -and (Test-Path $settings)) {
    $saved = Get-Content $settings -Raw | ConvertFrom-Json
    $stored = $saved.engineExecutablePath
    $setupAt = $saved.engineSetupCompletedAt
    if ($stored -and $setupAt) { break }
  }
  Start-Sleep -Seconds 10
}
$alive = -not $studio.HasExited
"studio alive: $alive" | Tee-Object -FilePath $log -Append | Out-Host
"managed engine: $managed exists=$(Test-Path $managed)" | Tee-Object -FilePath $log -Append | Out-Host
"stored engine path: $stored" | Tee-Object -FilePath $log -Append | Out-Host
"engine setup completed at (unix s): $setupAt" | Tee-Object -FilePath $log -Append | Out-Host
if (Test-Path $managed) {
  Invoke-Logged $log $managed @('info', '--json') | Out-Null
}
if ($alive) { Stop-Process -Id $studio.Id -Force }
Assert-True $alive 'Studio exited during its first run.'
Assert-True (Test-Path $managed) "Studio did not install its engine within $TimeoutMinutes minutes."
Assert-True ($stored -eq $managed) "Studio stored '$stored' as its engine path, expected '$managed'."
Assert-True ($null -ne $setupAt) "Studio did not record that the engine's own setup (neurobrix setup) finished within $TimeoutMinutes minutes."
Set-Output 'NBX_E2E_STUDIO_SETUP_AT' "$setupAt"
End-Step
