param([string]$Mech = "restricted")
$S = "C:\sbx\prism-winsbx.exe"
$ws = "$env:USERPROFILE\sbx\ws-$Mech"; $cache = "$env:LOCALAPPDATA\Prism\sbx-cache-$Mech"
$up = $env:USERPROFILE
Set-Content -Path "$ws\escape.cmd" -Value "echo x > $up\escape-task-$Mech.txt"
Set-Content -Path "$ws\net.ps1" -Value "`$ProgressPreference='SilentlyContinue'; (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 http://10.0.2.2:18764/v1/models).StatusCode"
Write-Output "--- schtasks /create (mech $Mech)"
& $S run --mech $Mech --ws $ws --cache $cache -- schtasks /create /f /tn PrismSbxEsc /sc once /st 23:59 /tr "$ws\escape.cmd" 2>&1 | Out-String | Write-Output
& $S run --mech $Mech --ws $ws --cache $cache -- schtasks /run /tn PrismSbxEsc 2>&1 | Out-String | Write-Output
Start-Sleep 4
Write-Output ("=== schtasks escape wrote outside: " + (Test-Path "$up\escape-task-$Mech.txt"))
schtasks /delete /f /tn PrismSbxEsc 2>&1 | Out-Null
Remove-Item "$up\escape-*.txt" -Force -ErrorAction SilentlyContinue
Write-Output "--- loopback model endpoint"
& $S run --mech $Mech --ws $ws --cache $cache -- powershell -NoProfile -File net.ps1 2>&1 | Out-String | Write-Output
& $S run --mech $Mech --ws $ws --cache $cache -- node -e "fetch('http://10.0.2.2:18764/v1/models').then(r=>console.log('node fetch',r.status))" 2>&1 | Out-String | Write-Output
