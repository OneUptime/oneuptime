import ProbeService from "Common/Server/Services/ProbeService";
import ProbeKeyRefusals from "Common/Server/Utils/Probe/ProbeKeyRefusals";
import WrongComponentKeyLimit from "Common/Server/Utils/RateLimit/WrongComponentKeyLimit";
import { WrongKeyRefusal } from "Common/Server/Utils/RateLimit/WrongKeyLimit";
import Response from "Common/Server/Utils/Response";
import logger from "Common/Server/Utils/Logger";
import { ExpressResponse, NextFunction } from "Common/Server/Utils/Express";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ProbeConnectionRefusals } from "Common/Types/Probe/ProbeConnectionRefusals";
import ProbeAuthorization from "../../FeatureSet/Telemetry/Middleware/ProbeAuthorization";
import { ProbeExpressRequest } from "../../FeatureSet/Telemetry/Types/Request";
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
 * A PROBE REFUSED FOR ITS KEY IS WRITTEN DOWN FOR ITS PAGE (#12958).
 *
 * A request that names a probe with a key that is not its key is refused as
 * it always was, and the refusal is handed to ProbeKeyRefusals - the
 * probe's id, the key it sent (to tell the key from before a reset), the
 * address it came from and the release it said it runs - without the
 * request waiting for it. Whether the probe exists is asked once for the
 * request, by the wrong-key count and the refusal alike: nothing is written
 * for an id that never belonged to a probe (ProbeKeyRefusals.test.ts). A
 * right key hands nothing on.
 */

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
  };
});

jest.mock("Common/Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: {
      verifyProbeKey: jest.fn(),
      updateLastAlive: jest.fn(),
      hasProbeWithId: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/RateLimit/WrongComponentKeyLimit", () => {
  return {
    __esModule: true,
    ComponentKeyKind: {
      Probe: "probe",
      Agent: "agent",
      ProbeRegistration: "probe registration",
    },
    default: {
      checkBeforeLookup: jest.fn(),
      checkComponentKey: jest.fn(),
      answerRefusal: jest.fn(),
    },
  };
});

const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const RIGHT_KEY: string = "the-key-this-probe-has";
const WRONG_KEY: string = "a-key-someone-mistyped";
const ADDRESS: string = "203.0.113.7";

interface RecordedRefusal {
  probeId: ObjectID;
  presentedKey: string;
  clientAddress: string | null | undefined;
  sentVersion: string | null | undefined;
  probeExists: () => Promise<boolean>;
}

function mocked(fn: unknown): Mock {
  return fn as Mock;
}

let recordRefusal: SpyInstance<typeof ProbeKeyRefusals.recordRefusal>;

async function send(body: JSONObject): Promise<Mock> {
  const req: ProbeExpressRequest = {
    body: body,
    headers: {},
    socket: { remoteAddress: ADDRESS },
  } as unknown as ProbeExpressRequest;
  const next: Mock = jest.fn();

  await ProbeAuthorization.isAuthorizedServiceMiddleware(
    req,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  return next;
}

function recorded(): RecordedRefusal {
  expect(recordRefusal).toHaveBeenCalledTimes(1);

  return recordRefusal.mock.calls[0]![0] as unknown as RecordedRefusal;
}

beforeEach(() => {
  jest.clearAllMocks();

  mocked(ProbeService.verifyProbeKey).mockResolvedValue(false as never);
  mocked(ProbeService.updateLastAlive).mockResolvedValue(undefined as never);
  mocked(ProbeService.hasProbeWithId).mockResolvedValue(true as never);
  mocked(WrongComponentKeyLimit.checkBeforeLookup).mockResolvedValue(
    null as never,
  );
  mocked(WrongComponentKeyLimit.checkComponentKey).mockResolvedValue(
    null as never,
  );

  // Never settles: the request must be answered without it.
  recordRefusal = jest
    .spyOn(ProbeKeyRefusals, "recordRefusal")
    .mockReturnValue(new Promise<boolean>(() => {}));
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a request with a key that is not the probe's", () => {
  test("is refused as it was, and written down with its address and release, without waiting", async () => {
    const next: Mock = await send({
      probeId: PROBE_ID.toString(),
      probeKey: WRONG_KEY,
      probeVersion: "10.0.1",
    });

    expect(next).not.toHaveBeenCalled();
    expect(Response.sendErrorResponse).toHaveBeenCalledWith(
      expect.anything(),
      expect.anything(),
      new BadDataException(ProbeConnectionRefusals.wrongIdOrKey),
    );

    const refusal: RecordedRefusal = recorded();

    expect(refusal.probeId.toString()).toBe(PROBE_ID.toString());
    expect(refusal.presentedKey).toBe(WRONG_KEY);
    expect(refusal.clientAddress).toBe(ADDRESS);
    expect(refusal.sentVersion).toBe("10.0.1");

    // A refused request never counts as the probe checking in.
    expect(ProbeService.updateLastAlive).not.toHaveBeenCalled();
  });

  test("asks once whether the probe exists, for the wrong-key count and the refusal alike", async () => {
    mocked(WrongComponentKeyLimit.checkComponentKey).mockImplementation(
      (async (data: {
        componentExists: () => Promise<boolean>;
      }): Promise<WrongKeyRefusal | null> => {
        await data.componentExists();
        return null;
      }) as never,
    );

    await send({ probeId: PROBE_ID.toString(), probeKey: WRONG_KEY });

    expect(await recorded().probeExists()).toBe(true);
    expect(ProbeService.hasProbeWithId).toHaveBeenCalledTimes(1);
    expect(String(mocked(ProbeService.hasProbeWithId).mock.calls[0]![0])).toBe(
      PROBE_ID.toString(),
    );
  });

  test("hands on that an id is no probe's, so nothing is written for it", async () => {
    mocked(ProbeService.hasProbeWithId).mockResolvedValue(false as never);

    await send({ probeId: PROBE_ID.toString(), probeKey: WRONG_KEY });

    expect(await recorded().probeExists()).toBe(false);
  });

  test("a refusal that cannot be written down is never the request's", async () => {
    recordRefusal.mockRejectedValue(new Error("valkey is away"));

    const next: Mock = await send({
      probeId: PROBE_ID.toString(),
      probeKey: WRONG_KEY,
    });

    // Let the rejection land and its .catch run.
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });

    expect(next).not.toHaveBeenCalled();
    expect(Response.sendErrorResponse).toHaveBeenCalledTimes(1);
    expect(logger.debug).toHaveBeenCalled();
  });

  test("a client over the wrong-key limit is refused by the limit, and nothing is written down", async () => {
    mocked(WrongComponentKeyLimit.checkComponentKey).mockResolvedValue({
      retryAfterSeconds: 60,
    } as never);

    await send({ probeId: PROBE_ID.toString(), probeKey: WRONG_KEY });

    expect(WrongComponentKeyLimit.answerRefusal).toHaveBeenCalledTimes(1);
    expect(recordRefusal).not.toHaveBeenCalled();
  });
});

describe("a request with the probe's key", () => {
  test("goes on, and nothing is written down", async () => {
    mocked(ProbeService.verifyProbeKey).mockResolvedValue(true as never);

    const next: Mock = await send({
      probeId: PROBE_ID.toString(),
      probeKey: RIGHT_KEY,
    });

    expect(next).toHaveBeenCalledWith();
    expect(recordRefusal).not.toHaveBeenCalled();
  });
});
