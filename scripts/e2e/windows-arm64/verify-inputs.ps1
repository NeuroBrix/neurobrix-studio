# Check that every file named in -Expected (file=sha256 pairs separated by ';',
# file names may hold spaces; e.g. taken from
# the release candidate's SHA256SUMS.txt) is among the files under test, with
# that exact SHA-256. With no pairs, record the hashes only.
param(
  [string]$Expected = '',
  [Parameter(Mandatory)] [string]$OutDir,
  [Parameter(Mandatory)] [string[]]$Dirs
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'inputs-sha256.txt'

Write-Step 'Files under test: SHA-256'
$files = foreach ($dir in $Dirs) {
  Get-ChildItem -Path $dir -Recurse -File -Include '*.exe', '*.whl' -ErrorAction SilentlyContinue
}
$actual = @{}
foreach ($file in $files) {
  $hash = (Get-FileHash -Algorithm SHA256 -Path $file.FullName).Hash.ToLowerInvariant()
  $actual[$file.Name] = $hash
  "$hash  $($file.Name)" | Tee-Object -FilePath $log -Append | Out-Host
}
$pairs = @($Expected -split ';' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
foreach ($pair in $pairs) {
  $name, $want = $pair -split '=', 2
  Assert-True ($null -ne $want -and $want -match '^[0-9a-fA-F]{64}$') "Not a file=sha256 pair: $pair"
  Assert-True ($actual.ContainsKey($name)) "$name is not among the files under test."
  Assert-True ($actual[$name] -eq $want.ToLowerInvariant()) "$name has SHA-256 $($actual[$name]), expected $want."
  "match: $name" | Tee-Object -FilePath $log -Append | Out-Host
}
"checked $($pairs.Count) expected file(s)" | Tee-Object -FilePath $log -Append | Out-Host
End-Step
