import CommonAPI from "../../../Server/API/CommonAPI";
import ProbeAPI from "../../../Server/API/ProbeAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProbeService from "../../../Server/Services/ProbeService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import ProbeReplicaDiagnosticsStore from "../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import Probe from "../../../Models/DatabaseModels/Probe";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { PROBE_SELF_CHECKS_ROUTE } from "../../../Types/Probe/ProbeSelfChecks";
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
 * GET /probe/:id/self-checks: WHAT A CUSTOM PROBE'S OWN SELF-CHECKS FOUND,
 * FOR ITS PAGE (#12955).
 *
 * For a member of the probe's own project who can read its probes. The
 * probe is read as they would read it, so a probe of another project - or a
 * global probe, no project's row - is refused, and its diagnostics are
 * never read for them. The answer holds each replica's two self-checks and
 * /dev/shm's free space, and nothing else the replica reported.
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

const ROUTE: string = `/probe/:id${PROBE_SELF_CHECKS_ROUTE}`;
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: new ObjectID("33333333-3333-4333-8333-333333333333"),
};
const MIB: number = 1024 * 1024;

function probeOf(projectId: ObjectID | null): Probe {
  const probe: Probe = new Probe(PROBE_ID);

  if (projectId) {
    probe.projectId = projectId;
  }

  return probe;
}

function replicaWithoutIcmp(): ProbeReplicaDiagnostics {
  return parseProbeReplicaDiagnostics(
    {
      instanceId: "replica-1",
      hostname: "office-probe-7d9f",
      reportedVersion: "10.0.1",
      configEnvPrefix: "GLOBAL_PROBE_2",
      icmpCapable: false,
      icmpError: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
      icmpFallbackActive: true,
      playwrightReady: false,
      playwrightError: "Chromium is missing",
      devShmFreeBytes: 64 * MIB,
      rssBytes: 900 * MIB,
      // As OneUptime kept it: when it arrived, and how far behind the probe's clock was (#12967).
      receivedAt: "2026-12-04T12:00:00.000Z",
      clockSkewMs: 2 * 60 * 1000,
    },
    new Date(),
  )!;
}

let response: ExpressResponse;
let next: Mock;
let findOneById: Mock;
let readDiagnostics: SpyInstance<
  typeof ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics
>;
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
  findOneById.mockResolvedValue(probeOf(PROJECT_ID) as never);

  readDiagnostics = jest
    .spyOn(ProbeReplicaDiagnosticsStore, "getProbeReplicaDiagnostics")
    .mockResolvedValue([replicaWithoutIcmp()]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GET /probe/:id/self-checks", () => {
  test("is for someone signed in", () => {
    expect(mockRouter.match("get", ROUTE).middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
    ]);
  });

  test("answers the probe's self-checks, and nothing else its replicas reported", async () => {
    const answer: JSONObject | undefined = await ask();

    expect(next).not.toHaveBeenCalled();
    expect(answer).toEqual({
      replicas: [
        {
          icmpCapable: false,
          icmpFallbackActive: true,
          icmpError: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
          playwrightReady: false,
          playwrightError: "Chromium is missing",
          devShmFreeBytes: 64 * MIB,
          clockSkewMs: 2 * 60 * 1000,
        },
      ],
    });
    expect(JSON.stringify(answer)).not.toContain("2026-12-04");

    // The probe is read with the caller's own props, not as root.
    const findArgs: JSONObject = findOneById.mock.calls[0]![0] as JSONObject;
    expect((findArgs["id"] as ObjectID).toString()).toBe(PROBE_ID.toString());
    expect(findArgs["props"]).toBe(PROPS);
    expect(findArgs["select"]).toEqual({ projectId: true });

    expect(readDiagnostics).toHaveBeenCalledTimes(1);
    expect(String(readDiagnostics.mock.calls[0]![0])).toBe(PROBE_ID.toString());
  });

  test("takes a role that can read probes", async () => {
    await ask();

    expect(
      canReadTable.mock.calls.map((call: Array<unknown>) => {
        return (call[0] as { modelType: unknown }).modelType;
      }),
    ).toEqual([Probe]);
  });

  test.each([
    ["another project's probe", probeOf(OTHER_PROJECT_ID)],
    ["a global probe", probeOf(null)],
    ["a probe the member cannot read", null],
  ])(
    "refuses %s, and never reads its diagnostics",
    async (_label: string, probe: Probe | null) => {
      findOneById.mockResolvedValue(probe as never);

      expect(await ask()).toBeUndefined();
      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
      expect(readDiagnostics).not.toHaveBeenCalled();
    },
  );

  test("refuses an id that is not one", async () => {
    expect(await ask("not-an-id")).toBeUndefined();
    expect(next).toHaveBeenCalledWith(
      new BadDataException("Probe ID is not valid."),
    );
    expect(findOneById).not.toHaveBeenCalled();
  });

  test("a probe whose replicas reported nothing has no replica", async () => {
    readDiagnostics.mockResolvedValue([]);

    expect(await ask()).toEqual({ replicas: [] });
  });
});
