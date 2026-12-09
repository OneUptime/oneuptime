import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import RunnerService from "../../../../Server/Services/RunnerService";
import GlobalRunnerHeartbeatsReader from "../../../../Server/Utils/Runner/GlobalRunnerHeartbeatsReader";
import ServerProducts from "../../../../Server/Utils/ServerProducts/ServerProducts";
import ReceivingCoverage from "../../../../Server/Utils/Telemetry/ReceivingCoverage";
import Runner from "../../../../Models/DatabaseModels/Runner";
import ObjectID from "../../../../Types/ObjectID";
import { GlobalRunnerHeartbeats } from "../../../../Types/Runner/GlobalRunnerHeartbeats";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "../../../../Types/Runner/RunnerLiveStatus";

/*
 * THE GLOBAL RUNNERS AS THE MASTER ADMINS ARE TOLD OF THEM (#12963).
 *
 * Every global Runner, as OneUptime, with its last heartbeat and the mark
 * Workers Runner:UpdateLiveStatus keeps on it, and when silence starts:
 * the alive window of the time OneUptime was receiving. None while no
 * Runner work runs on the server. Every read is stood in for here.
 */

const CUTOFF: Date = new Date("2026-12-04T11:55:00.000Z");

let findBy: SpyInstance<typeof RunnerService.findBy>;
let getSilenceCutoff: SpyInstance<typeof ReceivingCoverage.getSilenceCutoff>;
let getOffProduct: SpyInstance<
  typeof ServerProducts.getOffProductOfServerWorkTable
>;

const runner: (data: {
  name?: string;
  lastAlive?: Date;
  markedOfflineAt?: Date;
}) => Runner = (data: {
  name?: string;
  lastAlive?: Date;
  markedOfflineAt?: Date;
}): Runner => {
  const row: Runner = new Runner();
  row.id = new ObjectID("00000000-0000-0000-0000-000000000002");

  if (data.name !== undefined) {
    row.name = data.name;
  }

  if (data.lastAlive) {
    row.lastAlive = data.lastAlive;
  }

  if (data.markedOfflineAt) {
    row.markedOfflineAt = data.markedOfflineAt;
  }

  return row;
};

beforeEach(() => {
  findBy = jest.spyOn(RunnerService, "findBy").mockResolvedValue([]);
  getSilenceCutoff = jest
    .spyOn(ReceivingCoverage, "getSilenceCutoff")
    .mockResolvedValue(CUTOFF);
  getOffProduct = jest
    .spyOn(ServerProducts, "getOffProductOfServerWorkTable")
    .mockResolvedValue(null);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GlobalRunnerHeartbeatsReader.read", () => {
  test("every global Runner, as OneUptime, with its last heartbeat and its mark", async () => {
    findBy.mockResolvedValue([
      runner({
        name: "Global Runner",
        lastAlive: new Date("2026-12-04T11:40:00.000Z"),
        markedOfflineAt: new Date("2026-12-04T11:45:00.000Z"),
      }),
    ]);

    const read: GlobalRunnerHeartbeats =
      await GlobalRunnerHeartbeatsReader.read();

    expect(read).toEqual({
      runners: [
        {
          id: "00000000-0000-0000-0000-000000000002",
          name: "Global Runner",
          lastAlive: "2026-12-04T11:40:00.000Z",
          markedOfflineAt: "2026-12-04T11:45:00.000Z",
        },
      ],
      silentBefore: CUTOFF.toISOString(),
    });

    const call: {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
      props: unknown;
    } = findBy.mock.calls[0]![0] as unknown as {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
      props: unknown;
    };

    expect(call.query).toEqual({ isGlobalRunner: true });
    expect(call.select).toMatchObject({
      lastAlive: true,
      markedOfflineAt: true,
    });
    expect(call.props).toEqual({ isRoot: true });
  });

  test("silence starts the alive window back, in the time OneUptime was receiving", async () => {
    await GlobalRunnerHeartbeatsReader.read();

    expect(getSilenceCutoff).toHaveBeenCalledWith({
      silenceInMinutes: RUNNER_ALIVE_WINDOW_IN_MINUTES,
    });
  });

  test("one that never heartbeated, and has no mark, reads as such", async () => {
    findBy.mockResolvedValue([runner({ name: "New" })]);

    expect((await GlobalRunnerHeartbeatsReader.read()).runners).toEqual([
      {
        id: "00000000-0000-0000-0000-000000000002",
        name: "New",
        lastAlive: null,
        markedOfflineAt: null,
      },
    ]);
  });

  test("none while Runbooks and Code are both switched off: no work runs on a Runner", async () => {
    getOffProduct.mockResolvedValue({
      product: "runbooks",
      reason: "switched-off",
    } as never);
    findBy.mockResolvedValue([
      runner({ lastAlive: new Date("2026-12-04T11:00:00.000Z") }),
    ]);

    expect((await GlobalRunnerHeartbeatsReader.read()).runners).toEqual([]);
    expect(findBy).not.toHaveBeenCalled();
  });

  test("a read that fails throws, so each caller says nothing of them", async () => {
    findBy.mockRejectedValue(new Error("relation runner does not exist"));

    await expect(GlobalRunnerHeartbeatsReader.read()).rejects.toThrow(
      "relation runner does not exist",
    );
  });
});
