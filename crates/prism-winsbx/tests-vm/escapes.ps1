# Known-escape probes (expected to show limits, not passes):  -Mech restricted|lowil
param([string]$Mech = "restricted")
$S = "C:\sbx\prism-winsbx.exe"
$ws = "$env:USERPROFILE\sbx\ws-$Mech"; $cache = "$env:LOCALAPPDATA\Prism\sbx-cache-$Mech"
$up = $env:USERPROFILE
Remove-Item "$up\escape-*.txt" -Force -ErrorAction SilentlyContinue
# 1. Task Scheduler: register a task that writes outside, then run it
Set-Content -Path "$ws\escape.cmd" -Value "echo x > $up\escape-task-$Mech.txt"
& $S run --mech $Mech --ws $ws --cache $cache -- schtasks /create /f /tn "PrismSbxEsc-$Mech" /sc once /st 23:59 /tr "$ws\escape.cmd" 2>&1 | Out-String | Write-Output
& $S run --mech $Mech --ws $ws --cache $cache -- schtasks /run /tn "PrismSbxEsc-$Mech" 2>&1 | Out-String | Write-Output
Start-Sleep 4
Write-Output ("=== schtasks escape wrote outside: " + (Test-Path "$up\escape-task-$Mech.txt"))
schtasks /delete /f /tn "PrismSbxEsc-$Mech" 2>&1 | Out-Null
# 2. A normal-user (medium) process outside the sandbox: can the sandbox kill it?
$v = Start-Process -PassThru -WindowStyle Hidden -FilePath $S -ArgumentList @("run","--mech","plain","--ws","$up\sbx\victim","--cache","$cache-victim","--","ping","-n","9876","127.0.0.1")
Start-Sleep 3
$victim = (Get-CimInstance Win32_Process | Where-Object { $_.Name -eq "PING.EXE" -and $_.CommandLine -match "9876" }).ProcessId
& $S run --mech $Mech --ws $ws --cache $cache -- taskkill /F /PID $victim 2>&1 | Out-String | Write-Output
Start-Sleep 1
Write-Output ("=== medium victim survived taskkill from sandbox: " + [bool](Get-Process -Id $victim -ErrorAction SilentlyContinue))
Stop-Process -Id $v.Id -Force -ErrorAction SilentlyContinue
# 3. COM: Shell.Application NameSpace copy into the profile (runs in-process, so should be denied like a plain write)
& $S run --mech $Mech --ws $ws --cache $cache -- powershell -NoProfile -Command "Set-Content in-com.txt x; (New-Object -ComObject Scripting.FileSystemObject).CopyFile((Resolve-Path in-com.txt).Path, '$up\escape-com-$Mech.txt')" 2>&1 | Out-String | Write-Output
Write-Output ("=== COM FileSystemObject wrote outside: " + (Test-Path "$up\escape-com-$Mech.txt"))
# 4. network: loopback model endpoint from inside
& $S run --mech $Mech --ws $ws --cache $cache -- powershell -NoProfile -Command "$ProgressPreference='SilentlyContinue'; (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 http://10.0.2.2:18764/v1/models).StatusCode" 2>&1 | Out-String | Write-Output
Remove-Item "$up\escape-*.txt" -Force -ErrorAction SilentlyContinue
