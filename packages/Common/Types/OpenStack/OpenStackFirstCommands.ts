/*
 * The first commands to run about each kind of part of a cloud: what an incident or an alert
 * of an OpenStack monitor suggests, in its description and beside it on its page.
 *
 * Every command only reads. The server reads this table as JSON
 * (rust/crates/ou-monitor-text/src/record_text/openstack_first_commands.json), which
 * OpenStackFirstCommands.test.ts writes and holds to this file.
 */

export interface OpenStackFirstCommand {
  // What it answers.
  purpose: string;
  /*
   * As it is typed. `{label}` is the series' own value, `{a|b}` the first of them it has, and
   * `{short hostname}` a host's name without its domain. A command is only given when all it
   * names is known, except for what is between `[` and `]`, which is then left out.
   */
  command: string;
}

/*
 * One kind of part, by what tells it from the others. A label alone often does not: `uuid` is
 * an instance's, a port's or a Kubernetes cluster's, and `service` is on a worker of every
 * service. The metric that the check reads does.
 */
export interface OpenStackPartCommands {
  // The metrics read for it: a name, or how names start, with a `*` after it.
  metrics?: ReadonlyArray<string>;
  /*
   * What its labels say, or else the attributes that the query asks for. A value ends in `*`
   * for all that start so, and "" is for a series without the label.
   */
  where?: Readonly<Record<string, ReadonlyArray<string>>>;
  commands: ReadonlyArray<OpenStackFirstCommand>;
}

const COMPUTE_SERVICES: OpenStackFirstCommand = {
  purpose: "Whether Nova's API answers, and the state of its workers",
  command: "openstack compute service list --long",
};

const NETWORK_AGENTS: OpenStackFirstCommand = {
  purpose: "Whether Neutron's API answers, and which agents are alive",
  command: "openstack network agent list --long",
};

const ROUTERS: OpenStackFirstCommand = {
  purpose: "Each router's status",
  command: "openstack router list --long",
};

const FLOATING_IPS: OpenStackFirstCommand = {
  purpose: "Each floating IP's status, and what it is attached to",
  command: "openstack floating ip list --long",
};

const VOLUME_SERVICES: OpenStackFirstCommand = {
  purpose: "Whether Cinder's API answers, and the state of its services",
  command: "openstack volume service list --long",
};

const TOKEN: OpenStackFirstCommand = {
  purpose: "Whether Keystone gives this credential a token",
  command: "openstack token issue",
};

const ENDPOINTS: OpenStackFirstCommand = {
  purpose: "Where this region publishes its APIs",
  command: "openstack endpoint list",
};

const PUBLIC_ENDPOINTS: OpenStackFirstCommand = {
  purpose: "The public addresses of this region's APIs",
  command: "openstack endpoint list --interface public",
};

const HEAT_ENGINES: OpenStackFirstCommand = {
  purpose: "Every Heat engine, and which of them are up",
  command: "openstack orchestration service list",
};

const MAGNUM_CONDUCTORS: OpenStackFirstCommand = {
  purpose: "Every Magnum conductor, and which of them are up",
  command: "openstack coe service list",
};

const IRONIC_CONDUCTORS: OpenStackFirstCommand = {
  purpose: "Every Ironic conductor, and which of them are alive",
  command: "openstack baremetal conductor list",
};

const MANILA_SERVICES: OpenStackFirstCommand = {
  purpose: "Every Manila service, and which of them are up",
  command: "openstack share service list",
};

const DESIGNATE_SERVICES: OpenStackFirstCommand = {
  purpose: "Every Designate service, and which of them are up",
  command: "openstack dns service list",
};

const OBJECT_STORE_ACCOUNT: OpenStackFirstCommand = {
  purpose: "Whether the object store answers, and what this project has in it",
  command: "openstack object store account show",
};

const METRIC_STATUS: OpenStackFirstCommand = {
  purpose: "Whether Gnocchi answers, and what waits to be processed",
  command: "openstack metric status",
};

const SECRETS: OpenStackFirstCommand = {
  purpose: "Whether Barbican answers with this project's secrets",
  command: "openstack secret list",
};

const HYPERVISORS: OpenStackFirstCommand = {
  purpose: "What each hypervisor has, and what is used of it",
  command: "openstack hypervisor list --long",
};

const HYPERVISOR: OpenStackFirstCommand = {
  purpose: "What the hypervisor has, and what Nova has promised on it",
  command: "openstack hypervisor show {hostname}",
};

const COMPUTE_WORKER: OpenStackFirstCommand = {
  purpose: "The worker's state, and why it was disabled if it was",
  command:
    "openstack compute service list[ --host {hostname}][ --service {service}] --long",
};

