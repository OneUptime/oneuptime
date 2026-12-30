/*
 * The made-up fleet of Inventory > Fleet's fixture: the records of "Acme
 * Retail", in the shape the server answers them, for a project with nothing
 * yet, a handful, hundreds or thousands of agents.
 *
 * Plain records, by model name. Which one is down, old or paused follows
 * from its number, so a test can name it.
 */
export const PROJECT_ID = "10000000-0000-4000-8000-000000000001";

// The server's own release: what Kubernetes agents, probes and Runners follow.
export const SERVER_VERSION = "19.1.0";

const MINUTE = 60 * 1000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

export function uuid(prefix, number) {
  return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

const SITES = ["berlin", "dublin", "madrid", "oslo", "porto", "warsaw"];

// How many of each kind a fleet of each size has.
const SIZES = {
  // 3: a project of a few days.
  small: { hosts: 1, kubernetesClusters: 1, probes: 1 },
  // 300: every kind there is.
  medium: {
    hosts: 186,
    agentlessHosts: 12,
    androidHosts: 4,
    dockerHosts: 40,
    podmanHosts: 6,
    kubernetesClusters: 8,
    databases: 14,
    vcenters: 3,
    agentlessVCenters: 1,
    proxmoxClusters: 2,
    probes: 6,
    runners: 8,
    aiAgents: 3,
    serverMonitors: 2,
    connections: 5,
  },
  // 3,000.
  large: {
    hosts: 2700,
    agentlessHosts: 40,
    dockerHosts: 180,
    kubernetesClusters: 24,
    databases: 20,
    vcenters: 6,
    probes: 12,
    runners: 13,
    connections: 5,
  },
};

const NO_FLEET = {};

function times(count, make) {
  return Array.from({ length: count || 0 }, (_unused, index) => {
    return make(index + 1);
  });
}

/*
 * How the agent with this number is doing. One in 31 is not connected, for
 * its number of hours; one in nine of the rest runs an older version.
 */
function healthOf(number, scenario, loadedAt) {
  const isDown = scenario.isCalm !== true && number % 31 === 30;
  return {
    isDown,
    isOld: scenario.isCalm !== true && number % 9 === 4,
    lastSeen: new Date(
      isDown ? loadedAt - number * HOUR : loadedAt - (number % 50) * 1000,
    ),
  };
}

function collected(number, scenario, loadedAt, versions) {
  const health = healthOf(number, scenario, loadedAt);
  return {
    otelCollectorStatus: health.isDown ? "disconnected" : "connected",
    agentVersion: health.isOld ? versions.old : versions.current,
    lastSeenAt: health.lastSeen,
    isArchived: false,
  };
}

// What an agent that was never updated runs: a collector's, a release's.
const OLD_COLLECTOR = "0.142.0";
const OLD_RELEASE = "18.2.3";

function siteOf(number) {
  return SITES[number % SITES.length];
}

function hostName(number) {
  // One name as long as names get.
  if (number === 30) {
    return "payments-reconciliation-worker-eu-central-1b-0a1b2c3d4e5f6789.internal.acme-retail.example";
  }
  return `store-${siteOf(number)}-${String(number).padStart(4, "0")}.acme-retail.example`;
}

/*
 * `latestVersionOf` answers each kind's newest version, from the product's
 * own list (AgentKind.ts): what is up to date here stays up to date when an
 * agent is released.
 */
export function buildFleet(scenario, loadedAt, latestVersionOf) {
  const size = SIZES[scenario.fleet] || NO_FLEET;
  const withTenant = (record) => {
    return { projectId: PROJECT_ID, ...record };
  };
  const reports = (number, agentKind, oldVersion) => {
    return collected(number, scenario, loadedAt, {
      current: latestVersionOf(agentKind),
      old: oldVersion || OLD_COLLECTOR,
    });
  };

  const probes = times(size.probes, (number) => {
    const isDown = !scenario.isCalm && number === 2;
    return {
      _id: uuid("26000000", number),
      name: `Acme ${siteOf(number)} probe`,
      connectionStatus: isDown ? "disconnected" : "connected",
      reportedVersion:
        !scenario.isCalm && number === 3 ? OLD_RELEASE : SERVER_VERSION,
      lastAlive: new Date(loadedAt - (isDown ? 5 * HOUR : 20 * 1000)),
    };
  });

  const fleet = {
    Host: [
      ...times(size.hosts, (number) => {
        return {
          _id: uuid("21000000", number),
          name: hostName(number),
          hostIdentifier: hostName(number),
          osType: number % 7 === 0 ? "windows" : "linux",
          collectionMethod: "Agent",
          ...reports(number, "HostCollector"),
        };
      }),
      ...times(size.agentlessHosts, (number) => {
        const isFailing = !scenario.isCalm && number === 1;
        return {
          _id: uuid("21100000", number),
          name: `till-${siteOf(number)}-${String(number).padStart(2, "0")}`,
          osType: "linux",
          collectionMethod: "Probe",
          collectionStatus: isFailing ? "AuthFailed" : "Succeeded",
          collectionErrorMessage: isFailing
            ? "The host refused the SSH key of user oneuptime. Add the public key to that user's authorized_keys, or save another key in the host's settings."
            : undefined,
          otelCollectorStatus: isFailing ? "disconnected" : "connected",
          lastSeenAt: new Date(loadedAt - (isFailing ? 26 * HOUR : MINUTE)),
          isArchived: false,
        };
      }),
      ...times(size.androidHosts, (number) => {
        return {
          _id: uuid("21200000", number),
          name: `Scanner ${siteOf(number)} ${number}`,
          osType: "android",
          collectionMethod: "Agent",
          ...reports(1, "AndroidAgent"),
        };
      }),
    ],
    DockerHost: times(size.dockerHosts, (number) => {
      return {
        _id: uuid("22000000", number),
        name: `docker-${siteOf(number)}-${number}`,
        hostIdentifier: `docker-${siteOf(number)}-${number}`,
        ...reports(number + 3, "DockerAgent"),
      };
    }),
    PodmanHost: times(size.podmanHosts, (number) => {
      return {
        _id: uuid("23000000", number),
        name: `podman-${siteOf(number)}-${number}`,
        hostIdentifier: `podman-${siteOf(number)}-${number}`,
        ...reports(number, "PodmanAgent"),
      };
    }),
    KubernetesCluster: times(size.kubernetesClusters, (number) => {
      return {
        _id: uuid("24000000", number),
        name: `k8s-${siteOf(number)}-${number}`,
        clusterIdentifier: `k8s-${siteOf(number)}-${number}`,
        ...reports(number, "KubernetesAgent", OLD_RELEASE),
      };
    }),
    DatabaseServer: times(size.databases, (number) => {
      return {
        _id: uuid("25000000", number),
        name: `orders-db-${number}`,
        ...reports(number, "DatabaseAgent"),
        collectorLastSeenAt: new Date(loadedAt - MINUTE),
      };
    }),
    VMwareVCenter: [
      ...times(size.vcenters, (number) => {
        return {
          _id: uuid("27000000", number),
          name: `vcenter-${siteOf(number)}`,
          collectionMethod: "Agent",
          ...reports(number, "VMwareAgent"),
        };
      }),
      ...times(size.agentlessVCenters, (number) => {
        return {
          _id: uuid("27100000", number),
          name: `vcenter-lab-${number}`,
          collectionMethod: "Probe",
          collectionStatus: "Succeeded",
          otelCollectorStatus: "connected",
          lastSeenAt: new Date(loadedAt - MINUTE),
          isArchived: false,
        };
      }),
    ],
    ProxmoxCluster: times(size.proxmoxClusters, (number) => {
      return {
        _id: uuid("28000000", number),
        name: `proxmox-${siteOf(number)}`,
        ...reports(number, "ProxmoxAgent"),
      };
    }),
    Probe: probes,
    Runner: times(size.runners, (number) => {
      // The last one was created and never started.
      const hasNeverConnected = !scenario.isCalm && number === size.runners;
      return {
        _id: uuid("29000000", number),
        name: `runner-${siteOf(number)}-${number}`,
        isGlobalRunner: false,
        connectionStatus: hasNeverConnected ? "disconnected" : "connected",
        // "1.0.0" is what the server keeps for one that never connected.
        agentVersion: hasNeverConnected
          ? "1.0.0"
          : !scenario.isCalm && number === 1
            ? OLD_RELEASE
            : SERVER_VERSION,
        lastAlive: hasNeverConnected
          ? undefined
          : new Date(loadedAt - 15 * 1000),
      };
    }),
    Monitor: times(size.serverMonitors, (number) => {
      return {
        _id: uuid("2b000000", number),
        name: `Legacy file server ${number}`,
        monitorType: "Server",
        isArchived: false,
        serverMonitorRequestReceivedAt: new Date(loadedAt - MINUTE),
      };
    }),
    CloudConnection: size.connections
      ? [
          {
            _id: uuid("2c000000", 1),
            name: "AWS production",
            isEnabled: true,
            lastSuccessfulPullAt: new Date(loadedAt - 4 * MINUTE),
            lastPulledAt: new Date(loadedAt - 4 * MINUTE),
          },
          {
            _id: uuid("2c000000", 2),
            name: "Azure test subscription",
            isEnabled: Boolean(scenario.isCalm),
            lastSuccessfulPullAt: new Date(loadedAt - 40 * DAY),
            lastPulledAt: new Date(loadedAt - 40 * DAY),
          },
        ]
      : [],
    SecurityEventConnection: size.connections
      ? [
          {
            _id: uuid("2d000000", 1),
            name: "Microsoft Entra ID",
            isEnabled: true,
            lastSuccessfulPollAt: new Date(loadedAt - 9 * HOUR),
            lastPolledAt: new Date(loadedAt - 2 * MINUTE),
            lastError: scenario.isCalm
              ? undefined
              : "AADSTS7000222: The provided client secret keys for app '7d1f3c52' are expired. Visit the Azure portal to create new keys for your app.",
          },
        ]
      : [],
    DataBiConnection: size.connections
      ? [
          {
            _id: uuid("2e000000", 1),
            name: "Looker",
            isEnabled: true,
            lastSyncedAt: new Date(loadedAt - 3 * HOUR),
          },
        ]
      : [],
    LlmObservabilityConnection: size.connections
      ? [
          {
            _id: uuid("2f000000", 1),
            name: "Langfuse",
            isEnabled: true,
            lastSuccessfulPullAt: new Date(loadedAt - 6 * MINUTE),
            lastPulledAt: new Date(loadedAt - 6 * MINUTE),
          },
        ]
      : [],
    // The kinds this project has none of.
    CephCluster: [],
    DeviceManagementConnection: [],
    DockerSwarmCluster: [],
    NetworkControllerConnection: [],
    OpenStackCloud: [],
    StorageArray: [],
    StorageArrayConnection: [],
    XcpNgConnection: [],
    XcpNgPool: [],
  };

  for (const name of Object.keys(fleet)) {
    fleet[name] = fleet[name].map(withTenant);
  }

  return fleet;
}

/*
 * The AI agents of this fleet, as their own route answers them: a host's, a
 * Docker host's that stopped, and a cluster's that was never updated.
 */
export function buildAiAgents(scenario, loadedAt) {
  const agents = [
    {
      resourceType: "Host",
      resourceId: uuid("21000000", 1),
      resourceName: hostName(1),
    },
    {
      resourceType: "DockerHost",
      resourceId: uuid("22000000", 1),
      resourceName: `docker-${siteOf(1)}-1`,
      isOnline: Boolean(scenario.isCalm),
    },
    {
      resourceType: "KubernetesCluster",
      resourceId: uuid("24000000", 1),
      resourceName: `k8s-${siteOf(1)}-1`,
      agentVersion: scenario.isCalm ? SERVER_VERSION : OLD_RELEASE,
    },
  ];
  const size = SIZES[scenario.fleet] || NO_FLEET;

  return times(size.aiAgents, (number) => {
    const agent = {
      agentId: uuid("2a000000", number),
      isOnline: true,
      agentVersion: SERVER_VERSION,
      ...agents[number - 1],
    };
    const lastAlive = loadedAt - (agent.isOnline ? 30 * 1000 : 3 * HOUR);
    return { ...agent, lastAliveAt: new Date(lastAlive).toISOString() };
  });
}
