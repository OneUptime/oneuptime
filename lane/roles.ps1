# The directory, DNS and DFS Replication parts of Windows Server that need no domain, as the collector reads them.
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
New-Item -ItemType Directory -Force C:\evidence, C:\collector | Out-Null
function Section([string]$Name, [scriptblock]$Do) {
  "== $Name"
  try { & $Do } catch { "FAILED: $_" }
}
Section 'roles' { Install-WindowsFeature DNS, FS-DFS-Replication, ADLDS -IncludeManagementTools | Format-List Success, RestartNeeded, ExitCode }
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
  if (Test-Path C:\Windows\Debug\adamsetup.log) { Copy-Item C:\Windows\Debug\adamsetup*.log C:\evidence }
  Get-Service | Where-Object { $_.Name -like 'ADAM_*' -or $_.Name -in 'DNS', 'DFSR' } | Format-Table Name, Status, StartType -AutoSize | Out-String
}
Section 'logs' {
  foreach ($log in 'DNS Server', 'DFS Replication', 'Directory Service', 'ADAM (DirectoryTest)', 'Active Directory Web Services', 'File Replication Service') {
    try { Get-WinEvent -ListLog $log -ErrorAction Stop | Format-List LogName, IsClassicLog, IsEnabled, LogMode, RecordCount, SecurityDescriptor | Out-String -Width 400 } catch { "${log}: $_" }
  }
}
Section 'counters' {
  foreach ($object in 'DirectoryServices', 'NTDS', 'DNS', 'DFS Replicated Folders', 'Database', 'Security System-Wide Statistics') {
    & typeperf.exe -qx $object | Set-Content "C:\evidence\counters $object.txt"
    "$object`: $((Get-Content "C:\evidence\counters $object.txt" | Measure-Object).Count) lines"
  }
  Get-Content 'C:\evidence\counters DirectoryServices.txt' | Where-Object { $_ -match 'LDAP|DRA Pending|DRA Sync|DS Client|DS Server|Remaining' }
}
Section 'root entry' {
  [byte[]]$ask = 0x30, 0x25, 0x02, 0x01, 0x01, 0x63, 0x20, 0x04, 0x00, 0x0a, 0x01, 0x00, 0x0a, 0x01, 0x00, 0x02, 0x01, 0x00, 0x02, 0x01, 0x00, 0x01, 0x01, 0x00, 0x87, 0x0b, 0x6f, 0x62, 0x6a, 0x65, 0x63, 0x74, 0x43, 0x6c, 0x61, 0x73, 0x73, 0x30, 0x00
  $tcp = New-Object Net.Sockets.TcpClient('127.0.0.1', 389)
  $stream = $tcp.GetStream(); $stream.ReadTimeout = 5000
  $stream.Write($ask, 0, $ask.Length)
  $all = New-Object IO.MemoryStream; $buffer = New-Object byte[] 65536
  try { do { $n = $stream.Read($buffer, 0, $buffer.Length); $all.Write($buffer, 0, $n); Start-Sleep -Milliseconds 300 } while ($stream.DataAvailable) } catch { "read: $_" }
  $tcp.Close()
  [IO.File]::WriteAllBytes('C:\evidence\root_entry.bin', $all.ToArray())
  "$($all.Length) bytes"
}
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'amd64' }
$archive = "otelcol-contrib_0.167.0_windows_$arch.tar.gz"
Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v0.167.0/$archive" -OutFile "C:\collector\$archive"
& tar.exe -xzf "C:\collector\$archive" -C C:\collector otelcol-contrib.exe
$counters = @'
          - name: LDAP Client Sessions
            metric: active_directory.ds.ldap.client.session.count
          - name: LDAP Bind Time
            metric: active_directory.ds.ldap.bind.last_successful.time
          - name: LDAP Successful Binds/sec
            metric: active_directory.ds.ldap.bind.rate
          - name: LDAP Searches/sec
            metric: active_directory.ds.ldap.search.rate
          - name: DRA Pending Replication Operations
            metric: active_directory.ds.replication.operation.pending