const COMPUTE_HOST: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "The instances Nova has on this host",
    command: "openstack server list --all-projects --host {hostname}",
  },
  {
    purpose: "This host's hypervisor, and whether Nova can reach it",
    command: "openstack hypervisor list --matching {hostname} --long",
  },
];

const VOLUME_WORKER: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "The service's state, and why it was disabled if it was",
    command:
      "openstack volume service list[ --host {hostname}][ --service {service}] --long",
  },
  {
    purpose: "How full the storage pools behind it are",
    command: "openstack volume backend pool list --long",
  },
];

const NETWORK_AGENT: OpenStackFirstCommand = {
  purpose: "The agents on this host, and which of them are alive",
  command: "openstack network agent list[ --host {hostname}] --long",
};

const ROUTER: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "The router's status and its external gateway",
    command: "openstack router show {router_id|id}",
  },
  {
    purpose: "Which L3 agents hold the router, and which is active",
    command: "openstack network agent list --router {router_id|id} --long",
  },
];

const ADDRESSES_OF_NETWORK: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "How many addresses each of the network's subnets has left",
    command: "openstack ip availability show {network_id}",
  },
  {
    purpose: "The floating IPs taken from it, and the spare ones to release",
    command: "openstack floating ip list --network {network_id} --long",
  },
];

const VOLUME: OpenStackFirstCommand = {
  purpose: "The volume's status, and what it is attached to",
  command: "openstack volume show {id}",
};

const STORAGE_POOLS: OpenStackFirstCommand = {
  purpose: "How full each storage pool is, and what its backend reports",
  command: "openstack volume backend pool list --long",
};

const STORAGE_POOL: ReadonlyArray<OpenStackFirstCommand> = [
  STORAGE_POOLS,
  {
    purpose: "Whether the cinder-volume behind the pool is up",
    command: "openstack volume service list --service cinder-volume --long",
  },
];

const PROJECT_QUOTAS: OpenStackFirstCommand = {
  purpose: "The project's quotas",
  command: "openstack quota show {tenant_id}",
};

// Nova's and Cinder's: Neutron has no limits to ask for.
const PROJECT: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "What the project has used of each quota",
    command: "openstack limits show --absolute --project {tenant_id}",
  },
  PROJECT_QUOTAS,
];

const LOAD_BALANCER: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "The load balancer's status, and what it is made of",
    command: "openstack loadbalancer show {loadbalancer_id|id}",
  },
  {
    purpose: "The amphorae behind it, and which one is the master",
    command:
      "openstack loadbalancer amphora list --loadbalancer {loadbalancer_id|id}",
  },
];

const ZONE: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "The zone's status, and the serial its servers should have",
    command: "openstack zone show {zone_id|id} --all-projects",
  },
];

const RECORDSETS: OpenStackFirstCommand = {
  purpose: "The zone's recordsets, and the status of each",
  command: "openstack recordset list {zone_id} --all-projects",
};

const RABBITMQ_CLUSTER: OpenStackFirstCommand = {
  purpose: "Which nodes RabbitMQ has, and which of them run",
  command: "rabbitmqctl cluster_status",
};

const RABBITMQ_NODE: OpenStackFirstCommand = {
  purpose: "The node's alarms, limits and what it uses, on that machine",
  command: "rabbitmq-diagnostics status",
};

const GALERA: OpenStackFirstCommand = {
  purpose: "What the cluster says of itself, on each MariaDB node",
  command: `mariadb -u root -p -e "SHOW STATUS LIKE 'wsrep%'"`,
};

const DATABASE_SESSIONS: OpenStackFirstCommand = {
  purpose: "Who is connected, and what each is running",
  command: `mariadb -u root -p -e "SHOW PROCESSLIST"`,
};

const MEMCACHED: OpenStackFirstCommand = {
  purpose: "Whether Memcached runs, on that machine",
  command: "systemctl status memcached",
};

const MEMCACHED_STATS: OpenStackFirstCommand = {
  purpose:
    "Its memory, what it threw out and who is connected, on that machine",
  command: "echo stats | nc localhost 11211",
};

const HAPROXY: OpenStackFirstCommand = {
  purpose: "Whether HAProxy runs, on that machine",
  command: "systemctl status haproxy",
};

const API_BEHIND_HAPROXY: OpenStackFirstCommand = {
  purpose: "Which API the backend stands in front of",
  command: "openstack endpoint list",
};

const OVN_CONTROLLER: OpenStackFirstCommand = {
  purpose: "Whether ovn-controller runs, on that machine",
  command: "systemctl status ovn-controller",
};

const OPEN_VSWITCH: ReadonlyArray<OpenStackFirstCommand> = [
  {
    purpose: "Whether Open vSwitch runs and when it started, on that machine",
    command: "systemctl status openvswitch-switch",
  },
  {
    purpose: "What Open vSwitch has set up, on that machine",
    command: "ovs-vsctl show",
  },
];

