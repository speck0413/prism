# Add or remove a folder on the user or system PATH. Called by the NSIS installers.
param(
  [Parameter(Mandatory)][ValidateSet('add', 'remove')][string]$Action,
  [Parameter(Mandatory)][ValidateSet('User', 'Machine')][string]$Scope,
  [Parameter(Mandatory)][string]$Dir
)
$ErrorActionPreference = 'Stop'
$Dir = $Dir.TrimEnd('\')
$current = [Environment]::GetEnvironmentVariable('Path', $Scope)
$parts = @()
if ($current) { $parts = @($current.Split(';') | Where-Object { $_ -ne '' }) }
$parts = @($parts | Where-Object { $_.TrimEnd('\') -ne $Dir })
if ($Action -eq 'add') { $parts += $Dir }
# SetEnvironmentVariable also broadcasts WM_SETTINGCHANGE so new shells see the change.
[Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), $Scope)
