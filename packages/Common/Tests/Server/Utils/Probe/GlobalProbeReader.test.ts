import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import ProbeService from "../../../../Server/Services/ProbeService";
import GlobalProbeReader, {
  MAX_REMEMBERED_PROBES,
} from "../../../../Server/Utils/Probe/GlobalProbeReader";
import Probe from "../../../../Models/DatabaseModels/Probe";
import ObjectID from "../../../../Types/ObjectID";

/*
 * WHETHER A PROBE IS A GLOBAL PROBE: read from Postgres once for each probe
 * in a process, and shared by every feature that asks. A probe that is not
 * found is not one, and a read that fails throws and is read again the
 * next time.
 */

let isGlobal: boolean | null;
let findOneById: SpyInstance<typeof ProbeService.findOneById>;

beforeEach(() => {
  GlobalProbeReader.forget();
  isGlobal = true;

  findOneById = jest
    .spyOn(ProbeService, "findOneById")
    .mockImplementation((async (): Promise<Probe | null> => {
      if (isGlobal === null) {
        return null;
      }

      const probe: Probe = new Probe();
      probe.isGlobalProbe = isGlobal;
      return probe;
    }) as never);
});

afterEach(() => {
  GlobalProbeReader.forget();
  jest.restoreAllMocks();
});

describe("GlobalProbeReader.isGlobalProbe", () => {
  test("says a global probe is one", async () => {
    await expect(
      GlobalProbeReader.isGlobalProbe(ObjectID.generate()),
    ).resolves.toBe(true);
  });

  test("says a project's own probe is not", async () => {
    isGlobal = false;

    await expect(
      GlobalProbeReader.isGlobalProbe(ObjectID.generate()),
    ).resolves.toBe(false);
  });

  test("says a probe that is not found is not", async () => {
    isGlobal = null;

    await expect(
      GlobalProbeReader.isGlobalProbe(ObjectID.generate()),
    ).resolves.toBe(false);
  });

  test("reads only whether the probe is global, as root", async () => {
    const probeId: ObjectID = ObjectID.generate();

    await GlobalProbeReader.isGlobalProbe(probeId);

    expect(findOneById).toHaveBeenCalledWith({
      id: probeId,
      select: { _id: true, isGlobalProbe: true },
      props: { isRoot: true },
    });
  });

  test("reads each probe once, however often and however its id is given", async () => {
    const probeId: ObjectID = ObjectID.generate();
    const other: ObjectID = ObjectID.generate();

    await GlobalProbeReader.isGlobalProbe(probeId);
    await GlobalProbeReader.isGlobalProbe(new ObjectID(probeId.toString()));
    await GlobalProbeReader.isGlobalProbe(other);
    await GlobalProbeReader.isGlobalProbe(probeId);
    await GlobalProbeReader.isGlobalProbe(other);

    expect(findOneById).toHaveBeenCalledTimes(2);
  });

  test("remembers what it read, a project's own probe as well", async () => {
    const probeId: ObjectID = ObjectID.generate();
    isGlobal = false;

    await GlobalProbeReader.isGlobalProbe(probeId);
    isGlobal = true;

    await expect(GlobalProbeReader.isGlobalProbe(probeId)).resolves.toBe(false);
    expect(findOneById).toHaveBeenCalledTimes(1);
  });

  test("a read that fails throws, and the next ask reads again", async () => {
    const probeId: ObjectID = ObjectID.generate();

    findOneById.mockImplementationOnce((async (): Promise<Probe> => {
      throw new Error("Postgres is away");
    }) as never);

    await expect(GlobalProbeReader.isGlobalProbe(probeId)).rejects.toThrow(
      "Postgres is away",
    );
    await expect(GlobalProbeReader.isGlobalProbe(probeId)).resolves.toBe(true);
    expect(findOneById).toHaveBeenCalledTimes(2);
  });

  test(`remembers at most ${MAX_REMEMBERED_PROBES} probes: past that, it reads them again`, async () => {
    const first: ObjectID = ObjectID.generate();

    await GlobalProbeReader.isGlobalProbe(first);

    for (let index: number = 1; index < MAX_REMEMBERED_PROBES; index++) {
      await GlobalProbeReader.isGlobalProbe(ObjectID.generate());
    }

    await GlobalProbeReader.isGlobalProbe(first);
    expect(findOneById).toHaveBeenCalledTimes(MAX_REMEMBERED_PROBES);

    await GlobalProbeReader.isGlobalProbe(ObjectID.generate());
    await GlobalProbeReader.isGlobalProbe(first);
    expect(findOneById).toHaveBeenCalledTimes(MAX_REMEMBERED_PROBES + 2);
  });
});
