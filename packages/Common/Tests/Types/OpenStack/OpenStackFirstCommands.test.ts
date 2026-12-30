import { JSONObject } from "../../../Types/JSON";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../Types/Monitor/MonitorType";
import {
  OpenStackAlertTemplate,
  getAllOpenStackAlertTemplates,
} from "../../../Types/Monitor/OpenStackAlertTemplates";
import {
  OpenStackMetricDefinition,
  getAllOpenStackMetrics,
} from "../../../Types/Monitor/OpenStackMetricCatalog";
import SeriesDebugHints, {
  SeriesDebugCommand,
  SeriesMetricRead,
} from "../../../Types/Monitor/SeriesContext/SeriesDebugHints";
import ObjectID from "../../../Types/ObjectID";
import {
  OPENSTACK_FIRST_COMMANDS,
  OpenStackFirstCommand,
  OpenStackPartCommands,
} from "../../../Types/OpenStack/OpenStackFirstCommands";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT AN OPENSTACK INCIDENT SUGGESTS TO RUN IS ABOUT THE PART IT NAMES (#18689).
 *
 * Every template and every metric of the catalog is held to the one table of first commands
 * (OPENSTACK_FIRST_COMMANDS): a command for that kind of part and for no other, those that the
 * template's own text names, and none that changes anything.
 *
 * The Rust server writes the same commands into an incident's description, from the same table
 * as JSON. When this test says that a file has to follow, run it once with
 * UPDATE_RUST_OPENSTACK_FIRST_COMMANDS=1 and then: cargo test -p ou-monitor-text series_words.
 */

const RUST: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-monitor-text",
);

const REGION: string = "openstack.region.name";
const FALLBACK: string = "openstack endpoint list";

interface Case {
  name: string;
  labels: JSONObject;
  metricsRead: Array<SeriesMetricRead>;
}

const CATALOG: ReadonlyArray<OpenStackMetricDefinition> =
  getAllOpenStackMetrics();

const TEMPLATES: ReadonlyArray<OpenStackAlertTemplate> =
  getAllOpenStackAlertTemplates();

// The worker that each service's templates are about, where the query does not say it.
const WORKER_OF_METRIC: Readonly<Record<string, string>> = {
  openstack_neutron_agent_state: "neutron-openvswitch-agent",
  openstack_cinder_agent_state: "cinder-volume",
  openstack_heat_agent_state: "heat-engine",
  openstack_container_infra_agent_state: "magnum-conductor",
  openstack_ironic_agent_state: "ironic-conductor",
  openstack_sharev2_agent_state: "manila-share",
  openstack_designate_agent_state: "designate-worker",
};

// Labels whose values are different kinds of part.
const KINDS_BY_LABEL: Readonly<Record<string, ReadonlyArray<string>>> = {
  capacity_scope: ["zone", "external-ip-pool", "storage-pool"],
  database: ["OVN_Southbound", "OVN_Northbound"],
};

function valueOf(key: string, metricsRead: Array<SeriesMetricRead>): string {
  for (const read of metricsRead) {
    if (typeof read.attributes[key] === "string") {
      return read.attributes[key] as string;
    }
  }

  const metricName: string = metricsRead[0]!.metricName;

  if (key === "service" && WORKER_OF_METRIC[metricName]) {
    return WORKER_OF_METRIC[metricName]!;
  }

  if (key === "openstack_service") {
    return (
      CATALOG.find((metric: OpenStackMetricDefinition): boolean => {
        return metric.metricName === metricName;
      })?.service || ""
    );
  }

  return key === REGION ? "RegionOne" : `a-${key.replace(/[._]/g, "-")}`;
}

// The series a template opens an incident for, one for each kind of part it can be about.
function casesOf(template: OpenStackAlertTemplate): Array<Case> {
  const step: MonitorStep = template.getMonitorStep({
    cloudIdentifier: "cloud",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
    monitorName: template.name,
  });
  const view: ReturnType<typeof MonitorStep.getMetricsViewConfig> =
    MonitorStep.getMetricsViewConfig(step);
  const metricsRead: Array<SeriesMetricRead> =
    SeriesDebugHints.getMetricsReadBy(view);

  const keys: Set<string> = new Set<string>();

  for (const query of view?.queryConfigs || []) {
    for (const key of query.metricQueryData.groupByAttributeKeys || []) {
      keys.add(key);
    }
  }

  // One incident for a whole cloud names no part of it.
  let cases: Array<Case> =
    keys.size > 0 ? [{ name: template.id, labels: {}, metricsRead }] : [];

  for (const key of keys) {
    const kinds: ReadonlyArray<string> = KINDS_BY_LABEL[key] || [];

    cases = cases.flatMap((item: Case): Array<Case> => {
      return (kinds.length > 0 ? kinds : [valueOf(key, metricsRead)]).map(
        (value: string): Case => {
          return {
            name: kinds.length > 0 ? `${item.name}, ${value}` : item.name,
            labels: { ...item.labels, [key]: value },
            metricsRead,
          };
        },
      );
    });
  }

  return cases;
}

