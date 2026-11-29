/*
 * The traces explorer's chips, named through the real resolver: a hinted
 * scope id read from its own table in one request, and a resolver that
 * fails leaving the chip on its fallback. The chip helpers' own rules are
 * TracesEntityDisplay.test.ts's, which loads them alone (#11576). The
 * resolver reads through ModelAPI, mocked so nothing reaches the network,
 * and asks PermissionGate whether the reader may read a table's archive
 * switch (f5f416c04ac); the gate's import chain reads `window` as well. A
 * member who reads the services reads it too.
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
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  ActiveFilter,
  FacetConfig,
} from "Common/UI/Components/TelemetryViewer/types";
import TelemetryEntityNameResolver, {
  TelemetryEntityNameMap,
} from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import {
  buildTraceEntityTypeHints,
  collectTraceEntityIdsToResolve,
  resolveTraceChipDisplay,
} from "../../FeatureSet/Dashboard/src/Components/Traces/TracesEntityDisplay";
import { beforeEach, describe, expect, test } from "@jest/globals";

const getListMock: jest.Mock = ModelAPI.getList as unknown as jest.Mock;

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SERVICE_ID: string = "22222222-2222-4222-8222-222222222222";
const RUM_ID: string = "84858d6c-3333-4333-8333-333333333333";

/*
 * The shape TracesViewer builds: the Services facet (names from the loaded
 * Service list), the Status facet, the Has Exception facet, Span Name.
 */
const SERVICE_NAME_MAP: Record<string, string> = {
  [SERVICE_ID]: "checkout-api",
};

const FACET_CONFIGS: Array<FacetConfig> = [
  {
    key: "primaryEntityId",
    title: "Service",
    valueDisplayMap: SERVICE_NAME_MAP,
    priority: 1,
    serverSearchable: true,
  },
  {
    key: "statusCode",
    title: "Status",
    valueDisplayMap: { "0": "Unset", "1": "Ok", "2": "Error" },
    priority: 6,
  },
  {
    key: "hasException",
    title: "Has Exception",
    valueDisplayMap: { true: "Has exception" },
    priority: 6.7,
  },
  { key: "name", title: "Span Name", priority: 7.5 },
];

function chip(
  facetKey: string,
  value: string,
  overrides: Partial<ActiveFilter> = {},
): ActiveFilter {
  return {
    facetKey,
    value,
    displayKey: facetKey,
    displayValue: value,
    ...overrides,
  };
}

describe("end to end with the real resolver", () => {
  beforeEach(() => {
    getListMock.mockReset();
    TelemetryEntityNameResolver.clearCache();
  });

  test("a hinted RUM scope id is resolved in one request and names the locked chip", async () => {
    getListMock.mockImplementation(
      async (args: { modelType: unknown }): Promise<unknown> => {
        if (args.modelType === RumApplication) {
          const app: RumApplication = new RumApplication();
          app.id = new ObjectID(RUM_ID);
          app.name = "checkout-web";
          return { data: [app], count: 1 };
        }
        return { data: [], count: 0 };
      },
    );

    const ids: Array<string> = collectTraceEntityIdsToResolve({
      chips: [chip("primaryEntityId", RUM_ID)],
      knownNames: [SERVICE_NAME_MAP],
    });

    const entityNames: TelemetryEntityNameMap =
      await TelemetryEntityNameResolver.resolve({
        ids,
        projectId: PROJECT_ID,
        typeHints: buildTraceEntityTypeHints(
          RUM_ID,
          ServiceType.RealUserMonitor,
        ),
      });

    expect(getListMock).toHaveBeenCalledTimes(1);
    expect(
      (getListMock.mock.calls[0]![0] as { modelType: unknown }).modelType,
    ).toBe(RumApplication);

    expect(
      resolveTraceChipDisplay(
        chip("primaryEntityId", RUM_ID, { displayKey: "Service" }),
        {
          facetConfigs: FACET_CONFIGS,
          entityNames,
          scopeEntityId: RUM_ID,
          scopeEntityType: ServiceType.RealUserMonitor,
        },
      ),
    ).toMatchObject({
      displayKey: "RUM Application",
      displayValue: "checkout-web",
    });
  });

  test("a resolver failure leaves the chip on its fallback rather than throwing", async () => {
    getListMock.mockImplementation(async (): Promise<unknown> => {
      throw new Error("forbidden");
    });

    const entityNames: TelemetryEntityNameMap =
      await TelemetryEntityNameResolver.resolve({
        ids: [RUM_ID],
        projectId: PROJECT_ID,
        typeHints: buildTraceEntityTypeHints(
          RUM_ID,
          ServiceType.RealUserMonitor,
        ),
      });

    expect(
      resolveTraceChipDisplay(chip("primaryEntityId", RUM_ID), {
        facetConfigs: FACET_CONFIGS,
        entityNames,
        scopeEntityId: RUM_ID,
        scopeEntityType: ServiceType.RealUserMonitor,
      }),
    ).toMatchObject({ displayKey: "RUM Application", displayValue: RUM_ID });
  });
});
