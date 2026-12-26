# Audit events as Windows itself writes them: those of a directory (AD LDS) and of this machine.
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
New-Item -ItemType Directory -Force C:\evidence, C:\collector | Out-Null
function Section([string]$Name, [scriptblock]$Do) { "== $Name"; try { & $Do } catch { "FAILED: $_" } }
Section 'role' { Install-WindowsFeature ADLDS -IncludeManagementTools | Format-List Success, RestartNeeded, ExitCode }
Section 'directory' {
  @'
[ADAMInstall]
InstallType=Unique
InstanceName=DirectoryTest
LocalLDAPPortToListenOn=389
LocalSSLPortToListenOn=636
NewApplicationPartitionToCreate="DC=corp,DC=example,DC=com"
DataFilesPath=C:\ADAM\data
LogFilesPath=C:\ADAM\data
ImportLDIFFiles="ms-inetorgperson.ldf" "ms-user.ldf"
'@ | Set-Content -Encoding ascii C:\collector\adam.txt
  $p = Start-Process -Wait -PassThru -FilePath C:\Windows\ADAM\adaminstall.exe -ArgumentList '/answer:C:\collector\adam.txt'
  "adaminstall ended with $($p.ExitCode)"
}
Section 'audit policy as Windows has it' { & auditpol.exe /get /category:* }
Section 'audit all' { & auditpol.exe /set /category:* /success:enable /failure:enable }
Section 'audit the directory' {
  $script:e = New-Object DirectoryServices.DirectoryEntry('LDAP://127.0.0.1:389/DC=corp,DC=example,DC=com')
  $e.psbase.Options.SecurityMasks = [DirectoryServices.SecurityMasks]::Sacl
  $everyone = New-Object Security.Principal.SecurityIdentifier('S-1-1-0')
  $rule = New-Object DirectoryServices.ActiveDirectoryAuditRule($everyone, [DirectoryServices.ActiveDirectoryRights]::GenericAll, [Security.AccessControl.AuditFlags]::Success, [DirectoryServices.ActiveDirectorySecurityInheritance]::All)
  $e.psbase.ObjectSecurity.AddAuditRule($rule)
  $e.psbase.CommitChanges(); 'auditing set on the directory'
}
Section 'change the directory' {
  $root = New-Object DirectoryServices.DirectoryEntry('LDAP://127.0.0.1:389/DC=corp,DC=example,DC=com')
  $ou = $root.psbase.Children.Add('OU=Computers of test', 'organizationalUnit'); $ou.psbase.CommitChanges()
  $ou.psbase.Properties['description'].Value = 'first words'; $ou.psbase.CommitChanges()
  $ou.psbase.Properties['description'].Value = 'second words'; $ou.psbase.CommitChanges()
  $root.psbase.Children.Remove($ou); 'an object made, changed twice and deleted'
}
Section 'replication right' {
  Add-Type -AssemblyName System.DirectoryServices.Protocols
  $c = New-Object DirectoryServices.Protocols.LdapConnection('127.0.0.1:389')
  $c.AuthType = [DirectoryServices.Protocols.AuthType]::Negotiate
  $r = New-Object DirectoryServices.Protocols.SearchRequest('DC=corp,DC=example,DC=com', '(objectClass=*)', [DirectoryServices.Protocols.SearchScope]::Subtree, $null)
  $null = $r.Controls.Add((New-Object DirectoryServices.Protocols.DirSyncRequestControl))
  "$($c.SendRequest($r).Entries.Count) entries read as replication reads them"
}
Section 'change this machine' {
  & net.exe user evtest 'Str0ng!Passw0rd#9' /add
  & net.exe accounts /minpwlen:9
  & net.exe accounts /lockoutthreshold:3
  1..5 | ForEach-Object { & net.exe use \\127.0.0.1\IPC$ /user:evtest wrong$_ 2>$null | Out-Null }
  & net.exe localgroup Administrators evtest /add
  & sc.exe create evtestsvc binPath= 'C:\Windows\System32\svchost.exe -k evtest'
  & sc.exe delete evtestsvc
  & schtasks.exe /create /tn evtest /tr 'cmd.exe /c exit' /sc once /st 23:59 /f
  & schtasks.exe /delete /tn evtest /f
  & net.exe user evtest /delete
}
Section 'events' {
  Start-Sleep 5
  $all = Get-WinEvent -LogName Security -MaxEvents 30000
  ($all | Group-Object Id | Sort-Object { [int]$_.Name } | ForEach-Object { "$($_.Name)x$($_.Count)" }) -join ' '
  foreach ($id in 4624, 4625, 4634, 4647, 4648, 4662, 4688, 4697, 4698, 4699, 4706, 4707, 4716, 4719, 4720, 4722, 4724, 4726, 4732, 4738, 4739, 4740, 4768, 4769, 4776, 5136, 5137, 5141) {
    $of = @($all | Where-Object { $_.Id -eq $id })
    if ($of.Count) { $of | Select-Object -First 6 | ForEach-Object { $_.ToXml(); '' } | Set-Content -Encoding utf8 "C:\evidence\event_$id.xml"; $of[0].Message | Set-Content -Encoding utf8 "C:\evidence\event_$id.txt" }
  }
  @($all | Where-Object { $_.Id -eq 4662 -and $_.ToXml() -match '1131f6a|89e95b76' }) | Select-Object -First 6 | ForEach-Object { $_.ToXml(); '' } | Set-Content -Encoding utf8 C:\evidence\event_4662_replication.xml
}
exit 0
