# Start the installed Studio with no engine on the machine: Studio must install
# the engine by itself (its start-up maintenance) into its own environment, run
# that engine's own `neurobrix setup`, record both in its settings, then keep
# running. When NBX_E2E_ENGINE_WHEELS is set, standard pip variables
# (PIP_FIND_LINKS and PIP_PRE=1) direct pip to the wheels under test. The window
# is closed afterwards. Studio stores how its install ended (engineInstallOutcome:
# done or failed, its message, when): the wait ends as soon as it is there, and a
# failure fails this step at once with Studio's own message and its first-run
# journal (first-run.log).
param(
  [Parameter(Mandatory)] [string]$StudioExe,
  [Parameter(Mandatory)] [string]$OutDir,
  # The last resort only: Studio records its outcome when it ends, failed or done.
  # Bounded wait for first-run engine install and setup on CPU CI runners.
  [int]$TimeoutMinutes = 20
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'studio-first-run.log'

function Read-StudioSettings([string]$Path) {
  if (-not (Test-Path $Path)) { return $null }
  try {
    $raw = Get-Content $Path -Raw -ErrorAction Stop
    if ([string]::IsNullOrWhiteSpace($raw)) { return $null }
    $obj = $raw | ConvertFrom-Json -ErrorAction Stop
    $stored = if ($obj.PSObject.Properties['engineExecutablePath']) { $obj.engineExecutablePath } else { $null }
    $setupAt = if ($obj.PSObject.Properties['engineSetupCompletedAt']) { $obj.engineSetupCompletedAt } else { $null }
    $outcome = if ($obj.PSObject.Properties['engineInstallOutcome']) { $obj.engineInstallOutcome } else { $null }
    return @{ Stored = $stored; SetupAt = $setupAt; Outcome = $outcome; Raw = $raw }
  } catch {
    return $null
  }
}

function Collect-FirstRunOutputs(
  [string]$LogPath,
  [string]$DataDir,
  [string]$EnvDir,
  [string]$SettingsPath,
  [string]$ManagedExe,
  [string]$OutDirPath,
  [bool]$Succeeded
) {
  # Always collect Studio settings, managed-env metadata, engine info/plan, and
  # any Studio or engine logs into $OutDir so the workflow artifact captures
  # them on both pass and failure.
  if (Test-Path $SettingsPath) {
    Copy-Item $SettingsPath (Join-Path $OutDirPath 'studio-settings.json') -Force -ErrorAction SilentlyContinue
  }

  $pyvenvCfg = Join-Path $EnvDir 'pyvenv.cfg'
  if (Test-Path $pyvenvCfg) {
    Copy-Item $pyvenvCfg (Join-Path $OutDirPath 'studio-engine-pyvenv.cfg') -Force -ErrorAction SilentlyContinue
  }

  $previous = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  if (Test-Path $ManagedExe) {
    $infoOut = & $ManagedExe info --json 2>&1 | ForEach-Object { "$_" }
    $infoOut | Out-File -FilePath (Join-Path $OutDirPath 'studio-engine-info.json') -Encoding utf8
    "> $ManagedExe info --json (exit $LASTEXITCODE)" | Tee-Object -FilePath $LogPath -Append | Out-Host
    $infoOut | Tee-Object -FilePath $LogPath -Append | Out-Host

    $planOut = & $ManagedExe setup --plan-only --json 2>&1 | ForEach-Object { "$_" }
    $planOut | Out-File -FilePath (Join-Path $OutDirPath 'studio-setup-plan.json') -Encoding utf8
    if (-not $Succeeded) {
      "> $ManagedExe setup --plan-only --json (exit $LASTEXITCODE)" | Tee-Object -FilePath $LogPath -Append | Out-Host
      $planOut | Tee-Object -FilePath $LogPath -Append | Out-Host
    }
  }
  $ErrorActionPreference = $previous

  $collectedLogsDir = Join-Path $OutDirPath 'studio-logs'
  $logSources = @(
    @{ Name = 'studio-appdata'; Dir = $DataDir },
    @{ Name = 'neurobrix-logs'; Dir = (Join-Path $env:USERPROFILE '.neurobrix\logs') }
  )
  foreach ($src in $logSources) {
    if (-not (Test-Path $src.Dir)) { continue }
    $files = Get-ChildItem -Path $src.Dir -Filter '*.log' -File -ErrorAction SilentlyContinue
    if ($files) {
      $dest = Join-Path $collectedLogsDir $src.Name
      New-Item -ItemType Directory -Force -Path $dest | Out-Null
      foreach ($file in $files) {
        Copy-Item $file.FullName (Join-Path $dest $file.Name) -Force -ErrorAction SilentlyContinue
      }
    }
  }
  $daemonLog = Join-Path $env:USERPROFILE '.neurobrix\daemon.log'
  if (Test-Path $daemonLog) {
    New-Item -ItemType Directory -Force -Path $collectedLogsDir | Out-Null
    Copy-Item $daemonLog (Join-Path $collectedLogsDir 'daemon.log') -Force -ErrorAction SilentlyContinue
  }

  if (-not $Succeeded) {
    '--- Studio first-run failure diagnostics ---' | Tee-Object -FilePath $LogPath -Append | Out-Host
    if (Test-Path $SettingsPath) {
      "settings.json ($SettingsPath):" | Tee-Object -FilePath $LogPath -Append | Out-Host
      Get-Content $SettingsPath -Raw -ErrorAction SilentlyContinue | Tee-Object -FilePath $LogPath -Append | Out-Host
    } else {
      "settings.json: missing ($SettingsPath)" | Tee-Object -FilePath $LogPath -Append | Out-Host
    }

    if (Test-Path $pyvenvCfg) {
      "engine-env pyvenv.cfg ($pyvenvCfg):" | Tee-Object -FilePath $LogPath -Append | Out-Host
      Get-Content $pyvenvCfg -Raw -ErrorAction SilentlyContinue | Tee-Object -FilePath $LogPath -Append | Out-Host
    } else {
      "engine-env pyvenv.cfg: missing (env dir exists=$(Test-Path $EnvDir))" | Tee-Object -FilePath $LogPath -Append | Out-Host
    }

    $scriptsDir = Join-Path $EnvDir 'Scripts'
    if (Test-Path $scriptsDir) {
      $entries = (Get-ChildItem -Path $scriptsDir -Name -ErrorAction SilentlyContinue | Select-Object -First 40) -join ', '
      "engine-env Scripts: $entries" | Tee-Object -FilePath $LogPath -Append | Out-Host
    }

    if (Test-Path $collectedLogsDir) {
      $collected = Get-ChildItem -Path $collectedLogsDir -Filter '*.log' -File -Recurse -ErrorAction SilentlyContinue
      foreach ($file in $collected) {
        "--- tail $($file.FullName) ---" | Tee-Object -FilePath $LogPath -Append | Out-Host
        Get-Content $file.FullName -Tail 80 -ErrorAction SilentlyContinue | Tee-Object -FilePath $LogPath -Append | Out-Host
      }
    }
  }
}

Write-Step 'Studio first run: automatic engine install'
$dataDir = Join-Path $env:APPDATA 'es.neurobrix.studio'
$envDir = Join-Path $dataDir 'engine-env'
$managed = Join-Path $envDir 'Scripts\neurobrix.exe'
$settings = Join-Path $dataDir 'settings.json'
$studioStdout = Join-Path $OutDir 'studio-stdout.log'
$studioStderr = Join-Path $OutDir 'studio-stderr.log'
$journal = Join-Path $dataDir 'first-run.log'
$startedAt = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()

"python on PATH: $((Get-Command python -ErrorAction SilentlyContinue).Source)" | Tee-Object -FilePath $log | Out-Host
if ($env:NBX_E2E_ENGINE_WHEELS) {
  $env:PIP_FIND_LINKS = $env:NBX_E2E_ENGINE_WHEELS
  $env:PIP_PRE = '1'
  "PIP_FIND_LINKS: $env:PIP_FIND_LINKS (PIP_PRE=$env:PIP_PRE)" | Tee-Object -FilePath $log -Append | Out-Host
}

$started = Get-Date
$studio = Start-Process -FilePath $StudioExe -RedirectStandardOutput $studioStdout -RedirectStandardError $studioStderr -PassThru
$deadline = $started.AddMinutes($TimeoutMinutes)
$stored = $null
$setupAt = $null
$outcome = $null

while ((Get-Date) -lt $deadline -and -not $studio.HasExited) {
  $parsed = Read-StudioSettings $settings
  if ($null -ne $parsed) {
    $stored = $parsed.Stored
    $setupAt = $parsed.SetupAt
    $recorded = $parsed.Outcome
    if ($recorded -and $recorded.finishedAt -ge $startedAt) { $outcome = $recorded; break }
  }
  Start-Sleep -Seconds 5
}

$elapsedSeconds = [math]::Round(((Get-Date) - $started).TotalSeconds, 1)
$alive = -not $studio.HasExited
"elapsed (s): $elapsedSeconds" | Tee-Object -FilePath $log -Append | Out-Host
"studio alive: $alive" | Tee-Object -FilePath $log -Append | Out-Host
"managed engine: $managed exists=$(Test-Path $managed)" | Tee-Object -FilePath $log -Append | Out-Host
"stored engine path: $stored" | Tee-Object -FilePath $log -Append | Out-Host
"engine setup completed at (unix s): $setupAt" | Tee-Object -FilePath $log -Append | Out-Host
"install outcome: $(if ($outcome) { "$($outcome.state) after $($outcome.finishedAt - $startedAt) s: $($outcome.message)" } else { 'none recorded' })" |
  Tee-Object -FilePath $log -Append | Out-Host
if (Test-Path $journal) {
  Copy-Item $journal (Join-Path $OutDir 'first-run.log')
  Get-Content $journal | Out-Host
} else {
  'Studio wrote no first-run journal.' | Tee-Object -FilePath $log -Append | Out-Host
}
$succeeded = $alive -and ($null -ne $outcome) -and ($outcome.state -eq 'done') -and (Test-Path $managed) -and ($stored -eq $managed) -and ($null -ne $setupAt)
Collect-FirstRunOutputs -LogPath $log -DataDir $dataDir -EnvDir $envDir -SettingsPath $settings -ManagedExe $managed -OutDirPath $OutDir -Succeeded $succeeded
if ($alive) { Stop-Process -Id $studio.Id -Force -ErrorAction SilentlyContinue }
Assert-True $alive 'Studio exited during its first run.'
Assert-True ($null -ne $outcome) "Studio recorded no end of its engine install within $TimeoutMinutes minutes."
Assert-True ($outcome.state -eq 'done') "Studio's engine install failed: $($outcome.message)"
Assert-True (Test-Path $managed) "Studio did not install its engine within $TimeoutMinutes minutes."
Assert-True ($stored -eq $managed) "Studio stored '$stored' as its engine path, expected '$managed'."
Assert-True ($null -ne $setupAt) "Studio did not record that the engine's own setup (neurobrix setup) finished within $TimeoutMinutes minutes."
Set-Output 'NBX_E2E_STUDIO_SETUP_AT' "$setupAt"
End-Step
