# Windows PowerShell 5.1. Run in a clean account with no Prism process.
# Only temporary folders are passed to the data-removal action.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot 'manage.ps1'
$root = Join-Path ([IO.Path]::GetTempPath()) ("prism test " + [guid]::NewGuid())
$local = Join-Path $root 'Local'
$roaming = Join-Path $root 'Roaming'
$state = Join-Path $local 'prism'
$gui = Join-Path $roaming 'prism-gui'
$project = Join-Path $root 'my project'

function Test-Action([int]$Expected, [string]$Action) {
  & "$PSHOME\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -Action $Action -Local $local -Roaming $roaming
  if ($LASTEXITCODE -ne $Expected) { throw "$Action returned $LASTEXITCODE, expected $Expected" }
}

try {
  New-Item -ItemType Directory -Path $state, $gui, $project -Force | Out-Null
  Test-Action 0 running
  foreach ($name in 'prism', 'prism-gui') {
    # Hold the process open with stdin. It never runs a Prism command.
    $exe = Join-Path $root "$name.exe"
    Copy-Item "$env:SystemRoot\System32\cmd.exe" $exe
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $exe
    $info.Arguments = '/D /Q'
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $process = [Diagnostics.Process]::Start($info)
    try {
      Test-Action 10 running
      if ($process.HasExited) { throw "Uninstall killed $name" }
    } finally {
      $process.StandardInput.Close()
      if (!$process.WaitForExit(3000)) { $process.Kill() }
      $process.Dispose()
    }
  }
  Test-Action 0 running

  Set-Content "$state\workspaces.json" $project
  Set-Content "$project\work.txt" 'keep'
  Set-Content "$gui\settings.json" 'keep unless asked'
  # Discover a project, a junction or pending labels before deleting anything.
  New-Item -ItemType Directory -Path "$gui\.prism" | Out-Null
  Test-Action 12 data
  Remove-Item -LiteralPath "$gui\.prism"
  Set-Content "$state\sandbox-labels.json" '{}'
  Test-Action 12 data
  Remove-Item -LiteralPath "$state\sandbox-labels.json"
  $junction = Join-Path $state 'cache'
  New-Item -ItemType Junction -Path $junction -Target $project | Out-Null
  try { Test-Action 12 data } finally { [IO.Directory]::Delete($junction) }
  if (!(Test-Path "$state\workspaces.json") -or !(Test-Path "$gui\settings.json")) {
    throw 'Unsafe cleanup changed app data'
  }
  New-Item -ItemType Directory -Path "$state\cache\npm" -Force | Out-Null
  Set-Content "$state\cache\npm\file" 'cached'
  Test-Action 0 data
  Test-Action 0 data
  if ((Test-Path $state) -or (Test-Path $gui)) { throw 'App data left behind' }
  if ((Get-Content "$project\work.txt") -ne 'keep') { throw 'Project changed' }
} finally {
  if (Test-Path $root) { Remove-Item -Recurse -LiteralPath $root -Force }
}
