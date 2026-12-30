<#
Runs OneUptime's default host collector config for Windows - the very file the
server sends (rust/crates/ou-ingest/src/host_collector/defaults/windows.yaml) -
on this machine, in the collector release that the host installers pin, and
checks what comes out.

Only Windows can say whether it takes that file. A query it refuses, or a
setting the collector does not know, ends the collector, and with it all that
the host sends.

  - As the machine is, with no directory and no DNS server: the collector runs,
    says which logs and counters it does not have, and sends the rest.
  - With the logs of a domain controller, made here under their names: their
    errors and warnings arrive, each as its message, with its log and its event
    id as attributes, and nothing else of those logs does.
  - Of the Security log only the events that the query asks for arrive. The
    filter behind the query, tried on events of a domain controller, drops the
    ones it writes all day and none that somebody has to hear of.

It makes event logs and a user and turns auditing on, so it needs an elevated
PowerShell 7 on a machine that is thrown away afterwards.

Usage: pwsh Tests/Ops/host-collector-windows-default.ps1
#>
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Repository = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Config = Join-Path $Repository 'rust\crates\ou-ingest\src\host_collector\defaults\windows.yaml'
$Work = Join-Path ([IO.Path]::GetTempPath()) "host-collector-windows-$PID"
New-Item -ItemType Directory -Force $Work | Out-Null
$script:Failures = 0

function Assert-That([string]$What, [bool]$Holds, $Seen = '') {
    if ($Holds) { "  ok      $What"; return }
    $script:Failures++
    "  FAILED  $What"
    "          $($Seen -join ', ')"
}

# The release a host runs, from where it is pinned.
$Types = Join-Path $Repository 'packages\Common\Types\HostCollector\HostCollector.ts'
$Pinned = Select-String -Path $Types -Pattern '^export const HOST_COLLECTOR_PINNED_VERSION: string = "(.+)";$'
if (-not $Pinned) { throw "HOST_COLLECTOR_PINNED_VERSION not found in $Types" }
$Version = $Pinned.Matches[0].Groups[1].Value
$Architecture = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'amd64' }
$Archive = "otelcol-contrib_${Version}_windows_$Architecture.tar.gz"
"==> $Archive"
Invoke-WebRequest -Uri "https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v$Version/$Archive" -OutFile (Join-Path $Work $Archive)
& "$env:SystemRoot\System32\tar.exe" -xzf (Join-Path $Work $Archive) -C $Work otelcol-contrib.exe
if ($LASTEXITCODE -ne 0) { throw 'the collector could not be unpacked' }

# The config names the host's own OneUptime, which nothing is sent to here: a
# second config puts files in the exporter's place.
$env:ONEUPTIME_URL = 'https://oneuptime.invalid'
$env:ONEUPTIME_INGESTION_KEY = 'none'

