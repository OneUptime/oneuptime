import {
  HOST_COLLECTOR_EXPORTER_ENDPOINT,
  HOST_COLLECTOR_INGESTION_KEY_REFERENCE,
  HostCollectorOsType,
} from "../../Types/HostCollector/HostCollector";

/*
 * The config a host runs when no Collector Config of its project applies to
 * it: OneUptime's default for its operating system. It fills the host's
 * pages (Overview, Metrics, Processes, Logs, and Systemd Units on Linux or
 * Services on Windows) with what the manual host guide's configs collect,
 * and it is what a new Collector Config starts from.
 *
 * On Linux it reads only what the host has, as the installer found it
 * (HostCollectorHostFeatures): the journal where journalctl is, systemd
 * units where the system D-Bus is. A receiver that cannot start stops the
 * whole collector, so a default that asked for what a host lacks would send
 * nothing at all.
 *
 * Every config OneUptime sends refers to the host's own URL and key through
 * the environment the installer gives the collector, so no config holds a
 * key (HostCollectorConfigPolicy refuses one that tries).
 *
 * The default is not stored: it follows OneUptime's release, so a host on
 * the default gets OneUptime's improvements to it with the next release.
 */

/*
 * What the installer found on a Linux host, which it reports with the
 * supervisor's description (oneuptime.host.journald, oneuptime.host.systemd).
 */
export interface HostCollectorHostFeatures {
  // journalctl and a journal: the journald receiver can read the logs.
  journald: boolean;
  // The system D-Bus: the systemd receiver can read the units.
  systemd: boolean;
}

// What a Linux host OneUptime knows nothing about gets: host metrics only.
export const UNKNOWN_HOST_FEATURES: HostCollectorHostFeatures = {
  journald: false,
  systemd: false,
};

// What the default for Linux reads on a host that has everything.
export const ALL_HOST_FEATURES: HostCollectorHostFeatures = {
  journald: true,
  systemd: true,
};

/*
 * The file systems the filesystem scraper leaves out, on every system: the
 * ones that are full by design and the ones that hold no data. Read-only
 * images are always 100% used - snap packages (squashfs), EROFS images, and
 * CDs, DVDs and ISO images, under each system's name for them (iso9660 and
 * udf on Linux, cd9660 and udf on macOS, CDFS and UDF on Windows) - and so
 * is macOS's /dev (devfs). Measured, they would keep High Filesystem Usage
 * firing for as long as they are mounted. The automounter's maps (autofs,
 * which macOS lists) have no size at all. The match is strict, so case
 * counts.
 *
 * Linux's other virtual file systems (proc, sysfs, tmpfs, overlay, nsfs,
 * ...) need no entry: the scraper skips every one /proc/filesystems marks
 * nodev unless include_virtual_filesystems is on.
 */
export const HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES: ReadonlyArray<string> = [
  "autofs",
  "cd9660",
  "CDFS",
  "devfs",
  "erofs",
  "iso9660",
  "squashfs",
  "udf",
  "UDF",
];

/*
 * The filesystem scraper's exclusion as every host collector config OneUptime
 * writes or hands out carries it, indented to sit under `filesystem:` in
 * `scrapers:` (the Hosts guide's config.yaml and the docs' configs too).
 */
export const HOST_COLLECTOR_FILESYSTEM_EXCLUSION: string = `        # Leave out file systems that are full by design (snap packages and
        # other read-only images, CDs and DVDs, macOS's /dev) or hold no data
        # (the automounter's maps): the full ones would read 100% used for good.
        exclude_fs_types:
          fs_types: [${HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES.join(", ")}]
          match_type: strict`;

/*
 * THE INTERFACES A HOST'S NETWORK METRICS LEAVE OUT (#12453): loopback, and
 * the interfaces the host gives its containers, pods and VMs, and the
 * bridges, tunnels and overlays they hang off. A Docker host with 100
 * containers carries 100 veths, a Kubernetes node one a pod, each renamed
 * when its container restarts: 8 data points a scrape each, new series at
 * every restart, and traffic the host's own interface counts again, so the
 * host's summed network throughput counted it twice or more.
 *
 * Whole names:
 *   - lo, and lo0 on macOS and the BSDs;
 *   - cbr0, kubenet's bridge;
 *   - 15 hex digits, OVN-Kubernetes' pod veths (OpenShift's default), named
 *     after the pod's sandbox.
 * Starts of names:
 *   - veth: the veths of Docker, Podman, containerd and the bridge CNIs;
 *   - docker, br-, podman, cni: Docker's bridges (docker0, br-<network>),
 *     Podman's (podman0, cni-podman0) and the bridge CNI's (cni0);
 *   - cali, tunl, vxlan, flannel: Calico's pod veths, IP-in-IP and VXLAN
 *     tunnels, and flannel's;
 *   - eni, azv, gke: the pod veths of the AWS VPC CNI (EKS), Azure CNI (AKS)
 *     and GKE's kubenet;
 *   - lxc, cilium_: Cilium's pod veths and its own devices (GKE Dataplane V2
 *     too), and LXC's containers;
 *   - genev_sys, ovs-, ovn-: Geneve tunnels, Open vSwitch and OVN-Kubernetes;
 *   - kube-ipvs, kube-bridge, weave: kube-proxy's IPVS device, kube-router's
 *     bridge, Weave Net's;
 *   - virbr, vnet, tap: libvirt's bridges and the taps of its and KVM's VMs.
 *
 * The InfrastructureAgent leaves out the same interfaces
 * (agents/InfrastructureAgent/utils/network.go), and so does the Kubernetes
 * agent's node collector (templates/configmap-daemonset.yaml); the tests
 * hold all three to this list.
 */
