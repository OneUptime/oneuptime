import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import MonitorRecommendationCatalog from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCatalog";
import {
  MonitorRecommendationResourceTypeDefinition,
  getAllPossibleRecommendationsOf,
} from "../../../../Types/Monitor/Recommendation/Catalog/CatalogShared";
import {
  loadRecommendations,
  loadResourceTypeDefinition,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCatalogLoader";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { REPRESENTATIVE_CONTEXTS } from "./RepresentativeRecommendations";

/*
 * ONE RESOURCE TYPE'S RECOMMENDATIONS, LOADED ON THEIR OWN (#12734).
 *
 * The catalog's per-type definitions each live in a module of their own
 * (Types/Monitor/Recommendation/Catalog/<Type>Recommendations.ts), so a
 * page that counts or offers one type's alerts loads that type's templates
 * alone (MonitorRecommendationCatalogLoader). The catalog imports every one
 * and answers as it always did. These hold the two to the same answers, and
 * each type's module to its own type's templates.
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
const CATALOG_FOLDER: string = path.join(RECOMMENDATION_ROOT, "Catalog");

const ALL_TYPES: Array<MonitorRecommendationResourceType> = Object.values(
  MonitorRecommendationResourceType,
);

// The order getAllRecommendations lists them in, as the catalog always had it.
const CATALOG_ORDER: Array<MonitorRecommendationResourceType> = [
  MonitorRecommendationResourceType.Kubernetes,
  MonitorRecommendationResourceType.Host,
  MonitorRecommendationResourceType.Docker,
  MonitorRecommendationResourceType.DockerSwarm,
  MonitorRecommendationResourceType.Podman,
  MonitorRecommendationResourceType.Proxmox,
  MonitorRecommendationResourceType.OpenStack,
  MonitorRecommendationResourceType.VMware,
  MonitorRecommendationResourceType.XcpNg,
  MonitorRecommendationResourceType.Ceph,
  MonitorRecommendationResourceType.StorageArray,
  MonitorRecommendationResourceType.IoTDevice,
  MonitorRecommendationResourceType.RumApplication,
  MonitorRecommendationResourceType.Service,
  MonitorRecommendationResourceType.DatabaseServer,
  MonitorRecommendationResourceType.DataStore,
  MonitorRecommendationResourceType.DataPipeline,
  MonitorRecommendationResourceType.CloudResource,
  MonitorRecommendationResourceType.CloudApp,
  MonitorRecommendationResourceType.ServerlessFunction,
  MonitorRecommendationResourceType.MessageQueue,
  MonitorRecommendationResourceType.DeviceManagementConnection,
];

/*
 * The alert template modules each type's module may import
 * (Types/Monitor/<Name>AlertTemplates.ts): its own, and nothing of another
 * type's. A type that offers its logs' alerts beside its metrics' has two.
 */
const OWN_TEMPLATE_MODULES: Record<
  MonitorRecommendationResourceType,
  Array<string>
> = {
  [MonitorRecommendationResourceType.Kubernetes]: [
    "Kubernetes",
    "KubernetesEvent",
    "OpenShift",
  ],
  [MonitorRecommendationResourceType.Host]: ["Host"],
  [MonitorRecommendationResourceType.Docker]: ["Docker"],
  [MonitorRecommendationResourceType.DockerSwarm]: ["DockerSwarm"],
  [MonitorRecommendationResourceType.Podman]: ["Podman"],
  [MonitorRecommendationResourceType.Proxmox]: [
    "Proxmox",
    "ProxmoxNotification",
  ],
  [MonitorRecommendationResourceType.OpenStack]: ["OpenStack", "OpenStackLog"],
  [MonitorRecommendationResourceType.VMware]: ["VMware"],
  [MonitorRecommendationResourceType.XcpNg]: ["XcpNg", "XcpNgEvent"],
  [MonitorRecommendationResourceType.Ceph]: ["Ceph"],
  [MonitorRecommendationResourceType.StorageArray]: [
    "StorageArray",
    "StorageArrayLog",
  ],
  [MonitorRecommendationResourceType.IoTDevice]: ["Iot"],
  [MonitorRecommendationResourceType.RumApplication]: ["Rum"],
  [MonitorRecommendationResourceType.Service]: ["Service"],
  [MonitorRecommendationResourceType.DatabaseServer]: ["Database"],
  [MonitorRecommendationResourceType.DataStore]: ["DataObservability"],
  [MonitorRecommendationResourceType.DataPipeline]: ["DataPipeline"],
  [MonitorRecommendationResourceType.CloudResource]: ["Cloud"],
  [MonitorRecommendationResourceType.CloudApp]: ["CloudApp"],
  [MonitorRecommendationResourceType.ServerlessFunction]: ["Serverless"],
  [MonitorRecommendationResourceType.MessageQueue]: ["MessageQueue"],
  [MonitorRecommendationResourceType.DeviceManagementConnection]: [
    "ManagedDevice",
  ],
};

// What a resource of the type may say about itself, beside nothing at all.
const CONTEXTS: Array<[string, MonitorRecommendationContext | undefined]> = [
  ["no context", undefined],
  ["an empty context", {}],
  [
    "an Android host that reports its CPU",
    {
      hostOsType: "android",
      hostReportsCpu: true,
    },
  ],
  ["a Java service", { serviceLanguage: "java" }],
  [
    "a Postgres database whose engine metrics arrived",
    {
      databaseEngine: "postgresql",
      databaseEngineMetricsReported: true,
    },
  ],
];

function idsOf(recommendations: Array<MonitorRecommendation>): Array<string> {
  return recommendations.map((recommendation: MonitorRecommendation) => {
    return recommendation.recommendationId;
  });
}

function sourceOf(file: string): string {
  return fs.readFileSync(file, "utf8");
}

// The modules a source imports statically: `import ... from "<path>"`, not import().
function staticImportsOf(source: string): Array<string> {
  return Array.from(
    source.matchAll(/^import\s+(?:type\s+)?[\s\S]*?\s+from\s+"([^"]+)";/gm),
  ).map((match: RegExpMatchArray): string => {
    return match[1]!;
  });
}

