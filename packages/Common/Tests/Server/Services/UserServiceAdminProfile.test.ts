import { afterEach, describe, expect, jest, test } from "@jest/globals";
import UserService, {
  BulkUserProfileImportResult,
} from "../../../Server/Services/UserService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import MailService from "../../../Server/Services/MailService";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import User from "../../../Models/DatabaseModels/User";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import Timezone from "../../../Types/Timezone";
import URL from "../../../Types/API/URL";
import BadDataException from "../../../Types/Exception/BadDataException";
import { ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE } from "../../../Types/UserNotification/AdminPhoneVerificationPolicy";

describe("UserService.bulkUpdateOrCreateProfiles", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("updates existing users, marks admin-added phone provenance, emails changed users, and skips unknown users when createMissingUsers is false", async () => {
    const actorId: ObjectID = ObjectID.generate();
    const aliceId: ObjectID = ObjectID.generate();

    const alice: User = new User();
    alice.id = aliceId;
    alice.email = new Email("alice@example.com");
    alice.name = new Name("Alice Old");

    const findOneBySpy: jest.SpiedFunction<typeof UserService.findOneBy> = jest
      .spyOn(UserService, "findOneBy")
      .mockImplementation(async (args: any): Promise<User | null> => {
        const emailStr: string = args?.query?.email?.toString?.() || "";
        if (emailStr === "alice@example.com") {
          return alice;
        }
        return null;
      });

    const updateOneByIdSpy: jest.SpiedFunction<
      typeof UserService.updateOneById
    > = jest
      .spyOn(UserService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const findOneByIdSpy: jest.SpiedFunction<typeof UserService.findOneById> =
      jest.spyOn(UserService, "findOneById").mockResolvedValue({
        id: actorId,
        name: new Name("Admin Person"),
        email: new Email("admin@example.com"),
      } as User);

    const dashboardUrlSpy: jest.SpiedFunction<
      typeof DatabaseConfig.getDashboardUrl
    > = jest
      .spyOn(DatabaseConfig, "getDashboardUrl")
      .mockResolvedValue(URL.fromString("https://oneuptime.example.com"));

    const sendMailSpy: jest.SpiedFunction<typeof MailService.sendMail> = jest
      .spyOn(MailService, "sendMail")
      .mockResolvedValue(undefined as never);

    const csv: string = [
      "email,name,phone,timezone,language",
      "alice@example.com,Alice New,+14155550101,America/New_York,de",
      "missing@example.com,Missing User,+14155550102,UTC,en",
    ].join("\n");

    const result: BulkUserProfileImportResult =
      await UserService.bulkUpdateOrCreateProfiles({
        csvText: csv,
        createMissingUsers: false,
        actorUserId: actorId,
      });

    expect(result.updatedCount).toBe(1);
    expect(result.createdCount).toBe(0);
    expect(result.skippedCount).toBe(1);
    expect(result.failed).toEqual([]);

    expect(findOneBySpy).toHaveBeenCalledTimes(2);
    expect(updateOneByIdSpy).toHaveBeenCalledTimes(1);

    const updateArgs: any = updateOneByIdSpy.mock.calls[0]![0];
    expect(updateArgs.id.toString()).toBe(aliceId.toString());
    expect(updateArgs.data.name.toString()).toBe("Alice New");
    expect(updateArgs.data.companyPhoneNumber.toString()).toBe("+14155550101");
    expect(updateArgs.data.isCompanyPhoneNumberAddedByAdmin).toBe(true);
    expect(updateArgs.data.timezone).toBe(Timezone.AmericaNew_York);
    expect(updateArgs.data.language).toBe("de");

    // Flush the fire-and-forget owner notification email promise.
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 10);
    });

    expect(findOneByIdSpy).toHaveBeenCalled();
    expect(dashboardUrlSpy).toHaveBeenCalled();
    expect(sendMailSpy).toHaveBeenCalledTimes(1);
    const mailArgs: any = sendMailSpy.mock.calls[0]![0];
    expect(mailArgs.toEmail.toString()).toBe("alice@example.com");
    expect(mailArgs.vars.message).toContain("Name");
    expect(mailArgs.vars.message).toContain("Phone Number");
    expect(mailArgs.vars.message).toContain("not automatically verified");
  });

  test("creates missing users when createMissingUsers is true and reports invalid rows without aborting valid rows", async () => {
    const actorId: ObjectID = ObjectID.generate();

    jest.spyOn(UserService, "findOneBy").mockResolvedValue(null);

    const createByEmailSpy: jest.SpiedFunction<
      typeof UserService.createByEmail
    > = jest
      .spyOn(UserService, "createByEmail")
      .mockResolvedValue(new User() as never);

    const csv: string = [
      "email,name,phone,timezone,language",
      "newuser@example.com,New Responder,+14155550109,Europe/London,fr",
      "badtimezone@example.com,Bad TZ,+14155550108,Mars/Olympus,en",
      "not-an-email,Broken,123,UTC,en",
    ].join("\n");

    const result: BulkUserProfileImportResult =
      await UserService.bulkUpdateOrCreateProfiles({
        csvText: csv,
        createMissingUsers: true,
        actorUserId: actorId,
      });

    expect(result.createdCount).toBe(1);
    expect(result.updatedCount).toBe(0);
    expect(result.failed).toHaveLength(2);
    expect(result.failed[0]!.email).toBe("badtimezone@example.com");
    expect(result.failed[1]!.email).toBe("not-an-email");

    expect(createByEmailSpy).toHaveBeenCalledTimes(1);
    const createArgs: any = createByEmailSpy.mock.calls[0]![0];
    expect(createArgs.email.toString()).toBe("newuser@example.com");
    expect(createArgs.companyPhoneNumber).toBeInstanceOf(Phone);
    expect(createArgs.companyPhoneNumber.toString()).toBe("+14155550109");
    expect(createArgs.isCompanyPhoneNumberAddedByAdmin).toBe(true);
    expect(createArgs.timezone).toBe(Timezone.EuropeLondon);
    expect(createArgs.language).toBe("fr");
    expect(createArgs.createdByUserId).toBe(actorId);
  });

  test("throws BadDataException on fatal CSV header errors", async () => {
    await expect(
      UserService.bulkUpdateOrCreateProfiles({
        csvText: "name,phone\nAlice,+14155550101",
        createMissingUsers: false,
      }),
    ).rejects.toThrow(BadDataException);
  });
});

