import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { DATABASE_SYSTEMS } from "../../../../Types/DatabaseServer/DatabaseSystem";
import { OPENSHIFT_KUBERNETES_PROVIDER } from "../../../../Types/Kubernetes/KubernetesClusterProvider";
import { getAllCloudAlertTemplates } from "../../../../Types/Monitor/CloudAlertTemplates";
import FleetAlertPolicyBuilder from "../../../../Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import {
  getBaselineRecommendations,
  getCloudFleetBaselineRecommendations,
} from "../../../../Types/Monitor/Recommendation/FleetBaselineRecommendations";
import { loadBaselineRecommendations } from "../../../../Types/Monitor/Recommendation/FleetBaselineRecommendationsLoader";
import { FLEET_SCOPED_RESOURCE_TYPES } from "../../../../Types/Monitor/Recommendation/FleetScopedResourceTypes";
import MonitorRecommendationCatalog from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCatalog";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import StorageSystem from "../../../../Types/StorageArray/StorageSystem";

/*
 * THE BASELINE ALERTS A FLEET IS OFFERED, LOADING ONE TYPE'S TEMPLATES (#12734).
 *
 * FleetAlertPolicyBuilder chooses a fleet's baselines from what the catalog
 * offers its type, or from the cloud templates, but imports neither: it is
 * handed them. FleetBaselineRecommendations hands it the whole catalog, for
 * the server and the tests; FleetBaselineRecommendationsLoader loads the one
 * type's module, for the banner above a list and the dialogs. These hold the
 * two to the same answer for every type and every context that changes it,
 * and the builder and the loader to importing no type's templates.
 */

const RECOMMENDATION_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "Types",
  "Monitor",
  "Recommendation",
);

function idsOf(recommendations: Array<MonitorRecommendation>): Array<string> {
  return recommendations.map((recommendation: MonitorRecommendation) => {
    return recommendation.recommendationId;
  });
}

// The modules a source imports statically, with whether the import is of types only.
function staticImportsOf(
  source: string,
): Array<{ path: string; typeOnly: boolean }> {
  return Array.from(
    source.matchAll(/^import\s+(type\s+)?[\s\S]*?\s+from\s+"([^"]+)";/gm),
  ).map((match: RegExpMatchArray) => {
    return { path: match[2]!, typeOnly: Boolean(match[1]) };
  });
}

type Case = [
  string,
  MonitorRecommendationResourceType,
  MonitorRecommendationContext | undefined,
];

// Each context that changes a type's baselines, and each type with none.
const CASES: Array<Case> = [
  ...Object.values(MonitorRecommendationResourceType).map(
    (resourceType: MonitorRecommendationResourceType): Case => {
      return [
        `${resourceType}, knowing nothing of it`,
        resourceType,
        undefined,
      ];
    },
  ),
  [
    "an Android host that reports its CPU",
    MonitorRecommendationResourceType.Host,
    {
      hostOsType: "android",
      hostReportsCpu: true,
    },
  ],
  [
    "an OpenShift cluster",
    MonitorRecommendationResourceType.Kubernetes,
    {
      kubernetesProvider: OPENSHIFT_KUBERNETES_PROVIDER,
    },
  ],
  ...Object.values(StorageSystem).map((storageSystem: string): Case => {
    return [
      `a ${storageSystem} storage array`,
      MonitorRecommendationResourceType.StorageArray,
      { storageSystem: storageSystem },
    ];
  }),
  ...DATABASE_SYSTEMS.flatMap((descriptor: { system: string }): Array<Case> => {
    return [true, false].map((reported: boolean): Case => {
      return [
        `a ${descriptor.system} database${reported ? " whose engine metrics arrived" : ""}`,
        MonitorRecommendationResourceType.DatabaseServer,
        {
          databaseEngine: descriptor.system,
          databaseEngineMetricsReported: reported,
        },
      ];
    });
  }),
  ...Object.values(CloudProvider).map((provider: CloudProvider): Case => {
    return [
      `a resource of ${provider}`,
      MonitorRecommendationResourceType.CloudResource,
      { cloudProvider: provider },
    ];
  }),
  // As a row may spell it: the builder reads it trimmed and in lower case.
  [
    'a resource of " AWS "',
    MonitorRecommendationResourceType.CloudResource,
    {
      cloudProvider: " AWS ",
    },
  ],
  [
    "a resource of a cloud with no baselines",
    MonitorRecommendationResourceType.CloudResource,
    {
      cloudProvider: "not-a-cloud",
    },
  ],
];