describe("loading one resource type's recommendations", () => {
  test.each(
    ALL_TYPES.map((resourceType: MonitorRecommendationResourceType) => {
      return [resourceType];
    }),
  )(
    "%s loads the catalog's own definition of it",
    async (resourceType: MonitorRecommendationResourceType) => {
      const loaded: MonitorRecommendationResourceTypeDefinition | undefined =
        await loadResourceTypeDefinition(resourceType);

      expect(loaded).toBeDefined();
      // The very object the catalog lists: every context answers alike.
      expect(loaded).toBe(
        MonitorRecommendationCatalog.getResourceTypeDefinition(resourceType),
      );
      expect(loaded!.resourceType).toBe(resourceType);
    },
  );

  test.each(
    ALL_TYPES.flatMap((resourceType: MonitorRecommendationResourceType) => {
      const contexts: Array<
        [string, MonitorRecommendationContext | undefined]
      > = [...CONTEXTS];
      const representative: MonitorRecommendationContext | undefined =
        REPRESENTATIVE_CONTEXTS.get(resourceType);

      if (representative) {
        contexts.push(["its representative context", representative]);
      }

      return contexts.map(
        ([name, context]: [string, MonitorRecommendationContext | undefined]): [
          MonitorRecommendationResourceType,
          string,
          MonitorRecommendationContext | undefined,
        ] => {
          return [resourceType, name, context];
        },
      );
    }),
  )(
    "%s offers what the catalog offers, given %s",
    async (
      resourceType: MonitorRecommendationResourceType,
      _name: string,
      context: MonitorRecommendationContext | undefined,
    ) => {
      expect(idsOf(await loadRecommendations(resourceType, context))).toEqual(
        idsOf(
          MonitorRecommendationCatalog.getRecommendations(
            resourceType,
            context,
          ),
        ),
      );
    },
  );

  test("a context narrows what a loaded type offers, as the catalog's does", async () => {
    const agnostic: Array<string> = idsOf(
      await loadRecommendations(MonitorRecommendationResourceType.Service),
    );
    const java: Array<string> = idsOf(
      await loadRecommendations(MonitorRecommendationResourceType.Service, {
        serviceLanguage: "java",
      }),
    );

    // A Java service is offered the JVM's templates beside every service's.
    expect(java.length).toBeGreaterThan(agnostic.length);
    expect(java).toEqual(expect.arrayContaining(agnostic));
  });

  test("a type the catalog does not define loads nothing", async () => {
    const unknown: MonitorRecommendationResourceType =
      "NotAResourceType" as MonitorRecommendationResourceType;

    expect(await loadResourceTypeDefinition(unknown)).toBeUndefined();
    expect(await loadRecommendations(unknown)).toEqual([]);
    expect(MonitorRecommendationCatalog.getRecommendations(unknown)).toEqual(
      [],
    );
  });
});