const VIRTUAL_INTERFACE_NAMES: ReadonlyArray<string> = [
  "lo[0-9]*",
  "cbr0",
  "[0-9a-f]{15}",
];

const VIRTUAL_INTERFACE_PREFIXES: ReadonlyArray<string> = [
  "veth",
  "docker",
  "br-",
  "podman",
  "cni",
  "cali",
  "tunl",
  "vxlan",
  "flannel",
  "eni",
  "azv",
  "gke",
  "lxc",
  "cilium_",
  "genev_sys",
  "ovs-",
  "ovn-",
  "kube-ipvs",
  "kube-bridge",
  "weave",
  "virbr",
  "vnet",
  "tap",
];

// The network scraper's `exclude.interfaces`, as regular expressions (RE2, as Go reads them).
export const HOST_COLLECTOR_EXCLUDED_INTERFACES: ReadonlyArray<string> = [
  `^(${VIRTUAL_INTERFACE_NAMES.join("|")})$`,
  `^(${VIRTUAL_INTERFACE_PREFIXES.join("|")})`,
];

/*
 * The network scraper's exclusion as every host collector config OneUptime
 * writes or hands out carries it, indented to sit under `network:` in
 * `scrapers:`.
 */
export const HOST_COLLECTOR_NETWORK_EXCLUSION: string = `        # Leave out loopback and the interfaces of containers, pods and VMs:
        # one each, renamed when it restarts, carrying traffic the host's own
        # interfaces count again.
        exclude:
          interfaces:
${HOST_COLLECTOR_EXCLUDED_INTERFACES.map((pattern: string): string => {
  return `            - "${pattern}"`;
}).join("\n")}
          match_type: regexp`;

/*
 * The disks the disk scraper leaves out: loop devices (on Ubuntu, one for
 * each snap package, 5 to 20 a host), RAM disks and zram, swap compressed in
 * memory. None is a disk; each would be 11 data points a scrape.
 */
export const HOST_COLLECTOR_EXCLUDED_DISK_DEVICES: ReadonlyArray<string> = [
  "^(loop|ram|zram)[0-9]+$",
];

/*
 * The disk scraper's exclusion as every host collector config OneUptime
 * writes or hands out carries it, indented to sit under `disk:` in
 * `scrapers:`.
 */
export const HOST_COLLECTOR_DISK_EXCLUSION: string = `        # Leave out loop devices (a snap package each), RAM disks and zram:
        # none of them is a disk.
        exclude:
          devices: [${HOST_COLLECTOR_EXCLUDED_DISK_DEVICES.map(
            (pattern: string): string => {
              return `"${pattern}"`;
            },
          ).join(", ")}]
          match_type: regexp`;

/*
 * WHAT IS SENT OF EACH PROCESS (#12447), as every host collector config
 * OneUptime writes or hands out sets it, indented to sit under `process:` in
 * `scrapers:` (the Hosts guide's config.yaml and the docs' configs too).
 *
 * Each process is a resource of its own, and each of its readings is a row
 * that carries the resource's attributes. The Processes list and a process's
 * page read its CPU as a share of every core (process.cpu.utilization, off
 * unless turned on), its resident and virtual memory and its disk I/O, and
 * the process's pid, executable name, command and owner. Nothing reads:
 *   - process.cpu.time, the same CPU in seconds: three readings a process on
 *     Linux, two elsewhere;
 *   - process.memory.utilization, its share of the host's memory, which the
 *     list works out from resident memory instead (Windows sends the share
 *     in percent, Linux as a fraction). It is off unless turned on, as the
 *     default used to;
 *   - process.command_line, the whole command line (often kilobytes for a
 *     JVM or Node process), and process.executable.path, on every row.
 * They were four of a Linux process's nine readings a scrape, and most of
 * the bytes of each one.
 */
export const HOST_COLLECTOR_PROCESS_SERIES: string = `        metrics:
          process.cpu.utilization:
            enabled: true
          # OneUptime reads the share above, not the seconds.
          process.cpu.time:
            enabled: false
        # Every reading of a process would carry them; OneUptime shows its
        # name and command.
        resource_attributes:
          process.command_line:
            enabled: false
          process.executable.path:
            enabled: false`;

/*
 * The receivers every system shares: CPU, memory, disks, network, processes,
 * and how long the host has been up.
 */
const HOST_METRICS_RECEIVER: string = `  host_metrics:
    collection_interval: 30s
    scrapers:
      cpu:
        metrics:
          system.cpu.utilization:
            enabled: true
          system.cpu.logical.count:
            enabled: true
      memory:
        metrics:
          system.memory.utilization:
            enabled: true
      disk:
${HOST_COLLECTOR_DISK_EXCLUSION}
      filesystem:
${HOST_COLLECTOR_FILESYSTEM_EXCLUSION}
        metrics:
          system.filesystem.utilization:
            enabled: true
      load:
      network:
${HOST_COLLECTOR_NETWORK_EXCLUSION}
      paging:
      # How long the host has been up (system.uptime): when it last started.
      system:
      processes:
      process:
        mute_process_name_error: true
        mute_process_exe_error: true
        mute_process_io_error: true
        mute_process_user_error: true
${HOST_COLLECTOR_PROCESS_SERIES}`;

