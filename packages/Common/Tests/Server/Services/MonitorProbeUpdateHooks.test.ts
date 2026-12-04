import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import MonitorProbeService from "../../../Server/Services/MonitorProbeService";
import MonitorService from "../../../Server/Services/MonitorService";
import ProbeService from "../../../Server/Services/ProbeService";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import MonitorTieOnProbeChange from "../../../Server/Utils/NetworkDevice/MonitorTieOnProbeChange";
import ProbePendingWorkHints from "../../../Server/Utils/Probe/ProbePendingWorkHints";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import { getJestSpyOn } from "../../Spy";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const OLD_PROBE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const NEW_PROBE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const ROW_ID: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");

const makeRow: (probeId?: ObjectID) => MonitorProbe = (
  probeId: ObjectID = OLD_PROBE_ID,
): MonitorProbe => {
  const row: MonitorProbe = new MonitorProbe(ROW_ID);
  row.projectId = PROJECT_ID;
  row.monitorId = MONITOR_ID;
  row.probeId = probeId;
  return row;
};

const makeUpdateBy: (
  data: Record<string, unknown>,
) => UpdateBy<MonitorProbe> = (
  data: Record<string, unknown>,
): UpdateBy<MonitorProbe> => {
  return {
    query: { _id: ROW_ID } as any,
    data: data as any,
    limit: 1,
    skip: 0,
    props: { isRoot: false, tenantId: PROJECT_ID },
  } as UpdateBy<MonitorProbe>;
};

const callOnBeforeUpdate: (
  updateBy: UpdateBy<MonitorProbe>,
) => Promise<OnUpdate<MonitorProbe>> = (
  updateBy: UpdateBy<MonitorProbe>,
): Promise<OnUpdate<MonitorProbe>> => {
  return (MonitorProbeService as any).onBeforeUpdate(updateBy);
};

const callOnUpdateSuccess: (
  onUpdate: OnUpdate<MonitorProbe>,
  updatedItemIds: Array<ObjectID>,
) => Promise<OnUpdate<MonitorProbe>> = (
  onUpdate: OnUpdate<MonitorProbe>,
  updatedItemIds: Array<ObjectID>,
): Promise<OnUpdate<MonitorProbe>> => {
  return (MonitorProbeService as any).onUpdateSuccess(onUpdate, updatedItemIds);
};

describe("MonitorProbeService update hooks for probe reassignment", () => {
  let findHeldRowsSpy: ReturnType<typeof getJestSpyOn>;
  let findOneBySpy: ReturnType<typeof getJestSpyOn>;
  let attachableSpy: ReturnType<typeof getJestSpyOn>;
  let updateOneByIdSpy: ReturnType<typeof getJestSpyOn>;
  let refreshStatusSpy: ReturnType<typeof getJestSpyOn>;
  let tieFollowSpy: ReturnType<typeof getJestSpyOn>;
  let markPendingSpy: ReturnType<typeof getJestSpyOn>;

  beforeEach(() => {
    stubProjectDirectory({});
    findHeldRowsSpy = getJestSpyOn(
      MonitorProbeService,
      "findRowsAndHoldUpdateToThem",
    ).mockResolvedValue([makeRow()]);
    findOneBySpy = getJestSpyOn(
      MonitorProbeService,
      "findOneBy",
    ).mockResolvedValue(null);
    attachableSpy = getJestSpyOn(
      ProbeService,
      "isProbeAttachableToProject",
    ).mockResolvedValue(true);
    updateOneByIdSpy = getJestSpyOn(
      MonitorProbeService,
      "updateOneById",
    ).mockResolvedValue(undefined);
    refreshStatusSpy = getJestSpyOn(
      MonitorService,
      "refreshMonitorProbeStatus",
    ).mockResolvedValue(undefined);
    tieFollowSpy = getJestSpyOn(
      MonitorTieOnProbeChange,
      "followProbesOf",
    ).mockResolvedValue(undefined);
    markPendingSpy = getJestSpyOn(
      ProbePendingWorkHints,
      "markPendingWithoutWaiting",
    ).mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("allows reassigning a MonitorProbe row to an attachable probe and carries changed ids forward", async () => {
    const result: OnUpdate<MonitorProbe> = await callOnBeforeUpdate(
      makeUpdateBy({ probeId: NEW_PROBE_ID }),
    );

    expect(attachableSpy).toHaveBeenCalledWith({
      probeId: NEW_PROBE_ID,
      projectId: PROJECT_ID,
    });
    expect(findOneBySpy).toHaveBeenCalledTimes(1);
    expect(result.carryForward).toEqual({
      probeChangedRowIds: [ROW_ID],
      probeChangedMonitorIds: [MONITOR_ID],
      probeChangedTo: NEW_PROBE_ID,
    });
  });

  it("rejects reassigning to a probe outside the monitor's project", async () => {
    attachableSpy.mockResolvedValue(false);

    await expect(
      callOnBeforeUpdate(makeUpdateBy({ probeId: NEW_PROBE_ID })),
    ).rejects.toThrow(BadDataException);
  });

  it("rejects reassigning to a probe already attached to the same monitor", async () => {
    findOneBySpy.mockResolvedValue(new MonitorProbe(ObjectID.generate()));

    await expect(
      callOnBeforeUpdate(makeUpdateBy({ probeId: NEW_PROBE_ID })),
    ).rejects.toThrow("Probe is already added to this monitor.");
  });

  it("rejects conflicting probe and probeId values", async () => {
    await expect(
      callOnBeforeUpdate(
        makeUpdateBy({
          probeId: NEW_PROBE_ID,
          probe: OLD_PROBE_ID,
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  it("skips probe validation when only isEnabled is updated", async () => {
    const result: OnUpdate<MonitorProbe> = await callOnBeforeUpdate(
      makeUpdateBy({ isEnabled: false }),
    );

    expect(findHeldRowsSpy).not.toHaveBeenCalled();
    expect(attachableSpy).not.toHaveBeenCalled();
    expect(result.carryForward).toBeNull();
  });

  it("clears cached monitoring logs, schedules an immediate check, refreshes status, and updates device ties on probe swap", async () => {
    const onUpdate: OnUpdate<MonitorProbe> = await callOnBeforeUpdate(
      makeUpdateBy({ probeId: NEW_PROBE_ID }),
    );

    await callOnUpdateSuccess(onUpdate, [ROW_ID]);

    expect(updateOneByIdSpy).toHaveBeenCalledTimes(1);
    expect(updateOneByIdSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: ROW_ID,
        data: expect.objectContaining({
          lastMonitoringLog: {},
          // The steps' check times go with their checks (#12493).
          lastCheckTimes: {},
        }),
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      }),
    );
    expect(refreshStatusSpy).toHaveBeenCalledWith(MONITOR_ID);
    expect(tieFollowSpy).toHaveBeenCalledWith([MONITOR_ID]);

    // Due now on the new probe, which hears of it within seconds (#12311).
    expect(markPendingSpy).toHaveBeenCalledTimes(1);
    expect(String(markPendingSpy.mock.calls[0]![0])).toBe(
      NEW_PROBE_ID.toString(),
    );
    expect(markPendingSpy.mock.calls[0]![1]).toBe(
      ProbePendingWorkFeature.Monitors,
    );
  });

  it("a swap none of whose rows was saved marks no probe pending (#12311)", async () => {
    const onUpdate: OnUpdate<MonitorProbe> = await callOnBeforeUpdate(
      makeUpdateBy({ probeId: NEW_PROBE_ID }),
    );

    await callOnUpdateSuccess(onUpdate, []);

    expect(markPendingSpy).not.toHaveBeenCalled();
  });
});
