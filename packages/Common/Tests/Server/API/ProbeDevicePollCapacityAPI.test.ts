import CommonAPI from "../../../Server/API/CommonAPI";
import ProbeAPI, {
  PROBE_DEVICE_POLL_CAPACITY_ROUTE,
} from "../../../Server/API/ProbeAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProbeService from "../../../Server/Services/ProbeService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import ProbeDevicePollCapacityReader from "../../../Server/Utils/Probe/ProbeDevicePollCapacityReader";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * GET /probe/:id/device-poll-capacity: WHAT A PROBE BEHIND ON ITS NETWORK
 * DEVICES NEEDS TO KEEP UP, FOR ITS PAGE (OneUptime issue #11880).
 *
 * For a member of the probe's own project who can read its probes and its
 * network devices. The probe is read as they would read it, so a probe of
 * another project - or a global probe, no project's row - is refused, and
 * what it needs is never read for it. The answer is the reader's, or
 * Unknown when there is nothing to size.
 */

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEntityArrayResponse: jest.fn(),
    sendJsonObjectResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
  };
});

jest.mock("../../../Server/Services/ProbeService");

const ROUTE: string = `/probe/:id${PROBE_DEVICE_POLL_CAPACITY_ROUTE}`;
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: new ObjectID("33333333-3333-4333-8333-333333333333"),
};

const NEEDS_MORE: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
  deviceCount: 6000,
  pollsDuePerMinute: 1200,
  pollsPerMinute: 6000 / 31,
  suggestedCopies: 5,
  suggestedPollsAtOnceEach: 195,
};

function behindProbe(projectId: ObjectID | null = PROJECT_ID): Probe {
  const probe: Probe = new Probe(PROBE_ID);
  if (projectId) {
    probe.projectId = projectId;
  }
  probe.connectionStatus = ProbeConnectionStatus.Connected;
  probe.devicePollsLateSince = new Date("2026-12-03T11:20:00.000Z");
  probe.devicePollsLastLateAt = new Date("2026-12-03T12:00:00.000Z");
  probe.devicePollsLastLateDueAt = new Date("2026-12-03T11:34:00.000Z");
  return probe;
}

let response: ExpressResponse;
let next: Mock;
let findOneById: Mock;
let read: SpyInstance<typeof ProbeDevicePollCapacityReader.read>;
let canReadTable: SpyInstance<typeof CommonAPI.assertCanReadTable>;

async function ask(
  id: string = PROBE_ID.toString(),
): Promise<JSONObject | undefined> {
  await mockRouter
    .match("get", ROUTE)
    .handlerFunction(
      { params: { id: id } } as unknown as ExpressRequest,
      response,
      next as unknown as NextFunction,
    );

  const call: Array<unknown> | undefined = (
    Response.sendJsonObjectResponse as unknown as Mock
  ).mock.calls[0] as Array<unknown> | undefined;

  return call?.[2] as JSONObject | undefined;
}

beforeEach(() => {
  new ProbeAPI();
  response = {} as ExpressResponse;
  next = jest.fn();
  (Response.sendJsonObjectResponse as unknown as Mock).mockClear();

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockResolvedValue(PROPS);
  jest
    .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
    .mockReturnValue(PROJECT_ID);
  canReadTable = jest
    .spyOn(CommonAPI, "assertCanReadTable")
    .mockImplementation(() => {
      return undefined;
    });

  findOneById = ProbeService.findOneById as unknown as Mock;
  findOneById.mockReset();
  findOneById.mockResolvedValue(behindProbe() as never);

  read = jest
    .spyOn(ProbeDevicePollCapacityReader, "read")
    .mockResolvedValue(NEEDS_MORE);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GET /probe/:id/device-poll-capacity", () => {
  test("is for someone signed in", () => {
    expect(mockRouter.match("get", ROUTE).middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
    ]);
  });

  test("answers what the probe needs to keep up, read for the probe as its member reads it", async () => {
    expect(await ask()).toEqual({
      verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
      deviceCount: 6000,
      pollsDuePerMinute: 1200,
      pollsPerMinute: 6000 / 31,
      suggestedCopies: 5,
      suggestedPollsAtOnceEach: 195,
    });

    expect(next).not.toHaveBeenCalled();

    // The probe is read with the caller's own props, not as root.
    const findArgs: JSONObject = findOneById.mock.calls[0]![0] as JSONObject;
    expect((findArgs["id"] as ObjectID).toString()).toBe(PROBE_ID.toString());
    expect(findArgs["props"]).toBe(PROPS);
    expect(findArgs["select"]).toEqual({
      projectId: true,
      connectionStatus: true,
      devicePollsLateSince: true,
      devicePollsLastLateAt: true,
      devicePollsLastLateDueAt: true,
    });

    expect(read).toHaveBeenCalledTimes(1);
    const readArgs: { probeId: ObjectID; probe: unknown; now: Date } =
      read.mock.calls[0]![0];
    expect(readArgs.probeId.toString()).toBe(PROBE_ID.toString());
    expect(readArgs.now).toBeInstanceOf(Date);
  });

  test("takes a role that can read probes and network devices", async () => {
    await ask();

    const tables: Array<unknown> = canReadTable.mock.calls.map(
      (call: Array<unknown>) => {
        return (call[0] as { modelType: unknown }).modelType;
      },
    );
    expect(tables).toEqual([Probe, NetworkDevice]);

    canReadTable.mockImplementation(
      (data: { modelType: unknown }): undefined => {
        if (data.modelType === NetworkDevice) {
          throw new NotAuthorizedException("not for you");
        }
        return undefined;
      },
    );
    next.mockClear();
    read.mockClear();

    await ask();

    expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
    expect(read).not.toHaveBeenCalled();
  });

  test.each([
    [
      "another project's probe",
      new ObjectID("99999999-9999-4999-8999-999999999999"),
    ],
    ["a global probe, no project's row", null],
  ])(
    "%s is refused, and nothing is read for it",
    async (_what: string, projectId: ObjectID | null) => {
      findOneById.mockResolvedValue(behindProbe(projectId) as never);

      expect(await ask()).toBeUndefined();
      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
      expect(read).not.toHaveBeenCalled();
    },
  );

  test("a probe its member cannot read, or none, is refused", async () => {
    findOneById.mockResolvedValue(null as never);

    await ask();

    expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
    expect(read).not.toHaveBeenCalled();
  });

  test("an id that is not one is refused before anything is read", async () => {
    await ask("../../work-status");

    expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
    expect(findOneById).not.toHaveBeenCalled();
  });

  test("a probe with nothing to size is Unknown", async () => {
    read.mockResolvedValue(null);

    expect(await ask()).toEqual({
      verdict: ProbeDevicePollCapacityVerdict.Unknown,
      deviceCount: 0,
      pollsDuePerMinute: 0,
      pollsPerMinute: 0,
      suggestedCopies: null,
      suggestedPollsAtOnceEach: null,
    });
  });
});
