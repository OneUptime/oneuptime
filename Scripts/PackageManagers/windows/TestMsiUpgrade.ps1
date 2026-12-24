<#
  The infrastructure agent's MSI on Windows, handled the way Intune or
  Configuration Manager handles it: silent installs (msiexec /qn) of two
  versions built by Scripts/PackageManagers/BuildMsi.sh, with the agent
  running as a service in between, reporting to a stand-in OneUptime on
  127.0.0.1. The "Infrastructure Agent Service Test" workflow runs it on
  Windows x64 and on Windows on Arm (#14469).

  It checks that:
    - the older version installs per machine, into
      C:\Program Files\OneUptimeInfrastructureAgent, and that with no service
      yet the installer's attempt to start one is ignored;
    - `configure` and `start` run the agent as a service that answers the
      service manager (a program that does not fails with error 1053), and
      `status` says "Service is running";
    - the service verifies its secret key and sends reports its Windows
      readers filled in: host name, CPU cores, memory and disks;
    - a report says of each area the documentation names (CPU, memory, disks,
      load, network, host and processes) what Windows itself says, a volume
      that is mounted in a folder too (CompareReport.ps1, #18242);
    - `logs` shows the agent's own log lines, which only its log file has;
    - the newer version upgrades it in place: msiexec exits 0 (not 1638, as
      the fixed ProductCode made it, nor 3010, a restart of Windows because a
      file was in use), one agent is installed, its program is the newer
      build, and the installer has started the service again on it, which
      reports as the newer version;
    - the older version then refuses to install over the newer one;
    - `stop` stops the service and `status` says "Service is stopped";
    - uninstalling removes the program and the service, and keeps the
      configuration.

  Usage: TestMsiUpgrade.ps1 -Arch amd64|arm64 -MsiDirectory <dir>
    <dir>\1.0.0 and <dir>\1.0.1 each hold oneuptime-infrastructure-agent-<arch>.msi
    and agent-<arch>.exe, the program that MSI carries, built with
    APP_VERSION set to the version.
  Run it as an administrator, on a machine without the agent.
#>
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('amd64', 'arm64')]
    [string] $Arch,

    [Parameter(Mandatory = $true)]
    [string] $MsiDirectory,

    [string] $LogDirectory = (Join-Path ([System.IO.Path]::GetTempPath()) 'msi-logs')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$ServiceName = 'oneuptime-infrastructure-agent'
$InstallDirectory = Join-Path $env:ProgramFiles 'OneUptimeInfrastructureAgent'
$Program = Join-Path $InstallDirectory 'oneuptime-infrastructure-agent.exe'
$ConfigFile = Join-Path $env:ProgramData 'oneuptime-infrastructure-agent\config.json'
$Port = 8087
$SecretKey = 'msi-upgrade-test'
$VolumeFolder = Join-Path $env:SystemDrive 'Mounts\Orders'
$VolumeFile = Join-Path ([System.IO.Path]::GetTempPath()) 'orders.vhdx'

. (Join-Path $PSScriptRoot 'CompareReport.ps1')

New-Item -ItemType Directory -Force -Path $LogDirectory | Out-Null
$RequestLog = Join-Path $LogDirectory 'requests.jsonl'
Set-Content -Path $RequestLog -Value $null

function Fail([string] $Message) {
    Write-Host "::error::$Message"
    exit 1
}

function Expect([bool] $Condition, [string] $Message) {
    if (-not $Condition) {
        Fail $Message
    }
}

# msiexec, silently, logging verbosely to <LogDirectory>\<Name>.log. Returns
# its exit code. 1618 is another installation in progress, which a fresh
# runner's own updates can cause: wait and try again.
function Invoke-Msi([string] $Name, [string[]] $Arguments) {
    $log = Join-Path $LogDirectory "$Name.log"
    for ($attempt = 1; ; $attempt++) {
        $process = Start-Process -FilePath 'msiexec.exe' -Wait -PassThru `
            -ArgumentList ($Arguments + @('/qn', '/norestart', '/l*v', "`"$log`""))
        if ($process.ExitCode -ne 1618 -or $attempt -ge 10) {
            Write-Host "msiexec $($Arguments -join ' ') exited $($process.ExitCode)"
            return $process.ExitCode
        }
        Start-Sleep -Seconds 30
    }
}

# The agents Windows lists as installed, 64-bit and 32-bit packages both.
function Get-InstalledAgent {
    $keys = @(
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
    )
    # The comma returns the array whole. PowerShell unrolls what a function
    # returns, so no agent came back as $null and one as a single object, and
    # StrictMode refuses .Count on either.
    return , @(Get-ItemProperty -Path $keys -ErrorAction SilentlyContinue | Where-Object {
            $_.PSObject.Properties['DisplayName'] -and $_.DisplayName -like 'OneUptime Infrastructure Agent*'
        })
}

function Get-AgentService {
    return Get-CimInstance -ClassName Win32_Service -Filter "Name='$ServiceName'"
}

function Wait-AgentState([string] $State, [string] $When) {
    $service = $null
    for ($second = 0; $second -lt 60; $second++) {
        $service = Get-AgentService
        if ($service -and $service.State -eq $State) {
            return $service
        }
        Start-Sleep -Seconds 1
    }
    $state = if ($service) { "$($service.State), exit code $($service.ExitCode), service-specific $($service.ServiceSpecificExitCode)" } else { 'not installed' }
    Fail "The agent's service is not $State $When (it is $state)."
}

function Expect-Installed([string] $Version, [string] $ProgramFrom, [string] $When) {
    $installed = Get-InstalledAgent
    $listed = ($installed | ForEach-Object { "$($_.DisplayName) $($_.DisplayVersion)" }) -join ', '
    Expect ($installed.Count -eq 1 -and $installed[0].DisplayVersion -eq $Version) `
        "$When, Windows lists [$listed], not one agent at $Version."
    if (-not (Test-Path $Program)) {
        # Say where the installer put it instead: the 32-bit Program Files is
        # where a 32-bit package's ProgramFiles64Folder lands.
        $elsewhere = @(@($env:ProgramFiles, ${env:ProgramFiles(x86)}) | Where-Object { $_ } |
            ForEach-Object { Join-Path $_ 'OneUptimeInfrastructureAgent\oneuptime-infrastructure-agent.exe' } |
            Where-Object { Test-Path $_ }) -join ', '
        Fail "$When, $Program is missing (found: [$elsewhere])."
    }
    Expect ((Get-FileHash $Program).Hash -eq (Get-FileHash $ProgramFrom).Hash) `
        "$When, $Program is not the $Version build."
}

# The agent's output for a command, what it wrote to standard error
# included, and its exit code.
function Invoke-Agent([string[]] $Arguments) {
    $ErrorActionPreference = 'Continue'
    $output = (& $Program @Arguments 2>&1 | ForEach-Object { "$_" } | Out-String).Trim()
    return @{ Output = $output; ExitCode = $LASTEXITCODE }
}

# The requests the stand-in has written down. A line it is writing as this
# reads is skipped, and read the next time.
function Get-Requests {
    $requests = @()
    foreach ($line in @(Get-Content -Path $RequestLog -ErrorAction SilentlyContinue)) {
        if ($line) {
            try {
                $requests += ($line | ConvertFrom-Json)
            } catch {
            }
        }
    }
    return , $requests
}

# Why a request is not a report the agent's readers filled in, from
# $Version; $null when it is one.
function Get-ReportProblem($Request, [string] $Version) {
    if ($Request.method -ne 'POST' -or $Request.path -ne "/server-monitor/response/ingest/$SecretKey") {
        return 'not a report'
    }
    try {
        $report = ($Request.body | ConvertFrom-Json).serverMonitorResponse
    } catch {
        return "a report OneUptime cannot read: $($Request.body)"
    }
    if ($Request.agentVersion -ne $Version) {
        return "a report from agent version '$($Request.agentVersion)', not '$Version'"
    }
    $metrics = $report.basicInfrastructureMetrics
    $missing = @()
    if (-not $report.hostname -or $report.hostname -eq 'unknown') { $missing += "hostname ('$($report.hostname)')" }
    if (-not $metrics.cpuMetrics -or -not $metrics.cpuMetrics.cores) { $missing += 'CPU cores' }
    if (-not $metrics.memoryMetrics -or -not $metrics.memoryMetrics.total) { $missing += 'total memory' }
    if (-not $metrics.diskMetrics -or @($metrics.diskMetrics).Count -eq 0) { $missing += 'disks' }
    if ($missing.Count -gt 0) {
        return "a report without $($missing -join ', '): $($Request.body)"
    }
    return $null
}

function Invoke-Diskpart([string[]] $Commands) {
    $script = Join-Path ([System.IO.Path]::GetTempPath()) 'diskpart.txt'
    Set-Content -Path $script -Value $Commands
    $output = diskpart.exe /s $script | Out-String
    Expect ($LASTEXITCODE -eq 0) "diskpart exited ${LASTEXITCODE}: $output"
}

# Waits for a report from $Version among the requests after the first $After,
# and with $Compare for one that $Compare finds nothing wrong with. The agent
# waits up to 10 seconds before its first report.
function Wait-Report([int] $After, [string] $Version, [string] $When, [scriptblock] $Compare = {}) {
    $problem = 'no report'
    $read = $After
    for ($second = 0; $second -lt 120; $second++) {
        $requests = Get-Requests
        for (; $read -lt $requests.Count; $read++) {
            $request = $requests[$read]
            $found = Get-ReportProblem $request $Version
            if ($null -eq $found) {
                $report = ($request.body | ConvertFrom-Json).serverMonitorResponse
                $differences = @(& $Compare $report)
                if ($differences.Count -gt 0) {
                    $found = "a report that differs from Windows:`n$($differences -join "`n")"
                }
            }
            if ($null -eq $found) {
                $metrics = $report.basicInfrastructureMetrics
                Write-Host ("${When}: report from $($report.hostname) (agent $Version): " +
                    "$($metrics.cpuMetrics.cores) cores, $($metrics.memoryMetrics.total) bytes of memory, " +
                    "$(@($metrics.diskMetrics).Count) disks")
                return
            }
            if ($found -ne 'not a report') {
                $problem = $found
            }
        }
        Start-Sleep -Seconds 1
    }
    Fail "$When, no report from agent $Version came in 120 seconds: $problem"
}

$older = (Resolve-Path (Join-Path $MsiDirectory "1.0.0\oneuptime-infrastructure-agent-$Arch.msi")).Path
$newer = (Resolve-Path (Join-Path $MsiDirectory "1.0.1\oneuptime-infrastructure-agent-$Arch.msi")).Path
$olderProgram = (Resolve-Path (Join-Path $MsiDirectory "1.0.0\agent-$Arch.exe")).Path
$newerProgram = (Resolve-Path (Join-Path $MsiDirectory "1.0.1\agent-$Arch.exe")).Path

Expect ((Get-FileHash $olderProgram).Hash -ne (Get-FileHash $newerProgram).Hash) `
    'The two versions carry the same program, so the test could not tell them apart.'
Expect ((Get-InstalledAgent).Count -eq 0) 'An agent is installed before the test starts.'
Expect (-not (Get-AgentService)) "The $ServiceName service exists before the test starts."

# A stand-in OneUptime: it accepts any secret key and every report, as
# OneUptime answers a key it knows, and writes each request down, its body
# gunzipped, for the checks above. The processes it has the agent watch are the
# agent itself, which runs as the system, and this test, which runs as a user.
$watched = @{ watchedProcesses = @{ names = @((Split-Path $Program -Leaf)); commands = @(); pids = @("$PID") } } |
    ConvertTo-Json -Compress -Depth 3
$server = Start-Job -ArgumentList $Port, $RequestLog, $watched -ScriptBlock {
    param($Port, $RequestLog, $Answer)
    $listener = [System.Net.HttpListener]::new()
    $listener.Prefixes.Add("http://127.0.0.1:$Port/")
    $listener.Start()
    while ($listener.IsListening) {
        $context = $null
        try {
            $context = $listener.GetContext()
            $request = $context.Request
            $buffer = [System.IO.MemoryStream]::new()
            $request.InputStream.CopyTo($buffer)
            $bytes = $buffer.ToArray()
            if ($request.Headers['Content-Encoding'] -eq 'gzip') {
                $gzip = [System.IO.Compression.GZipStream]::new(
                    [System.IO.MemoryStream]::new($bytes),
                    [System.IO.Compression.CompressionMode]::Decompress)
                $plain = [System.IO.MemoryStream]::new()
                $gzip.CopyTo($plain)
                $bytes = $plain.ToArray()
            }
            $line = [ordered]@{
                method       = $request.HttpMethod
                path         = $request.Url.AbsolutePath
                agentVersion = [string]$request.Headers['X-OneUptime-Agent-Version']
                body         = [System.Text.Encoding]::UTF8.GetString($bytes)
            } | ConvertTo-Json -Compress
            # The test reads the file as this writes it: try again while it does.
            for ($attempt = 0; $attempt -lt 40; $attempt++) {
                try {
                    Add-Content -Path $RequestLog -Value $line -ErrorAction Stop
                    break
                } catch {
                    Start-Sleep -Milliseconds 50
                }
            }
            $sent = [System.Text.Encoding]::UTF8.GetBytes($Answer)
            $context.Response.StatusCode = 200
            $context.Response.ContentType = 'application/json'
            $context.Response.OutputStream.Write($sent, 0, $sent.Length)
            $context.Response.Close()
        } catch {
            # A client that disconnects before reading the answer (such as a
            # timed-out readiness probe) throws on Write/Close; drop only that
            # connection and keep serving unless the listener itself stopped.
            if ($null -ne $context) {
                try {
                    $context.Response.Abort()
                } catch {
                    # Ignore cleanup errors on an already-closed connection.
                }
            }
            if (-not $listener.IsListening) {
                break
            }
        }
    }
}
$listening = $false
for ($second = 0; $second -lt 30 -and -not $listening; $second++) {
    try {
        Invoke-WebRequest -Uri "http://127.0.0.1:$Port/" -UseBasicParsing -TimeoutSec 2 | Out-Null
        $listening = $true
    } catch {
        Start-Sleep -Seconds 1
    }
}
Expect $listening "The stand-in OneUptime did not answer on port $Port. $(Receive-Job $server 2>&1)"

try {
    Write-Host '--- The older version, on a machine without the agent'
    $code = Invoke-Msi 'install-1.0.0' @('/i', "`"$older`"")
    Expect ($code -eq 0) "Installing 1.0.0 exited $code."
    Expect-Installed '1.0.0' $olderProgram 'After installing 1.0.0'
    Expect (-not (Get-AgentService)) 'The installer registered a service; configure does that.'

    # As the volumes of many database servers are.
    Write-Host '--- A volume in a folder'
    New-Item -ItemType Directory -Force -Path $VolumeFolder | Out-Null
    Invoke-Diskpart @(
        "create vdisk file=`"$VolumeFile`" maximum=128 type=expandable",
        'attach vdisk',
        'create partition primary',
        'format fs=ntfs label=orders quick',
        "assign mount=`"$VolumeFolder`""
    )
    Expect ((Get-Partition).AccessPaths -contains "$VolumeFolder\") "Windows lists no volume in $VolumeFolder."

    Write-Host '--- configure and start'
    $configured = Invoke-Agent @('configure', "--secret-key=$SecretKey", "--oneuptime-url=http://127.0.0.1:$Port")
    Expect ($configured.ExitCode -eq 0) "configure exited $($configured.ExitCode): $($configured.Output)"
    Expect (Test-Path $ConfigFile) "configure did not save $ConfigFile."
    $registered = Get-AgentService
    Expect ($null -ne $registered) "configure did not register the $ServiceName service: $($configured.Output)"
    Expect ($registered.StartMode -eq 'Auto') "configure registered the service to start $($registered.StartMode), not with Windows."
    Expect ($registered.PathName -eq "`"$Program`" run") "The service runs $($registered.PathName), not `"$Program`" run."
    $started = Invoke-Agent @('start')
    Expect ($started.ExitCode -eq 0) "start exited $($started.ExitCode): $($started.Output)"
    $before = Wait-AgentState 'Running' 'after configure and start'
    $status = Invoke-Agent @('status')
    Expect ($status.Output -eq 'Service is running') "status printed '$($status.Output)' after start."
    Wait-Report 0 '1.0.0' 'After start' {
        param($Report)
        Write-Host ($Report | ConvertTo-Json -Depth 8)
        Compare-Report $Report $Arch @($before.ProcessId, $PID)
    }
    $verified = @(Get-Requests | Where-Object { $_.method -eq 'GET' -and $_.path -eq "/server-monitor/secret-key/verify/$SecretKey" })
    Expect ($verified.Count -ge 1) 'The agent reported without verifying its secret key.'

    Write-Host '--- logs'
    $logs = Invoke-Agent @('logs', '-n', '200')
    foreach ($line in @('starting oneuptime-agent', 'Metrics successfully pushed to OneUptime server', 'start: ')) {
        Expect ($logs.Output.Contains($line)) "logs does not show '$line': $($logs.Output)"
    }

    Write-Host '--- The newer version, over the running agent'
    $requestsBeforeUpgrade = (Get-Requests).Count
    $code = Invoke-Msi 'upgrade-1.0.1' @('/i', "`"$newer`"")
    Expect ($code -eq 0) ("Upgrading to 1.0.1 exited $code. 1638 means Windows would not upgrade the " +
        'installed version; 3010 means a file was in use and Windows must restart.')
    Expect-Installed '1.0.1' $newerProgram 'After the upgrade'
    $after = Wait-AgentState 'Running' 'after the upgrade'
    Expect ($after.ProcessId -ne $before.ProcessId) 'The upgrade did not restart the service.'
    $running = (Get-Process -Id $after.ProcessId).Path
    Expect ($running -eq $Program) "The service runs $running, not $Program."
    Wait-Report $requestsBeforeUpgrade '1.0.1' 'After the upgrade'

    Write-Host '--- The older version, over the newer one'
    $code = Invoke-Msi 'downgrade-1.0.0' @('/i', "`"$older`"")
    Expect ($code -eq 1603) "Installing 1.0.0 over 1.0.1 exited $code, not 1603 (refused)."
    Expect-Installed '1.0.1' $newerProgram 'After the refused downgrade'
    Wait-AgentState 'Running' 'after the refused downgrade' | Out-Null

    Write-Host '--- stop'
    $stopped = Invoke-Agent @('stop')
    Expect ($stopped.ExitCode -eq 0) "stop exited $($stopped.ExitCode): $($stopped.Output)"
    Wait-AgentState 'Stopped' 'after stop' | Out-Null
    $status = Invoke-Agent @('status')
    Expect ($status.Output -eq 'Service is stopped') "status printed '$($status.Output)' after stop."
    $started = Invoke-Agent @('start')
    Expect ($started.ExitCode -eq 0) "start after stop exited $($started.ExitCode): $($started.Output)"
    Wait-AgentState 'Running' 'after start again' | Out-Null

    Write-Host '--- Uninstall'
    $code = Invoke-Msi 'uninstall-1.0.1' @('/x', "`"$newer`"")
    Expect ($code -eq 0) "Uninstalling exited $code."
    Expect ((Get-InstalledAgent).Count -eq 0) 'Windows still lists the agent after uninstalling it.'
    Expect (-not (Test-Path $Program)) "Uninstalling left $Program."
    Expect (-not (Get-AgentService)) "Uninstalling left the $ServiceName service registered."
    Expect (Test-Path $ConfigFile) "Uninstalling deleted the agent's configuration, $ConfigFile."
} finally {
    if (Test-Path $VolumeFile) {
        Invoke-Diskpart @("select vdisk file=`"$VolumeFile`"", 'detach vdisk')
    }
    Stop-Job $server -ErrorAction SilentlyContinue
    Remove-Job $server -Force -ErrorAction SilentlyContinue
}

Write-Host "PASS: the $Arch MSI installs, the agent runs as a service and reports, the MSI upgrades it in place, refuses a downgrade and uninstalls."
