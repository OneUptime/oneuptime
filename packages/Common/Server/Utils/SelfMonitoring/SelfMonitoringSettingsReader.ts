import GlobalConfigService from "../../Services/GlobalConfigService";
import TelemetryIngestionKeyService from "../../Services/TelemetryIngestionKeyService";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import ObjectID from "../../../Types/ObjectID";
import {
  readSelfMonitoringSettings,
  SelfMonitoringSettings,
} from "../../../Types/SelfMonitoring/SelfMonitoring";

/*
 * WHETHER THIS ONEUPTIME MONITORS ITSELF NOW, AND WITH WHICH KEY (#12833).
 *
 * Read by every App process each minute (SelfMonitoringWatcher), so it reads
 * only the settings row and the key: nothing of what turning it on makes,
 * which is SelfMonitoringSetup's.
 */

// Whether a key can be sent with: there, turned on, and not expired.
export const isSelfMonitoringKeyUsable: (
  key: TelemetryIngestionKey | null,
  now?: Date,
) => boolean = (
  key: TelemetryIngestionKey | null,
  now: Date = new Date(),
): boolean => {
  if (!key || !key.secretKey) {
    return false;
  }

  if (key.isEnabled === false) {
    return false;
  }

  if (key.expiresAt && new Date(key.expiresAt).getTime() <= now.getTime()) {
    return false;
  }

  return true;
};

export default class SelfMonitoringSettingsReader {
  // The settings the server keeps: off when it keeps none.
  public static async readSettings(): Promise<SelfMonitoringSettings> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: { selfMonitoring: true },
      props: { isRoot: true },
    });

    return readSelfMonitoringSettings(config?.selfMonitoring);
  }

  // The key it made, in the project it made: null once either is gone.
  public static async readKey(
    settings: SelfMonitoringSettings,
  ): Promise<TelemetryIngestionKey | null> {
    if (!settings.projectId || !settings.telemetryIngestionKeyId) {
      return null;
    }

    return await TelemetryIngestionKeyService.findOneBy({
      query: {
        _id: settings.telemetryIngestionKeyId,
        projectId: new ObjectID(settings.projectId),
      },
      select: {
        _id: true,
        name: true,
        secretKey: true,
        isEnabled: true,
        expiresAt: true,
      },
      props: { isRoot: true },
    });
  }

  /*
   * The key OneUptime's own services send with now: null while it is off,
   * and while its key cannot be sent with - deleted, turned off or expired
   * in the project - since every request would be refused.
   */
  public static async readSendingKey(): Promise<string | null> {
    const settings: SelfMonitoringSettings = await this.readSettings();

    if (!settings.enabled) {
      return null;
    }

    const key: TelemetryIngestionKey | null = await this.readKey(settings);

    if (!isSelfMonitoringKeyUsable(key)) {
      return null;
    }

    return key!.secretKey!.toString();
  }
}
