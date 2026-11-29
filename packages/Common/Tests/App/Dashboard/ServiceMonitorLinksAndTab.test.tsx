import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  SERVICE_MONITOR_QUERY_PARAM,
  buildCreateMonitorForServiceRoute,
  getLinkMonitorsErrorMessage,
  getMonitorsToLinkToServiceQuery,
  getNothingToLinkToServiceMessage,
  linkMonitorToService,
  unlinkMonitorFromService,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Service/ServiceMonitorLinks";
import { USED_BY_CARD_WORDS } from "../../../../App/FeatureSet/Dashboard/src/Components/UsedBy/UsedByWords";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Service from "../../../Models/DatabaseModels/Service";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import ObjectID from "../../../Types/ObjectID";
import { UsedByRecordKind } from "../../../Types/UsedBy/UsedBy";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import { createTranslator } from "../../../UI/Utils/TranslateTemplate";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_A: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SERVICE_B: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const MONITOR_1: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

describe("Bidirectional Monitor <-> Service linking (#11677)", () => {
  beforeEach(() => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("buildCreateMonitorForServiceRoute appends ?serviceId=<id>", () => {
    const route: string =
      buildCreateMonitorForServiceRoute(SERVICE_A).toString();

    expect(route).toContain(
      `/dashboard/${PROJECT_ID.toString()}/monitors/create`,
    );
    expect(route).toContain(
      `?${SERVICE_MONITOR_QUERY_PARAM}=${SERVICE_A.toString()}`,
    );
  });

  test("getMonitorsToLinkToServiceQuery excludes already-linked monitors", () => {
    expect(getMonitorsToLinkToServiceQuery({ linkedMonitorIds: [] })).toEqual({
      isArchived: false,
    });

    const query: Record<string, unknown> = getMonitorsToLinkToServiceQuery({
      linkedMonitorIds: [MONITOR_1],
    });
    expect(query["isArchived"]).toBe(false);
    expect(query["_id"]).toBeInstanceOf(IncludesNone);
  });

  test("linkMonitorToService appends the service without clobbering existing linked services", async () => {
    const existingService: Service = new Service();
    existingService._id = SERVICE_B.toString();

    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_1.toString();
    monitor.services = [existingService];

    jest.spyOn(ModelAPI, "getItem").mockResolvedValueOnce(monitor as never);
    const updateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "updateById")
      .mockResolvedValueOnce({} as never);

    await linkMonitorToService({
      monitorId: MONITOR_1,
      serviceId: SERVICE_A,
    });

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: Monitor,
        id: MONITOR_1,
        data: {
          services: [SERVICE_B.toString(), SERVICE_A.toString()],
        },
      }),
    );
  });

  test("linkMonitorToService is a no-op when the service is already linked", async () => {
    const existingService: Service = new Service();
    existingService._id = SERVICE_A.toString();

    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_1.toString();
    monitor.services = [existingService];

    jest.spyOn(ModelAPI, "getItem").mockResolvedValueOnce(monitor as never);
    const updateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "updateById")
      .mockResolvedValueOnce({} as never);

    await linkMonitorToService({
      monitorId: MONITOR_1,
      serviceId: SERVICE_A,
    });

    expect(updateSpy).not.toHaveBeenCalled();
  });

  test("unlinkMonitorFromService removes only the target service and preserves others", async () => {
    const svcA: Service = new Service();
    svcA._id = SERVICE_A.toString();
    const svcB: Service = new Service();
    svcB._id = SERVICE_B.toString();

    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_1.toString();
    monitor.services = [svcA, svcB];

    jest.spyOn(ModelAPI, "getItem").mockResolvedValueOnce(monitor as never);
    const updateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "updateById")
      .mockResolvedValueOnce({} as never);

    await unlinkMonitorFromService({
      monitorId: MONITOR_1,
      serviceId: SERVICE_A,
    });

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: Monitor,
        id: MONITOR_1,
        data: {
          services: [SERVICE_B.toString()],
        },
      }),
    );
  });

  test("UsedBy empty state for Service points to the Service Monitors tab instead of /monitors", () => {
    expect(USED_BY_CARD_WORDS[UsedByRecordKind.Service].emptyActionPage).toBe(
      PageMap.SERVICE_VIEW_MONITORS,
    );
  });

  test("nothing-to-link and partial-failure helpers produce clear messages", () => {
    expect(
      getNothingToLinkToServiceMessage({ inProject: 0, toOffer: 0 }),
    ).toContain("no monitors in this project yet");
    expect(
      getNothingToLinkToServiceMessage({ inProject: 4, toOffer: 0 }),
    ).toContain("already linked to this service");
    expect(
      getNothingToLinkToServiceMessage({ inProject: undefined, toOffer: 2 }),
    ).toBeUndefined();

    const translator: ReturnType<typeof createTranslator> = createTranslator(
      (key: string): string => {
        return key;
      },
    );
    expect(
      getLinkMonitorsErrorMessage(
        { linked: 1, total: 3, firstError: "Permission denied" },
        translator,
      ),
    ).toBe("Linked 1 of 3 monitors. Permission denied");
  });
});
