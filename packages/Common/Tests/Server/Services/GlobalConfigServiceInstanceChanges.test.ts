import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import { Service as GlobalConfigServiceType } from "../../../Server/Services/GlobalConfigService";
import InstanceChangeEventService from "../../../Server/Services/InstanceChangeEventService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import Select from "../../../Server/Types/Database/Select";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import InstanceChangeRecorder from "../../../Server/Utils/InstanceHealth/InstanceChangeRecorder";
import SsoRequirementChanges from "../../../Server/Utils/SsoRequirementChanges";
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
 * WHERE THE SERVER SETTINGS A MASTER ADMIN SAVES ARE RECORDED (#12800).
 *
 * Once a save has passed its checks, the settings it writes are read as
 * they are stored, from the rows the update is held to - the read every
 * hook after the checks makes (UpdateChecksReadHeldRows). Once it is
 * written, they are read again from the primary, by the rows written.
 * InstanceChangeRecorder compares the two and keeps the names of those
 * that changed, never a value (InstanceChangeRecorder.test.ts).
 */

type GlobalConfigServiceWithUpdateHooks = {
  onUpdatePermitted(updateBy: UpdateBy<GlobalConfig>): Promise<void>;
  onUpdateSuccess(
    onUpdate: OnUpdate<GlobalConfig>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<GlobalConfig>>;
};

const ADMIN_ID: ObjectID = ObjectID.generate();
const ROW_ID: ObjectID = ObjectID.generate();
const SELECT: Select<GlobalConfig> = { disableSignup: true };

function makeUpdateBy(): UpdateBy<GlobalConfig> {
  return {
    query: { _id: ROW_ID.toString() },
    data: { disableSignup: true },
    limit: 1,
    skip: 0,
    props: { userId: ADMIN_ID, isMasterAdmin: true },
  } as unknown as UpdateBy<GlobalConfig>;
}

function storedAs(disableSignup: boolean): GlobalConfig {
  return Object.assign(new GlobalConfig(), { disableSignup: disableSignup });
}

let service: GlobalConfigServiceType;
let hooks: GlobalConfigServiceWithUpdateHooks;

beforeEach(() => {
  service = new GlobalConfigServiceType();
  hooks = service as unknown as GlobalConfigServiceWithUpdateHooks;

  // The server's sign-in rules are another test's (SsoRequirementChanges).
  jest
    .spyOn(SsoRequirementChanges, "beforeServerUpdate")
    .mockResolvedValue(null);
  jest
    .spyOn(SsoRequirementChanges, "rememberServerRuleBefore")
    .mockResolvedValue(undefined);
  jest.spyOn(SsoRequirementChanges, "beforeWrite").mockResolvedValue(undefined);
  jest.spyOn(SsoRequirementChanges, "afterUpdate").mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a save of the server settings", () => {
  test("once it may be written: what it writes, read as stored, from the rows it is held to", async () => {
    const remember: SpyInstance<
      typeof InstanceChangeRecorder.rememberSettingsBefore
    > = jest
      .spyOn(InstanceChangeRecorder, "rememberSettingsBefore")
      .mockResolvedValue(undefined);
    const before: GlobalConfig = storedAs(false);
    const held: SpyInstance<typeof service.findRowsAndHoldUpdateToThem> = jest
      .spyOn(service, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([before]);
    const updateBy: UpdateBy<GlobalConfig> = makeUpdateBy();

    await hooks.onUpdatePermitted(updateBy);

    expect(remember).toHaveBeenCalledTimes(1);

    const asked: Parameters<
      typeof InstanceChangeRecorder.rememberSettingsBefore
    >[0] = remember.mock.calls[0]![0];

    expect(asked.save).toBe(updateBy);
    await expect(asked.read(SELECT)).resolves.toBe(before);
    expect(held).toHaveBeenCalledWith(updateBy, SELECT);
  });

  test("a save held to no row: nothing read as stored", async () => {
    const remember: SpyInstance<
      typeof InstanceChangeRecorder.rememberSettingsBefore
    > = jest
      .spyOn(InstanceChangeRecorder, "rememberSettingsBefore")
      .mockResolvedValue(undefined);
    jest.spyOn(service, "findRowsAndHoldUpdateToThem").mockResolvedValue([]);

    await hooks.onUpdatePermitted(makeUpdateBy());

    await expect(remember.mock.calls[0]![0].read(SELECT)).resolves.toBeNull();
  });

  test("once it is written: recorded by the rows written, read again from the primary", async () => {
    const record: SpyInstance<
      typeof InstanceChangeRecorder.recordSettingsSaved
    > = jest
      .spyOn(InstanceChangeRecorder, "recordSettingsSaved")
      .mockResolvedValue(undefined);
    const after: GlobalConfig = storedAs(true);
    const find: SpyInstance<typeof service.findOneById> = jest
      .spyOn(service, "findOneById")
      .mockResolvedValue(after);
    const updateBy: UpdateBy<GlobalConfig> = makeUpdateBy();

    const onUpdate: OnUpdate<GlobalConfig> = { updateBy, carryForward: null };

    expect(await hooks.onUpdateSuccess(onUpdate, [ROW_ID])).toBe(onUpdate);
    expect(record).toHaveBeenCalledTimes(1);

    const asked: Parameters<
      typeof InstanceChangeRecorder.recordSettingsSaved
    >[0] = record.mock.calls[0]![0];

    expect(asked.save).toBe(updateBy);
    expect(asked.writtenRowIds).toEqual([ROW_ID]);
    await expect(asked.read(ROW_ID, SELECT)).resolves.toBe(after);
    expect(find).toHaveBeenCalledWith({
      id: ROW_ID,
      select: SELECT,
      props: { isRoot: true },
      useReadReplica: false,
    });
  });

  test("end to end: the setting a master admin changed is recorded by name, with who changed it", async () => {
    const recordEvent: SpyInstance<
      typeof InstanceChangeEventService.recordEvent
    > = jest
      .spyOn(InstanceChangeEventService, "recordEvent")
      .mockResolvedValue(true);
    jest
      .spyOn(service, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([storedAs(false)]);
    jest.spyOn(service, "findOneById").mockResolvedValue(storedAs(true));
    const updateBy: UpdateBy<GlobalConfig> = makeUpdateBy();

    await hooks.onUpdatePermitted(updateBy);
    await hooks.onUpdateSuccess({ updateBy, carryForward: null }, [ROW_ID]);

    expect(recordEvent).toHaveBeenCalledTimes(1);
    expect(recordEvent.mock.calls[0]![0]).toMatchObject({
      summary: "Server settings saved: disableSignup.",
      actorUserId: ADMIN_ID.toString(),
    });
  });
});