function commandsOf(item: {
  labels: JSONObject;
  metricsRead: Array<SeriesMetricRead>;
}): Array<string> {
  return SeriesDebugHints.getDebugCommands({
    monitorType: MonitorType.OpenStack,
    seriesLabels: item.labels,
    metricsRead: item.metricsRead,
  }).map((command: SeriesDebugCommand): string => {
    return command.command.replace(/ --os-region-name \S+/, "");
  });
}

function seriesOf(
  labels: JSONObject,
  metricName: string,
  attributes: JSONObject = {},
): { labels: JSONObject; metricsRead: Array<SeriesMetricRead> } {
  return { labels, metricsRead: [{ metricName, attributes }] };
}

const EVERY_COMMAND: ReadonlyArray<OpenStackFirstCommand> =
  OPENSTACK_FIRST_COMMANDS.flatMap(
    (
      parts: ReadonlyArray<OpenStackPartCommands>,
    ): Array<OpenStackFirstCommand> => {
      return parts.flatMap(
        (part: OpenStackPartCommands): ReadonlyArray<OpenStackFirstCommand> => {
          return part.commands;
        },
      );
    },
  );

describe("the first commands of every OpenStack template", () => {
  // Commands that a template's text names and its incident does not suggest, and why.
  const LEFT_OUT: Readonly<Record<string, ReadonlyArray<string>>> = {
    // They change something.
    "openstack-compute-service-disabled": [
      "openstack compute service set --disable",
    ],
    "openstack-instance-stuck-in-verify-resize": [
      "openstack server resize confirm <instance>",
      "openstack server resize revert <instance>",
    ],
    "openstack-bare-metal-node-maintenance-too-long": [
      "openstack baremetal node maintenance unset <node>",
    ],
    "openstack-database-volume-nearly-full": [
      "openstack database instance resize volume",
    ],
    "openstack-mariadb-cluster-down": ["galera_new_cluster"],
    "openstack-ovs-database-not-read": [
      "docker restart prometheus_openstack_network_exporter",
    ],
    // The series does not have what they name.
    "openstack-instances-in-error": ["openstack server show"],
    "openstack-bare-metal-power-state-unexpected": ["openstack server show"],
    "openstack-router-not-active": ["openstack router show"],
    "openstack-volumes-in-error": ["openstack volume show"],
    "openstack-container-cluster-failed": [
      "openstack stack failures list <stack_id>",
    ],
    "openstack-flavor-cannot-be-placed": [
      "openstack allocation candidate list --resource VCPU=<vcpus> --resource MEMORY_MB=<ram> --resource DISK_GB=<disk>",
    ],
    "openstack-haproxy-backend-down": [
      "echo 'show servers state' | socat stdio <admin socket>",
    ],
  };

  // How a command begins.
  const COMMAND: RegExp =
    /^(openstack|rabbitmq|galera|SHOW|echo|df|docker|systemctl|ovn-|ovs-|ip|swift-recon) ?/;

  // The commands in a text, each between backticks.
  function namedIn(text: string): Array<string> {
    return [...text.matchAll(/`([^`]+)`/g)]
      .map((match: RegExpMatchArray): string => {
        return match[1]!;
      })
      .filter((named: string): boolean => {
        return COMMAND.test(named);
      })
      .filter((named: string): boolean => {
        // A metric or a service of that name is no command.
        return named.includes(" ") || named === "galera_new_cluster";
      });
  }

  // Whether `command` has the words of `named`, in their order and whatever it names.
  function covers(command: string, named: string): boolean {
    const words: Array<string> = command.replace(/["']/g, " ").split(/\s+/);

    // Its words, and what stands in place of a name: "<stack_id>", "<admin socket>".
    const parts: Array<string> =
      named
        .replace(/ -c \S+$/, "")
        .replace(/["']/g, " ")
        .match(/<[^>]*>|[^\s<]+/g) || [];

    return parts
      .filter((part: string): boolean => {
        return !part.startsWith("<");
      })
      .every((word: string): boolean => {
        const at: number = words.findIndex((candidate: string): boolean => {
          return (
            candidate === word ||
            (candidate.endsWith("%") && word.startsWith(candidate.slice(0, -1)))
          );
        });
        words.splice(0, at + 1);
        return at >= 0;
      });
  }

  test("are held for each of them but the one of a whole cloud", () => {
    expect(TEMPLATES.length).toBeGreaterThan(100);
    expect(
      TEMPLATES.filter((template: OpenStackAlertTemplate): boolean => {
        return casesOf(template).length === 0;
      }).map((template: OpenStackAlertTemplate): string => {
        return template.id;
      }),
    ).toEqual(["openstack-cloud-stopped-reporting"]);
  });

  for (const template of TEMPLATES) {
    for (const item of casesOf(template)) {
      test(`${item.name}: commands for its own part, those its text names`, () => {
        const suggested: Array<string> = commandsOf(item);
        const named: Array<string> = namedIn(template.description);

        expect(suggested.length).toBeGreaterThan(0);

        // Where the region's APIs are is said when nothing else is known of a series.
        if (suggested.join() === FALLBACK) {
          expect(named).toContain(FALLBACK);
        }

        // One about several kinds of part names a command for each: this case is one of them.
        if (item.name === template.id) {
          expect(
            named.filter((command: string): boolean => {
              return !suggested.some((other: string): boolean => {
                return covers(other, command);
              });
            }),
          ).toEqual(LEFT_OUT[template.id] || []);
        }
      });
    }
  }
});

describe("the first commands of every OpenStack metric", () => {
  // Who answers a command. The CLI's others are asked of any service's part.
  const ANSWERED_BY: Readonly<Record<string, ReadonlyArray<string>>> = {
    "openstack compute service ": ["compute"],
    "openstack server ": ["compute"],
    "openstack hypervisor ": ["compute"],
    "openstack flavor ": ["compute"],
    "openstack limits ": ["compute", "volume"],
    "openstack quota ": ["compute", "volume", "network"],
    "openstack network ": ["network"],
    "openstack router ": ["network"],
    "openstack floating ip ": ["network"],
    "openstack ip availability ": ["network"],
    "openstack subnet ": ["network"],
    "openstack port ": ["network"],
    "openstack vpn ": ["network"],
    "openstack volume ": ["volume"],
    "openstack image ": ["image"],
    "openstack stack ": ["orchestration"],
    "openstack orchestration ": ["orchestration"],
    "openstack coe ": ["container-infra"],
    "openstack baremetal ": ["baremetal"],
    "openstack share ": ["sharev2"],
    "openstack loadbalancer ": ["load-balancer"],
    "openstack database ": ["database"],
    "openstack zone ": ["dns"],
    "openstack recordset ": ["dns"],
    "openstack dns ": ["dns"],
    "openstack object store ": ["object-store"],
    "openstack container ": ["object-store"],
    "openstack metric ": ["gnocchi"],
    "openstack secret ": ["key-manager"],
    "openstack token ": ["identity"],
    "openstack project ": ["identity"],
    "openstack domain ": ["identity"],
    "openstack endpoint ": ["identity", "placement"],
    "openstack catalog ": ["rating"],
  };

  /*
   * Whose parts belong to another service too: Placement's are Nova's hosts and flavors, a
   * Kubernetes cluster is a stack, and the agent's own checks try all of a cloud.
   */
  const ALSO_OF: Readonly<Record<string, ReadonlyArray<string>>> = {
    placement: ["compute"],
    "container-infra": ["orchestration"],
    network: ["network"],
    libvirt: ["compute"],
    memcached: ["identity"],
    haproxy: ["identity"],
  };

  function mayAnswer(metric: OpenStackMetricDefinition): Array<string> {
    if (metric.metricName.startsWith("openstack_check_")) {
      return ["compute", "network", "volume", "identity"];
    }

    // Of the agent's own reading of every service.
    if (["up", "scrape_samples_scraped"].includes(metric.metricName)) {
      return ["identity"];
    }

    return [metric.service, metric.dependency].flatMap(
      (name: string | undefined): Array<string> => {
        return name ? [name, ...(ALSO_OF[name] || [])] : [];
      },
    );
  }

  test.each(
    CATALOG.map(
      (
        metric: OpenStackMetricDefinition,
      ): [string, OpenStackMetricDefinition] => {
        return [metric.metricName, metric];
      },
    ),
  )(
    "%s: asks the service that has the part",
    (_name: string, metric: OpenStackMetricDefinition) => {
      const labels: JSONObject = { [REGION]: "RegionOne" };

      for (const key of metric.identityAttributes || []) {
        labels[key] = `a-${key}`;
      }

      const suggested: Array<string> = commandsOf(
        seriesOf(labels, metric.metricName),
      );

      expect(suggested.length).toBeGreaterThan(0);

      for (const command of suggested) {
        if (!command.startsWith("openstack ")) {
          // On a machine, about what the cloud stands on, or where the CLI does not ask.
          expect(
            metric.dependency ||
              metric.metricName.startsWith("openstack_object_store_recon_") ||
              metric.metricName === "openstack_check_certificate_expiry_days",
          ).toBeTruthy();
          continue;
        }

        const answeredBy: string | undefined = Object.keys(ANSWERED_BY).find(
          (start: string): boolean => {
            return command.startsWith(start);
          },
        );

        expect([command, answeredBy]).not.toEqual([command, undefined]);
        expect(
          ANSWERED_BY[answeredBy!]!.filter((service: string): boolean => {
            return mayAnswer(metric).includes(service);
          }),
        ).not.toEqual([]);
      }

      // A series with an id of its own gets a command that names it, except a worker's.
      if (
        metric.identityAttributes?.some((key: string): boolean => {
          return ["id", "uuid"].includes(key);
        }) &&
        !metric.metricName.endsWith("_agent_state")
      ) {
        expect(suggested.join("\n")).toMatch(/ a-(id|uuid|hostname)\b/);
      }
    },
  );

  test("every row of the table is about a metric that is read, or about a label", () => {
    const unknown: Array<string> = OPENSTACK_FIRST_COMMANDS.flatMap(
      (parts: ReadonlyArray<OpenStackPartCommands>): Array<string> => {
        return parts.flatMap((part: OpenStackPartCommands): Array<string> => {
          return (part.metrics || []).filter((pattern: string): boolean => {
            return !CATALOG.some(
              (metric: OpenStackMetricDefinition): boolean => {
                return pattern.endsWith("*")
                  ? metric.metricName.startsWith(pattern.slice(0, -1))
                  : metric.metricName === pattern;
              },
            );
          });
        });
      },
    );

    expect(unknown).toEqual([]);
  });
});

describe("the table of first commands", () => {
  // The ways to read that it uses, with X for what a command names of the series.
  const READS: ReadonlyArray<RegExp> = [
    /^openstack [a-z0-9 ]+ (show|list|status)( [\w -]+)?$/,
    /^openstack token issue$/,
    /^rabbitmqctl (cluster_status|list_connections|list_queues [\w -]+)$/,
    /^rabbitmq-diagnostics (memory_breakdown|status)$/,
    /^mariadb -u root -p -e "SHOW [^;"]*"$/,
    /^systemctl status [a-z-]+$/,
    /^docker ps --all --filter name=[a-z_]+$/,
    /^echo stats \| nc localhost 11211$/,
    /^ovn-appctl -t [\w./-]+ (status|cluster\/status \w+)$/,
    /^ovs-vsctl (show|list interface)$/,
    /^ip -s link$/,
    /^df -h$/,
    /^swift-recon --(md5|replication)$/,
    /^curl -sS http:\/\/X:\d+\/metrics$/,
    /^openssl s_client -connect X:X -servername X <\/dev\/null \| openssl x509 -noout -subject -issuer -enddate$/,
  ];

  function onlyReads(command: string): boolean {
    const written: string = command
      .replace(/\{[^}]*\}/g, "X")
      .replace(/[[\]]/g, "");

    return READS.some((read: RegExp): boolean => {
      return read.test(written);
    });
  }

  test("has no command that changes anything", () => {
    expect(
      EVERY_COMMAND.map((command: OpenStackFirstCommand): string => {
        return command.command;
      }).filter((command: string): boolean => {
        return !onlyReads(command);
      }),
    ).toEqual([]);

    // The check above can fail.
    expect(
      [
        "openstack baremetal node maintenance unset {id}",
        "openstack server show {id}; openstack server delete {id}",
        "openstack compute service set --disable {hostname}",
      ].filter(onlyReads),
    ).toEqual([]);
  });
});

describe("a part of a cloud is told by the metric that its check reads", () => {
  test("a Kubernetes cluster is no instance, and neither is a port", () => {
    const uuid: string = "6a0f1c2e-0000-4000-8000-000000000001";

    expect(
      commandsOf(
        seriesOf(
          { uuid, name: "k8s" },
          "openstack_container_infra_cluster_status",
        ),
      ),
    ).toEqual([
      `openstack coe cluster show ${uuid}`,
      "openstack coe service list",
    ]);
    expect(commandsOf(seriesOf({ uuid }, "openstack_neutron_port"))).toEqual([
      `openstack port show ${uuid}`,
    ]);
    expect(
      commandsOf(seriesOf({ uuid }, "openstack_nova_server_status"))[0],
    ).toBe(`openstack server show ${uuid}`);
    // Without what was read, nothing says whose it is.
    expect(commandsOf({ labels: { uuid }, metricsRead: [] })).toEqual([
      FALLBACK,
    ]);
  });

  test.each([
    [
      "heat-engine",
      "openstack_heat_agent_state",
      "openstack orchestration service list",
    ],
    [
      "magnum-conductor",
      "openstack_container_infra_agent_state",
      "openstack coe service list",
    ],
    [
      "manila-share",
      "openstack_sharev2_agent_state",
      "openstack share service list",
    ],
    [
      "ironic-conductor",
      "openstack_ironic_agent_state",
      "openstack baremetal conductor list",
    ],
    [
      "designate-worker",
      "openstack_designate_agent_state",
      "openstack dns service list",
    ],
  ])(
    "a %s is looked for among its own service's, not among Neutron's agents",
    (service: string, metricName: string, command: string) => {
      const labels: JSONObject = { hostname: "ctl-01", service };

      expect(commandsOf(seriesOf(labels, metricName))).toEqual([command]);
      // The name of a worker says it too.
      expect(commandsOf({ labels, metricsRead: [] })).toEqual([command]);
    },
  );

  test("an instance is looked up whoever read it", () => {
    for (const metricName of [
      "openstack.instance.cpu.utilization",
      "openstack.instance.disk.read.latency",
    ]) {
      expect(
        commandsOf(seriesOf({ "openstack.instance.id": "i-1" }, metricName)),
      ).toEqual([
        "openstack server show i-1",
        "openstack server event list i-1 --long",
      ]);
    }
  });

  test("a status is asked for among the parts that have it", () => {
    const labels: JSONObject = { status: "ERROR" };

    expect(
      commandsOf(seriesOf(labels, "openstack_nova_instances_by_status")),
    ).toEqual(["openstack server list --all-projects --status ERROR --long"]);
    expect(
      commandsOf(seriesOf(labels, "openstack_trove_instance_status")),
    ).toEqual(["openstack database instance list --all-projects"]);
  });

  test("a query's own filter tells what the series does not say", () => {
    const labels: JSONObject = { openstack_exporter_host: "10.0.0.21" };

    expect(
      commandsOf(seriesOf(labels, "up", { openstack_dependency: "rabbitmq" })),
    ).toEqual(["rabbitmqctl cluster_status"]);
    expect(
      commandsOf(seriesOf(labels, "up", { openstack_dependency: "libvirt" })),
    ).toEqual(["curl -sS http://10.0.0.21:9177/metrics"]);
    // And what the series says goes first.
    expect(
      commandsOf(
        seriesOf(
          { ...labels, phase: "volume" },
          "openstack_check_lifecycle_phase_success",
          {
            phase: "boot",
          },
        ),
      ),
    ).toEqual(["openstack volume service list --long"]);
  });

  test("Nova is asked with the short name of a host, and an address stays whole", () => {
    const hostOf: (hostname: string) => string = (hostname: string): string => {
      return commandsOf(
        seriesOf(
          { hostname },
          "openstack.hypervisor.instances.cpu.utilization",
        ),
      )[0]!;
    };

    expect(hostOf("compute-01.example.com")).toBe(
      "openstack server list --all-projects --host compute-01 --long",
    );
    expect(hostOf("10.0.0.21")).toContain("--host 10.0.0.21 ");
    expect(hostOf("fd00::21")).toContain("--host fd00::21 ");
  });

  test("a value stays one argument, whatever is in it", () => {
    const commands: Array<string> = SeriesDebugHints.getDebugCommands({
      monitorType: MonitorType.OpenStack,
      seriesLabels: {
        "resource.openstack.region.name": "Region 'One'",
        router_id: "{network_id} [x]; reboot",
      },
      metricsRead: [
        { metricName: "openstack_neutron_l3_agent_of_router", attributes: {} },
      ],
    }).map((command: SeriesDebugCommand): string => {
      return command.command;
    });

    expect(commands[0]).toBe(
      "openstack --os-region-name 'Region '\\''One'\\''' router show '{network_id} [x]; reboot'",
    );
  });
});

describe("the Rust server reads the same table", () => {
  function expectFile(file: string, content: unknown): void {
    const text: string = `${JSON.stringify(content, null, 1)}\n`;
    const whole: string = path.join(RUST, file);

    if (process.env["UPDATE_RUST_OPENSTACK_FIRST_COMMANDS"] === "1") {
      fs.writeFileSync(whole, text);
    }

    expect(fs.readFileSync(whole, "utf8")).toBe(text);
  }

  // Series that no template has, and what they must not be taken for.
  const OTHERS: ReadonlyArray<[JSONObject, string?, JSONObject?]> = [
    [{ uuid: "6a0f1c2e" }],
    [{ uuid: "6a0f1c2e" }, "openstack_nova_server_status"],
    [{ uuid: "6a0f1c2e" }, "openstack_neutron_port"],
    [{ uuid: "6a0f1c2e" }, "my_own_metric"],
    [
      { uuid: "6a0f1c2e", stack_id: "s-1" },
      "openstack_container_infra_cluster_status",
    ],
    [{ status: "ERROR" }],
    [{ status: "in-use" }],
    [{ status: "in-use" }, "openstack_cinder_volume_status_counter"],
    [{ status: "ERROR" }, "openstack_trove_instance_status"],
    [{ volume_type: "ssd", id: "", status: "error" }],
    [{ volume_type: "", id: "v-1" }],
    [{ "resource.volume_type": "ssd", id: "v-1" }],
    [{ volume_backend_name: "ceph" }],
    [{ openstack_service: "object-store" }],
    [{ service: "heat-engine", hostname: "ctl-01" }],
    [{ service: "manila-share", hostname: "ctl-01" }],
    [{ service: "ovn-controller", hostname: "c1" }],
    [{ service: "my-worker", hostname: "c1" }],
    [
      {
        status: "ERROR",
        uuid: "6a0f1c2e",
        hostname: "c1",
        service: "nova-compute",
        network_id: "n-1",
      },
    ],
    [
      { "resource.hostname": "compute-01.example.com" },
      "openstack.hypervisor.instances.cpu.utilization",
    ],
    [{ hostname: "10.0.0.21" }, "openstack.hypervisor.instances.cpu.usage"],
    [{ hostname: "fd00::21" }, "openstack.hypervisor.instances.cpu.usage"],
    [{ hostname: ".odd" }, "openstack.hypervisor.instances.cpu.usage"],
    [{ service_type: "" }, "openstack_check_api_success"],
    [
      { openstack_exporter_host: "[fd00::21]" },
      "up",
      { openstack_dependency: "network" },
    ],
    [{ openstack_exporter_host: "10.0.0.21" }, "up"],
    [
      { step: "volume_attach" },
      "openstack_check_lifecycle_step_success",
      { step: "server_active" },
    ],
    [
      { router_id: "{network_id} [x]; reboot", network_id: "n'1" },
      "openstack_neutron_l3_agent_of_router",
    ],
  ];

  test("as openstack_first_commands.json", () => {
    expectFile(
      "src/record_text/openstack_first_commands.json",
      OPENSTACK_FIRST_COMMANDS,
    );
  });

  test("and is held to the words written here for every template", () => {
    const cases: Array<Case> = [
      ...TEMPLATES.flatMap(casesOf),
      ...OTHERS.map(
        ([labels, metricName, attributes]: [
          JSONObject,
          string?,
          JSONObject?,
        ]): Case => {
          return {
            name: metricName || "labels alone",
            labels,
            metricsRead: metricName
              ? [{ metricName, attributes: attributes || {} }]
              : [],
          };
        },
      ),
    ];

    expectFile(
      "tests/fixtures/openstack_first_commands.json",
      cases.map((item: Case): JSONObject => {
        return {
          name: item.name,
          labels: item.labels,
          reads: item.metricsRead as unknown as Array<JSONObject>,
          commands: SeriesDebugHints.buildMarkdownBlock({
            monitorType: MonitorType.OpenStack,
            seriesLabels: item.labels,
            metricsRead: item.metricsRead,
          }),
        };
      }),
    );
  });
});
