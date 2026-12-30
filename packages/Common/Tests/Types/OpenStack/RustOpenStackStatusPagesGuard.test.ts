import MonitorRecommendationCatalog from "../../../Types/Monitor/Recommendation/MonitorRecommendationCatalog";
import {
  MonitorRecommendation,
  MonitorRecommendationResourceType,
} from "../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import MonitorRecommendationUtil from "../../../Types/Monitor/Recommendation/MonitorRecommendationUtil";
import {
  OpenStackAlertTemplate,
  getOpenStackAlertTemplateById,
} from "../../../Types/Monitor/OpenStackAlertTemplates";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  OpenStackStatusPageExistingMonitor,
  OpenStackStatusPageRegion,
  buildOpenStackProjectPagePlan,
  buildOpenStackStatusPagePlan,
} from "../../../Types/OpenStack/OpenStackStatusPagePlan";
import {
  OPENSTACK_STATUS_PAGE_SERVICES,
  OpenStackStatusPageServiceEntry,
} from "../../../Types/OpenStack/OpenStackStatusPageService";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE STATUS PAGES THE RUST SERVER MAKES OF AN OPENSTACK CLOUD ARE THE ONES THIS CATALOG SAYS (#17464).
 *
 * "Create Status Page", "Create Objectives" and "Create Private Page" plan and make their monitors on
 * the server (rust/crates/ou-openstack/src/status_page_plan.rs and
 * rust/crates/ou-domain-core/src/network_inventory/openstack_status_pages.rs). This code writes what
 * they are held to: the monitor of each template behind a page, from which the server makes them, with
 * the cloud and the project's statuses and severities left as placeholders, and what the plans here
 * answer. Change a template, a service or a plan, and this test says that the files have to follow:
 * run it with UPDATE_RUST_OPENSTACK_STATUS_PAGES=1.
 */

const RUST: string = path.resolve(__dirname, "../../../../..", "rust/crates");
const TEMPLATES: string = path.join(
  RUST,
  "ou-domain-core/src/network_inventory/openstack_status_pages.json",
);
const PLANS: string = path.join(
  RUST,
  "ou-openstack/tests/fixtures/status_page_plans.json",
);

const CLOUD: string = "{{cloud}}";

function expectFile(file: string, text: string): void {
  if (process.env["UPDATE_RUST_OPENSTACK_STATUS_PAGES"] === "1") {
    fs.writeFileSync(file, text);
  }

  expect(fs.readFileSync(file, "utf8")).toBe(text);
}

// Every id a step is built with is made on the spot: the server gives each its own.
function withoutMadeUpIds(value: JSONValue): JSONValue {
  if (Array.isArray(value)) {
    return value.map((item: JSONValue): JSONValue => {
      return withoutMadeUpIds(item);
    }) as JSONValue;
  }

  if (!value || typeof value !== "object") {
    return value;
  }

  const kept: JSONObject = {};

  for (const [key, item] of Object.entries(value as JSONObject)) {
    kept[key] =
      key === "id" && typeof item === "string"
        ? "{{id}}"
        : withoutMadeUpIds(item);
  }

  return kept;
}

function monitorOfTemplate(templateId: string): JSONObject {
  const template: OpenStackAlertTemplate | undefined =
    getOpenStackAlertTemplateById(templateId);
  const recommendation: MonitorRecommendation | undefined =
    MonitorRecommendationCatalog.getAllPossibleRecommendations(
      MonitorRecommendationResourceType.OpenStack,
    ).find((candidate: MonitorRecommendation): boolean => {
      return candidate.templateId === templateId;
    });

  if (!template || !recommendation) {
    throw new Error(`There is no template ${templateId}.`);
  }

  const online: ObjectID = new ObjectID("{{online}}");

  return {
    templateId,
    name: template.name,
    description: recommendation.description,
    // The check from outside a cloud has to have on for this one to have anything to read.
    requiresCheck: template.requiresCheck || null,
    monitorSteps: withoutMadeUpIds(
      JSON.parse(
        JSON.stringify(
          MonitorRecommendationUtil.buildMonitorSteps({
            recommendation,
            args: {
              resourceIdentifier: CLOUD,
              onlineMonitorStatusId: online,
              offlineMonitorStatusId: new ObjectID("{{offline}}"),
              defaultIncidentSeverityId: new ObjectID("{{incidentSeverity}}"),
              defaultAlertSeverityId: new ObjectID("{{alertSeverity}}"),
              monitorName: MonitorRecommendationUtil.getTemplateMonitorName({
                recommendation,
                resourceDisplayName: CLOUD,
              }),
            },
            defaultMonitorStatusId: online,
          }).toJSON(),
        ),
      ) as JSONObject,
    ),
  };
}

const REGIONS: Array<Array<OpenStackStatusPageRegion>> = [
  [],
  [{ regionName: null, apiNames: ["identity", "compute", "dns", "volume"] }],
  [{ regionName: "RegionOne", apiNames: ["network", "load-balancer"] }],
  [
    { regionName: "central", apiNames: ["compute", "network", "image"] },
    { regionName: "RegionTwo", apiNames: ["object-store"] },
    { regionName: "East", apiNames: ["volume", "compute", "identity"] },
  ],
];

function existing(
  templateId: string,
  regionName: string | null,
): OpenStackStatusPageExistingMonitor {
  return {
    id: `${templateId} in ${regionName}`,
    name: `Ours: ${templateId} in ${regionName}`,
    templateId,
    regionName,
  };
}

const EXISTING: Array<Array<OpenStackStatusPageExistingMonitor>> = [
  [],
  // Of the whole cloud: the row's own where there is one region, one that opens nothing elsewhere.
  [
    existing("openstack-compute-api-down", null),
    existing("openstack-network-api-down", null),
    existing("openstack-instance-boot-failing", null),
  ],
  // Of one region, beside one of the whole cloud; and two alike, of which the first is taken.
  [
    existing("openstack-compute-api-down", null),
    existing("openstack-compute-api-down", "East"),
    { ...existing("openstack-compute-api-down", "East"), id: "a later one" },
    existing("openstack-network-agent-down", "RegionOne"),
    existing("openstack-image-api-down", "RegionTwo"),
  ],
];

function statusPagePlans(): Array<JSONObject> {
  const cases: Array<JSONObject> = [];

  for (const regions of REGIONS) {
    for (const existingMonitors of EXISTING) {
      for (const isCheckOn of [false, true]) {
        const templateNames: Record<string, string> = {};

        for (const entry of OPENSTACK_STATUS_PAGE_SERVICES) {
          for (const id of [
            ...entry.templateIds,
            ...(isCheckOn ? entry.checkTemplateIds : []),
          ]) {
            templateNames[id] = getOpenStackAlertTemplateById(id)?.name || "";
          }
        }

        cases.push({
          cloudName: "Production",
          regions,
          existingMonitors,
          templateNames,
          plan: buildOpenStackStatusPagePlan({
            cloudName: "Production",
            regions,
            existingMonitors,
            templateNames,
          }),
        } as unknown as JSONObject);
      }
    }
  }

  return cases;
}

function projectPagePlans(): Array<JSONObject> {
  const holdings: Array<{
    kind: string;
    regionName: string | null;
    count: number;
  }> = [
    { kind: "Volume", regionName: "central", count: 3 },
    { kind: "Instance", regionName: "central", count: 2 },
    { kind: "Router", regionName: "East", count: 1 },
    { kind: "FloatingIp", regionName: "East", count: 4 },
    { kind: "LoadBalancer", regionName: "East", count: 1 },
    { kind: "Instance", regionName: "East", count: 7 },
    { kind: "Network", regionName: "East", count: 5 },
    { kind: "Router", regionName: "North", count: 0 },
  ];

  return [
    { projectName: "Shop", projectId: "4f1c", holdings },
    { projectName: null, projectId: "4f1c", holdings: holdings.slice(0, 2) },
    { projectName: "", projectId: "4f1c", holdings: [] },
    {
      projectName: "Shop",
      projectId: "4f1c",
      holdings: [{ kind: "Instance", regionName: null, count: 1 }],
    },
  ].map((data: Parameters<typeof buildOpenStackProjectPagePlan>[0]) => {
    return {
      ...data,
      plan: buildOpenStackProjectPagePlan(data),
    } as unknown as JSONObject;
  });
}

// One case a line, so that a change reads as the cases it changes.
function linesOf(cases: Array<JSONObject>): string {
  return cases
    .map((item: JSONObject): string => {
      return `    ${JSON.stringify(item)}`;
    })
    .join(",\n");
}

describe("The status pages the Rust server makes of an OpenStack cloud", () => {
  test("make the monitors of this catalog", () => {
    const catalog: JSONObject = {
      services: OPENSTACK_STATUS_PAGE_SERVICES as unknown as JSONValue,
      templates: OPENSTACK_STATUS_PAGE_SERVICES.flatMap(
        (entry: OpenStackStatusPageServiceEntry): Array<JSONObject> => {
          return [...entry.templateIds, ...entry.checkTemplateIds].map(
            monitorOfTemplate,
          );
        },
      ) as unknown as JSONValue,
    };

    expectFile(TEMPLATES, `${JSON.stringify(catalog, null, 2)}\n`);
  });

  test("are planned as this code plans them", () => {
    expectFile(
      PLANS,
      `{
  "statusPages": [
${linesOf(statusPagePlans())}
  ],
  "projectPages": [
${linesOf(projectPagePlans())}
  ]
}
`,
    );
  });
});
