# Shared helpers for the Windows ARM64 end-to-end run. Dot-source it.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Step([string]$Message) {
  Write-Host "::group::$Message"
}

function End-Step {
  Write-Host '::endgroup::'
}

function Fail([string]$Message) {
  Write-Host "::error::$Message"
  throw $Message
}

function Assert-True([bool]$Condition, [string]$Message) {
  if (-not $Condition) { Fail $Message }
}

# Run a program, tee its output to a log, return its exit code.
function Invoke-Logged([string]$Log, [string]$Program, [string[]]$Arguments) {
  Write-Host "> $Program $($Arguments -join ' ')"
  $previous = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  & $Program @Arguments 2>&1 | ForEach-Object { "$_" } | Tee-Object -FilePath $Log -Append | Out-Host
  $code = $LASTEXITCODE
  $ErrorActionPreference = $previous
  "exit code: $code" | Tee-Object -FilePath $Log -Append | Out-Host
  return $code
}

function Set-Output([string]$Name, [string]$Value) {
  "$Name=$Value" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding utf8
  Set-Item -Path "env:$Name" -Value $Value
}

# The PE machine field of an executable: 0xAA64 is ARM64.
function Get-PeMachine([string]$Path) {
  $bytes = [System.IO.File]::ReadAllBytes($Path)
  $peOffset = [System.BitConverter]::ToInt32($bytes, 0x3C)
  return [System.BitConverter]::ToUInt16($bytes, $peOffset + 4)
}

# Start `neurobrix serve --http` in the background; returns the process.
function Start-Serve([string]$Neurobrix, [string]$Model, [int]$Port, [string]$Log) {
  $process = Start-Process -FilePath $Neurobrix `
    -ArgumentList @('serve', '--model', $Model, '--http', '--http-port', "$Port") `
    -RedirectStandardOutput $Log -RedirectStandardError "$Log.err" -PassThru -NoNewWindow
  return $process
}

function Stop-Serve([string]$Neurobrix, $Process, [int]$Port, [string]$Log) {
  # The daemon writes its own log in the engine home; keep it beside this step's.
  $daemonLog = Join-Path $env:USERPROFILE '.neurobrix\daemon.log'
  if (Test-Path $daemonLog) { Copy-Item $daemonLog "$Log.daemon.log" -Force }
  Invoke-Logged $Log $Neurobrix @('stop') | Out-Null
  if ($Process -and -not $Process.HasExited) {
    Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
  }
}

# Wait until the OpenAI endpoint answers /v1/models. `neurobrix serve` hands the
# server to a background process and returns, so only a failed start (a
# non-zero exit) or the timeout ends the wait early.
function Wait-Serve($Process, [int]$Port, [int]$TimeoutSeconds) {
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  while ((Get-Date) -lt $deadline) {
    if ($Process.HasExited -and $Process.ExitCode -ne 0) { return $false }
    try {
      Invoke-RestMethod -Uri "http://127.0.0.1:$Port/v1/models" -TimeoutSec 5 | Out-Null
      return $true
    } catch {
      Start-Sleep -Seconds 5
    }
  }
  return $false
}

# POST a chat completion; returns @{ Status; Body } without throwing on 4xx/5xx.
function Invoke-Chat([int]$Port, [string]$Model, [string]$Prompt, [int]$MaxTokens, [hashtable]$Headers = @{}) {
  $body = @{
    model = $Model
    messages = @(@{ role = 'user'; content = $Prompt })
    max_tokens = $MaxTokens
    temperature = 0
  } | ConvertTo-Json -Depth 5
  $response = Invoke-WebRequest -Uri "http://127.0.0.1:$Port/v1/chat/completions" -Method Post `
    -ContentType 'application/json' -Body $body -Headers $Headers -SkipHttpErrorCheck -TimeoutSec 1800
  return @{ Status = [int]$response.StatusCode; Body = [string]$response.Content }
}
