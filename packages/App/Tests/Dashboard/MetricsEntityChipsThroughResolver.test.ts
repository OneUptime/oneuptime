/*
 * The metrics explorer's chips, named through the real resolver: their ids
 * gathered, resolved by TelemetryEntityNameResolver - one table when a page
 * says which, every table otherwise - and the chips drawn from its answer.
 * The chip helpers' own rules are MetricsEntityChipDisplay.test.ts's, which
 * loads them alone (#11576). The resolver reads through ModelAPI, mocked so
 * nothing reaches the network, and asks PermissionGate whether the reader
 * may read a table's archive switch (f5f416c04ac); the gate's import chain
 * reads `window` as well. A member who reads the services reads it too.
 */
jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: jest.fn(),
    },
  };
});

jest.mock("Common/UI/Utils/PermissionGate", () => {
  return {
    __esModule: true,
    default: {
      canReadColumn: (): boolean => {
        return true;
      },
    },
  };
});

import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import TelemetryEntityNameResolver, {
  TelemetryEntityNameMap,
} from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import { ActiveFilter } from "Common/UI/Components/TelemetryViewer/types";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import Host from "Common/Models/DatabaseModels/Host";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import Service from "Common/Models/DatabaseModels/Service";
import {
  MetricsEntityLookup,
  buildMetricsActiveFilterChips,
  collectMetricsEntityLookup,
} from "../../FeatureSet/Dashboard/src/Utils/MetricsEntityChipDisplay";
import { METRICS_SERVICE_NO_SYNTAX_REASON } from "../../FeatureSet/Dashboard/src/Utils/LockedTelemetryScope";
import { beforeEach, describe, expect, test } from "@jest/globals";

const getListMock: jest.Mock = ModelAPI.getList as unknown as jest.Mock;

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const RUM_APP_ID: string = "84858d6c-2222-4222-8222-222222222222";
const SERVICE_ID: string = "33333333-3333-4333-8333-333333333333";
const HOST_ID: string = "55555555-5555-4555-8555-555555555555";
const CLUSTER_ID: string = "66666666-6666-4666-8666-666666666666";
const PROXMOX_CLUSTER_ID: string = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
const IOT_FLEET_ID: string = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";

type UrlChipFunction = (facetKey: string, value: string) => ActiveFilter;

// A chip as readInitialUrlState / applySavedViewState build it.
const restoredChip: UrlChipFunction = (
  facetKey: string,
  value: string,
): ActiveFilter => {
  return { facetKey, value, displayKey: facetKey, displayValue: value };
};

/*
 * End to end without React: gather the chips' ids, resolve them through the
 * real resolver (ModelAPI mocked), and render the chips.
 */