/*
 * The journal, as the host's Logs and its Systemd Units pages read it
 * (#9748). journalctl hands each entry over as a map of its fields, which
 * arrived whole: every row of the Logs page was JSON, no row said which
 * unit wrote it, and a failed unit's page could not say why it failed.
 * Each entry is now its message, at its level (PRIORITY), with:
 *
 *   - systemd.unit.name: the unit the line is about, the name the systemd
 *     receiver gives the unit's state - the unit that wrote it, or, for
 *     what systemd itself (PID 1) says about a unit (it started, a process
 *     exited, it failed), that unit (UNIT), as `journalctl -u` reads them;
 *   - systemd.unit.result, systemd.unit.exit_code, systemd.unit.exit_status:
 *     why a unit failed, as systemd says it - only on PID 1's own lines,
 *     whose fields no other process can write (UNIT_RESULT, EXIT_CODE,
 *     EXIT_STATUS: "Failed with result 'exit-code'", "Main process exited,
 *     code=exited, status=1/FAILURE");
 *   - syslog.identifier and process.pid: who wrote it.
 *
 * The rest of an entry - the process's command line, its user and group,
 * its capabilities, the cursor - stays on the host (retain), and a line
 * past journalctl's 4096 bytes stays out, as it always has (no `all`).
 */
export const JOURNALD_SYSTEMD_UNIT_ATTRIBUTE: string = "systemd.unit.name";
export const JOURNALD_SYSTEMD_RESULT_ATTRIBUTE: string = "systemd.unit.result";
export const JOURNALD_SYSTEMD_EXIT_CODE_ATTRIBUTE: string =
  "systemd.unit.exit_code";
export const JOURNALD_SYSTEMD_EXIT_STATUS_ATTRIBUTE: string =
  "systemd.unit.exit_status";

export const JOURNALD_RECEIVER: string = `  # The systemd journal: every unit's logs, info and above. Each line is sent
  # as its message, at its level, with the unit it is about and - for a unit
  # that failed - systemd's own result and exit status, which the Systemd
  # Units page reads why it failed from. The rest of an entry (its command
  # line, user and group ids, cursor) stays on this host.
  journald:
    priority: info
    # A line holding a control character arrives as text, not as numbers.
    convert_message_bytes: true
    operators:
      # What systemd itself says about a unit comes from PID 1, naming it in UNIT.
      - type: move
        if: 'body._PID == "1" and body.UNIT != nil'
        from: body.UNIT
        to: attributes["${JOURNALD_SYSTEMD_UNIT_ATTRIBUTE}"]
      - type: move
        if: 'attributes["${JOURNALD_SYSTEMD_UNIT_ATTRIBUTE}"] == nil and body._SYSTEMD_UNIT != nil'
        from: body._SYSTEMD_UNIT
        to: attributes["${JOURNALD_SYSTEMD_UNIT_ATTRIBUTE}"]
      # Why a unit failed, in systemd's words: its result and how its process ended.
      - type: move
        if: 'body._PID == "1" and body.UNIT_RESULT != nil'
        from: body.UNIT_RESULT
        to: attributes["${JOURNALD_SYSTEMD_RESULT_ATTRIBUTE}"]
      - type: move
        if: 'body._PID == "1" and body.EXIT_CODE != nil'
        from: body.EXIT_CODE
        to: attributes["${JOURNALD_SYSTEMD_EXIT_CODE_ATTRIBUTE}"]
      - type: move
        if: 'body._PID == "1" and body.EXIT_STATUS != nil'
        from: body.EXIT_STATUS
        to: attributes["${JOURNALD_SYSTEMD_EXIT_STATUS_ATTRIBUTE}"]
      - type: move
        if: 'body.SYSLOG_IDENTIFIER != nil'
        from: body.SYSLOG_IDENTIFIER
        to: attributes["syslog.identifier"]
      - type: move
        if: 'body._PID != nil'
        from: body._PID
        to: attributes["process.pid"]
      # The journal's priority as the line's severity: syslog's levels.
      - type: severity_parser
        if: 'body.PRIORITY != nil'
        parse_from: body.PRIORITY
        preset: none
        overwrite_text: true
        mapping:
          fatal: "0"
          error3: "1"
          error2: "2"
          error: "3"
          warn: "4"
          info2: "5"
          info: "6"
          debug: "7"
      # Nothing else of the entry leaves the host: the message is the line.
      - type: retain
        fields:
          - body.MESSAGE
      - type: move
        from: body.MESSAGE
        to: body
        on_error: send_quiet`;

const SYSTEMD_RECEIVER: string = `  # The Systemd Units page: the state of every service.
  systemd:
    collection_interval: 30s
    units: ["*.service"]
    metrics:
      systemd.service.cpu.time:
        enabled: false`;

/*
 * On a cloud VM, which cloud, account, Region and instance the host is
 * (#11013): the EC2, Compute Engine and Azure resource detectors stamp
 * cloud.provider, cloud.account.id and cloud.region, and set host.id to the
 * cloud's own instance ID - the ID the semantic conventions ask a cloud
 * host's host.id to be. That is what links the host to the VM its cloud
 * connection lists (Types/Cloud/CloudHostLink), so each page links to the
 * other and right-sizing reads the VM's memory from the host.
 *
 * A step of its own after the host's identity, so the system detector's
 * work is never held up by it, and it overrides only what it finds: the
 * host's name stays the one the system detector stamps (host.name is off
 * in each cloud detector), so no host gets a second page. Off a cloud each
 * detector finds no metadata and stamps nothing. None reads the cloud's
 * tags or labels, which would need the host's cloud credentials.
 */
