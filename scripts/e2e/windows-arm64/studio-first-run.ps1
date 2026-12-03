# Start the installed Studio with no engine on the machine: Studio must install
# the latest engine by itself (its start-up maintenance) into its own
# environment, then keep running. The window is closed afterwards.
param(
  [Parameter(Mandatory)] [string]$StudioExe,
  [Parameter(Mandatory)] [string]$OutDir,
  [int]$TimeoutMinutes = 20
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
while ((Get-Date) -lt $deadline -and -not $studio.HasExited) {
  if ((Test-Path $managed) -and (Test-Path $settings)) {
    $stored = (Get-Content $settings -Raw | ConvertFrom-Json).engineExecutablePath
    if ($stored) { break }
  }
  Start-Sleep -Seconds 10
}
$alive = -not $studio.HasExited
"studio alive: $alive" | Tee-Object -FilePath $log -Append | Out-Host
"managed engine: $managed exists=$(Test-Path $managed)" | Tee-Object -FilePath $log -Append | Out-Host
"stored engine path: $stored" | Tee-Object -FilePath $log -Append | Out-Host
if (Test-Path $managed) {
  Invoke-Logged $log $managed @('info', '--json') | Out-Null
}
if ($alive) { Stop-Process -Id $studio.Id -Force }
Assert-True $alive 'Studio exited during its first run.'
Assert-True (Test-Path $managed) "Studio did not install its engine within $TimeoutMinutes minutes."
Assert-True ($stored -eq $managed) "Studio stored '$stored' as its engine path, expected '$managed'."
End-Step
