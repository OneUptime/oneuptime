# What stands still on a fresh Windows although Windows starts it by itself, and what the collector says of it.
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
New-Item -ItemType Directory -Force C:\evidence | Out-Null
$os = Get-CimInstance Win32_OperatingSystem
"$($os.Caption) $($os.Version) up since $($os.LastBootUpTime)" | Tee-Object C:\evidence\os.txt
function Get-AtRest([string]$File) {
  Get-CimInstance Win32_Service | Where-Object { $_.StartMode -eq 'Auto' } | ForEach-Object {
    $key = "HKLM:\SYSTEM\CurrentControlSet\Services\$($_.Name)"
    [pscustomobject]@{ Name = $_.Name; State = $_.State; Exit = $_.ExitCode; Delayed = $_.DelayedAutoStart; Trigger = (Test-Path "$key\TriggerInfo"); Type = $_.ServiceType; Display = $_.DisplayName }
  } | Sort-Object State, Name | Export-Csv -NoTypeInformation $File
}
Get-AtRest C:\evidence\auto_services_first.csv
"== automatic, not running, at the first look"
Import-Csv C:\evidence\auto_services_first.csv | Where-Object { $_.State -ne 'Running' } | Format-Table Name, State, Exit, Delayed, Trigger, Type, Display -AutoSize | Out-String -Width 200
"== automatic with a start trigger, running"
(Import-Csv C:\evidence\auto_services_first.csv | Where-Object { $_.State -eq 'Running' -and $_.Trigger -eq 'True' } | ForEach-Object { $_.Name }) -join ', '
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'amd64' }
$archive = "otelcol-contrib_0.167.0_windows_$arch.tar.gz"
New-Item -ItemType Directory -Force C:\collector | Out-Null
Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v0.167.0/$archive" -OutFile "C:\collector\$archive"
& tar.exe -xzf "C:\collector\$archive" -C C:\collector otelcol-contrib.exe
@'
receivers:
  windows_service:
    collection_interval: 10s
processors:
  resource_detection:
    detectors: [system]
    system:
      hostname_sources: [os]
exporters:
  file/out:
    path: C:/evidence/services.json
service:
  telemetry:
    metrics:
      level: none
  pipelines:
    metrics:
      receivers: [windows_service]
      processors: [resource_detection]
      exporters: [file/out]
'@ | Set-Content -Encoding ascii C:\collector\services.yaml
$collector = Start-Process -PassThru -NoNewWindow -FilePath C:\collector\otelcol-contrib.exe -ArgumentList '--config', 'C:\collector\services.yaml' -RedirectStandardError C:\evidence\collector.log -RedirectStandardOutput C:\evidence\collector.out
Start-Sleep 35
"$(Get-Date -Format o) stop Spooler" | Tee-Object -Append C:\evidence\steps.txt
Stop-Service -Force Spooler
Start-Sleep 35
"$(Get-Date -Format o) start Spooler" | Tee-Object -Append C:\evidence\steps.txt
Start-Service Spooler
Start-Sleep 35
if ($collector.HasExited) { "the collector ended by itself with $($collector.ExitCode)" } else { Stop-Process -Id $collector.Id }
"== warnings of the collector"
Select-String -Path C:\evidence\collector.log -Pattern '\t(warn|error)\t' | Select-Object -First 20 | ForEach-Object { $_.Line.Substring(0, [Math]::Min(600, $_.Line.Length)) }
python lane\read_services.py C:\evidence\services.json
Get-AtRest C:\evidence\auto_services_last.csv
"== automatic, not running, at the last look"
(Import-Csv C:\evidence\auto_services_last.csv | Where-Object { $_.State -ne 'Running' } | ForEach-Object { $_.Name }) -join ', '
exit 0