function Start-Collector([string]$Name, [string]$Config, [string[]]$Signals = @('metrics', 'logs')) {
    $files = @{}
    foreach ($signal in $Signals) { $files[$signal] = (Join-Path $Work "$Name.$signal.json").Replace('\', '/') }
    $second = Join-Path $Work "$Name.yaml"
    @"
exporters:
$(($Signals | ForEach-Object { "  file/${_}:`n    path: $($files[$_])" }) -join "`n")
service:
  telemetry:
    metrics:
      level: none
  pipelines:
$(($Signals | ForEach-Object { "    ${_}:`n      exporters: [file/$_]" }) -join "`n")
"@ | Set-Content $second
    $log = Join-Path $Work "$Name.log"
    $process = Start-Process -PassThru -NoNewWindow -FilePath (Join-Path $Work 'otelcol-contrib.exe') `
        -ArgumentList '--config', "`"$Config`"", '--config', "`"$second`"" `
        -RedirectStandardError $log -RedirectStandardOutput (Join-Path $Work "$Name.out")
    $null = $process.Handle
    for ($i = 0; $i -lt 60 -and -not $process.HasExited; $i++) {
        if (Select-String -Path $log -SimpleMatch 'Everything is ready' -Quiet) { break }
        Start-Sleep 1
    }
    # The first readings are sent with the first batch.
    Start-Sleep 10
    [pscustomobject]@{ Name = $Name; Process = $process; Log = $log; Metrics = $files.metrics; Logs = $files.logs }
}

function Stop-Collector($Collector) {
    Assert-That 'the collector is still running' (-not $Collector.Process.HasExited) (Get-Content $Collector.Log -Tail 5)
    if (-not $Collector.Process.HasExited) { Stop-Process -Id $Collector.Process.Id }
    $Collector.Process.WaitForExit()
}

function Read-Lines([string]$File) {
    if (Test-Path $File) { Get-Content $File | Where-Object { $_.EndsWith('}') } | ForEach-Object { $_ | ConvertFrom-Json -Depth 64 } }
}

function Read-MetricNames($Collector) {
    Read-Lines $Collector.Metrics | ForEach-Object { $_.resourceMetrics.scopeMetrics.metrics.name } | Sort-Object -Unique
}

# Each event with its log, id and message: a line of the directory's logs is the
# message, and names the other two in its attributes; any other has all three in
# its body.
function Read-Event($Collector) {
    foreach ($record in Read-Lines $Collector.Logs | ForEach-Object { $_.resourceLogs.scopeLogs.logRecords }) {
        $attributes = @{}
        foreach ($attribute in $record.attributes) { $attributes[$attribute.key] = $attribute.value.stringValue }
        $body = @{}
        foreach ($field in $record.body.kvlistValue.values) { $body[$field.key] = $field.value }
        $isText = $null -ne $record.body.stringValue
        [pscustomobject]@{
            Channel = $isText ? $attributes['winlog.channel'] : $body['channel'].stringValue
            Id = $isText ? $attributes['winlog.event_id'] : ($body['event_id'].kvlistValue.values | Where-Object { $_.key -eq 'id' }).value.intValue
            Message = $isText ? $record.body.stringValue : $body['message'].stringValue
            Severity = $record.severityText
        }
    }
}

# The collector's own lines about the receivers of a kind, at one of its levels.
function Read-OwnLine($Collector, [string]$Level, [string]$Receivers) {
    Get-Content $Collector.Log | Where-Object { $_ -match "\t$Level\t" -and $_ -match "`"$Receivers" }
}

$DirectoryLogs = 'Directory Service', 'DFS Replication', 'DNS Server'
$Receivers = @{ 'Directory Service' = 'directory_service'; 'DFS Replication' = 'dfs_replication'; 'DNS Server' = 'dns_server' }

'==> as the machine is'
foreach ($log in $DirectoryLogs) {
    if (Get-WinEvent -ListLog $log -ErrorAction SilentlyContinue) { throw "this machine has the log $log already" }
}
$collector = Start-Collector 'plain' $Config
Stop-Collector $collector
$names = Read-MetricNames $collector
# Those that the first reading has: a share of the CPU lies between two readings.
foreach ($name in 'system.memory.utilization', 'system.filesystem.utilization', 'windows.service.status') {
    Assert-That "$name arrives" ($names -contains $name) $names
}
Assert-That 'no number of a directory arrives' (-not ($names -like 'active_directory.*')) $names
foreach ($log in $DirectoryLogs) {
    $lines = Read-OwnLine $collector 'warn' "windows_event_log/$($Receivers[$log])"
    Assert-That "the collector says that $log is missing" ($lines.Count -ge 1) (Get-Content $collector.Log -Tail 5)
}
Assert-That 'the collector says that the counters are missing' ((Read-OwnLine $collector 'warn' 'windows_perf_counters/').Count -eq 1)
$errors = @('windows_event_log/', 'windows_perf_counters/') | ForEach-Object { Read-OwnLine $collector 'error' $_ }
Assert-That 'and none of it is an error' ($errors.Count -eq 0) $errors

'==> with the logs of a domain controller, and with auditing of accounts'
foreach ($log in $DirectoryLogs) { [Diagnostics.EventLog]::CreateEventSource("OneUptimeTest $log", $log) }
# User Account Management: the names of the subcategories are in the machine's language.
& auditpol.exe /set '/subcategory:{0CCE9235-69AE-11D9-BED3-505054503030}' /success:enable | Out-Null
$collector = Start-Collector 'directory' $Config
$written = @(
    @('Directory Service', 1311, 'Error'), @('Directory Service', 2042, 'Error'), @('Directory Service', 1864, 'Warning'),
    @('Directory Service', 1394, 'Information'), @('DFS Replication', 4012, 'Error'), @('DFS Replication', 2213, 'Warning'),
    @('DFS Replication', 1206, 'Information'), @('DNS Server', 4015, 'Error'), @('DNS Server', 4013, 'Warning'),
    @('DNS Server', 2, 'Information')
)
foreach ($entry in $written) {
    [Diagnostics.EventLog]::WriteEntry("OneUptimeTest $($entry[0])", "test $($entry[1])", [Diagnostics.EventLogEntryType]$entry[2], $entry[1])
}
$start = Get-Date
& net.exe user oneuptime-test "Aa1!$("$([guid]::NewGuid())".Substring(0, 8))" /add | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'the user could not be made' }
Start-Sleep 20
Stop-Collector $collector
$arrived = @(Read-Event $collector)
foreach ($log in $DirectoryLogs) {
    $expected = $written | Where-Object { $_[0] -eq $log -and $_[2] -ne 'Information' } | ForEach-Object { "$($_[1]) $($_[2].ToUpper() -replace 'WARNING', 'WARN') test $($_[1])" }
    $seen = $arrived | Where-Object { $_.Channel -ceq $log } | ForEach-Object { "$($_.Id) $($_.Severity) $($_.Message)" }
    Assert-That "of $log the errors and warnings arrive, each as its message, and nothing else" (($seen -join ', ') -ceq ($expected -join ', ')) $seen
}
$security = $arrived | Where-Object { $_.Channel -eq 'Security' } | ForEach-Object { $_.Id } | Sort-Object -Unique
Assert-That 'of the Security log the new account arrives' ($security -contains '4720') $security
$changed = @(Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 4738; StartTime = $start } -ErrorAction SilentlyContinue)
Assert-That 'and not that it was changed, which the query does not ask for' ($changed.Count -ge 1 -and $security -notcontains '4738') $security
Assert-That 'the collector misses no log any more' ((Read-OwnLine $collector 'warn' 'windows_event_log/(directory|dfs|dns)').Count -eq 0)

