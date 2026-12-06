/*
 * The install scripts every OneUptime serves itself, and the files they
 * download.
 *
 * An agent's install command names the OneUptime the reader uses:
 *
 *   curl -fsSL https://oneuptime.com/install/proxmox-agent -o install.sh
 *
 * and a self-hosted OneUptime answers the same address on its own host. The
 * App image carries each entry's folder from the repository
 * (packages/App/Dockerfile.tpl copies it to /usr/src/<sourceDirectory>), and
 * the App serves the files from there (FeatureSet/Install), so a script and
 * every file it downloads are always those of the release the reader runs,
 * never GitHub's main branch. The script downloads its files from
 * <ONEUPTIME_URL>/install/<name>/<file>: the OneUptime it reports to.
 *
 *   /install/<name>          the entry's install script
 *   /install/<name>/<file>   one of its files (the script among them)
 *
 * Only the names and files listed here are served: a request names an entry
 * and a file by its exact text, never a path on disk. Plain values on
 * purpose, so the App, the Dashboard, the docs and the tests read the same
 * ones. A new install script (the CLI's, say) is an entry here, a COPY in
 * the App's Dockerfile and its folder in the repository.
 */

// Where every OneUptime serves them.
export const INSTALL_SCRIPTS_ROUTE: string = "/install";

export enum InstallScriptName {
  AirGapped = "air-gapped",
  CephAgent = "ceph-agent",
  Cli = "cli",
  DatabaseAgent = "database-agent",
  Diagnose = "diagnose",
  DockerAgent = "docker-agent",
  DockerSwarmAgent = "docker-swarm-agent",
  HostAiAgent = "host-ai-agent",
  KubernetesAgent = "kubernetes-agent",
  OpenStackAgent = "openstack-agent",
  PodmanAgent = "podman-agent",
  Probe = "probe",
  ProxmoxAgent = "proxmox-agent",
  Runner = "runner",
  StorageArrayAgent = "storage-array-agent",
  VMwareAgent = "vmware-agent",
  XcpNgAgent = "xcp-ng-agent",
}

export interface InstallScriptEntry {
  // The address's last part: /install/<name>.
  name: InstallScriptName;
  /*
   * What it installs, as people call it. Never the product's name: the
   * /install 404 lists these, and a licence can rename the product.
   */
  title: string;
  /*
   * The folder in the repository the files come from, relative to its root
   * (agents/ProxmoxAgent). The App image holds it at /usr/src/<folder>.
   */
  sourceDirectory: string;
  /*
   * The script /install/<name> answers with, one of `files`. Null for an
   * entry that only serves files: the Kubernetes agent installs with Helm,
   * and serves its diagnostic script.
   */
  script: string | null;
  // Every file /install/<name>/<file> answers with, relative to the folder.
  files: ReadonlyArray<string>;
}

// The script every agent here installs with, in its folder.
export const INSTALL_SCRIPT_FILE: string = "install.sh";

// The diagnostic script of the agents that have one, in their folder.
export const TROUBLESHOOT_SCRIPT_FILE: string = "troubleshoot.sh";

// The diagnostic script of a Helm install of OneUptime itself, beside its chart.
export const DIAGNOSE_SCRIPT_FILE: string = "diagnose.sh";

