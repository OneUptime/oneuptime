<#
  Compares a report of the infrastructure agent with the Windows it runs on,
  for each area of the table "What the agent reports" in the documentation of
  the Server / VM monitor (#18242). TestMsiUpgrade.ps1 loads it.

  The agent leaves out a value that is 0 or that Windows does not tell, so a
  missing one counts as 0 here.
#>

$DocumentationPage = Join-Path $PSScriptRoot '..\..\..\packages\App\FeatureSet\Docs\Content\en\monitor\server-monitor.md'

# The areas the documentation names, such as CPU and Memory.
function Get-DocumentedArea {
    $areas = @()
    $isInTable = $false
    foreach ($line in Get-Content -Path $DocumentationPage) {
        if ($line -match '^## ') {
            $isInTable = $line -eq '## What the agent reports'
        } elseif ($isInTable -and $line -match '^\| (\w+) \| ' -and $Matches[1] -ne 'Area') {
            $areas += $Matches[1]
        }
    }
    return , $areas
}

# A value of the report by its path, such as cpuMetrics.cores.
function Get-Value($Object, [string] $Path) {
    foreach ($name in $Path.Split('.')) {
        if ($null -eq $Object -or -not $Object.PSObject.Properties[$name]) {
            return 0
        }
        $Object = $Object.$name
    }
    return $Object
}

function Test-Near([double] $One, [double] $Other, [double] $Within) {
    return [Math]::Abs($One - $Other) -le $Within
}

function Compare-Cpu($Metrics) {
    $cpu = Get-Value $Metrics 'cpuMetrics'
    $cores = [Environment]::ProcessorCount
    $each = @(Get-Value $cpu 'perCorePercent')
    if ((Get-Value $cpu 'cores') -ne $cores) { "$(Get-Value $cpu 'cores') cores; Windows has $cores" }
    if ($each.Count -ne $cores) { "the usage of $($each.Count) processors; Windows has $cores" }
    foreach ($usage in $each + @(Get-Value $cpu 'percentUsed')) {
        if ($usage -lt 0 -or $usage -gt 100) { "a usage of $usage %" }
    }
    $shares = 0
    foreach ($share in 'timeUserPercent', 'timeSystemPercent', 'timeIdlePercent', 'timeIrqPercent', 'timeSoftIrqPercent') {
        $shares += Get-Value $cpu $share
    }
    if (-not (Test-Near $shares 100 0.1)) { "shares of the time that add up to $shares %" }
    if (-not (Test-Near (Get-Value $cpu 'percentUsed') (100 - (Get-Value $cpu 'timeIdlePercent')) 0.1)) {
        "a usage of $(Get-Value $cpu 'percentUsed') % beside $(Get-Value $cpu 'timeIdlePercent') % idle"
    }
}

function Compare-Memory($Metrics) {
    $memory = Get-Value $Metrics 'memoryMetrics'
    $windows = Get-CimInstance -ClassName Win32_OperatingSystem
    $total = $windows.TotalVisibleMemorySize * 1KB
    if ((Get-Value $memory 'total') -ne $total) { "$(Get-Value $memory 'total') bytes of memory; Windows has $total" }
    $used = 100 - 100 * $windows.FreePhysicalMemory * 1KB / $total
    if (-not (Test-Near (Get-Value $memory 'percentUsed') $used 20)) {
        "$(Get-Value $memory 'percentUsed') % of the memory used; Windows says $used %"
    }
    $swap = 0
    foreach ($file in @(Get-CimInstance -ClassName Win32_PageFileUsage)) {
        $swap += $file.AllocatedBaseSize * 1MB
    }
    if (-not (Test-Near (Get-Value $memory 'swapTotal') $swap ($swap / 10))) {
        "$(Get-Value $memory 'swapTotal') bytes of page files; Windows has $swap"
    }
}

# Every volume at a letter, which the report has as C:, or in a folder, whose
# path has a backslash at its end. One volume can be at several.
function Compare-Disks($Metrics) {
    $disks = @(Get-Value $Metrics 'diskMetrics')
    $volumes = @(Get-CimInstance -ClassName Win32_Volume)
    foreach ($partition in Get-Partition) {
        $volume = $volumes | Where-Object { $partition.AccessPaths -contains $_.DeviceID } | Select-Object -First 1
        foreach ($root in @($partition.AccessPaths) | Where-Object { $_ -and -not $_.StartsWith('\\?\') }) {
            $path = if ($root.Length -eq 3) { $root.Substring(0, 2) } else { $root }
            $disk = $disks | Where-Object { (Get-Value $_ 'diskPath') -eq $path } | Select-Object -First 1
            if (-not $disk) {
                "no $path"
                continue
            }
            if ((Get-Value $disk 'total') -ne $volume.Capacity) { "$path with $(Get-Value $disk 'total') bytes; Windows says $($volume.Capacity)" }
            if ((Get-Value $disk 'fstype') -ne $volume.FileSystem) { "$path with $(Get-Value $disk 'fstype'); Windows says $($volume.FileSystem)" }
            $used = 100 - 100 * $volume.FreeSpace / $volume.Capacity
            if (-not (Test-Near (Get-Value $disk 'percentUsed') $used 2)) { "$path $(Get-Value $disk 'percentUsed') % used; Windows says $used %" }
        }
    }
    $system = $disks | Where-Object { (Get-Value $_ 'diskPath') -eq $env:SystemDrive } | Select-Object -First 1
    foreach ($counter in 'readBytes', 'writeBytes', 'readCount', 'writeCount') {
        if ((Get-Value $system $counter) -le 0) { "no $counter of $env:SystemDrive" }
    }
}

function Compare-Load($Metrics) {
    foreach ($average in 'load1', 'load5', 'load15') {
        if (-not (Get-Value $Metrics 'loadMetrics').PSObject.Properties[$average]) { "no $average" }
    }
}

function Compare-Network($Metrics) {
    $network = Get-Value $Metrics 'networkMetrics'
    $interfaces = @(Get-Value $network 'interfaces')
    foreach ($adapter in Get-NetAdapterStatistics) {
        if ($adapter.ReceivedBytes + $adapter.SentBytes -eq 0) {
            continue
        }
        $interface = $interfaces | Where-Object { (Get-Value $_ 'interfaceName') -eq $adapter.Name } | Select-Object -First 1
        if (-not $interface) {
            "no $($adapter.Name)"
            continue
        }
        # Windows counted on since the report was made. An adapter can have
        # received nothing yet, as that of a virtual network with no guest.
        foreach ($counter in @('bytesReceived', $adapter.ReceivedBytes), @('bytesSent', $adapter.SentBytes)) {
            $reported = Get-Value $interface $counter[0]
            if ($reported -gt $counter[1] -or ($reported -le 0 -and $counter[1] -gt 0)) { "$($adapter.Name) with $reported $($counter[0]); Windows says $($counter[1])" }
        }
    }
    foreach ($interface in $interfaces) {
        if (-not (Get-NetAdapter | Where-Object { $_.Name -eq (Get-Value $interface 'interfaceName') })) {
            "$(Get-Value $interface 'interfaceName'), which Windows does not list"
        }
    }
    $listening = @(Get-NetTCPConnection -State Listen).Count
    if (-not (Test-Near (Get-Value $network 'connectionsListen') $listening ($listening / 4))) {
        "$(Get-Value $network 'connectionsListen') that listen; Windows has $listening"
    }
    if ((Get-Value $network 'connectionsTotal') -lt (Get-Value $network 'connectionsListen') + (Get-Value $network 'connectionsEstablished')) {
        "$(Get-Value $network 'connectionsTotal') connections in all"
    }
}

function Compare-Host($Report, $Metrics, [string] $Arch) {
    $told = Get-Value $Metrics 'hostMetrics'
    $windows = Get-CimInstance -ClassName Win32_OperatingSystem
    $registry = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    $id = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Cryptography').MachineGuid
    $families = @{ 1 = 'Standalone Workstation'; 2 = 'Server (Domain Controller)'; 3 = 'Server' }
    $expected = [ordered]@{
        os              = 'windows'
        platform        = $windows.Caption.Trim()
        platformVersion = $registry.DisplayVersion
        platformFamily  = $families[[int]$windows.ProductType]
        kernelVersion   = "$($windows.Version).$($registry.UBR) Build $($windows.BuildNumber).$($registry.UBR)"
        kernelArch      = @{ amd64 = 'x86_64'; arm64 = 'aarch64' }[$Arch]
        hostId          = $id.ToLowerInvariant()
    }
    $name = (Get-CimInstance -ClassName Win32_ComputerSystem).DNSHostName
    if ($Report.hostname -cne $name) { "the host name $($Report.hostname); Windows says $name" }
    foreach ($value in $expected.GetEnumerator()) {
        if ((Get-Value $told $value.Key) -cne $value.Value) { "$($value.Key) '$(Get-Value $told $value.Key)'; Windows says '$($value.Value)'" }
    }
    $uptime = [Environment]::TickCount64 / 1000
    if (-not (Test-Near (Get-Value $told 'uptimeSeconds') $uptime 120)) { "an uptime of $(Get-Value $told 'uptimeSeconds') s; Windows says $uptime s" }
    $booted = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() - $uptime
    if (-not (Test-Near (Get-Value $told 'bootTime') $booted 60)) { "a start at $(Get-Value $told 'bootTime'); Windows says $booted" }
    $count = @(Get-Process).Count
    if (-not (Test-Near (Get-Value $told 'numProcesses') $count ($count / 4))) { "$(Get-Value $told 'numProcesses') processes; Windows has $count" }
}

# $ProcessIds are processes the agent was told to watch, so it reports them
# whatever they use.
function Compare-Processes($Report, [int[]] $ProcessIds) {
    foreach ($id in $ProcessIds) {
        $told = @(Get-Value $Report 'processes') | Where-Object { (Get-Value $_ 'pid') -eq $id } | Select-Object -First 1
        if (-not $told) {
            "no process $id"
            continue
        }
        $windows = Get-CimInstance -ClassName Win32_Process -Filter "ProcessId=$id"
        $owner = Invoke-CimMethod -InputObject $windows -MethodName GetOwner
        $command = "$($windows.CommandLine)".Trim()
        $expected = [ordered]@{
            name     = $windows.Name
            command  = $command.Substring(0, [Math]::Min($command.Length, 512))
            username = "$($owner.Domain)\$($owner.User)"
        }
        foreach ($value in $expected.GetEnumerator()) {
            if ((Get-Value $told $value.Key) -ne $value.Value) { "process $id with the $($value.Key) '$(Get-Value $told $value.Key)'; Windows says '$($value.Value)'" }
        }
        $started = [DateTimeOffset]::new($windows.CreationDate).ToUnixTimeMilliseconds()
        if (-not (Test-Near (Get-Value $told 'createTimeMs') $started 1000)) { "process $id started at $(Get-Value $told 'createTimeMs'); Windows says $started" }
        foreach ($number in 'memoryBytes', 'threads') {
            if ((Get-Value $told $number) -le 0) { "process $id without $number" }
        }
    }
}

# What a report says that Windows does not, each beside its area; nothing when
# the two agree.
function Compare-Report($Report, [string] $Arch, [int[]] $ProcessIds) {
    $metrics = Get-Value $Report 'basicInfrastructureMetrics'
    $comparisons = [ordered]@{
        CPU       = { Compare-Cpu $metrics }
        Memory    = { Compare-Memory $metrics }
        Disks     = { Compare-Disks $metrics }
        Load      = { Compare-Load $metrics }
        Network   = { Compare-Network $metrics }
        Host      = { Compare-Host $Report $metrics $Arch }
        Processes = { Compare-Processes $Report $ProcessIds }
    }
    $documented = (Get-DocumentedArea) -join ', '
    if ($documented -ne ($comparisons.Keys -join ', ')) {
        "The documentation names [$documented], the test compares [$($comparisons.Keys -join ', ')]."
    }
    foreach ($area in $comparisons.Keys) {
        foreach ($difference in & $comparisons[$area]) {
            "${area}: $difference"
        }
    }
}