'==> with the events of a domain controller that the query lets through'
# This machine is none, so they come from a file, the one that the tests of the
# query, of the reader and of the rules read: an event that stays on the host
# says there whether the query or the filter keeps it.
$events = Get-Content -Raw (Join-Path $Repository 'rust\crates\ou-security\tests\fixtures\log_parsers\windows_security_log.json') |
    ConvertFrom-Json | Where-Object { $_.stays -ne 'query' }
$file = Join-Path $Work 'events.json'
$events | ForEach-Object {
    $data = [ordered]@{}
    foreach ($field in $_.fields) { $data[$field[0]] = $field[1] }
    @{ event_id = @{ id = $_.id }; message = $_.name; event_data = $data } | ConvertTo-Json -Compress -Depth 4
} | Set-Content $file
$default = (Get-Content -Raw $Config).Replace("`r`n", "`n")
if ($default -notmatch '(?ms)^  windows_event_log/security:\n.*?^    operators:\n(.+?)\n\n') { throw "no operators of the Security log in $Config" }
$reader = Join-Path $Work 'reader.yaml'
@"
receivers:
  file_log/events:
    include: ['$($file.Replace('\', '/'))']
    start_at: beginning
    operators:
      - type: json_parser
        parse_to: body
        parse_ints: true
$($Matches[1])
service:
  pipelines:
    logs:
      receivers: [file_log/events]
"@ | Set-Content $reader
$collector = Start-Collector 'filter' $reader 'logs'
Stop-Collector $collector
$kept = @(Read-Event $collector | ForEach-Object { $_.Message })
$expected = @($events | Where-Object { -not $_.stays } | ForEach-Object { $_.name })
$dropped = @($events | Where-Object { $_.stays } | ForEach-Object { $_.name })
Assert-That 'every one that somebody has to hear of is kept' ($expected.Count -gt 0 -and -not ($expected | Where-Object { $kept -notcontains $_ })) $kept
Assert-That 'and none of the others' ($dropped.Count -gt 0 -and -not ($dropped | Where-Object { $kept -contains $_ })) $kept

if ($script:Failures -gt 0) {
    "==> $($script:Failures) failed. The collector's own logs:"
    Get-ChildItem $Work -Filter '*.log' | ForEach-Object { "--- $($_.Name)"; Get-Content $_ -Tail 20 }
    exit 1
}
'==> all hold'