export const HOST_COLLECTOR_CLOUD_DETECTION_PROCESSOR: string =
  "resource_detection/cloud";

export function getHostCollectorCloudDetection(
  processorId: string = HOST_COLLECTOR_CLOUD_DETECTION_PROCESSOR,
): string {
  return `  # On a cloud VM, stamps which cloud, account, Region and instance this
  # host is, so the VM's page and this host's link to each other. Keeps the
  # host's name; off a cloud it finds nothing and changes nothing.
  ${processorId}:
    detectors: [ec2, gcp, azure]
    ec2:
      resource_attributes:
        host.name:
          enabled: false
    gcp:
      resource_attributes:
        host.name:
          enabled: false
    azure:
      resource_attributes:
        host.name:
          enabled: false`;
}

const HOST_COLLECTOR_CLOUD_DETECTION: string = getHostCollectorCloudDetection();

/*
 * HOW MUCH MEMORY THE COLLECTOR MAY HOLD (#12446).
 *
 * While OneUptime cannot be reached, or answers slowly, the collector keeps
 * what it has not sent in memory. Left at the collector's defaults it held
 * up to 1,000 requests per pipeline and retried each for five minutes, with
 * nothing to stop it: a busy host's journal alone grew it by hundreds of
 * megabytes during an outage, on the host it was there to watch. So:
 *
 *   - the exporter holds at most 32 MiB of requests per signal (metrics,
 *     logs), counted in bytes, so the bound is the same however many lines
 *     a request carries; sends over 4 connections rather than 10; and gives
 *     a request up after two minutes of retries rather than five;
 *   - memory_limiter, first in every pipeline, refuses new data while the
 *     collector's heap is above limit_mib - spike_limit_mib, and makes the
 *     garbage collector run when it reaches limit_mib. What it refuses is
 *     lost, as anything is once a queue is full; the host stays healthy.
 *
 * Both are far above what the default holds on a busy host (its heap stays
 * under 100 MiB), so they act only while OneUptime is away. With OneUptime
 * down for 15 minutes and 2,500 log lines a second, the collector held
 * about 220 MiB, against 750 MiB before. The installers' memory ceiling for
 * the whole service (HostCollectorInstallers.test.ts) sits well above this.
 */
export const HOST_COLLECTOR_MEMORY_LIMIT_MIB: number = 256;
export const HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB: number = 64;
export const HOST_COLLECTOR_SENDING_QUEUE_MIB: number = 32;

/*
 * The memory limiter as the default's processors write it, two spaces in.
 * A Collector Config without one is offered it as written here
 * (HostCollectorMemoryBounds, #12486), and the Hosts guide's config.yaml
 * writes it too (#12487).
 */
export const HOST_COLLECTOR_MEMORY_LIMITER: string = `  # Refuses new data while the collector's memory is near its limit, so an
  # unreachable OneUptime costs this host a bounded amount of memory. Keep
  # it first in every pipeline.
  memory_limiter:
    check_interval: 1s
    limit_mib: ${HOST_COLLECTOR_MEMORY_LIMIT_MIB}
    spike_limit_mib: ${HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB}`;

/*
 * How the default's exporter bounds what it holds while OneUptime cannot
 * be reached, as written under the exporter, four spaces in. A Collector
 * Config whose exporter queues without a bound is offered it as written
 * here (HostCollectorMemoryBounds, #12486), and the Hosts guide's
 * config.yaml writes it too (#12487).
 */
export const HOST_COLLECTOR_EXPORTER_BOUNDS: string = `    # While OneUptime cannot be reached, retry each request for up to two
    # minutes and hold at most ${HOST_COLLECTOR_SENDING_QUEUE_MIB} MiB of them per signal: what arrives
    # while that is full is dropped, rather than kept in this host's memory.
    retry_on_failure:
      enabled: true
      initial_interval: 5s
      max_interval: 30s
      max_elapsed_time: 120s
    sending_queue:
      enabled: true
      num_consumers: 4
      sizer: bytes
      queue_size: ${HOST_COLLECTOR_SENDING_QUEUE_MIB * 1024 * 1024}`;

/*
 * The batch waits up to 5 seconds to fill a request (#12446). At the
 * processor's own 200 ms, a host with a busy journal sent five requests a
 * second, each one OneUptime had to take in; now it sends one every few
 * seconds, and a line still reaches the host's Logs within seconds. There
 * is deliberately no send_batch_max_size: it would split a scrape across
 * requests, and OneUptime reads a host's readings - its fullest disk, its
 * failed systemd units - from each request whole (HostReadingsScan), so
 * half a scrape would overwrite them with half the answer. The Hosts
 * guide's config.yaml batches the same way (#12487).
 */
export const HOST_COLLECTOR_BATCH: string = `  # Sends what has arrived every 5 seconds, or as soon as 1,024 readings or
  # lines wait. No maximum: a scrape is never split across requests.
  batch:
    timeout: 5s
    send_batch_size: 1024`;

/*
 * Stamps host.name, host.id and os.type on everything the host sends: that
 * is how OneUptime files the telemetry under the host, so every config keeps
 * it.
 */