describe("a fleet's baselines, loading one type's templates", () => {
  test.each(CASES)(
    "%s: the loaded baselines are the catalog's",
    async (
      _name: string,
      resourceType: MonitorRecommendationResourceType,
      context: MonitorRecommendationContext | undefined,
    ) => {
      const loaded: Array<MonitorRecommendation> =
        await loadBaselineRecommendations({
          resourceType: resourceType,
          context: context,
        });
      const whole: Array<MonitorRecommendation> = getBaselineRecommendations({
        resourceType: resourceType,
        context: context,
      });

      expect(idsOf(loaded)).toEqual(idsOf(whole));
      expect(
        loaded.map((recommendation: MonitorRecommendation) => {
          return [recommendation.name, recommendation.monitorType];
        }),
      ).toEqual(
        whole.map((recommendation: MonitorRecommendation) => {
          return [recommendation.name, recommendation.monitorType];
        }),
      );
    },
  );

  test("every fleet-scoped type is offered baselines, and no other type is", async () => {
    for (const resourceType of Object.values(
      MonitorRecommendationResourceType,
    )) {
      const context: MonitorRecommendationContext | undefined =
        resourceType === MonitorRecommendationResourceType.DatabaseServer
          ? {
              databaseEngine: "postgresql",
              databaseEngineMetricsReported: true,
            }
          : resourceType === MonitorRecommendationResourceType.StorageArray
            ? { storageSystem: StorageSystem.PureStorageFlashArray }
            : undefined;
      const offered: number = (
        await loadBaselineRecommendations({
          resourceType: resourceType,
          context: context,
        })
      ).length;

      if (FLEET_SCOPED_RESOURCE_TYPES.includes(resourceType)) {
        expect({ resourceType, offered: offered > 0 }).toEqual({
          resourceType,
          offered: true,
        });
      } else {
        expect({ resourceType, offered }).toEqual({ resourceType, offered: 0 });
      }
    }
  });

  test("a type's baselines are chosen from what the catalog offers it", () => {
    const context: MonitorRecommendationContext = {
      databaseEngine: "postgresql",
      databaseEngineMetricsReported: true,
    };
    const chosen: Array<MonitorRecommendation> =
      FleetAlertPolicyBuilder.selectBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.DatabaseServer,
        catalogRecommendations: MonitorRecommendationCatalog.getRecommendations(
          MonitorRecommendationResourceType.DatabaseServer,
          context,
        ),
      });

    expect(chosen.length).toBeGreaterThanOrEqual(3);
    expect(idsOf(chosen)).toEqual(
      idsOf(
        getBaselineRecommendations({
          resourceType: MonitorRecommendationResourceType.DatabaseServer,
          context: context,
        }),
      ),
    );

    // Nothing offered, nothing chosen; and a type with no fleet scope chooses nothing.
    expect(
      FleetAlertPolicyBuilder.selectBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.DatabaseServer,
        catalogRecommendations: [],
      }),
    ).toEqual([]);
    expect(
      FleetAlertPolicyBuilder.selectBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.Service,
        catalogRecommendations: MonitorRecommendationCatalog.getRecommendations(
          MonitorRecommendationResourceType.Service,
        ),
      }),
    ).toEqual([]);
  });

  test("a cloud's baselines are built from the cloud templates handed in", () => {
    const fromTemplates: Array<MonitorRecommendation> =
      FleetAlertPolicyBuilder.getCloudFleetBaselineRecommendations({
        cloudTemplates: getAllCloudAlertTemplates(),
        provider: CloudProvider.AWS,
      });

    expect(fromTemplates.length).toBeGreaterThanOrEqual(3);
    expect(idsOf(fromTemplates)).toEqual(
      idsOf(
        getCloudFleetBaselineRecommendations({ provider: CloudProvider.AWS }),
      ),
    );
    // Every provider's, when none is named.
    expect(
      idsOf(getCloudFleetBaselineRecommendations()).length,
    ).toBeGreaterThan(fromTemplates.length);
    // No templates, no baselines: the builder reads only what it is handed.
    expect(
      FleetAlertPolicyBuilder.getCloudFleetBaselineRecommendations({
        cloudTemplates: [],
      }),
    ).toEqual([]);
  });

  test("the provider a context names is read trimmed and in lower case", () => {
    expect(
      FleetAlertPolicyBuilder.getBaselineCloudProvider({
        cloudProvider: " AWS ",
      }),
    ).toBe(CloudProvider.AWS);
    expect(
      FleetAlertPolicyBuilder.getBaselineCloudProvider({
        cloudProvider: "gcp",
      }),
    ).toBe(CloudProvider.GCP);
    expect(
      FleetAlertPolicyBuilder.getBaselineCloudProvider({}),
    ).toBeUndefined();
    expect(FleetAlertPolicyBuilder.getBaselineCloudProvider(undefined)).toBe(
      undefined,
    );
    expect(
      FleetAlertPolicyBuilder.getBaselineCloudProvider({ cloudProvider: "  " }),
    ).toBeUndefined();
  });
});

describe("what choosing a fleet's baselines imports", () => {
  test("the builder imports no type's templates and not the catalog", () => {
    const imports: Array<{ path: string; typeOnly: boolean }> = staticImportsOf(
      fs.readFileSync(
        path.join(RECOMMENDATION_ROOT, "FleetAlertPolicyBuilder.ts"),
        "utf8",
      ),
    );

    expect(
      imports
        .filter((imported: { path: string; typeOnly: boolean }): boolean => {
          return (
            !imported.typeOnly &&
            (imported.path.endsWith("AlertTemplates") ||
              imported.path.includes("MonitorRecommendationCatalog") ||
              imported.path.includes("OpenStackLogs") ||
              imported.path.includes("/Catalog/"))
          );
        })
        .map((imported: { path: string }) => {
          return imported.path;
        }),
    ).toEqual([]);
    // The cloud template's shape, as a type: nothing of it is loaded.
    expect(imports).toContainEqual({
      path: "../CloudAlertTemplates",
      typeOnly: true,
    });
  });

  test("the loader imports the catalog's modules and the cloud templates only when asked", () => {
    const source: string = fs.readFileSync(
      path.join(RECOMMENDATION_ROOT, "FleetBaselineRecommendationsLoader.ts"),
      "utf8",
    );

    expect(
      staticImportsOf(source)
        .map((imported: { path: string }) => {
          return imported.path;
        })
        .filter((importedPath: string): boolean => {
          return (
            importedPath.endsWith("AlertTemplates") ||
            importedPath.endsWith("/MonitorRecommendationCatalog") ||
            importedPath.includes("/Catalog/") ||
            importedPath.endsWith("FleetBaselineRecommendations")
          );
        }),
    ).toEqual([]);
    expect(source.replace(/\s+/g, "")).toContain(
      'awaitimport("../CloudAlertTemplates")',
    );
  });
});
