/*
 * The registry's modules finish some contexts with the browser's clients
 * (the analytics API, the model API, a queue's and a cloud's telemetry),
 * whose real modules need a browser `window`. Nothing here asks them
 * anything that matters - RecommendationResourceRegistry.test pins what each
 * answer does - so stand-ins let this node-environment suite import them.
 */
jest.mock("Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (): Promise<never> => {
        return Promise.reject(new Error("not available in this suite"));
      },
    },
  };
});

jest.mock(
  "../../FeatureSet/Dashboard/src/Components/MessageQueue/MessageQueueTelemetryQueries",
  () => {
    return {
      __esModule: true,
      fetchMessageQueueObservedSeries: (): Promise<never> => {
        return Promise.reject(new Error("not available in this suite"));
      },
    };
  },
);

jest.mock(
  "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackResourceUtils",
  () => {
    return {
      __esModule: true,
      fetchOpenStackInventorySummary: (): Promise<never> => {
        return Promise.reject(new Error("not available in this suite"));
      },
      fetchOpenStackChecksOn: (): Promise<never> => {
        return Promise.reject(new Error("not available in this suite"));
      },
    };
  },
);

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (): Promise<never> => {
        return Promise.reject(new Error("not available in this suite"));
      },
      count: (): Promise<never> => {
        return Promise.reject(new Error("not available in this suite"));
      },
    },
  };
});

import fs from "fs";
import path from "path";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import RecommendationResourceRegistry from "../../FeatureSet/Dashboard/src/Components/Recommendations/RecommendationResourceRegistry";
import { loadRecommendationResourceDefinition } from "../../FeatureSet/Dashboard/src/Components/Recommendations/RecommendationResourceRegistryLoader";
import {
  RecommendationResourceDefinition,
  RecommendationResourceIdentity,
  getResourceSelect,
  loadResourceContext,
  readResourceContext,
  readResourceIdentity,
} from "../../FeatureSet/Dashboard/src/Components/Recommendations/ResourceTypes/RecommendationResourceShared";
import {
  MODULES_EVERY_RESOURCE_TYPE_REACHES,
  defineRecommendationResource,
} from "../../FeatureSet/Dashboard/src/Components/Recommendations/ResourceTypes/RecommendationResourceReach";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * HOW ONE RESOURCE TYPE IS READ, LOADED ON ITS OWN (#12734).
 *
 * The registry's per-type definitions each live in a module of their own
 * (Components/Recommendations/ResourceTypes/<Type>RecommendationResource.ts),
 * so the side-menu count of one resource loads that type's alone
 * (RecommendationResourceRegistryLoader) and reads with it as the registry
 * does (RecommendationResourceShared). The registry imports every one and
 * answers as it always did. These hold the two alike.
 */

const RECOMMENDATIONS_FOLDER: string = path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Components",
  "Recommendations",
);

const ALL_TYPES: Array<MonitorRecommendationResourceType> = Object.values(
  MonitorRecommendationResourceType,
);

