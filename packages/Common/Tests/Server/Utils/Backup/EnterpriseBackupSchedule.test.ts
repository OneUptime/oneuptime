import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import BackupSetting from "../../../../Models/DatabaseModels/BackupSetting";
import EnterpriseFeature from "../../../../Server/Enterprise/EnterpriseFeature";
import BackupSettingService from "../../../../Server/Services/BackupSettingService";
import EnterpriseBackupSchedule from "../../../../Server/Utils/Backup/EnterpriseBackupSchedule";
import ObjectID from "../../../../Types/ObjectID";
import {
  installFakeEnterpriseModuleWithFeatures,
  uninstallEnterpriseModule,
} from "../../Enterprise/FakeEnterpriseModule";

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
