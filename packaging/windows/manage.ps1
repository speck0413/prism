# Embedded in both installers. All failures stop removal. Exit 10 = busy,
# 11 = another account still has labels, 12 = unsafe to delete app data.
param(
  [Parameter(Mandatory)]
  [ValidateSet('running', 'profiles', 'data', 'elevate-install', 'elevate-remove')]
  [string]$Action,
  [string]$Local, [string]$Roaming,
  [string]$Exe, [string]$Dir
)
$ErrorActionPreference = 'Stop'

if ($Action -eq 'running') {
  if (Get-Process | Where-Object { $_.ProcessName -in 'prism', 'prism-gui' }) { exit 10 }
  exit 0
}

if ($Action -eq 'profiles') {
  # The elevated step only checks for markers. Never interpret paths from
  # another user's marker or delete another user's data as administrator.
  $machine = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine', 'Registry64')
  $profiles = $machine.OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList')
  foreach ($sid in $profiles.GetSubKeyNames()) {
    $profile = $profiles.OpenSubKey($sid).GetValue('ProfileImagePath')
    if (!$profile) { continue }
    $marker = Join-Path $profile 'AppData\Local\prism\sandbox-labels.json'
    if (Test-Path -LiteralPath $marker) { exit 11 }
  }
  exit 0
}

if ($Action -eq 'data') {
  # Inspect both trees before removing either. Delete only inspected items,
  # children first, without recursing through junctions or chasing paths in
  # workspaces.json. A new file arriving during cleanup stops the last delete.
  $items = [Collections.Generic.List[IO.FileSystemInfo]]::new()
  function Add-DataItem([IO.FileSystemInfo]$Item) {
    if (($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $Item.Name -in '.prism', '.harness', '.git', 'sandbox-labels.json') { exit 12 }
    if ($Item -is [IO.DirectoryInfo]) {
      foreach ($child in $Item.GetFileSystemInfos()) { Add-DataItem $child }
    }
    $items.Add($Item)
  }
  $roots = @((Join-Path $Local 'prism'), (Join-Path $Roaming 'prism-gui'))
  foreach ($root in $roots) {
    if (Test-Path -LiteralPath $root) { Add-DataItem (Get-Item -LiteralPath $root -Force) }
  }
  foreach ($item in $items) { $item.Delete() }
  exit 0
}

# Preserve the installer worker's exit code, including cancellation of UAC.
# NSIS requires /D= and _?= last, unquoted, even for paths with spaces.
$arguments = if ($Action -eq 'elevate-install') { "/S /Machine /D=$Dir" } else { "/S /Machine _?=$Dir" }
# The uninstaller runs as a temporary copy named Un.exe, and that is the name the
# UAC prompt shows. Run a copy with a proper name instead.
$copyDir = $null
if ($Action -eq 'elevate-remove') {
  $copyDir = Join-Path ([IO.Path]::GetTempPath()) ('prism-uninstall-' + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $copyDir | Out-Null
  $copy = Join-Path $copyDir 'Prism uninstaller.exe'
  Copy-Item -LiteralPath $Exe -Destination $copy
  $Exe = $copy
}
try {
  $worker = Start-Process -FilePath $Exe -Verb RunAs -ArgumentList $arguments -Wait -PassThru
  exit $worker.ExitCode
} finally {
  if ($copyDir) { Remove-Item -LiteralPath $copyDir -Recurse -Force -ErrorAction SilentlyContinue }
}