// The order the registry lists them in, as it always had it.
const REGISTRY_ORDER: Array<MonitorRecommendationResourceType> = [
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
 * A row of the type as the API hands it back: every column the registry
 * selects for it set to a value of the shape it reads, so each reader has
 * something to read.
 */
function rowOf(definition: RecommendationResourceDefinition): BaseModel {
  const model: BaseModel = new definition.modelType();
  const record: Record<string, unknown> = model as unknown as Record<
    string,
    unknown
  >;

  record["_id"] = "5f8d0d55b54764421b7156c5";
  record[definition.identifierFieldName] = "prod-identifier";
  record[definition.displayNameFieldName] = "Production";

  return model;
}

function typeCases(): Array<[MonitorRecommendationResourceType]> {
  return ALL_TYPES.map(
    (
      resourceType: MonitorRecommendationResourceType,
    ): [MonitorRecommendationResourceType] => {
      return [resourceType];
    },
  );
}

describe("loading how one resource type is read", () => {
  test.each(typeCases())(
    "%s loads the registry's own definition of it",
    async (resourceType: MonitorRecommendationResourceType) => {
      const loaded: RecommendationResourceDefinition | undefined =
        await loadRecommendationResourceDefinition(resourceType);

      expect(loaded).toBeDefined();
      expect(loaded).toBe(
        RecommendationResourceRegistry.getDefinition(resourceType),
      );
      expect(loaded!.resourceType).toBe(resourceType);
    },
  );

  test.each(typeCases())(
    "%s is read with the loaded definition as the registry reads it",
    async (resourceType: MonitorRecommendationResourceType) => {
      const definition: RecommendationResourceDefinition =
        (await loadRecommendationResourceDefinition(resourceType))!;
      const row: BaseModel = rowOf(definition);

      expect(getResourceSelect(definition)).toEqual(
        RecommendationResourceRegistry.getSelect(resourceType),
      );
      expect(
        readResourceContext({ definition: definition, model: row }),
      ).toEqual(
        RecommendationResourceRegistry.readContext({
          resourceType: resourceType,
          model: row,
        }),
      );
      expect(
        readResourceIdentity({ definition: definition, model: row }),
      ).toEqual(
        RecommendationResourceRegistry.readResourceFields({
          resourceType: resourceType,
          model: row,
        }),
      );
      // No row, no context and no identity: as the registry answers.
      expect(
        readResourceContext({ definition: definition, model: null }),
      ).toEqual({});
      expect(
        await loadResourceContext({ definition: definition, model: null }),
      ).toEqual({});
      expect(
        readResourceIdentity({ definition: definition, model: null }),
      ).toEqual({
        resourceIdentifier: "",
        resourceDisplayName: "",
      });
    },
  );

  test("a type the registry does not define loads nothing", async () => {
    const unknown: MonitorRecommendationResourceType =
      "NotAResourceType" as MonitorRecommendationResourceType;

    expect(await loadRecommendationResourceDefinition(unknown)).toBeUndefined();
    expect(
      RecommendationResourceRegistry.getDefinition(unknown),
    ).toBeUndefined();
    expect(RecommendationResourceRegistry.getSelect(unknown)).toEqual({});
    expect(
      await RecommendationResourceRegistry.loadContext({
        resourceType: unknown,
        model: null,
      }),
    ).toEqual({});
  });
});

describe("what is read with one type's definition", () => {
  const BASE: RecommendationResourceDefinition = {
    resourceType: MonitorRecommendationResourceType.Host,
    modelType: BaseModel,
    identifierFieldName: "hostIdentifier",
    displayNameFieldName: "name",
  };

  function modelWith(fields: Record<string, unknown>): BaseModel {
    const model: BaseModel = new BaseModel();
    Object.assign(model as unknown as Record<string, unknown>, fields);
    return model;
  }

  test("the select names the identifier, the name and every column the context reads", () => {
    expect(
      getResourceSelect({
        ...BASE,
        contextFieldNames: ["osType", "latestCpuPercent"],
      }),
    ).toEqual({
      hostIdentifier: true,
      name: true,
      osType: true,
      latestCpuPercent: true,
    });
    expect(getResourceSelect(BASE)).toEqual({
      hostIdentifier: true,
      name: true,
    });
  });

  test("a type with no reader knows nothing of a row", () => {
    expect(
      readResourceContext({
        definition: BASE,
        model: modelWith({ name: "x" }),
      }),
    ).toEqual({});
  });

  test("the context is read, then finished from telemetry", async () => {
    const definition: RecommendationResourceDefinition = {
      ...BASE,
      readContext: (): MonitorRecommendationContext => {
        return { hostOsType: "android" };
      },
      loadContext: async (data: {
        model: BaseModel;
        context: MonitorRecommendationContext;
      }): Promise<MonitorRecommendationContext> => {
        return { ...data.context, hostReportsCpu: true };
      },
    };

    expect(
      await loadResourceContext({
        definition: definition,
        model: modelWith({}),
      }),
    ).toEqual({ hostOsType: "android", hostReportsCpu: true });
  });

  test("a question telemetry fails to answer leaves the row's answer standing", async () => {
    const definition: RecommendationResourceDefinition = {
      ...BASE,
      readContext: (): MonitorRecommendationContext => {
        return { hostOsType: "linux" };
      },
      loadContext: async (): Promise<MonitorRecommendationContext> => {
        throw new Error("telemetry is unreachable");
      },
    };

    expect(
      await loadResourceContext({
        definition: definition,
        model: modelWith({}),
      }),
    ).toEqual({ hostOsType: "linux" });
  });

  test("a resource with a blank name is named by its identifier", () => {
    const identity: RecommendationResourceIdentity = readResourceIdentity({
      definition: BASE,
      model: modelWith({ hostIdentifier: "host-7", name: "" }),
    });

    expect(identity).toEqual({
      resourceIdentifier: "host-7",
      resourceDisplayName: "host-7",
    });
    // A column that is not text is no identifier.
    expect(
      readResourceIdentity({
        definition: BASE,
        model: modelWith({ hostIdentifier: 7, name: "Seven" }),
      }),
    ).toEqual({ resourceIdentifier: "", resourceDisplayName: "Seven" });
  });
});

describe("the registry, built from a module per resource type", () => {
  test("lists every type's definition, in the order it always had", () => {
    expect(
      RecommendationResourceRegistry.getDefinitions().map(
        (definition: RecommendationResourceDefinition) => {
          return definition.resourceType;
        },
      ),
    ).toEqual(REGISTRY_ORDER);
    expect([...REGISTRY_ORDER].sort()).toEqual([...ALL_TYPES].sort());
  });

  test("has a module for each type and for nothing else", () => {
    expect(
      fs
        .readdirSync(path.join(RECOMMENDATIONS_FOLDER, "ResourceTypes"))
        .filter((file: string): boolean => {
          return file.endsWith("RecommendationResource.ts");
        })
        .sort(),
    ).toEqual(
      ALL_TYPES.map((resourceType: MonitorRecommendationResourceType) => {
        return `${resourceType}RecommendationResource.ts`;
      }).sort(),
    );
  });

  test("the loader imports no type's module until that type is asked for", () => {
    const source: string = fs.readFileSync(
      path.join(
        RECOMMENDATIONS_FOLDER,
        "RecommendationResourceRegistryLoader.ts",
      ),
      "utf8",
    );
    const staticImports: Array<string> = Array.from(
      source.matchAll(/^import\s+(?:type\s+)?[\s\S]*?\s+from\s+"([^"]+)";/gm),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(
      staticImports.filter((imported: string): boolean => {
        return (
          imported.endsWith("RecommendationResource") ||
          imported.endsWith("RecommendationResourceRegistry")
        );
      }),
    ).toEqual([]);

    const squashed: string = source.replace(/\s+/g, "");

    for (const resourceType of ALL_TYPES) {
      expect(squashed).toContain(
        `import("./ResourceTypes/${resourceType}RecommendationResource")`,
      );
    }
  });
});

