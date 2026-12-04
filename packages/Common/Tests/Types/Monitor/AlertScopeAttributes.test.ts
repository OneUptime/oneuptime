import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import * as AlertScopeAttributes from "../../../Types/Monitor/AlertScopeAttributes";
import * as DatabaseAlertTemplates from "../../../Types/Monitor/DatabaseAlertTemplates";
import * as DataObservabilityAlertTemplates from "../../../Types/Monitor/DataObservabilityAlertTemplates";
import * as DataPipelineAlertTemplates from "../../../Types/Monitor/DataPipelineAlertTemplates";
import * as KubernetesEventAlertTemplates from "../../../Types/Monitor/KubernetesEventAlertTemplates";
import * as ProxmoxNotificationAlertTemplates from "../../../Types/Monitor/ProxmoxNotificationAlertTemplates";
import * as StorageArrayLogAlertTemplates from "../../../Types/Monitor/StorageArrayLogAlertTemplates";
import * as XcpNgEventAlertTemplates from "../../../Types/Monitor/XcpNgEventAlertTemplates";
import * as OpenStackLogs from "../../../Utils/OpenStack/OpenStackLogs";
import { DataObservabilityAttribute } from "../../../Types/DataObservability/DataObservabilityMetric";
import { DataPipelineAttribute } from "../../../Types/DataObservability/DataPipelineMetric";
import { XCP_NG_POOL_ID_ATTRIBUTE } from "../../../Types/XcpNg/XcpNgTelemetry";

/*
 * THE ATTRIBUTES A RESOURCE'S ALERTS ARE SCOPED BY (#12734).
 *
 * Each is declared once, in Types/Monitor/AlertScopeAttributes, so the code
 * that reads every type's attribute - the recommendations' fingerprints and
 * the fleet-wide alerts - loads no type's templates for it. The template
 * modules export them as before. Each is stored in customers' telemetry,
 * monitors and dashboards, so its value is pinned here.
 */

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..", "..");

type Module = Record<string, unknown>;

// Each attribute: its value, and the module that has always exported it.
const ATTRIBUTES: Array<[string, string, Module, string]> = [
  [
    "DATABASE_SERVER_ID_SCOPE_ATTRIBUTE",
    "oneuptime.database.server.id",
    DatabaseAlertTemplates as unknown as Module,
    "Types/Monitor/DatabaseAlertTemplates.ts",
  ],
  [
    "DATA_STORE_ID_SCOPE_ATTRIBUTE",
    "oneuptime.data.store.id",
    DataObservabilityAlertTemplates as unknown as Module,
    "Types/Monitor/DataObservabilityAlertTemplates.ts",
  ],
  [
    "DATA_PIPELINE_ID_SCOPE_ATTRIBUTE",
    "oneuptime.data.pipeline.id",
    DataPipelineAlertTemplates as unknown as Module,
    "Types/Monitor/DataPipelineAlertTemplates.ts",
  ],
  [
    "KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE",
    "resource.k8s.cluster.name",
    KubernetesEventAlertTemplates as unknown as Module,
    "Types/Monitor/KubernetesEventAlertTemplates.ts",
  ],
  [
    "PROXMOX_CLUSTER_NAME_LOG_ATTRIBUTE",
    "resource.proxmox.cluster.name",
    ProxmoxNotificationAlertTemplates as unknown as Module,
    "Types/Monitor/ProxmoxNotificationAlertTemplates.ts",
  ],
  [
    "XCP_NG_POOL_ID_LOG_ATTRIBUTE",
    "resource.xcp_ng.pool.id",
    XcpNgEventAlertTemplates as unknown as Module,
    "Types/Monitor/XcpNgEventAlertTemplates.ts",
  ],
  [
    "STORAGE_ARRAY_NAME_LOG_ATTRIBUTE",
    "resource.storage.array.name",
    StorageArrayLogAlertTemplates as unknown as Module,
    "Types/Monitor/StorageArrayLogAlertTemplates.ts",
  ],
  [
    "OPENSTACK_CLOUD_LOG_ATTRIBUTE",
    "resource.openstack.cloud.name",
    OpenStackLogs as unknown as Module,
    "Utils/OpenStack/OpenStackLogs.ts",
  ],
];

// The modules a source imports statically: `import ... from "<path>"`.
function staticImportsOf(file: string): Array<string> {
  return Array.from(
    fs
      .readFileSync(path.join(COMMON_ROOT, file), "utf8")
      .matchAll(/^import\s+(?:type\s+)?[\s\S]*?\s+from\s+"([^"]+)";/gm),
  ).map((match: RegExpMatchArray): string => {
    return match[1]!;
  });
}

describe("the attributes a resource's alerts are scoped by", () => {
  test.each(ATTRIBUTES)(
    "%s is %s, and its template module exports the same",
    (name: string, value: string, templateModule: Module) => {
      expect((AlertScopeAttributes as unknown as Module)[name]).toBe(value);
      expect(templateModule[name]).toBe(value);
    },
  );

  test.each(ATTRIBUTES)(
    "%s is declared once, in AlertScopeAttributes",
    (name: string, _value: string, _module: Module, file: string) => {
      const source: string = fs.readFileSync(
        path.join(COMMON_ROOT, file),
        "utf8",
      );

      expect(source).not.toMatch(new RegExp(`export const ${name}\\b`));
      expect(staticImportsOf(file)).toContain(
        file.startsWith("Utils/")
          ? "../../Types/Monitor/AlertScopeAttributes"
          : "./AlertScopeAttributes",
      );
    },
  );

  test("the module declares only them, and imports nothing", () => {
    expect(Object.keys(AlertScopeAttributes).sort()).toEqual(
      ATTRIBUTES.map(([name]: [string, string, Module, string]) => {
        return name;
      }).sort(),
    );
    // Reading one loads nothing else: no templates, no other module.
    expect(staticImportsOf("Types/Monitor/AlertScopeAttributes.ts")).toEqual(
      [],
    );
  });

  // Written out, each is still the attribute its own module names.
  test("each written-out attribute is the one its own module names", () => {
    expect(AlertScopeAttributes.DATA_STORE_ID_SCOPE_ATTRIBUTE).toBe(
      DataObservabilityAttribute.DataStoreId,
    );
    expect(AlertScopeAttributes.DATA_PIPELINE_ID_SCOPE_ATTRIBUTE).toBe(
      DataPipelineAttribute.PipelineId,
    );
    expect(AlertScopeAttributes.XCP_NG_POOL_ID_LOG_ATTRIBUTE).toBe(
      `resource.${XCP_NG_POOL_ID_ATTRIBUTE}`,
    );
  });

  test.each([
    [
      "the recommendations' fingerprints",
      "Types/Monitor/Recommendation/MonitorRecommendationUtil.ts",
    ],
    [
      "the fleet-wide alerts",
      "Types/Monitor/Recommendation/FleetAlertPolicyBuilder.ts",
    ],
  ])(
    "%s read them without any type's templates",
    (_name: string, file: string) => {
      const imports: Array<string> = staticImportsOf(file);

      expect(imports).toContain("../AlertScopeAttributes");
      expect(
        imports.filter((imported: string): boolean => {
          return (
            imported.endsWith("AlertTemplates") ||
            imported.endsWith("OpenStackLogs")
          );
        }),
      ).toEqual(
        // The builder names the cloud template's shape, as a type only.
        file.endsWith("FleetAlertPolicyBuilder.ts")
          ? ["../CloudAlertTemplates"]
          : [],
      );
    },
  );
});
