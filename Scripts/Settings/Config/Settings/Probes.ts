import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const ProbesSettings: SettingGroupDefinition = {
  id: "probes",
  title: "Probes and the Runner",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "GLOBAL_PROBE_1_NAME",
      type: SettingType.String,
      overridesPage: "/admin/settings/probes",
      readBy: [SettingReader.Probe],
      helm: "probes.one.name",
      template: {
        value: '"Probe-1"',
        comment: [
          "Global Probes",
          "This is in the format of GLOBAL_PROBE_NAME=ProbeName,ProbeDescription,ProbeKey",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_DESCRIPTION",
      type: SettingType.String,
      overridesPage: "/admin/settings/probes",
      readBy: [SettingReader.Probe, SettingReader.Scripts],
      helm: "probes.one.description",
      template: {
        value: '"Global probe to monitor oneuptime resources"',
      },
    },
    {
      name: "GLOBAL_PROBE_1_MONITORING_WORKERS",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe],
      helm: "probes.one.monitoringWorkers",
      template: {
        value: "5",
      },
    },
    {
      name: "GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe],
      helm: "probes.one.monitorFetchLimit",
      template: {
        value: "10",
      },
    },
    {
      name: "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe],
      helm: "probes.one.networkDevicePollConcurrency",
      template: {
        value: "",
        comment: [
          "How many network devices this probe polls at once. Empty uses the probe",
          "default (25). The probe asks for more as soon as it has room, so this, not",
          "a number a minute, sets how fast a device fleet can be polled. When the",
          "probe is behind on its network devices, OneUptime Health in the Admin",
          "Dashboard says so, and what to set this to.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_SNMP_GET_CHUNK_SIZE",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe],
      helm: "probes.one.snmpGetChunkSize",
      template: {
        value: "",
        comment: [
          "How many SNMP OIDs this probe asks for in one GET. Empty uses the probe",
          "default (20). Every configured OID used to go into a single UDP datagram, so",
          "a long health-OID list answered tooBig and the DEVICE was reported offline;",
          "lower this only for an agent with an unusually small maximum message size.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "What this probe listens for from your network devices: syslog (UDP and",
          "TCP), NetFlow, IPFIX and sFlow (UDP), and SNMP traps (UDP). probe-1 uses",
          "the server's own network, so these are the server's ports, open on every",
          "address: let only your devices reach them. Empty keeps the probe's",
          "default: on, on ports 5140, 2055, 4739, 6343 and 162. Set an _ENABLED to",
          "false to turn that receiver off, or move it to a free port when another",
          "program holds one; a flow port of 0 closes just that one. npm run doctor",
          "names the setting when a port is taken.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_ONEUPTIME_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "http://localhost",
      },
    },
    {
      name: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS",
      type: SettingType.Duration,
      readBy: [SettingReader.Probe],
      helm: "probes.one.syntheticMonitorScriptTimeoutInMs",
      template: {
        value: "60000",
      },
    },
    {
      name: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe, SettingReader.Scripts],
      helm: "probes.one.syntheticMonitorMaxConcurrency",
      template: {
        value: "",
        comment: [
          "How many synthetic checks this probe runs at once, and the most memory, in",
          "bytes, each check's browser may hold before the probe stops it. A browser",
          "usually takes 600 to 900 MiB. Empty: 4 and 1610612736 (1.5 GiB) - or, where",
          "browser-runner, the container they run in, has a memory limit, what fits",
          "it: it keeps 384 MiB for itself, a check may take the rest up to 1.5 GiB,",
          "and as many run at once as fit that way, up to 4. docker-compose.low-ram.yml",
          "gives browser-runner 1536m, so one at a time of up to 1152 MiB, whatever",
          "these say. On a server under 16 GB npm start gives it",
          "GLOBAL_PROBE_1_MEMORY_LIMIT only while both are empty.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe, SettingReader.Scripts],
      helm: "probes.one.syntheticMonitorMaxProcessTreeRssBytes",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_DISK_BYTES",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe],
      helm: "probes.one.syntheticMonitorMaxDiskBytes",
      template: {
        value: "268435456",
      },
    },
    {
      name: "GLOBAL_PROBE_1_SHM_SIZE",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      helm: "probes.one.syntheticMonitorSharedMemorySizeLimit",
      template: {
        value: "512m",
        comment: [
          "Size of /dev/shm for this probe's container and browser-runner's (Docker's",
          "default is 64MB). The synthetic runtime's browsers do not use it: Playwright",
          "starts Chromium with --disable-dev-shm-usage, so Chromium keeps its shared",
          "memory in the per-execution run directory under /tmp, and Firefox uses memfd.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS",
      type: SettingType.Duration,
      readBy: [SettingReader.Probe],
      helm: "probes.one.customCodeMonitorScriptTimeoutInMs",
      template: {
        value: "60000",
      },
    },
    {
      name: "GLOBAL_PROBE_1_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "3874",
      },
    },
    {
      name: "GLOBAL_PROBE_1_BROWSER_RUNNER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "4100",
        comment: [
          "The port browser-runner, which runs the browsers of this probe's synthetic",
          "monitors, listens on for the probe. It listens on 127.0.0.1 only. Change it",
          "when another program on this server has that port.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_HTTP_PROXY_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      helm: "probes.one.proxy.httpProxyUrl",
      template: {
        value: "",
        comment: [
          "(Optional) Configure HTTP and HTTPS proxy URLs independently. The legacy",
          "GLOBAL_PROBE_1_PROXY_URL remains a fallback for both protocols.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_HTTPS_PROXY_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      helm: "probes.one.proxy.httpsProxyUrl",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_NO_PROXY",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      helm: "probes.one.proxy.noProxy",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_PROXY_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      helm: ["probes.one.proxy.httpProxyUrl", "probes.one.proxy.httpsProxyUrl"],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      helm: "probes.one.holdResultsWhenOffline",
      template: {
        value: "",
        comment: [
          "Whether this probe holds the results of failed checks of public addresses",
          "while it has lost the internet access it had. Holding keeps those monitors'",
          "status instead of all reading down at once; checks of private addresses and",
          "Test Monitor runs are reported either way, and an air-gapped probe that",
          "never reached the internet reports every check. Empty uses the probe",
          "default (true). Set to false to report every failed check as it is.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      helm: "probes.one.internetAccessCheckEnabled",
      template: {
        value: "",
        comment: [
          "Whether this probe checks that it reaches the internet: as it starts, every",
          "ten minutes and after a failed check of a public address, it asks google.com",
          "and four other well-known sites. Empty uses the probe default (true). Set to",
          "false on a network that is kept off the internet: the probe then asks none",
          "of them, and reports every failed check as it is.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED",
      type: SettingType.Boolean,
      // On or off, not a certificate.
      isSecret: false,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      helm: "probes.one.certificateRevocationCheckEnabled",
      template: {
        value: "",
        comment: [
          "Whether this probe asks a certificate's issuer whether it has revoked the",
          "certificate, when a monitor checks an https address. Empty uses the probe",
          "default (true). Set to false where the probe reaches no issuer, as on a",
          "network that is kept off the internet: each one it cannot reach costs a",
          "check a few seconds. Leave it on for an authority of your own inside that",
          "network, which does answer.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_1_SEND_RECENT_LOGS",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      helm: "probes.one.sendRecentLogs",
      template: {
        value: "",
        comment: [
          "Whether this probe sends its recent warnings, errors, connection failures",
          "and startup settings with its check-ins, for the Admin Dashboard to show.",
          "Empty uses the probe default (true). Set to false to keep them in the",
          "probe's own log.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_NAME",
      type: SettingType.String,
      overridesPage: "/admin/settings/probes",
      readBy: [SettingReader.Probe],
      template: {
        value: '"Probe-2"',
        isNewBlock: true,
        comment: [
          "A second global probe. The stock docker-compose.yml does not run it.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_DESCRIPTION",
      type: SettingType.String,
      overridesPage: "/admin/settings/probes",
      readBy: [SettingReader.Probe],
      template: {
        value: '"Global probe to monitor oneuptime resources"',
      },
    },
    {
      name: "GLOBAL_PROBE_2_MONITORING_WORKERS",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "5",
      },
    },
    {
      name: "GLOBAL_PROBE_2_MONITOR_FETCH_LIMIT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "10",
      },
    },
    {
      name: "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "How many network devices this probe polls at once. Empty uses the probe",
          "default (25). The probe asks for more as soon as it has room, so this, not",
          "a number a minute, sets how fast a device fleet can be polled. When the",
          "probe is behind on its network devices, OneUptime Health in the Admin",
          "Dashboard says so, and what to set this to.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_SNMP_GET_CHUNK_SIZE",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "How many SNMP OIDs this probe asks for in one GET. Empty uses the probe",
          "default (20). Every configured OID used to go into a single UDP datagram, so",
          "a long health-OID list answered tooBig and the DEVICE was reported offline;",
          "lower this only for an agent with an unusually small maximum message size.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_SYSLOG_RECEIVER_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "false",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "probe-2's receivers, as probe-1's above. It shares the server's network",
          "with probe-1, so they are off until you set an _ENABLED to true; give that",
          "receiver ports probe-1 does not use, or the two fight over them.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_SYSLOG_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_NETFLOW_RECEIVER_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "false",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_NETFLOW_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_IPFIX_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_SFLOW_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_SNMP_TRAP_RECEIVER_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "false",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_SNMP_TRAP_RECEIVER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_ONEUPTIME_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "http://localhost",
      },
    },
    {
      name: "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "60000",
      },
    },
    {
      name: "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "As probe-1's: empty fits them to the container's memory limit, if any.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_SHM_SIZE",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "512m",
        comment: [
          "Size of /dev/shm for this probe's container (Docker's default is 64MB). The",
          "synthetic runtime's browsers do not use it: Playwright starts Chromium with",
          "--disable-dev-shm-usage, so Chromium keeps its shared memory in the",
          "per-execution run directory under /tmp, and Firefox uses memfd.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "60000",
      },
    },
    {
      name: "GLOBAL_PROBE_2_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "3875",
      },
    },
    {
      name: "GLOBAL_PROBE_2_HTTP_PROXY_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "(Optional) Configure HTTP and HTTPS proxy URLs independently. The legacy",
          "GLOBAL_PROBE_2_PROXY_URL remains a fallback for both protocols.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_HTTPS_PROXY_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_NO_PROXY",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_PROXY_URL",
      type: SettingType.String,
      readBy: [SettingReader.Probe],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "Whether probe-2 holds the results of failed checks of public addresses",
          "while it has lost the internet access it had. Empty uses the probe default",
          "(true). Set to false to report every failed check as it is.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_INTERNET_ACCESS_CHECK_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "Whether probe-2 checks that it reaches the internet, by asking google.com",
          "and four other well-known sites. Empty uses the probe default (true). Set to",
          "false on a network that is kept off the internet: it then asks none of them,",
          "and reports every failed check as it is.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_CERTIFICATE_REVOCATION_CHECK_ENABLED",
      type: SettingType.Boolean,
      // On or off, not a certificate.
      isSecret: false,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "Whether probe-2 asks a certificate's issuer whether it has revoked the",
          "certificate. Empty uses the probe default (true). Set to false where it",
          "reaches no issuer: each one it cannot reach costs a check a few seconds.",
        ],
      },
    },
    {
      name: "GLOBAL_PROBE_2_SEND_RECENT_LOGS",
      type: SettingType.Boolean,
      defaultValue: "true",
      readBy: [SettingReader.Probe],
      template: {
        value: "",
        comment: [
          "Whether probe-2 sends its recent warnings, errors, connection failures and",
          "startup settings with its check-ins. Empty uses the probe default (true).",
          "Set to false to keep them in the probe's own log.",
        ],
      },
    },
    {
      name: "GLOBAL_RUNNER_KEY",
      type: SettingType.Secret,
      readBy: [SettingReader.App, SettingReader.Runner],
      helm: "globalRunner.key",
      template: {
        value: "please-change-this-to-random-value",
        isNewBlock: true,
        comment: [
          "The bundled global Runner (the global-runner service). It runs the runbook",
          "JavaScript steps, each in a sandbox that reaches the internet only, and the",
          "AI code fixes of every project that uses global Runners, never a repository's",
          "own commands. npm start and npm run update give GLOBAL_RUNNER_KEY a random",
          "value. Set GLOBAL_RUNNER_REPLICAS=0 to turn it off.",
          "GLOBAL_RUNNER_CONCURRENCY is how many steps one global Runner runs at once.",
        ],
      },
    },
    {
      name: "GLOBAL_RUNNER_REPLICAS",
      type: SettingType.Integer,
      readBy: [SettingReader.App, SettingReader.Compose],
      helm: "globalRunner.replicaCount",
      template: {
        value: "1",
      },
    },
    {
      name: "GLOBAL_RUNNER_CONCURRENCY",
      type: SettingType.Integer,
      readBy: [SettingReader.Runner],
      helm: "globalRunner.concurrency",
      template: {
        value: "4",
      },
    },
    {
      name: "GLOBAL_RUNNER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Runner],
      template: {
        value: "3877",
      },
    },
    {
      name: "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: "globalRunner.codeFixGitHubOnly",
      template: {
        value: "false",
        isNewBlock: true,
        comment: [
          "Keep Forgejo, Gitea and Git repositories off global Runners, as OneUptime",
          "Cloud does, and the GitLab ones GitLab makes no short-lived token for.",
          "OneUptime opens an AI code fix's pull request itself, so the token a global",
          "Runner pushes with is narrow: a GitHub repository's is minted for that one",
          "repository, a GitLab repository's is a project access token made for that one",
          "fix (GitLab makes one for a connection token of someone with the Maintainer",
          "role and the api scope, on GitLab self-managed or GitLab.com Premium or",
          "Ultimate), and both are revoked when the fix ends. OneUptime cannot make",
          "such a token on Forgejo, Gitea or Git, so a global Runner would get the",
          "connection's own long-lived token. Turn this on when this install serves",
          "several tenants whose code must stay apart: those repositories' code fixes",
          "then need one of the project's own Runners. GitHub repositories, and every",
          "repository on a single-tenant install, are unchanged. (The name is from",
          "before GitLab's short-lived tokens.)",
        ],
      },
    },
    {
      name: "PROBE_AUTOSCALER",
      type: SettingType.String,
    },
    {
      name: "PROBE_AUTOSCALER_MAX_REPLICAS",
      type: SettingType.String,
    },
    {
      name: "PROBE_DEPLOYED_BY",
      type: SettingType.String,
    },
    {
      name: "PROBE_HELM_VALUES_PATH",
      type: SettingType.String,
    },
    {
      name: "PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS",
      type: SettingType.Duration,
      description:
        "How long a probe HTTP request may take before OneUptime logs a slow-request warning naming the probe and route.",
      defaultValue: "10000",
      min: 100,
    },
    {
      name: "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS",
      type: SettingType.Integer,
      description:
        "How many Test Monitor runs a server hands to the probes at once, about a PostgreSQL connection each. Unset, 2, or 1 where DATABASE_MAX_OPEN_CONNECTIONS is less than 30.",
      min: 1,
    },
    {
      name: "PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS",
      type: SettingType.Integer,
      description:
        "How many of the probes' requests for monitors, for network devices and for their other work a server runs at once, of each kind, about a PostgreSQL connection each. Unset, a fifth of DATABASE_MAX_OPEN_CONNECTIONS.",
      min: 1,
    },
  ] as Array<SettingDefinition>,
};

export default ProbesSettings;