const PROCESSORS: string = `processors:
${HOST_COLLECTOR_MEMORY_LIMITER}
  # Stamps host.name, host.id and os.type: this is how OneUptime files the
  # telemetry under this host. Keep it in every pipeline.
  resource_detection:
    detectors: [system, env]
    system:
      hostname_sources: [os]
      resource_attributes:
        host.name:
          enabled: true
        host.id:
          enabled: true
        host.arch:
          enabled: true
        host.ip:
          enabled: true
        host.mac:
          enabled: true
        os.type:
          enabled: true
        os.description:
          enabled: true
        os.version:
          enabled: true
${HOST_COLLECTOR_CLOUD_DETECTION}
${HOST_COLLECTOR_BATCH}`;

/*
 * Every pipeline's processors: the memory limit first, so it refuses data
 * before any work is spent on it, then the host's identity, then its
 * cloud's, then the batch.
 */
export const HOST_COLLECTOR_PIPELINE_PROCESSORS: ReadonlyArray<string> = [
  "memory_limiter",
  "resource_detection",
  HOST_COLLECTOR_CLOUD_DETECTION_PROCESSOR,
  "batch",
];

const PIPELINE_PROCESSORS: string = `[${HOST_COLLECTOR_PIPELINE_PROCESSORS.join(", ")}]`;

const EXPORTERS: string = `exporters:
  # Sends to the OneUptime this host was installed with, with its key.
  otlp_http/oneuptime:
    endpoint: ${HOST_COLLECTOR_EXPORTER_ENDPOINT}
    headers:
      x-oneuptime-token: ${HOST_COLLECTOR_INGESTION_KEY_REFERENCE}
${HOST_COLLECTOR_EXPORTER_BOUNDS}`;

function getLinuxDefaultConfig(features: HostCollectorHostFeatures): string {
  const receivers: Array<string> = [HOST_METRICS_RECEIVER];
  const metricsReceivers: Array<string> = ["host_metrics"];

  if (features.journald) {
    receivers.push(JOURNALD_RECEIVER);
  }

  if (features.systemd) {
    receivers.push(SYSTEMD_RECEIVER);
    metricsReceivers.push("systemd");
  }

  const logsPipeline: string = features.journald
    ? `
    logs:
      receivers: [journald]
      processors: ${PIPELINE_PROCESSORS}
      exporters: [otlp_http/oneuptime]`
    : "";

  return `# OneUptime's default config for Linux hosts.
receivers:
${receivers.join("\n\n")}

${PROCESSORS}

${EXPORTERS}

service:
  pipelines:
    metrics:
      receivers: [${metricsReceivers.join(", ")}]
      processors: ${PIPELINE_PROCESSORS}
      exporters: [otlp_http/oneuptime]${logsPipeline}
`;
}

/*
 * The event logs of the security tools a Windows host may have - Sysmon,
 * Microsoft Defender and PowerShell - which Security Events reads for
 * what an attack leaves (ou-security's log_parsers::windows).
 * A host without one runs all the same: ignore_channel_errors keeps the
 * collector going and logs a warning, where a channel that does not exist
 * would otherwise stop it and send nothing at all.
 */
const WINDOWS_SECURITY_TOOL_CHANNELS: ReadonlyArray<{
  receiver: string;
  channel: string;
}> = [
  {
    receiver: "windows_event_log/sysmon",
    channel: "Microsoft-Windows-Sysmon/Operational",
  },
  {
    receiver: "windows_event_log/defender",
    channel: "Microsoft-Windows-Windows Defender/Operational",
  },
  {
    receiver: "windows_event_log/powershell",
    channel: "Microsoft-Windows-PowerShell/Operational",
  },
];

const WINDOWS_SECURITY_TOOL_RECEIVERS: string = `  # Sysmon, Microsoft Defender and PowerShell, where the host has them: a
  # host without one keeps running, and the collector logs a warning.
${WINDOWS_SECURITY_TOOL_CHANNELS.map(
  (tool: { receiver: string; channel: string }): string => {
    return `  ${tool.receiver}:
    channel: ${tool.channel}
    start_at: end
    ignore_channel_errors: true`;
  },
).join("\n\n")}`;

/*
 * WHAT THE DEFAULT READS OF THE SECURITY LOG (#12454): the events Security
 * Events reads (ou-security's log_parsers::windows), and no others. On a
 * domain controller, a file server or a Remote Desktop host the Security log
 * is tens to hundreds of events a second, most of them ones nothing in
 * OneUptime reads: network and service logons (4624's logon types 3 and 5),
 * logoffs (4634), special privileges (4672), Kerberos tickets (4768, 4769),
 * object access (4656, 4658, 4663, 5145) and the Windows Filtering
 * Platform's connections (5156, 5158). The collector rendered each one on
 * the host, and OneUptime stored it as a log.
 *
 * The server's tests hold the ids equal to the ones its reader knows
 * (ou-ingest's windows_security_log), so an event the reader learns to read
 * fails them until the query asks for it too.
 *
 * Windows refuses an expression past a certain complexity
 * (ERROR_EVT_FILTER_TOO_COMPLEX), so the ids are asked for a few to a
 * Select, as Event Viewer writes them. A query Windows refused would stop
 * the receiver, and the supervisor would go back to the host's last config
 * that worked.
 *
 * The receiver takes a channel or a query, never both: a Collector Config
 * that wants the whole Security log puts `channel: Security` in place of
 * the query.
 */
const SECURITY_AUDITING_PROVIDER: string =
  "Microsoft-Windows-Security-Auditing";

