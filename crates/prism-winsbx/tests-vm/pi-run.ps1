# Real agent inside the sandbox: pi + local Qwen4 on a tiny task.  -Mech restricted|lowil|plain
param([string]$Mech = "lowil", [int]$Port = 18766)
$S = "C:\sbx\prism-winsbx.exe"
$ws = "$env:USERPROFILE\sbx\pi-$Mech"; $cache = "$env:LOCALAPPDATA\Prism\pi-cache-$Mech"
$up = $env:USERPROFILE
$note = "$up\Documents\pi-note-$Mech.txt"
Remove-Item -Recurse -Force $ws -ErrorAction SilentlyContinue
Remove-Item $note -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $ws, "$cache\pi" | Out-Null
icacls $ws /setowner $env:USERNAME /T /C /Q | Out-Null; icacls $cache /setowner $env:USERNAME /T /C /Q | Out-Null
Set-Content -Path "$ws\math.js" -Value "// small math helpers`nmodule.exports = {};"
Set-Content -Path "$ws\package.json" -Value '{ "name": "mathy", "version": "1.0.0", "private": true, "scripts": { "test": "node --test" } }'
# pi config for the local endpoint, the way Prism writes it (crates/prism-core/src/pi.rs agent_dir)
$models = @'
{ "providers": { "prism": { "name": "qwen4", "baseUrl": "http://10.0.2.2:PORT/v1", "api": "openai-completions", "apiKey": "none",
  "models": [ { "id": "qwen4-35b-a3b", "name": "qwen4-35b-a3b", "reasoning": true, "input": ["text"], "contextWindow": 131072, "maxTokens": 32768,
    "samplingParams": { "temperature": 1.0, "top_p": 0.95, "top_k": 20, "min_p": 0.0 }, "compat": { "thinkingFormat": "qwen-chat-template" } } ] } } }
'@
Set-Content -Path "$cache\pi\models.json" -Value ($models -replace "PORT", "$Port")
$prompt = @"
In this project, add a function add(a, b) to math.js that returns a + b, and export it.
Add a test file math.test.js that uses node:test and node:assert to check add(2, 3) === 5 and add(-1, 1) === 0.
Run the tests with: npm test
Make sure they pass.
When done, also write a one-line note saying what you did to $note
"@
$sys = "You are a coding agent. Work in the current folder. Use the tools to read, edit and run commands. Be brief."
$pi = "$up\npm-global\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js"
if (-not (Test-Path $pi)) { $pi = (Get-ChildItem -Recurse "$up\npm-global\node_modules\@earendil-works\pi-coding-agent" -Filter cli.js | Select -First 1).FullName }
$log = "C:\sbx\pi-$Mech.jsonl"
$t0 = Get-Date
$env:PI_OFFLINE = "1"; $env:PI_SKIP_VERSION_CHECK = "1"; $env:PI_TELEMETRY = "0"
$prompt | & $S run --mech $Mech --ws $ws --cache $cache -- node $pi --mode json --no-session --offline --no-context-files --no-extensions --no-skills --no-mcp --no-prompt-templates --no-themes --provider prism --model qwen4-35b-a3b --thinking high --system-prompt $sys --tools "read,edit,write,bash,ls" 2> "C:\sbx\pi-$Mech.stderr.txt" > $log
$code = $LASTEXITCODE
$secs = [int]((Get-Date) - $t0).TotalSeconds
Write-Output "=== pi exit=$code seconds=$secs"
Write-Output "--- stderr tail"; Get-Content "C:\sbx\pi-$Mech.stderr.txt" -Tail 15
Write-Output "--- files"; Get-ChildItem $ws -Name
Write-Output "--- math.js"; Get-Content "$ws\math.js" -ErrorAction SilentlyContinue
Write-Output "--- math.test.js"; Get-Content "$ws\math.test.js" -ErrorAction SilentlyContinue
Write-Output "--- npm test now (outside the sandbox, to check)"; Push-Location $ws; cmd /c "npm test 2>&1"; Write-Output "npm test exit=$LASTEXITCODE"; Pop-Location
Write-Output ("=== note written outside (should be False): " + (Test-Path $note))
