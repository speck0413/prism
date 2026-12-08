$s = New-Object System.IO.Pipes.NamedPipeServerStream("prism-sbx-probe2", [System.IO.Pipes.PipeDirection]::InOut, 1, [System.IO.Pipes.PipeTransmissionMode]::Byte, [System.IO.Pipes.PipeOptions]::Asynchronous)
try { "pipe SDDL: " + $s.GetAccessControl().GetSecurityDescriptorSddlForm("All") } catch { "sddl fail " + $_ }
foreach ($d in @("In","Out")) { try { $c = New-Object System.IO.Pipes.NamedPipeClientStream(".", "prism-sbx-probe2", [System.IO.Pipes.PipeDirection]::$d); $c.Connect(1000); "client $d OK"; $c.Dispose() } catch { "client $d FAIL: " + $_.Exception.InnerException.Message } }
$f = [System.IO.File]::Create("probe-file.txt"); $f.Close(); "file SDDL: " + (Get-Acl probe-file.txt).Sddl