interface ServiceCommands {
  // What the agent calls it on the series it is read from.
  name: string;
  metrics: ReadonlyArray<string>;
  commands: ReadonlyArray<OpenStackFirstCommand>;
}

const SERVICES: ReadonlyArray<ServiceCommands> = [
  {
    name: "identity",
    metrics: ["openstack_identity_*"],
    commands: [TOKEN],
  },
  {
    name: "compute",
    metrics: ["openstack_nova_*"],
    commands: [COMPUTE_SERVICES],
  },
  {
    name: "network",
    metrics: ["openstack_neutron_*"],
    commands: [NETWORK_AGENTS, ROUTERS, FLOATING_IPS],
  },
  {
    name: "volume",
    metrics: ["openstack_cinder_*"],
    commands: [VOLUME_SERVICES],
  },
  {
    name: "image",
    metrics: ["openstack_glance_*"],
    commands: [
      {
        purpose: "Whether Glance's API answers",
        command: "openstack image list --limit 1",
      },
    ],
  },
  {
    // The CLI has no commands of its own for it without a plugin.
    name: "placement",
    metrics: ["openstack_placement_*", "openstack_capacity_*"],
    commands: [
      {
        purpose: "Where this region publishes its APIs",
        command: "openstack endpoint list --service placement",
      },
    ],
  },
  {
    name: "orchestration",
    metrics: ["openstack_heat_*"],
    commands: [HEAT_ENGINES],
  },
  {
    name: "container-infra",
    metrics: ["openstack_container_infra_*"],
    commands: [MAGNUM_CONDUCTORS],
  },
  {
    name: "rating",
    metrics: ["openstack_cloudkitty_*"],
    commands: [
      {
        purpose: "Where this region publishes CloudKitty's API",
        command: "openstack catalog show rating",
      },
    ],
  },
  {
    name: "baremetal",
    metrics: ["openstack_ironic_*"],
    commands: [
      {
        purpose: "Whether Ironic's API answers, and each node's state",
        command: "openstack baremetal node list",
      },
    ],
  },
  {
    name: "sharev2",
    metrics: ["openstack_sharev2_*"],
    commands: [
      {
        purpose: "Whether Manila's API answers with this project's shares",
        command: "openstack share list",
      },
    ],
  },
  {
    name: "load-balancer",
    metrics: ["openstack_loadbalancer_*"],
    commands: [
      {
        purpose:
          "Whether Octavia's API answers, and each load balancer's status",
        command: "openstack loadbalancer list",
      },
    ],
  },
  {
    name: "database",
    metrics: ["openstack_trove_*"],
    commands: [
      {
        purpose: "Whether Trove's API answers, and each database's status",
        command: "openstack database instance list --all-projects",
      },
    ],
  },
  {
    name: "dns",
    metrics: ["openstack_designate_*"],
    commands: [
      {
        purpose: "Whether Designate's API answers with this project's zones",
        command: "openstack zone list",
      },
    ],
  },
  {
    name: "key-manager",
    metrics: ["openstack_barbican_*"],
    commands: [SECRETS],
  },
  {
    name: "object-store",
    metrics: ["openstack_object_store_*"],
    commands: [OBJECT_STORE_ACCOUNT],
  },
  {
    name: "gnocchi",
    metrics: ["openstack_gnocchi_*"],
    commands: [METRIC_STATUS],
  },
];

const DEPENDENCIES: ReadonlyArray<ServiceCommands> = [
  {
    name: "rabbitmq",
    metrics: ["rabbitmq_*", "erlang_*"],
    commands: [RABBITMQ_CLUSTER],
  },
  { name: "mariadb", metrics: ["mysql_*"], commands: [GALERA] },
  { name: "memcached", metrics: ["memcached_*"], commands: [MEMCACHED, TOKEN] },
  { name: "haproxy", metrics: ["haproxy_*"], commands: [HAPROXY, TOKEN] },
];

/*
 * The first group with a command for the series gives all of its own. So what a metric says of
 * the part comes before what a label can say, and a service's API is asked about when no part
 * of it is named.
 */
export const OPENSTACK_FIRST_COMMANDS: ReadonlyArray<
  ReadonlyArray<OpenStackPartCommands>