describe("GlobalConfigService unverified admin phone verification policy", () => {
  afterEach(() => {
    GlobalConfigService.forgetAllowUnverifiedAdminPhoneNotifications();
    jest.restoreAllMocks();
  });

  test("returns cached GlobalConfig value on self-hosted and always false on Cloud", async () => {
    const config: GlobalConfig = new GlobalConfig();
    config.allowUnverifiedAdminPhoneNotifications = true;

    const findOneBySpy: jest.SpiedFunction<
      typeof GlobalConfigService.findOneBy
    > = jest.spyOn(GlobalConfigService, "findOneBy").mockResolvedValue(config);

    // On OneUptime Cloud (billing enabled), always false without querying GlobalConfig.
    expect(
      await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications(true),
    ).toBe(false);
    expect(findOneBySpy).not.toHaveBeenCalled();

    // On self-hosted (billing disabled), reads GlobalConfig and caches until forgotten.
    const first: boolean =
      await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications(
        false,
      );
    const second: boolean =
      await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications(
        false,
      );

    expect(first).toBe(true);
    expect(second).toBe(true);
    expect(findOneBySpy).toHaveBeenCalledTimes(1);

    GlobalConfigService.forgetAllowUnverifiedAdminPhoneNotifications();
    config.allowUnverifiedAdminPhoneNotifications = false;

    const third: boolean =
      await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications(
        false,
      );
    expect(third).toBe(false);
    expect(findOneBySpy).toHaveBeenCalledTimes(2);
  });

  test("refuses enabling allowUnverifiedAdminPhoneNotifications when billing is enabled", () => {
    expect(() => {
      (
        GlobalConfigService as unknown as {
          assertUnverifiedAdminPhoneNotificationsOffered: (
            data: Partial<GlobalConfig>,
            isBillingEnabled?: boolean,
          ) => void;
        }
      ).assertUnverifiedAdminPhoneNotificationsOffered(
        { allowUnverifiedAdminPhoneNotifications: true },
        true,
      );
    }).toThrow(ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE);
  });
});