describe("chips resolved through TelemetryEntityNameResolver", () => {
  interface Row {
    id: ObjectID;
    [field: string]: unknown;
  }

  const TABLES: Array<[unknown, Array<Row>]> = [
    [RumApplication, [{ id: new ObjectID(RUM_APP_ID), name: "checkout-web" }]],
    [Service, [{ id: new ObjectID(SERVICE_ID), name: "checkout-api" }]],
    [Host, [{ id: new ObjectID(HOST_ID), name: "web-1" }]],
    [
      KubernetesCluster,
      [
        {
          id: new ObjectID(CLUSTER_ID),
          name: "",
          clusterIdentifier: "prod-eks",
        },
      ],
    ],
    [
      ProxmoxCluster,
      [{ id: new ObjectID(PROXMOX_CLUSTER_ID), name: "pve-prod" }],
    ],
    [IoTFleet, [{ id: new ObjectID(IOT_FLEET_ID), name: "warehouse-sensors" }]],
  ];

  beforeEach(() => {
    TelemetryEntityNameResolver.clearCache();
    getListMock.mockReset();
    getListMock.mockImplementation((args: unknown) => {
      const request: {
        modelType: unknown;
        query: { _id: { values: Array<string> } };
      } = args as {
        modelType: unknown;
        query: { _id: { values: Array<string> } };
      };
      const requested: Array<string> = (request.query._id.values || []).map(
        (value: unknown): string => {
          return `${value}`;
        },
      );
      const table: [unknown, Array<Row>] | undefined = TABLES.find(
        (entry: [unknown, Array<Row>]): boolean => {
          return entry[0] === request.modelType;
        },
      );
      const rows: Array<Row> = (table ? table[1] : []).filter(
        (row: Row): boolean => {
          return requested.includes(row.id.toString());
        },
      );
      return Promise.resolve({ data: rows, count: rows.length });
    });
  });

  test("a RUM page's scope id is looked up in the RUM table only", async () => {
    const lookup: MetricsEntityLookup = collectMetricsEntityLookup({
      scopeIds: [new ObjectID(RUM_APP_ID)],
      scopeEntityType: ServiceType.RealUserMonitor,
      filters: [],
    });
    const nameMap: TelemetryEntityNameMap =
      await TelemetryEntityNameResolver.resolve({
        ids: lookup.ids,
        projectId: PROJECT_ID,
        typeHints: lookup.typeHints,
      });

    expect(getListMock).toHaveBeenCalledTimes(1);
    expect(
      (getListMock.mock.calls[0]![0] as { modelType: unknown }).modelType,
    ).toBe(RumApplication);

    const chips: Array<ActiveFilter> = buildMetricsActiveFilterChips({
      scopeIds: [new ObjectID(RUM_APP_ID)],
      scopeEntityType: ServiceType.RealUserMonitor,
      attributeFilters: undefined,
      activeFilters: [],
      facetConfigs: [],
      nameMap,
    });
    expect(chips).toEqual([
      {
        facetKey: "primaryEntityId",
        value: RUM_APP_ID,
        displayKey: "RUM Application",
        displayValue: "checkout-web",
        readOnly: true,
        lockedDetail: {
          searchTokenUnavailableReason: METRICS_SERVICE_NO_SYNTAX_REASON,
        },
      },
    ]);
  });

  test("restored chips of every kind resolve to names in one pass", async () => {
    const activeFilters: Array<ActiveFilter> = [
      restoredChip("primaryEntityId", SERVICE_ID),
      restoredChip("serviceId", RUM_APP_ID),
      restoredChip("hostId", HOST_ID),
      restoredChip("kubernetesClusterId", CLUSTER_ID),
      restoredChip("primaryEntityId", PROJECT_ID),
    ];
    const lookup: MetricsEntityLookup = collectMetricsEntityLookup({
      scopeIds: undefined,
      scopeEntityType: undefined,
      filters: activeFilters,
    });
    const nameMap: TelemetryEntityNameMap =
      await TelemetryEntityNameResolver.resolve({
        ids: lookup.ids,
        projectId: PROJECT_ID,
        typeHints: lookup.typeHints,
      });

    const chips: Array<ActiveFilter> = buildMetricsActiveFilterChips({
      scopeIds: undefined,
      scopeEntityType: undefined,
      attributeFilters: undefined,
      activeFilters,
      facetConfigs: [],
      nameMap,
    });

    expect(
      chips.map((chip: ActiveFilter): [string, string] => {
        return [chip.displayKey, chip.displayValue];
      }),
    ).toEqual([
      ["Service", "checkout-api"],
      ["RUM Application", "checkout-web"],
      ["Host", "web-1"],
      ["Kubernetes Cluster", "prod-eks"],
      ["Service", "Unknown Service"],
    ]);
  });

  test("chips for the newly offered resource types go straight to their own tables", async () => {
    const activeFilters: Array<ActiveFilter> = [
      restoredChip("proxmoxClusterId", PROXMOX_CLUSTER_ID),
      restoredChip("iotFleetId", IOT_FLEET_ID),
    ];
    const lookup: MetricsEntityLookup = collectMetricsEntityLookup({
      scopeIds: undefined,
      scopeEntityType: undefined,
      filters: activeFilters,
    });
    const nameMap: TelemetryEntityNameMap =
      await TelemetryEntityNameResolver.resolve({
        ids: lookup.ids,
        projectId: PROJECT_ID,
        typeHints: lookup.typeHints,
      });

    // Hinted: no Service probe, no fall-through across every table.
    const queried: Array<unknown> = getListMock.mock.calls.map(
      (call: Array<unknown>): unknown => {
        return (call[0] as { modelType: unknown }).modelType;
      },
    );
    expect(queried).toHaveLength(2);
    expect(queried).toEqual(expect.arrayContaining([ProxmoxCluster, IoTFleet]));

    const chips: Array<ActiveFilter> = buildMetricsActiveFilterChips({
      scopeIds: undefined,
      scopeEntityType: undefined,
      attributeFilters: undefined,
      activeFilters,
      facetConfigs: [],
      nameMap,
    });

    expect(
      chips.map((chip: ActiveFilter): [string, string] => {
        return [chip.displayKey, chip.displayValue];
      }),
    ).toEqual([
      ["Proxmox Cluster", "pve-prod"],
      ["IoT Fleet", "warehouse-sensors"],
    ]);
  });

  test("a table the user cannot read leaves only its chips on the id", async () => {
    getListMock.mockImplementation((args: unknown) => {
      const request: { modelType: unknown } = args as { modelType: unknown };
      if (request.modelType === Host) {
        return Promise.reject(new Error("forbidden"));
      }
      if (request.modelType === RumApplication) {
        return Promise.resolve({
          data: [{ id: new ObjectID(RUM_APP_ID), name: "checkout-web" }],
          count: 1,
        });
      }
      return Promise.resolve({ data: [], count: 0 });
    });

    const activeFilters: Array<ActiveFilter> = [
      restoredChip("hostId", HOST_ID),
      restoredChip("primaryEntityId", RUM_APP_ID),
    ];
    const lookup: MetricsEntityLookup = collectMetricsEntityLookup({
      scopeIds: undefined,
      scopeEntityType: undefined,
      filters: activeFilters,
    });
    const nameMap: TelemetryEntityNameMap =
      await TelemetryEntityNameResolver.resolve({
        ids: lookup.ids,
        projectId: PROJECT_ID,
        typeHints: lookup.typeHints,
      });
    const chips: Array<ActiveFilter> = buildMetricsActiveFilterChips({
      scopeIds: undefined,
      scopeEntityType: undefined,
      attributeFilters: undefined,
      activeFilters,
      facetConfigs: [],
      nameMap,
    });

    expect(chips[0]).toMatchObject({
      displayKey: "Host",
      displayValue: HOST_ID,
    });
    expect(chips[1]).toMatchObject({
      displayKey: "RUM Application",
      displayValue: "checkout-web",
    });
  });
});
