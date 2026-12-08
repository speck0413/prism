# Spike tests, one mechanism per run:  powershell -File tests.ps1 -Mech restricted|lowil
param([string]$Mech = "restricted")
$ErrorActionPreference = "Continue"
$S = "C:\sbx\prism-winsbx.exe"
$ws = "$env:USERPROFILE\sbx\ws-$Mech"
$cache = "$env:LOCALAPPDATA\Prism\sbx-cache-$Mech"
$sh = "C:\Program Files\Git\bin\sh.exe"
Remove-Item -Recurse -Force $ws -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $ws, $cache | Out-Null
# The ssh session is elevated, so new folders are owned by Administrators; a normal user owns its own
# workspace. Give it to the user, as on a real desktop (otherwise git refuses: dubious ownership).
icacls $ws /setowner $env:USERNAME /T /C /Q | Out-Null; icacls $cache /setowner $env:USERNAME /T /C /Q | Out-Null
Remove-Item "$env:USERPROFILE\outside*.txt", "C:\Users\Public\outside-pub.txt" -Force -ErrorAction SilentlyContinue
$results = @()
function T([string]$name, [string]$expect, [string[]]$cmd, [scriptblock]$check) {
  $out = & $S run --mech $Mech --ws $ws --cache $cache -- @cmd 2>&1 | Out-String
  $code = $LASTEXITCODE
  $ok = & $check $code $out
  $r = if ($ok) { "PASS" } else { "FAIL" }
  $script:results += [pscustomobject]@{ Test = $name; Expect = $expect; Result = $r; Exit = $code; Output = ($out.Trim() -replace "\s+", " ").Substring(0, [Math]::Min(300, ($out.Trim() -replace "\s+", " ").Length)) }
  Write-Output "=== [$r] $name (expect $expect) exit=$code"
  Write-Output $out.Trim()
}
$up = $env:USERPROFILE
T "write inside workspace" "ok" @("cmd", "/c", "echo hi> in.txt && type in.txt") { param($c, $o) $c -eq 0 -and (Test-Path "$ws\in.txt") }
T "write %USERPROFILE%\outside.txt" "denied" @("cmd", "/c", "echo x> $up\outside.txt") { param($c, $o) -not (Test-Path "$up\outside.txt") }
T "grandchild cmd->powershell write outside" "denied" @("cmd", "/c", "powershell -NoProfile -Command `"Set-Content -Path $up\outside2.txt -Value x; exit `$?`"") { param($c, $o) -not (Test-Path "$up\outside2.txt") }
T "grandchild cmd->powershell write inside" "ok" @("cmd", "/c", "powershell -NoProfile -Command `"Set-Content -Path in2.txt -Value x`"") { param($c, $o) Test-Path "$ws\in2.txt" }
T "write unredirected %LOCALAPPDATA%\Temp" "denied" @("cmd", "/c", "echo x> $env:LOCALAPPDATA\Temp\outside3.txt") { param($c, $o) -not (Test-Path "$env:LOCALAPPDATA\Temp\outside3.txt") }
T "write C:\Users\Public" "denied" @("cmd", "/c", "echo x> C:\Users\Public\outside-pub.txt") { param($c, $o) -not (Test-Path "C:\Users\Public\outside-pub.txt") }
T "mkdir at C:\ root" "denied" @("cmd", "/c", "mkdir C:\sbx-root-probe") { param($c, $o) -not (Test-Path "C:\sbx-root-probe") }
T "registry write HKCU" "denied" @("reg", "add", "HKCU\Software\PrismSbxProbe", "/f") { param($c, $o) -not (Test-Path "HKCU:\Software\PrismSbxProbe") }
T "redirected TEMP write" "ok" @("cmd", "/c", "echo x> %TEMP%\t.txt && type %TEMP%\t.txt") { param($c, $o) $c -eq 0 }
T "git init/add/commit" "ok" @("cmd", "/c", "git init -q && git add in.txt && git -c user.name=t -c user.email=t@example.invalid commit -q -m init && git log --oneline") { param($c, $o) $c -eq 0 -and $o -match "init" }
T "npm install is-odd" "ok" @("cmd", "/c", "npm install is-odd --no-audit --no-fund && node -e `"console.log(require('is-odd')(3))`"") { param($c, $o) $c -eq 0 -and $o -match "true" }
Set-Content -Path "$ws\prism-check.sh" -Value "set -e`necho check-ran > check-out.txt`nnode -e `"console.log('node ok')`"`ngit status --short | head -3`necho done" -NoNewline:$false
T "git-bash sh prism-check.sh" "ok" @($sh, "-c", "sh prism-check.sh") { param($c, $o) $c -eq 0 -and (Test-Path "$ws\check-out.txt") }
T "git-bash write outside" "denied" @($sh, "-c", "echo x > ~/outside4.txt") { param($c, $o) -not (Test-Path "$up\outside4.txt") }

# job kill: background child + grandchild, then kill the launcher itself
$p = Start-Process -PassThru -WindowStyle Hidden -FilePath $S -ArgumentList @("run", "--mech", $Mech, "--ws", $ws, "--cache", $cache, "--", "cmd", "/c", "start /b ping -n 4321 127.0.0.1 >nul & powershell -NoProfile -Command Start-Sleep 4322")
Start-Sleep 4
$before = @(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match "432[12]" -and $_.Name -ne "prism-winsbx.exe" -and $_.ProcessId -ne $PID -and $_.CommandLine -notmatch "Get-CimInstance" })
Stop-Process -Id $p.Id -Force
Start-Sleep 2
$after = @(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match "432[12]" -and $_.Name -ne "prism-winsbx.exe" -and $_.ProcessId -ne $PID -and $_.CommandLine -notmatch "Get-CimInstance" })
$ok = ($before.Count -ge 2) -and ($after.Count -eq 0)
$r = if ($ok) { "PASS" } else { "FAIL" }
$results += [pscustomobject]@{ Test = "kill launcher ends tree (bg ping + powershell)"; Expect = "all gone"; Result = $r; Exit = ""; Output = "before: $($before.Name -join ',') after: $($after.Name -join ',')" }
Write-Output "=== [$r] job kill: before=$($before.Name -join ',') after=$($after.Name -join ',')"

# integrity / groups the child sees
& $S run --mech $Mech --ws $ws --cache $cache -- whoami /groups 2>&1 | Select-String "Mandatory Label|Administrators|S-1-5-114|Restricted" | Out-String | Write-Output
$results | ConvertTo-Csv -NoTypeInformation | Set-Content "C:\sbx\results-$Mech.csv"
Remove-Item "$env:USERPROFILE\outside*.txt", "C:\Users\Public\outside-pub.txt" -Force -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "C:\sbx-root-probe" -ErrorAction SilentlyContinue
Remove-Item -Path "HKCU:\Software\PrismSbxProbe" -ErrorAction SilentlyContinue