describe("the catalog, built from a module per resource type", () => {
  test("lists every type's definition, in the order it always had", () => {
    expect(
      MonitorRecommendationCatalog.getResourceTypeDefinitions().map(
        (definition: MonitorRecommendationResourceTypeDefinition) => {
          return definition.resourceType;
        },
      ),
    ).toEqual(CATALOG_ORDER);
    // The order names every type once: a type added to the enum is added here too.
    expect([...CATALOG_ORDER].sort()).toEqual([...ALL_TYPES].sort());
  });

  test("every recommendation it can produce is a loaded type's", async () => {
    const loaded: Array<string> = [];

    for (const resourceType of CATALOG_ORDER) {
      loaded.push(
        ...idsOf(
          getAllPossibleRecommendationsOf(
            (await loadResourceTypeDefinition(resourceType))!,
          ),
        ),
      );
    }

    expect(loaded).toEqual(
      idsOf(MonitorRecommendationCatalog.getAllRecommendations()),
    );
  });

  test("has a module for each type and for nothing else", () => {
    const modules: Array<string> = fs
      .readdirSync(CATALOG_FOLDER)
      .filter((file: string): boolean => {
        return file.endsWith("Recommendations.ts");
      })
      .sort();

    expect(modules).toEqual(
      ALL_TYPES.map((resourceType: MonitorRecommendationResourceType) => {
        return `${resourceType}Recommendations.ts`;
      }).sort(),
    );
  });

  test.each(
    ALL_TYPES.map((resourceType: MonitorRecommendationResourceType) => {
      return [resourceType];
    }),
  )(
    "%s's module imports its own alert templates and no other type's",
    (resourceType: MonitorRecommendationResourceType) => {
      const imports: Array<string> = staticImportsOf(
        sourceOf(
          path.join(CATALOG_FOLDER, `${resourceType}Recommendations.ts`),
        ),
      );
      const templateModules: Array<string> = imports
        .map((imported: string): string | null => {
          const match: RegExpMatchArray | null = imported.match(
            /^\.\.\/\.\.\/([A-Za-z]+)AlertTemplates$/,
          );
          return match ? match[1]! : null;
        })
        .filter((name: string | null): name is string => {
          return Boolean(name);
        })
        .sort();

      expect(templateModules).toEqual(
        [...OWN_TEMPLATE_MODULES[resourceType]].sort(),
      );
      // Nor the catalog, nor another type's module.
      expect(
        imports.filter((imported: string): boolean => {
          return (
            imported.includes("MonitorRecommendationCatalog") ||
            imported.endsWith("Recommendations")
          );
        }),
      ).toEqual([]);
    },
  );

  test("the loader imports no type's module until that type is asked for", () => {
    const loaderSource: string = sourceOf(
      path.join(RECOMMENDATION_ROOT, "MonitorRecommendationCatalogLoader.ts"),
    );

    expect(
      staticImportsOf(loaderSource).filter((imported: string): boolean => {
        return (
          imported.endsWith("Recommendations") ||
          imported.includes("MonitorRecommendationCatalog") ||
          imported.includes("AlertTemplates")
        );
      }),
    ).toEqual([]);

    // One import() per type, each of its own module, however it is wrapped.
    const squashed: string = loaderSource.replace(/\s+/g, "");

    for (const resourceType of ALL_TYPES) {
      expect(squashed).toContain(
        `import("./Catalog/${resourceType}Recommendations")`,
      );
    }
  });
});
