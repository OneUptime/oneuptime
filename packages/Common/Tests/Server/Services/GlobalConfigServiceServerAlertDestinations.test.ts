import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import GlobalConfigService, {
  ROOT_ONLY_SERVER_ALERT_DESTINATION_COLUMNS,
} from "../../../Server/Services/GlobalConfigService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import TableColumnType from "../../../Types/Database/TableColumnType";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE ALERT DESTINATIONS ARE CHANGED ON THE OUTAGE NOTIFICATIONS CARD ALONE
 * (#12789).
 *
 * Their webhook addresses, secrets and keys are kept encrypted in one
 * column, written by the card's routes as OneUptime itself once each was
 * checked. Master admins bypass the (empty) column ACLs, so through the
 * CRUD API a session could otherwise write a destination no check passed -
 * an address the server would then post every alert to.
 */

type GlobalConfigServiceWithHooks = {
  onBeforeCreate(
    createBy: CreateBy<GlobalConfig>,
  ): Promise<OnCreate<GlobalConfig>>;
  onBeforeUpdate(
    updateBy: UpdateBy<GlobalConfig>,
  ): Promise<OnUpdate<GlobalConfig>>;
};

const hooks: GlobalConfigServiceWithHooks =
  GlobalConfigService as unknown as GlobalConfigServiceWithHooks;

const MASTER_ADMIN_PROPS: DatabaseCommonInteractionProps = {
  userId: ObjectID.generate(),
  isMasterAdmin: true,
} as DatabaseCommonInteractionProps;

const ROOT_PROPS: DatabaseCommonInteractionProps = {
  isRoot: true,
} as DatabaseCommonInteractionProps;

const DESTINATIONS: string = JSON.stringify([
  {
    id: "webhook",
    kind: "webhook",
    name: "Somewhere else",
    url: "http://169.254.169.254/latest/meta-data",
    secret: "a-shared-secret-of-enough-length",
    addedAt: "2026-12-05T10:00:00.000Z",
  },
]);

const makeUpdateBy: (
  data: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
) => UpdateBy<GlobalConfig> = (
  data: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
): UpdateBy<GlobalConfig> => {
  return {
    query: { _id: ObjectID.getZeroObjectID().toString() },
    data,
    limit: 1,
    skip: 0,
    props,
  } as unknown as UpdateBy<GlobalConfig>;
};

beforeEach(() => {
  jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockResolvedValue(new GlobalConfig());
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the alert destinations' column", () => {
  test("is encrypted text, nobody's to read or write through the API by its column", () => {
    const model: GlobalConfig = new GlobalConfig();

    expect(
      model.getTableColumnMetadata("serverAlertDestinations"),
    ).toMatchObject({ type: TableColumnType.VeryLongText, encrypted: true });
    expect(model.getColumnAccessControlFor("serverAlertDestinations")).toEqual({
      create: [],
      read: [],
      update: [],
    });
    expect([...ROOT_ONLY_SERVER_ALERT_DESTINATION_COLUMNS]).toEqual([
      "serverAlertDestinations",
    ]);
  });

  test.each([[DESTINATIONS], [null], ["[]"]])(
    "a master admin writing %j through the CRUD API is refused, on update and on create",
    async (value: string | null) => {
      await expect(
        hooks.onBeforeUpdate(
          makeUpdateBy({ serverAlertDestinations: value }, MASTER_ADMIN_PROPS),
        ),
      ).rejects.toBeInstanceOf(NotAuthorizedException);
      await expect(
        hooks.onBeforeCreate({
          data: { serverAlertDestinations: value },
          props: MASTER_ADMIN_PROPS,
        } as unknown as CreateBy<GlobalConfig>),
      ).rejects.toBeInstanceOf(NotAuthorizedException);
    },
  );

  test("the card's routes, as OneUptime, write it", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy({ serverAlertDestinations: DESTINATIONS }, ROOT_PROPS),
      ),
    ).resolves.toBeTruthy();
  });

  test("the other settings are a master admin's to change, as before", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy({ isServerAlertPushOn: false }, MASTER_ADMIN_PROPS),
      ),
    ).resolves.toBeTruthy();
  });
});
