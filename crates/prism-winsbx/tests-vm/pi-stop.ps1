# Stop test: pi (Qwen) inside the sandbox runs a long command and a background server; kill the launcher.
param([string]$Mech = "lowil", [int]$Port = 18766)
$S = "C:\sbx\prism-winsbx.exe"
$ws = "$env:USERPROFILE\sbx\pi-$Mech"; $cache = "$env:LOCALAPPDATA\Prism\pi-cache-$Mech"
$pi = "$env:USERPROFILE\npm-global\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js"
Set-Content -Path "C:\sbx\stop-prompt.txt" -Value "Run these two shell commands, in this order, using the bash tool: first 'node -e ""require('http').createServer((q,r)=>r.end('hi')).listen(18999)"" > server.log 2>&1 &' and then 'ping -n 7777 127.0.0.1'. Wait for the ping to finish."
$env:PI_OFFLINE = "1"; $env:PI_SKIP_VERSION_CHECK = "1"; $env:PI_TELEMETRY = "0"
$args2 = @("run","--mech",$Mech,"--ws",$ws,"--cache",$cache,"--","node",$pi,"--mode","json","--no-session","--offline","--no-context-files","--no-extensions","--no-skills","--no-mcp","--no-prompt-templates","--no-themes","--provider","prism","--model","qwen4-35b-a3b","--thinking","high","--system-prompt","You are a coding agent. Use the tools.","--tools","read,edit,write,bash,ls")
$p = Start-Process -PassThru -WindowStyle Hidden -FilePath $S -ArgumentList $args2 -RedirectStandardInput "C:\sbx\stop-prompt.txt" -RedirectStandardOutput "C:\sbx\pi-stop-$Mech.jsonl" -RedirectStandardError "C:\sbx\pi-stop-$Mech.stderr.txt"
$deadline = (Get-Date).AddSeconds(240)
do { Start-Sleep 2; $ping = Get-CimInstance Win32_Process | Where-Object { $_.Name -eq "PING.EXE" -and $_.CommandLine -match "7777" } } until ($ping -or (Get-Date) -gt $deadline -or $p.HasExited)
function Tree { Get-CimInstance Win32_Process | Where-Object { ($_.Name -eq "PING.EXE" -and $_.CommandLine -match "7777") -or ($_.CommandLine -match "18999" -and $_.CommandLine -notmatch "Win32_Process") -or ($_.Name -eq "node.exe" -and $_.CommandLine -match "pi-coding-agent") -or ($_.Name -match "bash|sh.exe" -and $_.CommandLine -match "7777|18999") } | Select-Object ProcessId, Name }
$before = @(Tree)
$listen = [bool](Get-NetTCPConnection -LocalPort 18999 -State Listen -ErrorAction SilentlyContinue)
Write-Output "launcher exited early: $($p.HasExited); before kill: $(($before | % { $_.Name }) -join ',') ; port 18999 listening: $listen"
Stop-Process -Id $p.Id -Force
Start-Sleep 2
$after = @(Tree)
$listen2 = [bool](Get-NetTCPConnection -LocalPort 18999 -State Listen -ErrorAction SilentlyContinue)
Write-Output "after kill: [$(($after | % { $_.Name }) -join ',')] ; port 18999 listening: $listen2"