// A successful sign-in, asked for with the logon types it was made with.
const SIGN_IN_SUCCESS_EVENT_ID: number = 4624;

/*
 * Of the successful sign-ins, the logon types Security Events keeps, the
 * ones a person made: interactive, network cleartext, new credentials,
 * remote interactive (Remote Desktop) and the cached ones. Network (3),
 * batch (4), service (5) and unlock (7) logons stay on the host.
 */
const SIGN_IN_LOGON_TYPES: ReadonlyArray<number> = [2, 8, 9, 10, 11, 12, 13];

// Of the Security log, the events Security Events reads whatever they hold, by the provider that writes them.
const SECURITY_LOG_EVENT_IDS: ReadonlyArray<{
  provider: string;
  eventIds: ReadonlyArray<number>;
}> = [
  {
    provider: SECURITY_AUDITING_PROVIDER,
    eventIds: [
      4625, // A sign-in failed.
      4647, // A person signed out.
      4648, // A sign-in with explicit credentials.
      4688, // A process started.
      4697, // A service installed.
      4698, // A scheduled task created,
      4699, // deleted,
      4700, // enabled,
      4701, // disabled,
      4702, // or changed.
      4706, // A trust to another domain added,
      4707, // removed,
      4716, // or changed.
      4719, // The audit policy changed.
      4720, // An account created,
      4722, // enabled,
      4723, // its password changed,
      4724, // or reset,
      4725, // disabled,
      4726, // or deleted.
      4728, // A member added to a global security group,
      4729, // or removed from one.
      4732, // A member added to a local security group,
      4733, // or removed from one.
      4739, // The password or lockout policy changed.
      4740, // An account locked out.
      4756, // A member added to a universal security group,
      4757, // or removed from one.
      4767, // An account unlocked.
      4771, // A Kerberos pre-authentication failed.
      4781, // An account renamed.
    ],
  },
  /*
   * The Security log cleared. The parser's other cleared log, 104 (the
   * System log), is written to the System log, which the default reads
   * whole.
   */
  { provider: "Microsoft-Windows-Eventlog", eventIds: [1102] },
];

/*
 * What a domain controller writes all day and Security Events reads seldom
 * (#14351), asked for by what the event holds: a use of the directory (4662)
 * that copies the domain, a service ticket (4769) in RC4, whose password can
 * be cracked from it, and a change in the directory (5136, 5137, 5141) of a
 * group policy or of what policies are linked to.
 */
const DIRECTORY_SELECTS: ReadonlyArray<string> = [
  `*[System[Provider[@Name='${SECURITY_AUDITING_PROVIDER}'] and EventID=4662] and EventData[Data[@Name='AccessMask']='0x100' and Data[@Name='ObjectType']='%{19195a5b-6da0-11d0-afd3-00c04fd930c9}']]`,
  `*[System[Provider[@Name='${SECURITY_AUDITING_PROVIDER}'] and EventID=4769] and EventData[Data[@Name='TicketEncryptionType']='0x17']]`,
  `*[System[Provider[@Name='${SECURITY_AUDITING_PROVIDER}'] and (EventID=5136 or EventID=5137 or EventID=5141)] and EventData[Data[@Name='ObjectClass']='groupPolicyContainer' or Data[@Name='AttributeLDAPDisplayName']='gPLink']]`,
];

// The most event ids one Select asks for, and the most logon types: 9 or 10 comparisons each.
const EVENT_IDS_PER_SELECT: number = 8;
const LOGON_TYPES_PER_SELECT: number = 4;

// Some values, a few at a time, each few as one alternative of a Select.
function fewAtATime(
  values: ReadonlyArray<number>,
  size: number,
  alternative: (value: number) => string,
): Array<string> {
  const groups: Array<string> = [];

  for (let start: number = 0; start < values.length; start += size) {
    groups.push(
      values
        .slice(start, start + size)
        .map(alternative)
        .join(" or "),
    );
  }

  return groups;
}

function getSecurityLogSelects(): Array<string> {
  const selects: Array<string> = fewAtATime(
    SIGN_IN_LOGON_TYPES,
    LOGON_TYPES_PER_SELECT,
    (logonType: number): string => {
      return `Data[@Name='LogonType']='${logonType}'`;
    },
  ).map((someLogonTypes: string): string => {
    return `*[System[Provider[@Name='${SECURITY_AUDITING_PROVIDER}'] and EventID=${SIGN_IN_SUCCESS_EVENT_ID}] and EventData[${someLogonTypes}]]`;
  });

  for (const { provider, eventIds } of SECURITY_LOG_EVENT_IDS) {
    for (const someIds of fewAtATime(
      eventIds,
      EVENT_IDS_PER_SELECT,
      (eventId: number): string => {
        return `EventID=${eventId}`;
      },
    )) {
      selects.push(`*[System[Provider[@Name='${provider}'] and (${someIds})]]`);
    }
  }

  return [...selects, ...DIRECTORY_SELECTS];
}

// The Security log's query, as the windows_event_log receiver takes it (a structured XML query).
export const WINDOWS_SECURITY_LOG_QUERY: string = [
  "<QueryList>",
  '  <Query Id="0" Path="Security">',
  ...getSecurityLogSelects().map((select: string): string => {
    return `    <Select Path="Security">${select}</Select>`;
  }),
  "  </Query>",
  "</QueryList>",
].join("\n");

