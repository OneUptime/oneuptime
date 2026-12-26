# Which automatic services of an untouched Windows stop by themselves, as the collector reports them for 32 minutes.
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
New-Item -ItemType Directory -Force C:\evidence, C:\collector | Out-Null
$os = Get-CimInstance Win32_OperatingSystem
"$($os.Caption) $($os.Version) up since $($os.LastBootUpTime)"
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'amd64' }
$archive = "otelcol-contrib_0.167.0_windows_$arch.tar.gz"
Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v0.167.0/$archive" -OutFile "C:\collector\$archive"
& tar.exe -xzf "C:\collector\$archive" -C C:\collector otelcol-contrib.exe
@'
receivers:
  windows_service:
    collection_interval: 30s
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
      exporters: [file/out]
'@ | Set-Content -Encoding ascii C:\collector\services.yaml
$collector = Start-Process -PassThru -NoNewWindow -FilePath C:\collector\otelcol-contrib.exe -ArgumentList '--config', 'C:\collector\services.yaml' -RedirectStandardError C:\evidence\collector.log -RedirectStandardOutput C:\evidence\collector.out
for ($i = 0; $i -lt 32; $i++) { Start-Sleep 60 }
Stop-Process -Id $collector.Id
Start-Sleep 2
python lane\read_idle.py C:\evidence\services.json
Get-CimInstance Win32_Service | Where-Object { $_.StartMode -eq 'Auto' -and $_.State -ne 'Running' } | ForEach-Object { "$($_.Name) | $($_.State) | exit $($_.ExitCode) | trigger $(Test-Path "HKLM:\SYSTEM\CurrentControlSet\Services\$($_.Name)\TriggerInfo") | $($_.DisplayName)" }
exit 0