export const INSTALL_SCRIPTS: ReadonlyArray<InstallScriptEntry> = [
  /*
   * Not an agent: the script that carries a release into a network with no
   * route to the internet (docs: installation/air-gapped). It saves every
   * image the release's Helm chart runs, and the signed chart, on a machine
   * that reaches the internet, and pushes them into the reader's own
   * registry inside the gap. With --compose it saves what a Docker Compose
   * install runs - the images and the release's files - and loads them on
   * the server instead (#12978). It downloads nothing from here: the chart
   * comes from the Helm repository, the files from GitHub and the images
   * from their registries, so a reader with no OneUptime yet fetches it from
   * OneUptime Cloud.
   */
  {
    name: InstallScriptName.AirGapped,
    title: "Air-gapped image bundle",
    sourceDirectory: "HelmChart/AirGap",
    script: INSTALL_SCRIPT_FILE,
    files: [INSTALL_SCRIPT_FILE],
  },
  {
    name: InstallScriptName.CephAgent,
    title: "Ceph agent",
    sourceDirectory: "agents/CephAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "otel-collector-config.yaml",
      "systemd/oneuptime-ceph-agent.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
  /*
   * The CLI's installer: it asks the OneUptime it came from for its version
   * and installs the npm package of the same one, so the CLI's commands
   * match the server's resources. It downloads nothing else from here.
   */
  {
    name: InstallScriptName.Cli,
    // As the Dashboard's Developer menus name its page.
    title: "CLI",
    sourceDirectory: "packages/CLI/Install",
    script: INSTALL_SCRIPT_FILE,
    files: [INSTALL_SCRIPT_FILE],
  },
  {
    name: InstallScriptName.DatabaseAgent,
    title: "Database agent",
    sourceDirectory: "agents/DatabaseAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "configs/elasticsearch.yaml",
      "configs/memcached.yaml",
      "configs/mongodb.yaml",
      "configs/mysql.yaml",
      "configs/oracledb.yaml",
      "configs/postgresql.yaml",
      "configs/redis.yaml",
      "configs/sqlserver.yaml",
      "systemd/oneuptime-database-agent.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
  /*
   * Not an agent: what checks a Helm install of OneUptime, as npm run
   * doctor checks Docker Compose (the chart's docs/troubleshooting.md), with
   * the reader's kubectl (#12817). Served so the script is the release's
   * own: helm install's notes and the docs download it from the OneUptime
   * it checks, and from OneUptime Cloud, the latest, while that one does
   * not answer. It downloads nothing from here.
   */
  {
    name: InstallScriptName.Diagnose,
    title: "Helm install diagnostics",
    sourceDirectory: "HelmChart/Public",
    script: DIAGNOSE_SCRIPT_FILE,
    files: [DIAGNOSE_SCRIPT_FILE],
  },
  /*
   * The Docker and Podman agents' scripts download nothing: they start the
   * agent's image, which carries its collector config. Served so the script
   * and the Compose file come from OneUptime too, never GitHub.
   */
  {
    name: InstallScriptName.DockerAgent,
    title: "Docker agent",
    sourceDirectory: "agents/DockerAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "systemd/oneuptime-docker-agent.service",
    ],
  },
  {
    name: InstallScriptName.DockerSwarmAgent,
    title: "Docker Swarm agent",
    sourceDirectory: "agents/DockerSwarmAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "otel-collector-config.yaml",
      "inventory-snapshot.sh",
      "systemd/oneuptime-docker-swarm-agent.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
  {
    name: InstallScriptName.HostAiAgent,
    title: "Host AI agent",
    sourceDirectory: "agents/HostAIAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "systemd/oneuptime-host-ai-agent.service",
    ],
  },
  {
    name: InstallScriptName.KubernetesAgent,
    title: "Kubernetes agent",
    sourceDirectory: "HelmChart/Public/kubernetes-agent",
    script: null,
    files: [TROUBLESHOOT_SCRIPT_FILE],
  },
  /*
   * clouds.yaml holds the credential, so it is generated on the agent's machine
   * and never served. The access files are for whoever makes the credential, who
   * may have no OneUptime checkout to hand: install.sh downloads neither.
   */
  {
    name: InstallScriptName.OpenStackAgent,
    title: "OpenStack agent",
    sourceDirectory: "agents/OpenStackAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "otel-collector-config.yaml",
      "systemd/oneuptime-openstack-agent.service",
      "systemd/oneuptime-openstack-agent-native.service",
      "systemd/oneuptime-openstack-exporter-native.service",
      "systemd/oneuptime-openstack-quota-exporter-native.service",
      "access/application-credential-access-rules.json",
      "access/access-rules-for-cloud.py",
      "access/policy/keystone.yaml",
      "access/policy/neutron.yaml",
      "access/policy/nova.yaml",
      "access/policy/placement.yaml",
      // The credential the AI agent makes changes with, kept apart from the one it reads with.
      "access/write-application-credential-access-rules.json",
      "access/policy/write-nova.yaml",
      "control-plane-targets.py",
      // The optional logs profile, on each controller and compute node.
      "install-logs.sh",
      "docker-compose.logs.yml",
      "otel-collector-logs-files.yaml",
      "otel-collector-logs-journald.yaml",
      "systemd/oneuptime-openstack-logs-native.service",
      // The optional traces profile, on each machine whose services are traced.
      "install-traces.sh",
      "docker-compose.traces.yml",
      "otel-collector-traces.yaml",
      "systemd/oneuptime-openstack-traces-native.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
  {
    name: InstallScriptName.PodmanAgent,
    title: "Podman agent",
    sourceDirectory: "agents/PodmanAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "systemd/oneuptime-podman-agent.service",
    ],
  },
  {
    name: InstallScriptName.Probe,
    title: "Custom probe",
    sourceDirectory: "packages/Probe/Install",
    script: INSTALL_SCRIPT_FILE,
    files: [INSTALL_SCRIPT_FILE],
  },
  {
    name: InstallScriptName.ProxmoxAgent,
    title: "Proxmox agent",
    sourceDirectory: "agents/ProxmoxAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "otel-collector-config.yaml",
      "systemd/oneuptime-proxmox-agent.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
  {
    name: InstallScriptName.Runner,
    title: "Self-hosted runner",
    sourceDirectory: "packages/Runner/Install",
    script: INSTALL_SCRIPT_FILE,
    files: [INSTALL_SCRIPT_FILE],
  },
  {
    name: InstallScriptName.StorageArrayAgent,
    title: "Storage Array agent",
    sourceDirectory: "agents/StorageArrayAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "otel-collector-config.yaml",
      "otel-collector-config.flasharray-exporter.yaml",
      "otel-collector-config.flashblade.yaml",
      "otel-collector-config.powerstore.yaml",
      "powerstore-exporter.Dockerfile",
      "powerstore-syslog.yaml",
      // NetApp ONTAP, through NetApp Harvest: its config and its templates.
      "otel-collector-config.netapp-ontap.yaml",
      "netapp-harvest.yml",
      "netapp-harvest-rest.yaml",
      "netapp-harvest-keyperf.yaml",
      "netapp-harvest-restperf.yaml",
      "otel-collector-config.powerscale.yaml",
      "systemd/oneuptime-storage-array-agent.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
  {
    name: InstallScriptName.VMwareAgent,
    title: "VMware agent",
    sourceDirectory: "agents/VMwareAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "otel-collector-config.yaml",
      "systemd/oneuptime-vmware-agent.service",
      "systemd/oneuptime-vmware-agent-native.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
  /*
   * One agent reads one Xen Orchestra, and every XCP-ng pool it manages.
   * xo-ca.pem, the certificate it trusts for Xen Orchestra, is made on the
   * agent's machine by install.sh, never served.
   */
  {
    name: InstallScriptName.XcpNgAgent,
    title: "XCP-ng agent",
    sourceDirectory: "agents/XcpNgAgent",
    script: INSTALL_SCRIPT_FILE,
    files: [
      INSTALL_SCRIPT_FILE,
      "docker-compose.yml",
      "otel-collector-config.yaml",
      "systemd/oneuptime-xcp-ng-agent.service",
      TROUBLESHOOT_SCRIPT_FILE,
    ],
  },
];

// The entry an address names, or null for a name that is none of them.
export function getInstallScriptEntry(
  name: string | null | undefined,
): InstallScriptEntry | null {
  return (
    INSTALL_SCRIPTS.find((entry: InstallScriptEntry): boolean => {
      return entry.name === name;
    }) || null
  );
}

/*
 * The file of an entry an address names, exactly as the entry lists it, or
 * null. Compared as text: "../x", "configs/../docker-compose.yml" or an
 * absolute path is no file of any entry, so it is never read.
 */
export function getInstallScriptFile(
  entry: InstallScriptEntry,
  file: string | null | undefined,
): string | null {
  return (
    entry.files.find((listed: string): boolean => {
      return listed === file;
    }) || null
  );
}

/*
 * A OneUptime URL without the slashes it may end with:
 * "https://oneuptime.com/" is "https://oneuptime.com". A URL with a path
 * keeps it, so the scripts are found under it.
 */
export function trimOneUptimeUrl(oneuptimeUrl: string): string {
  const trimmed: string = oneuptimeUrl.trim();
  let end: number = trimmed.length;

  while (end > 0 && trimmed.charAt(end - 1) === "/") {
    end--;
  }

  return trimmed.substring(0, end);
}

// https://oneuptime.com/install/proxmox-agent: the entry's install script.
export function getInstallScriptUrl(
  oneuptimeUrl: string,
  name: InstallScriptName,
): string {
  return `${trimOneUptimeUrl(oneuptimeUrl)}${INSTALL_SCRIPTS_ROUTE}/${name}`;
}

// https://oneuptime.com/install/proxmox-agent/docker-compose.yml.
export function getInstallFileUrl(
  oneuptimeUrl: string,
  name: InstallScriptName,
  file: string,
): string {
  return `${getInstallScriptUrl(oneuptimeUrl, name)}/${file}`;
}
