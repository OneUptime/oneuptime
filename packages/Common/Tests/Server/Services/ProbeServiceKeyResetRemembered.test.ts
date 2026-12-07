import ProbeService from "../../../Server/Services/ProbeService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ProbeKeyRefusals from "../../../Server/Utils/Probe/ProbeKeyRefusals";
import Probe from "../../../Models/DatabaseModels/Probe";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * RESET PROBE KEY REMEMBERS THE KEY THE PROBE HAD (#12958).
 *
 * So that a probe still sending the key it had before its key was reset is
 * told apart, on its page, from a mistyped key: the key each probe had is
 * read before the update, as root, and once the update is done it is
 * remembered as its digest (ProbeKeyRefusals.rememberKeyReset). A write
 * that leaves the key alone reads no key, a key set to what it was is no
 * reset, and a key that cannot be read never stops the reset.
 *
 * GlobalCache and MonitorService are mocked at the module boundary, as in
 * ProbeAuthKeyCacheAndHeartbeat.test.ts; the database read is spied on the
 * ProbeService singleton.
 */

jest.mock("../../../Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getString: jest.fn(),
      setString: jest.fn(),
      setStringIfNotExists: jest.fn(),
      deleteKey: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      refreshProbeStatus: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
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

const PROBE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const OLD_KEY: string = "the-key-the-probe-had";
const NEW_KEY: string = "the-key-reset-probe-key-made";

function probeWithKey(key: string): Probe {
  const probe: Probe = new Probe();
  probe.id = PROBE_ID;
  probe.key = key;
  return probe;
}

function updateOf(data: Partial<Probe>): UpdateBy<Probe> {
  return {
    query: { _id: PROBE_ID.toString() },
    data: data,
    props: { isRoot: true },
  } as unknown as UpdateBy<Probe>;
}

type Hooks = {
  onBeforeUpdate: (updateBy: UpdateBy<Probe>) => Promise<OnUpdate<Probe>>;
  onUpdateSuccess: (
    onUpdate: OnUpdate<Probe>,
    updatedItemIds: Array<ObjectID>,
  ) => Promise<OnUpdate<Probe>>;
};

const hooks: Hooks = ProbeService as unknown as Hooks;

let findBy: SpyInstance<typeof ProbeService.findBy>;
let rememberKeyReset: SpyInstance<typeof ProbeKeyRefusals.rememberKeyReset>;

beforeEach(() => {
  findBy = jest
    .spyOn(ProbeService, "findBy")
    .mockResolvedValue([probeWithKey(OLD_KEY)]);
  rememberKeyReset = jest
    .spyOn(ProbeKeyRefusals, "rememberKeyReset")
    .mockResolvedValue(undefined);
  jest
    .spyOn(ProbeService, "invalidateProbeAuthCache")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Reset Probe Key", () => {
  test("reads the key each probe had, as root, before the update", async () => {
    const onUpdate: OnUpdate<Probe> = await hooks.onBeforeUpdate(
      updateOf({ key: NEW_KEY }),
    );

    expect(findBy).toHaveBeenCalledTimes(1);
    expect(findBy.mock.calls[0]![0]).toEqual({
      query: { _id: PROBE_ID.toString() },
      select: { _id: true, key: true },
      props: { isRoot: true },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
    });
    expect(onUpdate.carryForward.previousKeys).toEqual([probeWithKey(OLD_KEY)]);
  });

  test("once done, remembers the key the probe had", async () => {
    const onUpdate: OnUpdate<Probe> = await hooks.onBeforeUpdate(
      updateOf({ key: NEW_KEY }),
    );

    await hooks.onUpdateSuccess(onUpdate, [PROBE_ID]);

    expect(rememberKeyReset).toHaveBeenCalledTimes(1);

    const remembered: { probeId: ObjectID; previousKey: string } =
      rememberKeyReset.mock.calls[0]![0] as {
        probeId: ObjectID;
        previousKey: string;
      };

    expect(remembered.probeId.toString()).toBe(PROBE_ID.toString());
    expect(remembered.previousKey).toBe(OLD_KEY);
  });

  test("a key set to what it was is no reset", async () => {
    findBy.mockResolvedValue([probeWithKey(NEW_KEY)]);

    const onUpdate: OnUpdate<Probe> = await hooks.onBeforeUpdate(
      updateOf({ key: NEW_KEY }),
    );

    await hooks.onUpdateSuccess(onUpdate, [PROBE_ID]);

    expect(rememberKeyReset).not.toHaveBeenCalled();
  });

  test("a key that cannot be read before the update never stops the reset", async () => {
    findBy.mockRejectedValue(new Error("the database is busy"));

    const onUpdate: OnUpdate<Probe> = await hooks.onBeforeUpdate(
      updateOf({ key: NEW_KEY }),
    );

    expect(onUpdate.carryForward.previousKeys).toEqual([]);

    await hooks.onUpdateSuccess(onUpdate, [PROBE_ID]);

    expect(rememberKeyReset).not.toHaveBeenCalled();
  });

  test("a Valkey that stalls holds the reset up two seconds at most", async () => {
    // Never settles, as a write to a Valkey that stopped answering.
    rememberKeyReset.mockReturnValue(new Promise<void>(() => {}));

    const onUpdate: OnUpdate<Probe> = await hooks.onBeforeUpdate(
      updateOf({ key: NEW_KEY }),
    );

    jest.useFakeTimers();

    try {
      let isDone: boolean = false;
      const done: Promise<void> = hooks
        .onUpdateSuccess(onUpdate, [PROBE_ID])
        .then(() => {
          isDone = true;
        });

      // Until the hook is at the write, and its two seconds are counting.
      for (let i: number = 0; i < 50 && jest.getTimerCount() === 0; i++) {
        await Promise.resolve();
      }

      expect(rememberKeyReset).toHaveBeenCalledTimes(1);

      jest.advanceTimersByTime(1999);

      for (let i: number = 0; i < 10; i++) {
        await Promise.resolve();
      }

      expect(isDone).toBe(false);

      jest.advanceTimersByTime(1);
      await done;

      expect(isDone).toBe(true);
    } finally {
      jest.useRealTimers();
    }
  });
});

describe("a write that leaves the key alone", () => {
  test("reads no key, and remembers none", async () => {
    const onUpdate: OnUpdate<Probe> = await hooks.onBeforeUpdate(
      updateOf({ name: "Office probe" }),
    );

    expect(findBy).not.toHaveBeenCalled();

    await hooks.onUpdateSuccess(onUpdate, [PROBE_ID]);

    expect(rememberKeyReset).not.toHaveBeenCalled();
  });
});