/*
 * WHAT EVERY TYPE'S MODULE REACHES (#12734).
 *
 * Each type's module is a file of its own in the build, which divides the
 * code they share with the page by which of them import it. Every one
 * declares its entry with defineRecommendationResource, so all of them
 * reach the same code a page has loaded - the model API, the Monitor model
 * and every type's model - and the files every page loads first stay whole
 * (Common/Scripts/first-load-budgets.js measures them).
 */
describe("what every type's module reaches", () => {
  test.each(typeCases())(
    "%s's module declares its entry with defineRecommendationResource",
    (resourceType: MonitorRecommendationResourceType) => {
      const source: string = fs.readFileSync(
        path.join(
          RECOMMENDATIONS_FOLDER,
          "ResourceTypes",
          `${resourceType}RecommendationResource.ts`,
        ),
        "utf8",
      );

      expect(source).toContain(
        'import { defineRecommendationResource } from "./RecommendationResourceReach";',
      );
      expect(source.replace(/\s+/g, " ")).toMatch(
        /const \w+: RecommendationResourceDefinition = defineRecommendationResource\(\{/,
      );
    },
  );

  test("the entry is returned as written", () => {
    const definition: RecommendationResourceDefinition = {
      resourceType: MonitorRecommendationResourceType.Host,
      modelType: BaseModel,
      identifierFieldName: "hostIdentifier",
      displayNameFieldName: "name",
    };

    expect(defineRecommendationResource(definition)).toBe(definition);
  });

  test("every type's model is among what each type's module reaches", () => {
    for (const definition of RecommendationResourceRegistry.getDefinitions()) {
      expect({
        resourceType: definition.resourceType,
        reached: MODULES_EVERY_RESOURCE_TYPE_REACHES.includes(
          definition.modelType,
        ),
      }).toEqual({ resourceType: definition.resourceType, reached: true });
    }

    expect(MODULES_EVERY_RESOURCE_TYPE_REACHES).toContain(Monitor);
    expect(MODULES_EVERY_RESOURCE_TYPE_REACHES).toContain(ModelAPI);
  });
});
