import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import BackupSetting from "../../../../Models/DatabaseModels/BackupSetting";
import EnterpriseFeature from "../../../../Server/Enterprise/EnterpriseFeature";
import BackupSettingService from "../../../../Server/Services/BackupSettingService";
import EnterpriseBackupSchedule from "../../../../Server/Utils/Backup/EnterpriseBackupSchedule";
import { BackupFrequency } from "../../../../Types/Backup/BackupSchedule";
import ObjectID from "../../../../Types/ObjectID";
import {
  installFakeEnterpriseModuleWithFeatures,
  uninstallEnterpriseModule,
} from "../../Enterprise/FakeEnterpriseModule";

/*
 * A self-hosted server, whose license says which Enterprise features run:
 * not whatever config.env says of billing, which Common Test's
 * test-setup.sh turns on, and on OneUptime's cloud every feature is on
 * (EnterpriseEdition.isFeatureActive).
 */
jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

/*
 * WHETHER THE ENTERPRISE EDITION BACKS THIS SERVER UP ON ITS SCHEDULE (#12897).
 *
 * `npm start` schedules `npm run backup` every night unless this says yes:
 * then the server backs itself up, and twice a night would fill the disk.
 * Yes as the Enterprise Edition's scheduler queues its runs: the Enterprise
 * Edition loaded, its license with backups, and backups set up and on.
 */

const settingThat: (isEnabled: boolean | undefined) => BackupSetting = (
  isEnabled: boolean | undefined,
): BackupSetting => {
  const setting: BackupSetting = new BackupSetting();
  setting.id = ObjectID.generate();

  if (isEnabled !== undefined) {
    setting.isEnabled = isEnabled;
  }

  return setting;
};

const savedSetting: (
  setting: BackupSetting | null,
) => SpyInstance<typeof BackupSettingService.findOneBy> = (
  setting: BackupSetting | null,
): SpyInstance<typeof BackupSettingService.findOneBy> => {
  return jest
    .spyOn(BackupSettingService, "findOneBy")
    .mockResolvedValue(setting);
};

describe("whether the Enterprise Edition's scheduled backups are on", () => {
  afterEach(() => {
    jest.restoreAllMocks();
    uninstallEnterpriseModule();
  });

  test("the Community Edition has none, and nothing is read", async () => {
    uninstallEnterpriseModule();
    const read: SpyInstance<typeof BackupSettingService.findOneBy> =
      savedSetting(settingThat(true));

    expect(await EnterpriseBackupSchedule.isOn()).toBe(false);
    expect(read).not.toHaveBeenCalled();
  });

  test("a license without backups has none, whatever is saved", async () => {
    installFakeEnterpriseModuleWithFeatures([]);
    const read: SpyInstance<typeof BackupSettingService.findOneBy> =
      savedSetting(settingThat(true));

    expect(await EnterpriseBackupSchedule.isOn()).toBe(false);
    expect(read).not.toHaveBeenCalled();
  });

  test("with backups licensed: on once set up and left on", async () => {
    installFakeEnterpriseModuleWithFeatures([EnterpriseFeature.Backups]);

    savedSetting(settingThat(true));
    expect(await EnterpriseBackupSchedule.isOn()).toBe(true);
    jest.restoreAllMocks();

    // A setting saved before the switch was: on, as the scheduler reads it.
    savedSetting(settingThat(undefined));
    expect(await EnterpriseBackupSchedule.isOn()).toBe(true);
    jest.restoreAllMocks();

    savedSetting(settingThat(false));
    expect(await EnterpriseBackupSchedule.isOn()).toBe(false);
    jest.restoreAllMocks();

    savedSetting(null);
    expect(await EnterpriseBackupSchedule.isOn()).toBe(false);
  });

  test("it reads the one setting as root, and only whether it is on", async () => {
    installFakeEnterpriseModuleWithFeatures([EnterpriseFeature.Backups]);
    const read: SpyInstance<typeof BackupSettingService.findOneBy> =
      savedSetting(settingThat(true));

    await EnterpriseBackupSchedule.isOn();

    expect(read).toHaveBeenCalledWith({
      query: {},
      select: { _id: true, isEnabled: true },
      props: { isRoot: true },
    });
  });
});

/*
 * The schedule the setup checklist judges the last backup by (#12900): on
 * or off, how often, when it runs next and whether the license lets it.
 */
describe("the schedule, as the setup checklist reads it", () => {
  afterEach(() => {
    jest.restoreAllMocks();
    uninstallEnterpriseModule();
  });

  test("the Community Edition has none, and nothing is read", async () => {
    uninstallEnterpriseModule();
    const read: SpyInstance<typeof BackupSettingService.findOneBy> =
      savedSetting(settingThat(true));

    expect(await EnterpriseBackupSchedule.read()).toBeNull();
    expect(read).not.toHaveBeenCalled();
  });

  test("none until backups are set up", async () => {
    installFakeEnterpriseModuleWithFeatures([EnterpriseFeature.Backups]);
    savedSetting(null);

    expect(await EnterpriseBackupSchedule.read()).toBeNull();
  });

  test("on, how often and when it runs next: a retry of a backup a restart cut short first", async () => {
    installFakeEnterpriseModuleWithFeatures([EnterpriseFeature.Backups]);
    const setting: BackupSetting = settingThat(undefined);
    setting.frequency = BackupFrequency.Weekly;
    setting.nextBackupAt = new Date("2026-11-15T02:00:00.000Z");
    setting.retryBackupAt = new Date("2026-11-11T02:10:00.000Z");
    savedSetting(setting);

    expect(await EnterpriseBackupSchedule.read()).toEqual({
      isEnabled: true,
      frequency: BackupFrequency.Weekly,
      nextBackupAt: "2026-11-11T02:10:00.000Z",
      isLicensed: true,
    });
  });

  test("turned off, and a license without backups, are said as they are", async () => {
    installFakeEnterpriseModuleWithFeatures([]);
    savedSetting(settingThat(false));

    expect(await EnterpriseBackupSchedule.read()).toEqual({
      isEnabled: false,
      frequency: BackupFrequency.Daily,
      nextBackupAt: null,
      isLicensed: false,
    });
  });
});