/*
 * The Security log's receiver as every Windows config OneUptime writes or
 * hands out carries it, below its own `windows_event_log/security:` line
 * (or `windowseventlog/security:`, the manual guide's name for it).
 *
 * The filter drops what its expression says yes to: what the query, which
 * knows no part of a text, had to let through. Domain controllers copy the
 * domain from each other, with an event for each right they use, and hand
 * out tickets for computers, whose passwords nobody cracks: the names of
 * both end in $. Microsoft Entra Connect makes itself an account to copy
 * the domain with, MSOL_ and more.
 */
export const WINDOWS_SECURITY_LOG_RECEIVER_SETTINGS: string = `    # Not the whole Security log: only the events Security Events reads.
    # To read every event, put "channel: Security" in place of the query
    # and the operators: the receiver takes a channel or a query, never both.
    query: |
${WINDOWS_SECURITY_LOG_QUERY.split("\n")
  .map((line: string): string => {
    return `      ${line}`;
  })
  .join("\n")}
    start_at: end
    # Copies of the domain by domain controllers and by Microsoft Entra
    # Connect, and tickets for computers, stay on the host.
    operators:
      - type: filter
        expr: >-
          body.event_id.id == 4662
          and (not ((body.event_data?.Properties ?? "") contains "1131f6ad-9c07-11d1-f79f-00c04fc2dcd2")
          or (body.event_data?.SubjectUserName ?? "") matches "^MSOL_|[$]$")
          or body.event_id.id == 4769
          and (body.event_data?.ServiceName ?? "") matches "^krbtgt|[$]$"`;

/*
 * What a domain controller writes when something is wrong with the directory
 * (#14353): the logs of the directory itself, of DFS Replication, which
 * copies the group policies from one controller to the next, and of the DNS
 * server. A receiver for each: one query over all three reads none of them
 * on a host that lacks one. Their errors and warnings only, as each log
 * tells everything it does as well.
 *
 * People read these lines, and no parser does, so a line is the event's
 * message, as a line of the journal is on Linux. The message is in the
 * language of the host: which event it is, and of which log, each line says
 * in attributes, by the names Winlogbeat has for them.
 */
export const WINDOWS_DIRECTORY_CHANNELS: ReadonlyArray<{
  receiver: string;
  channel: string;
}> = [
  {
    receiver: "windows_event_log/directory_service",
    channel: "Directory Service",
  },
  {
    receiver: "windows_event_log/dfs_replication",
    channel: "DFS Replication",
  },
  { receiver: "windows_event_log/dns_server", channel: "DNS Server" },
];

export const WINDOWS_EVENT_CHANNEL_ATTRIBUTE: string = "winlog.channel";
export const WINDOWS_EVENT_ID_ATTRIBUTE: string = "winlog.event_id";

const WINDOWS_DIRECTORY_LOG_RECEIVERS: string = `  # The errors and warnings of the directory, of the replication of its
  # policies and of the DNS server, where the host has them: a domain
  # controller has all three. Each line is sent as its message, with its log
  # in winlog.channel and its event in winlog.event_id.
${WINDOWS_DIRECTORY_CHANNELS.map(
  (log: { receiver: string; channel: string }): string => {
    return `  ${log.receiver}:
    query: |
      <QueryList>
        <Query Id="0" Path="${log.channel}">
          <Select Path="${log.channel}">*[System[(Level=1 or Level=2 or Level=3)]]</Select>
        </Query>
      </QueryList>
    start_at: end
    ignore_channel_errors: true
    attributes:
      ${WINDOWS_EVENT_CHANNEL_ATTRIBUTE}: ${log.channel}
      ${WINDOWS_EVENT_ID_ATTRIBUTE}: EXPR(string(body.event_id.id))
    operators:
      - type: move
        if: 'body.message != nil and body.message != ""'
        from: body.message
        to: body`;
  },
).join("\n\n")}`;

/*
 * The numbers of a domain controller's directory, by the names OpenTelemetry
 * gives them. Its receiver for them (active_directory_ds) stops the whole
 * collector on a host that is no domain controller; this one reads the same
 * counters and logs a warning there. Windows takes the English names of the
 * counters in every language.
 */
export const WINDOWS_DIRECTORY_COUNTERS: ReadonlyArray<{
  counter: string;
  metric: string;
  unit: string;
  description: string;
}> = [
  {
    counter: "LDAP Client Sessions",
    metric: "active_directory.ds.ldap.client.session.count",
    unit: "{sessions}",
    description: "The number of connected LDAP client sessions.",
  },
  {
    counter: "LDAP Successful Binds/sec",
    metric: "active_directory.ds.ldap.bind.rate",
    unit: "{binds}/s",
    description: "The number of successful LDAP binds per second.",
  },
  {
    counter: "LDAP Bind Time",
    metric: "active_directory.ds.ldap.bind.last_successful.time",
    unit: "ms",
    description: "The time the last successful LDAP bind took.",
  },
  {
    counter: "LDAP Searches/sec",
    metric: "active_directory.ds.ldap.search.rate",
    unit: "{searches}/s",
    description: "The number of LDAP searches per second.",
  },
  {
    counter: "DRA Pending Replication Operations",
    metric: "active_directory.ds.replication.operation.pending",
    unit: "{operations}",
    description: "The number of replication operations that wait.",
  },
];

