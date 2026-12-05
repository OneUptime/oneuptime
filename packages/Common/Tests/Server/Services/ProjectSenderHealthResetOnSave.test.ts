import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ProjectCallSMSConfig from "../../../Models/DatabaseModels/ProjectCallSMSConfig";
import ProjectSmtpConfig from "../../../Models/DatabaseModels/ProjectSmtpConfig";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import ProjectSmtpConfigService from "../../../Server/Services/ProjectSmtpConfigService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * A PROJECT'S OWN TWILIO CONFIG OR MAIL SERVER, SAVED, STARTS AGAIN AT
 * UNTESTED (#12937).
 *
 * What its sends taught was learned with the settings before: saving its
 * account, auth token, numbers or use (a Twilio config), or its server,
 * sign-in or sender (a mail server), forgets it - Setup Health and the
 * project's panels stop saying it fails, and its owners are told again if
 * it still does. Its name or description saved forgets nothing.
 */

const CONFIG_ID: ObjectID = new ObjectID(
  "12937000-0000-4000-8000-000000000001",
);

type UpdateHook<T extends BaseModel> = (
  onUpdate: OnUpdate<T>,
  updatedItemIds: Array<ObjectID>,
) => Promise<OnUpdate<T>>;

function saved<T extends BaseModel>(
  data: Record<string, unknown>,
): OnUpdate<T> {
  return {
    updateBy: { query: {}, data: data, props: { isRoot: true } },
    carryForward: null,
  } as unknown as OnUpdate<T>;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a Twilio config saved", () => {
  const onUpdateSuccess: UpdateHook<ProjectCallSMSConfig> = (
    onUpdate: OnUpdate<ProjectCallSMSConfig>,
    ids: Array<ObjectID>,
  ): Promise<OnUpdate<ProjectCallSMSConfig>> => {
    return (
      ProjectCallSMSConfigService as unknown as {
        onUpdateSuccess: UpdateHook<ProjectCallSMSConfig>;
      }
    ).onUpdateSuccess(onUpdate, ids);
  };

  test.each([
    { twilioAuthToken: "rotated-token" },
    { twilioAccountSID: "AC00000000000000000000000000000002" },
    { twilioPrimaryPhoneNumber: "+14155550101" },
    { twilioSmsPhoneNumbers: "+14155550102" },
  ])(
    "with %j: forgets how its sends went",
    async (data: Record<string, unknown>) => {
      const write: SpyInstance<
        typeof ProjectCallSMSConfigService.updateColumnsByIdWithoutHooks
      > = jest
        .spyOn(ProjectCallSMSConfigService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);

      await onUpdateSuccess(saved(data), [CONFIG_ID]);

      expect(write).toHaveBeenCalledTimes(1);
      expect(write.mock.calls[0]![0]).toMatchObject({
        id: CONFIG_ID,
        data: { sendingHealth: null, failingNoticeSentToOwners: false },
        skipUpdateDateColumn: true,
      });
    },
  );

  test("with its name or description: forgets nothing", async () => {
    const write: SpyInstance<
      typeof ProjectCallSMSConfigService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(ProjectCallSMSConfigService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);

    await onUpdateSuccess(saved({ name: "On-call", description: "Pages" }), [
      CONFIG_ID,
    ]);

    expect(write).not.toHaveBeenCalled();
  });

  test("a write that fails never fails the save", async () => {
    jest
      .spyOn(ProjectCallSMSConfigService, "updateColumnsByIdWithoutHooks")
      .mockRejectedValue(new Error("Postgres is away") as never);

    await expect(
      onUpdateSuccess(saved({ twilioAuthToken: "rotated-token" }), [CONFIG_ID]),
    ).resolves.toBeDefined();
  });
});

describe("a mail server saved", () => {
  const onUpdateSuccess: UpdateHook<ProjectSmtpConfig> = (
    onUpdate: OnUpdate<ProjectSmtpConfig>,
    ids: Array<ObjectID>,
  ): Promise<OnUpdate<ProjectSmtpConfig>> => {
    return (
      ProjectSmtpConfigService as unknown as {
        onUpdateSuccess: UpdateHook<ProjectSmtpConfig>;
      }
    ).onUpdateSuccess(onUpdate, ids);
  };

  test.each([
    { password: "new-password" },
    { hostname: "smtp.example.test" },
    { fromEmail: "status@example.test" },
    { resendApiKey: "re_new" },
  ])(
    "with %j: forgets how its sends went",
    async (data: Record<string, unknown>) => {
      const write: SpyInstance<
        typeof ProjectSmtpConfigService.updateColumnsByIdWithoutHooks
      > = jest
        .spyOn(ProjectSmtpConfigService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);

      await onUpdateSuccess(saved(data), [CONFIG_ID]);

      expect(write).toHaveBeenCalledTimes(1);
      expect(write.mock.calls[0]![0]).toMatchObject({
        id: CONFIG_ID,
        data: { sendingHealth: null, failingNoticeSentToOwners: false },
      });
    },
  );

  test("with its name, description or the name it sends under: forgets nothing", async () => {
    const write: SpyInstance<
      typeof ProjectSmtpConfigService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(ProjectSmtpConfigService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);

    await onUpdateSuccess(
      saved({ name: "Status mail", description: "", fromName: "Acme" }),
      [CONFIG_ID],
    );

    expect(write).not.toHaveBeenCalled();
  });
});
