import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import GlobalConfigService, {
  ROOT_ONLY_WORKSPACE_APP_HEALTH_COLUMNS,
} from "../../../Server/Services/GlobalConfigService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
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
 * WHAT THE SERVER REMEMBERS OF ITS SLACK AND MICROSOFT TEAMS APPS IS
 * ONEUPTIME'S ALONE TO WRITE (#12944).
 *
 * GlobalConfig.slackAppHealth and .microsoftTeamsAppHealth are written as
 * Slack's requests are checked and as the Teams bot signs in, as OneUptime
 * itself. Master admins bypass the (empty) column ACLs, so through the CRUD
 * API a session could otherwise say an expired client secret works, and
 * take away the finding that says it does not.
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

const WORKING: Record<string, unknown> = {
  fingerprint: "teams-1",
  lastSignedInAt: "2026-12-04T08:00:00.000Z",
  failingSince: null,
};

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

const makeCreateBy: (
  data: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
) => CreateBy<GlobalConfig> = (
  data: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
): CreateBy<GlobalConfig> => {
  return { data, props } as unknown as CreateBy<GlobalConfig>;
};

beforeEach(() => {
  jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockResolvedValue(new GlobalConfig());
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what the server remembers of its Slack and Microsoft Teams apps", () => {
  test("is OneUptime's alone", () => {
    expect([...ROOT_ONLY_WORKSPACE_APP_HEALTH_COLUMNS]).toEqual([
      "slackAppHealth",
      "microsoftTeamsAppHealth",
    ]);
  });

  test.each([
    ["slackAppHealth", {}],
    ["slackAppHealth", null],
    ["microsoftTeamsAppHealth", WORKING],
    ["microsoftTeamsAppHealth", null],
  ])(
    "a master admin writing %s as %j through the CRUD API is refused",
    async (column: string, value: unknown) => {
      await expect(
        hooks.onBeforeUpdate(
          makeUpdateBy({ [column]: value }, MASTER_ADMIN_PROPS),
        ),
      ).rejects.toBeInstanceOf(NotAuthorizedException);
    },
  );

  test("hidden among ordinary settings, it is refused too, on create as on update", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy(
          { isServerAlertPushOn: false, microsoftTeamsAppHealth: WORKING },
          MASTER_ADMIN_PROPS,
        ),
      ),
    ).rejects.toBeInstanceOf(NotAuthorizedException);
    await expect(
      hooks.onBeforeCreate(
        makeCreateBy({ slackAppHealth: {} }, MASTER_ADMIN_PROPS),
      ),
    ).rejects.toBeInstanceOf(NotAuthorizedException);
  });

  test("OneUptime writes it", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy({ microsoftTeamsAppHealth: WORKING }, ROOT_PROPS),
      ),
    ).resolves.toBeTruthy();
  });

  test("a master admin's ordinary settings are not held up by it", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy({ isServerAlertPushOn: false }, MASTER_ADMIN_PROPS),
      ),
    ).resolves.toBeTruthy();
  });
});