const WINDOWS_DIRECTORY_COUNTERS_RECEIVER: string = `  # The directory's own numbers, on a domain controller. Any other host has no
  # such counters: it keeps running, and the collector logs a warning.
  windows_perf_counters/active_directory:
    collection_interval: 30s
    metrics:
${WINDOWS_DIRECTORY_COUNTERS.map(
  (each: { metric: string; unit: string; description: string }): string => {
    return `      ${each.metric}:
        description: ${each.description}
        unit: "${each.unit}"
        gauge:`;
  },
).join("\n")}
    perfcounters:
      - object: DirectoryServices
        instances: [NTDS]
        counters:
${WINDOWS_DIRECTORY_COUNTERS.map(
  (each: { counter: string; metric: string }): string => {
    return `          - name: ${each.counter}
            metric: ${each.metric}`;
  },
).join("\n")}`;

const WINDOWS_DEFAULT_CONFIG: string = `# OneUptime's default config for Windows hosts.
receivers:
${HOST_METRICS_RECEIVER}

  windows_event_log/system:
    channel: System
    start_at: end

  windows_event_log/application:
    channel: Application
    start_at: end

  windows_event_log/security:
${WINDOWS_SECURITY_LOG_RECEIVER_SETTINGS}

${WINDOWS_SECURITY_TOOL_RECEIVERS}

${WINDOWS_DIRECTORY_LOG_RECEIVERS}

  # The Services page: the state of every Windows service.
  windows_service:
    collection_interval: 30s

${WINDOWS_DIRECTORY_COUNTERS_RECEIVER}

${PROCESSORS}

${EXPORTERS}

service:
  pipelines:
    metrics:
      receivers:
        - host_metrics
        - windows_service
        - windows_perf_counters/active_directory
      processors: ${PIPELINE_PROCESSORS}
      exporters: [otlp_http/oneuptime]
    logs:
      receivers:
        - windows_event_log/system
        - windows_event_log/application
        - windows_event_log/security
${[...WINDOWS_SECURITY_TOOL_CHANNELS, ...WINDOWS_DIRECTORY_CHANNELS]
  .map((log: { receiver: string; channel: string }): string => {
    return `        - ${log.receiver}`;
  })
  .join("\n")}
      processors: ${PIPELINE_PROCESSORS}
      exporters: [otlp_http/oneuptime]
`;

const MACOS_DEFAULT_CONFIG: string = `# OneUptime's default config for macOS hosts.
receivers:
${HOST_METRICS_RECEIVER}

  file_log/system:
    include:
      - /var/log/install.log
      - /var/log/wifi.log
    start_at: end

${PROCESSORS}

${EXPORTERS}

service:
  pipelines:
    metrics:
      receivers: [host_metrics]
      processors: ${PIPELINE_PROCESSORS}
      exporters: [otlp_http/oneuptime]
    logs:
      receivers: [file_log/system]
      processors: ${PIPELINE_PROCESSORS}
      exporters: [otlp_http/oneuptime]
`;

/*
 * A config for any system can only read what every system has: host
 * metrics. It is what a Collector Config for "any system" starts from, and
 * what a host whose system is not known yet runs.
 */
const ANY_SYSTEM_DEFAULT_CONFIG: string = `# A config for hosts on any system: host metrics only.
receivers:
${HOST_METRICS_RECEIVER}

${PROCESSORS}

${EXPORTERS}

service:
  pipelines:
    metrics:
      receivers: [host_metrics]
      processors: ${PIPELINE_PROCESSORS}
      exporters: [otlp_http/oneuptime]
`;

/*
 * OneUptime's default config for hosts of this system. On Linux it reads
 * what the host has (features; everything when left out, which is what a
 * new Collector Config for Linux starts from). A host whose system is not
 * known (it has not reported one, or it is not one the installers support)
 * gets the one every system can run.
 */
export function getHostCollectorDefaultConfig(
  osType: HostCollectorOsType | null | undefined,
  features: HostCollectorHostFeatures = ALL_HOST_FEATURES,
): string {
  switch (osType) {
    case HostCollectorOsType.Linux:
      return getLinuxDefaultConfig(features);
    case HostCollectorOsType.Windows:
      return WINDOWS_DEFAULT_CONFIG;
    case HostCollectorOsType.MacOS:
      return MACOS_DEFAULT_CONFIG;
    default:
      return ANY_SYSTEM_DEFAULT_CONFIG;
  }
}

/*
 * The features a host reported, as the installer writes them into the
 * supervisor's description ("true" or "false"), or null when it reported
 * neither (a supervisor OneUptime's installer did not set up).
 */
export function readHostCollectorHostFeatures(data: {
  journald: string | null | undefined;
  systemd: string | null | undefined;
}): HostCollectorHostFeatures | null {
  if (
    (data.journald === null || data.journald === undefined) &&
    (data.systemd === null || data.systemd === undefined)
  ) {
    return null;
  }

  return {
    journald: data.journald === "true",
    systemd: data.systemd === "true",
  };
}

// Features as a host stores them: "journald,systemd", "" for none.
export function hostCollectorHostFeaturesToText(
  features: HostCollectorHostFeatures,
): string {
  const names: Array<string> = [];
  if (features.journald) {
    names.push("journald");
  }
  if (features.systemd) {
    names.push("systemd");
  }
  return names.join(",");
}

export function hostCollectorHostFeaturesFromText(
  text: string | null | undefined,
): HostCollectorHostFeatures | null {
  if (text === null || text === undefined) {
    return null;
  }

  const names: Array<string> = text.split(",").map((name: string): string => {
    return name.trim();
  });

  return {
    journald: names.includes("journald"),
    systemd: names.includes("systemd"),
  };
}
