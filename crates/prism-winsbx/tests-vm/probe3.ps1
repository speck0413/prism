param([string]$Mech = "restricted")
$S = "C:\sbx\prism-winsbx.exe"
$ws = "$env:USERPROFILE\sbx\ws-$Mech"; $cache = "$env:LOCALAPPDATA\Prism\sbx-cache-$Mech"
$up = $env:USERPROFILE
Set-Content -Path "$ws\wmi.ps1" -Value @"
`$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = 'cmd /c echo x > $up\escape-wmi-$Mech.txt & ping -n 5555 127.0.0.1' }
'wmi create rc=' + `$r.ReturnValue + ' pid=' + `$r.ProcessId
"@
& $S run --mech $Mech --ws $ws --cache $cache -- powershell -NoProfile -File wmi.ps1 2>&1 | Out-String | Write-Output
Start-Sleep 3
Write-Output ("=== WMI-created process wrote outside: " + (Test-Path "$up\escape-wmi-$Mech.txt"))
$p = Get-CimInstance Win32_Process | Where-Object { $_.Name -eq "PING.EXE" -and $_.CommandLine -match "5555" }
Write-Output ("=== WMI-created process alive after the sandbox ended (outside the job): " + [bool]$p)
$p | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
Remove-Item "$up\escape-*.txt" -Force -ErrorAction SilentlyContinue