> = [
  // By the metric that is read.
  [
    // Workers and agents.
    {
      metrics: ["openstack_nova_agent_state"],
      commands: [COMPUTE_WORKER],
    },
    {
      metrics: ["openstack_nova_agent_state"],
      where: { service: ["nova-compute"] },
      commands: COMPUTE_HOST,
    },
    { metrics: ["openstack_cinder_agent_state"], commands: VOLUME_WORKER },
    { metrics: ["openstack_neutron_agent_state"], commands: [NETWORK_AGENT] },
    { metrics: ["openstack_heat_agent_state"], commands: [HEAT_ENGINES] },
    {
      metrics: ["openstack_container_infra_agent_state"],
      commands: [MAGNUM_CONDUCTORS],
    },
    {
      metrics: ["openstack_ironic_agent_state"],
      commands: [IRONIC_CONDUCTORS],
    },
    { metrics: ["openstack_sharev2_agent_state"], commands: [MANILA_SERVICES] },
    {
      metrics: ["openstack_designate_agent_state"],
      commands: [DESIGNATE_SERVICES],
    },

    // Instances, and what they run on.
    {
      metrics: ["openstack_nova_server_*", "openstack.instance.*"],
      commands: [
        {
          purpose: "The instance's status, host and any fault Nova recorded",
          command: "openstack server show {openstack.instance.id|uuid|id}",
        },
        {
          purpose: "What was done to the instance, and which step failed",
          command:
            "openstack server event list {openstack.instance.id|uuid|id} --long",
        },
      ],
    },
    {
      metrics: ["openstack_nova_server_*"],
      commands: [
        {
          purpose: "Its moves between hosts, and how each of them ended",
          command: "openstack server migration list --server {uuid|id}",
        },
      ],
    },
    {
      metrics: [
        "openstack_nova_server_status",
        "openstack_nova_instances_by_status",
      ],
      commands: [
        {
          purpose: "The instances in this status, across every project",
          command:
            "openstack server list --all-projects --status {status} --long",
        },
      ],
    },
    {
      metrics: ["openstack.hypervisor.instances.*"],
      commands: [
        {
          purpose: "The instances Nova has on this host",
          command:
            "openstack server list --all-projects --host {short hostname} --long",
        },
      ],
    },
    {
      metrics: [
        "openstack.hypervisor.instances.*",
        "openstack.instance.*",
        "openstack_nova_vcpus_*",
        "openstack_nova_memory_*",
        "openstack_nova_local_storage_*",
        "openstack_nova_free_disk_bytes",
        "openstack_nova_current_workload",
        "openstack_nova_running_vms",
        "openstack_placement_resource_*",
      ],
      commands: [HYPERVISOR],
    },
    {
      metrics: [
        "openstack_capacity_flavor_fits",
        "openstack_placement_flavor_fits",
      ],
      commands: [
        {
          purpose: "What the flavor asks for",
          command: "openstack flavor show {flavor_id}",
        },
        HYPERVISORS,
      ],
    },
    {
      metrics: ["openstack_nova_flavor"],
      commands: [
        {
          purpose: "What the flavor asks for",
          command: "openstack flavor show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_capacity_can_lose_a_host"],
      commands: [HYPERVISORS],
    },

    // What fills up: a zone's hosts, an external network's addresses, a storage pool.
    {
      metrics: [
        "openstack_capacity_allocated",
        "openstack_capacity_total",
        "openstack_capacity_days_until_full",
      ],
      where: { capacity_scope: ["zone"] },
      commands: [
        HYPERVISORS,
        {
          purpose: "What runs there, across every project",
          command: "openstack server list --all-projects --long",
        },
      ],
    },
    {
      metrics: [
        "openstack_capacity_allocated",
        "openstack_capacity_total",
        "openstack_capacity_days_until_full",
      ],
      where: { capacity_scope: ["external-ip-pool"] },
      commands: [
        {
          purpose: "How many addresses each of the network's subnets has left",
          command: "openstack ip availability show {capacity_id|capacity_name}",
        },
        {
          purpose:
            "The floating IPs taken from it, and the spare ones to release",
          command:
            "openstack floating ip list --network {capacity_id|capacity_name} --long",
        },
      ],
    },
    {
      metrics: [
        "openstack_capacity_allocated",
        "openstack_capacity_total",
        "openstack_capacity_days_until_full",
      ],
      where: { capacity_scope: ["storage-pool"] },
      commands: [
        STORAGE_POOLS,
        {
          purpose: "The volumes on it, across every project",
          command: "openstack volume list --all-projects --long",
        },
      ],
    },

    // Networks.
    {
      metrics: ["openstack_neutron_network_ip_availabilities_*"],
      commands: ADDRESSES_OF_NETWORK,
    },
    {
      metrics: ["openstack_neutron_network"],
      commands: [
        {
          purpose: "The network's status, and its subnets",
          command: "openstack network show {id}",
        },
        {
          purpose: "How many addresses each of the network's subnets has left",
          command: "openstack ip availability show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_neutron_subnet"],
      commands: [
        {
          purpose: "The subnet's addresses, gateway and name servers",
          command: "openstack subnet show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_neutron_subnets_*"],
      commands: [
        {
          purpose: "The subnet pool's prefixes, and what it hands out",
          command: "openstack subnet pool show {subnet_pool_id}",
        },
      ],
    },
    {
      metrics: [
        "openstack_neutron_l3_agent_of_router",
        "openstack_neutron_router",
      ],
      commands: ROUTER,
    },
    {
      metrics: ["openstack_neutron_routers_not_active"],
      commands: [ROUTERS, NETWORK_AGENTS],
    },
    {
      metrics: ["openstack_neutron_floating_ip"],
      commands: [
        {
          purpose: "The floating IP's status, and what it is attached to",
          command: "openstack floating ip show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_neutron_floating_ips_associated_not_active"],
      commands: [FLOATING_IPS, NETWORK_AGENTS],
    },
    {
      metrics: ["openstack_neutron_port"],
      commands: [
        {
          purpose: "The port's status, and what it is plugged into",
          command: "openstack port show {uuid}",
        },
      ],
    },
    {
      metrics: ["openstack_neutron_vpn_service"],
      commands: [
        {
          purpose: "The VPN service's status, and its router",
          command: "openstack vpn service show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_neutron_vpn_siteconnection"],
      commands: [
        {
          purpose: "The VPN connection's status, and its peer",
          command: "openstack vpn ipsec site connection show {id}",
        },
      ],
    },

    // Volumes and images.
    {
      metrics: ["openstack_cinder_pool_capacity_*"],
      commands: STORAGE_POOL,
    },
    {
      metrics: ["openstack_cinder_volume_gb", "openstack_cinder_volume_status"],
      commands: [VOLUME],
    },
    {
      metrics: [
        "openstack_cinder_volume_gb",
        "openstack_cinder_volume_status",
        "openstack_cinder_volume_status_counter",
      ],
      commands: [
        {
          purpose: "The volumes in this status, across every project",
          command:
            "openstack volume list --all-projects --status {status} --long",
        },
      ],
    },
    {
      metrics: ["openstack_cinder_snapshot_gb"],
      commands: [
        {
          purpose: "The snapshot's status, and the volume it is of",
          command: "openstack volume snapshot show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_cinder_backup_gb"],
      commands: [
        {
          purpose: "The backup's status, and why it failed if it did",
          command: "openstack volume backup show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_glance_image_*"],
      commands: [
        {
          purpose: "The image's status, and its size",
          command: "openstack image show {id}",
        },
      ],
    },

    // Projects.
    {
      metrics: [
        "openstack_nova_limits_*",
        "openstack_cinder_limits_*",
        "openstack_nova_quota_*",
        "openstack_cinder_volume_type_quota_gigabytes",
        "openstack_nova_instances_by_project",
      ],
      commands: PROJECT,
    },
    { metrics: ["openstack_neutron_quota_*"], commands: [PROJECT_QUOTAS] },
    {
      metrics: ["openstack_identity_project_info"],
      commands: [
        {
          purpose: "The project, its domain and whether it is enabled",
          command: "openstack project show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_identity_domain_info"],
      commands: [
        {
          purpose: "The domain, and whether it is enabled",
          command: "openstack domain show {id}",
        },
      ],
    },

    // Stacks and Kubernetes clusters.
    {
      metrics: ["openstack_heat_stack_status"],
      commands: [
        {
          purpose: "The stack's status, and why it has it",
          command: "openstack stack show {id}",
        },
        {
          purpose: "Which of its resources failed, and with what error",
          command: "openstack stack failures list {id}",
        },
        {
          purpose: "What was done to the stack, step by step",
          command: "openstack stack event list {id}",
        },
        HEAT_ENGINES,
      ],
    },
    {
      metrics: ["openstack_heat_stack_status_counter"],
      commands: [
        {
          purpose: "Each stack's status, across every project",
          command: "openstack stack list --all-projects",
        },
      ],
    },
    {
      metrics: ["openstack_container_infra_cluster_*"],
      commands: [
        {
          purpose: "The cluster's status and health, and why it has them",
          command: "openstack coe cluster show {uuid}",
        },
        {
          purpose: "Which resources of its stack failed, and with what error",
          command: "openstack stack failures list {stack_id}",
        },
        MAGNUM_CONDUCTORS,
      ],
    },

    // Bare metal nodes and shares.
    {
      metrics: ["openstack_ironic_node*"],
      commands: [
        {
          purpose: "The node's state, its last error and why it is held back",
          command: "openstack baremetal node show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_sharev2_share_gb", "openstack_sharev2_share_status"],
      commands: [
        {
          purpose: "The share's status, and the host it is on",
          command: "openstack share show {id}",
        },
        {
          purpose: "What Manila told the share's owner went wrong",
          command: "openstack share message list --resource-id {id}",
        },
        MANILA_SERVICES,
      ],
    },
    {
      metrics: [
        "openstack_sharev2_share_gb",
        "openstack_sharev2_share_status",
        "openstack_sharev2_share_status_counter",
      ],
      commands: [
        {
          purpose: "The shares in this status, across every project",
          command: "openstack share list --all-projects --status {status}",
        },
      ],
    },

    // Load balancers.
    {
      metrics: ["openstack_loadbalancer_amphora_status"],
      commands: [
        {
          purpose: "The amphora's status, its role and its instance",
          command: "openstack loadbalancer amphora show {id}",
        },
      ],
    },
    {
      metrics: [
        "openstack_loadbalancer_loadbalancer_status",
        "openstack_loadbalancer_amphora_status",
      ],
      commands: LOAD_BALANCER,
    },
    {
      metrics: ["openstack_loadbalancer_pool_status"],
      commands: [
        {
          purpose: "The pool's members, and which of them answer",
          command: "openstack loadbalancer member list {id}",
        },
        {
          purpose: "The pool's status, and its health monitor",
          command: "openstack loadbalancer pool show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_loadbalancer_listener_status"],
      commands: [
        {
          purpose: "The listener's status, and its pool",
          command: "openstack loadbalancer listener show {id}",
        },
        {
          purpose: "The load balancer's status, and what it is made of",
          command: "openstack loadbalancer show {loadbalancer_id}",
        },
      ],
    },
    {
      metrics: ["openstack_loadbalancer_member_status"],
      commands: [
        {
          purpose: "The member's status, and the address it is asked at",
          command: "openstack loadbalancer member show {pool_id} {id}",
        },
        {
          purpose: "The pool's members, and which of them answer",
          command: "openstack loadbalancer member list {pool_id}",
        },
      ],
    },
    {
      metrics: ["openstack_loadbalancer_stats_*"],
      commands: [
        {
          purpose: "The load balancer's connections, traffic and errors",
          command: "openstack loadbalancer stats show {id}",
        },
        {
          purpose: "The load balancer's status, and what it is made of",
          command: "openstack loadbalancer show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_loadbalancer_listener_stats_*"],
      commands: [
        {
          purpose: "The listener's connections, traffic and errors",
          command: "openstack loadbalancer listener stats show {id}",
        },
        {
          purpose: "The listener's status, and its pool",
          command: "openstack loadbalancer listener show {id}",
        },
      ],
    },

    // Databases and DNS.
    {
      metrics: ["openstack_trove_instance_*"],
      commands: [
        {
          purpose: "The database's status, its volume and any fault",
          command: "openstack database instance show {id}",
        },
      ],
    },
    {
      metrics: ["openstack_designate_zone_status"],
      commands: [...ZONE, DESIGNATE_SERVICES],
    },
    {
      metrics: ["openstack_designate_recordsets_status"],
      commands: [
        {
          purpose: "The recordset's status, and the addresses it answers with",
          command: "openstack recordset show {zone_id} {id} --all-projects",
        },
      ],
    },
    {
      metrics: ["openstack_designate_recordsets*"],
      commands: [RECORDSETS, ...ZONE],
    },

    // The object store.
    {
      metrics: [
        "openstack_object_store_bytes",
        "openstack_object_store_objects",
      ],
      commands: [
        {
          purpose: "How much the container holds, and in how many objects",
          command: "openstack container show {container_name}",
        },
        OBJECT_STORE_ACCOUNT,
      ],
    },
    {
      metrics: ["openstack_object_store_recon_rings_differ*"],
      commands: [
        {
          purpose: "Which storage servers have another ring, on the proxy",
          command: "swift-recon --md5",
        },
      ],
    },
    {
      metrics: [
        "openstack_object_store_recon_replication_*",
        "openstack_object_store_recon_oldest_*",
      ],
      commands: [
        {
          purpose:
            "When each storage server last finished replicating, on the proxy",
          command: "swift-recon --replication",
        },
      ],
    },
    {
      metrics: ["openstack_object_store_recon_*"],
      commands: [OBJECT_STORE_ACCOUNT],
    },

    // What the agent's own checks tried.
    {
      metrics: ["openstack_check_api_*"],
      commands: [
        {
          purpose: "The public address the check reached this service at",
          command:
            "openstack endpoint list[ --service {service_type}] --interface public",
        },
      ],
    },
    {
      metrics: ["openstack_check_certificate_expiry_days"],
      commands: [
        {
          purpose: "The certificate that is served there, and when it expires",
          command:
            "openssl s_client -connect {host}:{port} -servername {host} </dev/null | openssl x509 -noout -subject -issuer -enddate",
        },
        PUBLIC_ENDPOINTS,
      ],
    },
    {
      metrics: ["openstack_check_lifecycle_phase_success"],
      where: { phase: ["boot"] },
      commands: [COMPUTE_SERVICES],
    },
    {
      metrics: ["openstack_check_lifecycle_phase_success"],
      where: { phase: ["volume"] },
      commands: [VOLUME_SERVICES],
    },
    {
      metrics: ["openstack_check_lifecycle_phase_success"],
      where: { phase: ["floating_ip"] },
      commands: [NETWORK_AGENTS],
    },
    {
      metrics: ["openstack_check_lifecycle_step_*"],
      where: { step: ["server_*"] },
      commands: [COMPUTE_SERVICES],
    },
    {
      metrics: ["openstack_check_lifecycle_step_*"],
      where: { step: ["volume_*"] },
      commands: [VOLUME_SERVICES],
    },
    {
      metrics: ["openstack_check_lifecycle_step_*"],
      where: { step: ["floating_ip_*", "security_group_*", "ping"] },
      commands: [NETWORK_AGENTS],
    },
    {
      metrics: ["openstack_check_lifecycle_step_*"],
      where: { step: ["token", "credential_check"] },
      commands: [TOKEN],
    },

    // What the cloud stands on: RabbitMQ.
    {
      metrics: ["rabbitmq_alarms_memory_used_watermark"],
      commands: [
        {
          purpose: "What holds the node's memory, on that machine",
          command: "rabbitmq-diagnostics memory_breakdown",
        },
        {
          purpose: "Which queues hold messages, and how much memory each takes",
          command: "rabbitmqctl list_queues name messages memory",
        },
      ],
    },
    {
      metrics: ["rabbitmq_alarms_free_disk_space_watermark"],
      commands: [
        {
          purpose: "What fills the disk, on that machine",
          command: "df -h",
        },
        RABBITMQ_NODE,
      ],
    },
    {
      metrics: ["rabbitmq_process_*"],
      commands: [
        {
          purpose: "Who holds the node's connections",
          command: "rabbitmqctl list_connections",
        },
        RABBITMQ_NODE,
      ],
    },
    {
      metrics: ["rabbitmq_queue_messages*"],
      commands: [
        {
          purpose:
            "Which queues hold what was not acknowledged, and who reads them",
          command:
            "rabbitmqctl list_queues name messages_unacknowledged consumers",
        },
      ],
    },
    {
      metrics: ["rabbitmq_detailed_queue_*"],
      commands: [
        {
          purpose: "Which queues hold messages, and who reads them",
          command:
            "rabbitmqctl list_queues[ --vhost {vhost}] name messages consumers",
        },
      ],
    },
    {
      metrics: ["erlang_vm_dist_node_state", "rabbitmq_connections"],
      commands: [RABBITMQ_CLUSTER],
    },

    // MariaDB and Memcached.
    {
      metrics: [
        "mysql_up",
        "mysql_global_status_wsrep_*",
        "mysql_global_variables_wsrep_*",
      ],
      commands: [GALERA],
    },
    {
      metrics: [
        "mysql_global_status_threads_connected",
        "mysql_global_variables_max_connections",
        "mysql_slow_queries_increase",
      ],
      commands: [DATABASE_SESSIONS],
    },
    { metrics: ["memcached_up"], commands: [MEMCACHED, TOKEN] },
    {
      metrics: ["memcached_items_evicted_increase"],
      commands: [MEMCACHED_STATS],
    },
    {
      metrics: ["memcached_current_connections", "memcached_commands_increase"],
      commands: [TOKEN, MEMCACHED_STATS],
    },

    // HAProxy.
    { metrics: ["haproxy_*"], commands: [API_BEHIND_HAPROXY] },
    {
      metrics: ["haproxy_backend_http_responses_increase"],
      commands: [TOKEN],
    },

    // OVN, Open vSwitch and libvirt.
    { metrics: ["ovnc_*"], commands: [OVN_CONTROLLER, NETWORK_AGENTS] },
    {
      metrics: ["ovn_raft_cluster_leader"],
      where: { database: ["OVN_Southbound"] },
      commands: [
        {
          purpose: "Who leads this database, on each of its members",
          command:
            "ovn-appctl -t /var/run/ovn/ovnsb_db.ctl cluster/status OVN_Southbound",
        },
      ],
    },
    {
      metrics: ["ovn_raft_cluster_leader"],
      where: { database: ["OVN_Northbound"] },
      commands: [
        {
          purpose: "Who leads this database, on each of its members",
          command:
            "ovn-appctl -t /var/run/ovn/ovnnb_db.ctl cluster/status OVN_Northbound",
        },
      ],
    },
    {
      metrics: ["ovn_northd_status"],
      commands: [
        {
          purpose: "Whether this ovn-northd is the active one, on each of them",
          command: "ovn-appctl -t ovn-northd status",
        },
      ],
    },
    {
      metrics: ["ovs_interface_tx_errors_increase"],
      commands: [
        {
          purpose:
            "Open vSwitch's interfaces and their errors, on that machine",
          command: "ovs-vsctl list interface",
        },
        {
          purpose: "The machine's own interfaces, their errors and drops",
          command: "ip -s link",
        },
      ],
    },
    {
      metrics: ["ovs_memory_rules_total", "ovs_build_info"],
      commands: OPEN_VSWITCH,
    },
    {
      metrics: ["libvirt_up"],
      commands: [
        {
          purpose: "Whether libvirt runs, on that machine",
          command: "systemctl status libvirtd",
        },
        {
          purpose: "The same on Kolla-Ansible, where it is a container",
          command: "docker ps --all --filter name=nova_libvirt",
        },
        COMPUTE_SERVICES,
      ],
    },
  ],

  // By a label that only one kind of part has.
  [
    { where: { service: ["nova-*"] }, commands: [COMPUTE_WORKER] },
    { where: { service: ["nova-compute"] }, commands: COMPUTE_HOST },
    { where: { service: ["cinder-*"] }, commands: VOLUME_WORKER },
    {
      where: { service: ["neutron-*", "ovn-*", "ironic-neutron-agent"] },
      commands: [NETWORK_AGENT],
    },
    { where: { service: ["heat-*"] }, commands: [HEAT_ENGINES] },
    { where: { service: ["magnum-*"] }, commands: [MAGNUM_CONDUCTORS] },
    { where: { service: ["ironic-conductor"] }, commands: [IRONIC_CONDUCTORS] },
    { where: { service: ["manila-*"] }, commands: [MANILA_SERVICES] },
    { where: { service: ["designate-*"] }, commands: [DESIGNATE_SERVICES] },
    { where: { service: [""] }, commands: [HYPERVISOR] },
    {
      commands: [
        {
          purpose: "The instance's status, host and any fault Nova recorded",
          command: "openstack server show {openstack.instance.id}",
        },
        {
          purpose: "What was done to the instance, and which step failed",
          command: "openstack server event list {openstack.instance.id} --long",
        },
        {
          purpose: "The router's status and its external gateway",
          command: "openstack router show {router_id}",
        },
        {
          purpose: "Which L3 agents hold the router, and which is active",
          command: "openstack network agent list --router {router_id} --long",
        },
        ...ADDRESSES_OF_NETWORK,
      ],
    },
    { where: { volume_type: ["*"] }, commands: [VOLUME] },
    { where: { volume_backend_name: ["*"] }, commands: STORAGE_POOL },
    {
      commands: [
        {
          purpose: "The load balancer's status, and what it is made of",
          command: "openstack loadbalancer show {loadbalancer_id}",
        },
        RECORDSETS,
        ...PROJECT,
      ],
    },
  ],

  // By the service, or what the cloud stands on, when no part of it is named.
  [
    ...SERVICES.flatMap(
      (service: ServiceCommands): Array<OpenStackPartCommands> => {
        return [
          { metrics: service.metrics, commands: service.commands },
          {
            where: { openstack_service: [service.name] },
            commands: service.commands,
          },
        ];
      },
    ),
    ...DEPENDENCIES.flatMap(
      (dependency: ServiceCommands): Array<OpenStackPartCommands> => {
        return [
          { metrics: dependency.metrics, commands: dependency.commands },
          {
            metrics: ["up"],
            where: { openstack_dependency: [dependency.name] },
            commands: dependency.commands,
          },
        ];
      },
    ),
    {
      metrics: ["up"],
      where: { openstack_dependency: ["network"] },
      commands: [
        {
          purpose:
            "Whether the exporter answers, from the agent's machine (1981 is its usual port)",
          command: "curl -sS http://{openstack_exporter_host}:1981/metrics",
        },
      ],
    },
    { metrics: ["ovn*", "ovs_*"], commands: [NETWORK_AGENTS] },
    {
      metrics: ["up"],
      where: { openstack_dependency: ["libvirt"] },
      commands: [
        {
          purpose:
            "Whether the exporter answers, from the agent's machine (9177 is its usual port)",
          command: "curl -sS http://{openstack_exporter_host}:9177/metrics",
        },
      ],
    },
    { metrics: ["libvirt_*"], commands: [COMPUTE_SERVICES] },
    { metrics: ["openstack_check_token_*"], commands: [TOKEN] },
    {
      metrics: ["openstack_check_lifecycle_*"],
      commands: [COMPUTE_SERVICES, NETWORK_AGENTS, VOLUME_SERVICES],
    },
  ],

  // Where this region's APIs are: for a series that nothing above knows.
  [{ commands: [ENDPOINTS] }],
];