'@
function Write-Config([string]$Name) {
@"
receivers:
  windows_event_log/one:
    query: |
      <QueryList>
        <Query Id="0" Path="Directory Service"><Select Path="Directory Service">*[System[(Level=1 or Level=2 or Level=3)]]</Select></Query>
      </QueryList>
    start_at: end
    ignore_channel_errors: true
  windows_event_log/two:
    query: |
      <QueryList>
        <Query Id="0" Path="Directory Service"><Select Path="Directory Service">*[System[(Level=1 or Level=2 or Level=3)]]</Select></Query>
        <Query Id="1" Path="DFS Replication"><Select Path="DFS Replication">*[System[(Level=1 or Level=2 or Level=3)]]</Select></Query>
        <Query Id="2" Path="DNS Server"><Select Path="DNS Server">*[System[(Level=1 or Level=2 or Level=3)]]</Select></Query>
      </QueryList>
    start_at: end
    ignore_channel_errors: true
  windows_event_log/missing:
    query: |
      <QueryList>
        <Query Id="0" Path="DNS Server"><Select Path="DNS Server">*[System[(Level=1 or Level=2 or Level=3)]]</Select></Query>
        <Query Id="1" Path="No Such Log"><Select Path="No Such Log">*[System[(Level=1 or Level=2 or Level=3)]]</Select></Query>
      </QueryList>
    start_at: end
    ignore_channel_errors: true
  windows_event_log/dns:
    channel: DNS Server
    start_at: end
    ignore_channel_errors: true
  windows_perf_counters/ntds:
    collection_interval: 10s
    metrics:
      active_directory.ds.ldap.client.session.count: { unit: "{sessions}", gauge: }
      active_directory.ds.ldap.bind.last_successful.time: { unit: ms, gauge: }
      active_directory.ds.ldap.bind.rate: { unit: "{binds}/s", gauge: }
      active_directory.ds.ldap.search.rate: { unit: "{searches}/s", gauge: }
      active_directory.ds.replication.operation.pending: { unit: "{operations}", gauge: }
    perfcounters:
      - object: DirectoryServices
        instances: [NTDS]
        counters:
$counters
  windows_perf_counters/any:
    collection_interval: 10s
    metrics:
      active_directory.ds.ldap.client.session.count: { unit: "{sessions}", gauge: }
      active_directory.ds.ldap.bind.last_successful.time: { unit: ms, gauge: }
      active_directory.ds.ldap.bind.rate: { unit: "{binds}/s", gauge: }
      active_directory.ds.ldap.search.rate: { unit: "{searches}/s", gauge: }
      active_directory.ds.replication.operation.pending: { unit: "{operations}", gauge: }
    perfcounters:
      - object: DirectoryServices
        instances: ["*"]
        counters:
$counters
  windows_perf_counters/old:
    collection_interval: 10s
    metrics:
      active_directory.ds.ldap.client.session.count: { unit: "{sessions}", gauge: }
      active_directory.ds.ldap.bind.last_successful.time: { unit: ms, gauge: }
      active_directory.ds.ldap.bind.rate: { unit: "{binds}/s", gauge: }
      active_directory.ds.ldap.search.rate: { unit: "{searches}/s", gauge: }
      active_directory.ds.replication.operation.pending: { unit: "{operations}", gauge: }
    perfcounters:
      - object: NTDS
        counters:
$counters
exporters:
  file/metrics:
    path: C:/evidence/$Name.metrics.json
  file/logs:
    path: C:/evidence/$Name.logs.json
service:
  telemetry:
    metrics:
      level: none
  pipelines:
    metrics/ntds: { receivers: [windows_perf_counters/ntds], exporters: [file/metrics] }
    metrics/any: { receivers: [windows_perf_counters/any], exporters: [file/metrics] }
    metrics/old: { receivers: [windows_perf_counters/old], exporters: [file/metrics] }
    logs/one: { receivers: [windows_event_log/one], exporters: [file/logs] }
    logs/two: { receivers: [windows_event_log/two], exporters: [file/logs] }
    logs/missing: { receivers: [windows_event_log/missing], exporters: [file/logs] }
    logs/dns: { receivers: [windows_event_log/dns], exporters: [file/logs] }
"@ | Set-Content -Encoding ascii "C:\collector\$Name.yaml"
}
function Start-Collector([string]$Name) {
  Write-Config $Name
  Start-Process -PassThru -NoNewWindow -FilePath C:\collector\otelcol-contrib.exe -ArgumentList '--config', "C:\collector\$Name.yaml" -RedirectStandardError "C:\evidence\$Name.log" -RedirectStandardOutput "C:\evidence\$Name.out"
}
function Stop-Collector($Collector) {
  if ($Collector.HasExited) { "the collector ended by itself with $($Collector.ExitCode)" } else { Stop-Process -Id $Collector.Id; Start-Sleep 2 }
}
function Write-Test([string]$Log, [int]$Id, [string]$Type) { Write-EventLog -LogName $Log -Source "OneUptimeTest $Log" -EventId $Id -EntryType $Type -Message "test $Type $Id in $Log" }
Section 'before the log exists' {
  $c = Start-Collector 'before'
  Start-Sleep 25
  Stop-Collector $c
}
Section 'with the log' {
  foreach ($log in 'Directory Service', 'DFS Replication', 'DNS Server') { New-EventLog -LogName $log -Source "OneUptimeTest $log" }
  Get-WinEvent -ListLog 'Directory Service' | Format-List LogName, IsClassicLog, IsEnabled, SecurityDescriptor | Out-String -Width 400
  $c = Start-Collector 'with'
  Start-Sleep 10
  Write-Test 'Directory Service' 1311 Error
  Write-Test 'Directory Service' 2042 Error
  Write-Test 'Directory Service' 1864 Warning
  Write-Test 'Directory Service' 1000 Information
  Write-Test 'DFS Replication' 4012 Error
  Write-Test 'DFS Replication' 1206 Information
  Write-Test 'DNS Server' 4013 Warning
  Write-Test 'DNS Server' 2 Information
  for ($i = 0; $i -lt 200; $i++) { $entry = New-Object DirectoryServices.DirectoryEntry('LDAP://127.0.0.1:389/DC=corp,DC=example,DC=com'); $null = $entry.Properties['name'].Value; $entry.Dispose(); Start-Sleep -Milliseconds 100 }
  Start-Sleep 12
  Stop-Collector $c
}
Section 'collector before the directory' {
  Stop-Service -Force ADAM_DirectoryTest
  $c = Start-Collector 'early'
  Start-Sleep 15
  Start-Service ADAM_DirectoryTest
  Start-Sleep 45
  Stop-Service -Force ADAM_DirectoryTest
  Start-Sleep 25
  Start-Service ADAM_DirectoryTest
  Start-Sleep 25
  Stop-Collector $c
}
foreach ($name in 'before', 'with', 'early') {
  "== warnings, $name"
  Select-String -Path "C:\evidence\$name.log" -Pattern '\t(warn|error)\t' | ForEach-Object { $_.Line.Substring(0, [Math]::Min(700, $_.Line.Length)) } | Select-Object -First 25
  python lane\read_roles.py "C:\evidence\$name"
}
Section 'events' {
  & auditpol.exe /set /category:* /success:enable /failure:enable
  $e = New-Object DirectoryServices.DirectoryEntry('LDAP://127.0.0.1:389/DC=corp,DC=example,DC=com')
  $e.psbase.Options.SecurityMasks = 'Owner,Group,Dacl,Sacl'
  $everyone = New-Object Security.Principal.SecurityIdentifier('S-1-1-0')
  $rule = New-Object DirectoryServices.ActiveDirectoryAuditRule($everyone, 'GenericAll', 'Success', 'All')
  $e.psbase.ObjectSecurity.AddAuditRule($rule)
  try { $e.psbase.CommitChanges(); 'auditing set on the directory' } catch { "auditing not set: $_" }
  try {
    $ou = $e.psbase.Children.Add('OU=Computers of test', 'organizationalUnit'); $ou.psbase.CommitChanges()
    $ou.psbase.Properties['description'].Value = 'first words'; $ou.psbase.CommitChanges()
    $ou.psbase.Properties['description'].Value = 'second words'; $ou.psbase.CommitChanges()
    $e.psbase.Children.Remove($ou); 'an object made, changed twice and deleted'
  } catch { "object: $_" }
  & net.exe user evtest 'Str0ng!Passw0rd#9' /add | Out-Null
  & net.exe accounts /minpwlen:9 | Out-Null
  & net.exe accounts /lockoutthreshold:3 | Out-Null
  1..5 | ForEach-Object { & net.exe use \\127.0.0.1\IPC$ /user:evtest wrong$_ 2>$null | Out-Null }
  & net.exe localgroup Administrators evtest /add | Out-Null
  & sc.exe create evtestsvc binPath= 'C:\Windows\System32\svchost.exe -k evtest' | Out-Null
  & sc.exe delete evtestsvc | Out-Null
  & schtasks.exe /create /tn evtest /tr 'cmd.exe /c exit' /sc once /st 23:59 /f | Out-Null
  & schtasks.exe /delete /tn evtest /f | Out-Null
  & net.exe user evtest /delete | Out-Null
  Start-Sleep 5
  $all = Get-WinEvent -LogName Security -MaxEvents 20000
  ($all | Group-Object Id | Sort-Object { [int]$_.Name } | ForEach-Object { "$($_.Name)x$($_.Count)" }) -join ' '
  foreach ($id in 4625, 4647, 4662, 4697, 4698, 4706, 4707, 4716, 4719, 4720, 4732, 4739, 4740, 4768, 4769, 5136, 5137, 5141) {
    $all | Where-Object { $_.Id -eq $id } | Select-Object -First 4 | ForEach-Object { $_.ToXml(); '' } | Set-Content -Encoding utf8 "C:\evidence\event_$id.xml"
  }
  Get-WinEvent -FilterHashtable @{ LogName = 'System'; Id = 7045 } -MaxEvents 1 | ForEach-Object { $_.ToXml() } | Set-Content -Encoding utf8 C:\evidence\event_7045.xml
}
exit 0
