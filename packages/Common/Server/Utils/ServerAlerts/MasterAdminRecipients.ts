import UserPushService from "../../Services/UserPushService";
import UserService from "../../Services/UserService";
import QueryHelper from "../../Types/Database/QueryHelper";
import UserPush from "../../../Models/DatabaseModels/UserPush";
import User from "../../../Models/DatabaseModels/User";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import Email from "../../../Types/Email";
import ObjectID from "../../../Types/ObjectID";
import PushDeviceType from "../../../Types/PushNotification/PushDeviceType";
import { getUserWritingLanguage } from "../../../Types/UserLanguage";

/*
 * THE MASTER ADMINS AN OUTAGE NOTIFICATION GOES TO, AND THEIR DEVICES.
 *
 * Outage Notifications (Workers/Jobs/ServerAlerts) push to the devices
 * master admins signed in to the OneUptime app on, and - when nothing else
 * they chose takes a message (#12787) - email each of them at their own
 * address, as the capacity emails do. Whom push reaches is what the
 * Outage Notifications card counts, so the card and the job read it here,
 * the same way: master admins neither disabled nor blocked, and each
 * verified device once.
 */

export interface MasterAdminRecipient {
  id: ObjectID;
  email: Email | null;
  /*
   * The language their account is in, which what they are emailed is
   * written in where it can be (#12803): English when they picked none.
   */
  language?: string | undefined;
}

export interface PushDevice {
  token: string;
  name: string;
}

export interface MasterAdminDevices {
  byType: Map<PushDeviceType, Array<PushDevice>>;
  // How many devices, each token once.
  devices: number;
  // How many of the master admins have one.
  masterAdminsWithDevices: number;
}

export default class MasterAdminRecipients {
  // Every master admin who can be told: neither disabled nor blocked.
  public static async readMasterAdmins(): Promise<Array<MasterAdminRecipient>> {
    const recipients: Array<MasterAdminRecipient> = [];
    let skip: number = 0;

    for (;;) {
      const users: Array<User> = await UserService.findBy({
        query: { isMasterAdmin: true, isDisabled: false, isBlocked: false },
        select: { _id: true, email: true, language: true },
        limit: LIMIT_MAX,
        skip: skip,
        props: { isRoot: true },
      });

      for (const user of users || []) {
        if (user.id) {
          recipients.push({
            id: user.id,
            email: user.email || null,
            language: getUserWritingLanguage(user),
          });
        }
      }

      if (!users || users.length < LIMIT_MAX) {
        break;
      }

      skip += users.length;
    }

    return recipients;
  }

  // The verified push devices of these master admins, each token once.
  public static async readDevices(
    masterAdmins: Array<MasterAdminRecipient>,
  ): Promise<MasterAdminDevices> {
    const byType: Map<PushDeviceType, Array<PushDevice>> = new Map();

    if (masterAdmins.length === 0) {
      return { byType: byType, devices: 0, masterAdminsWithDevices: 0 };
    }

    const rows: Array<UserPush> = await UserPushService.findBy({
      query: {
        userId: QueryHelper.any(
          masterAdmins.map((admin: MasterAdminRecipient): ObjectID => {
            return admin.id;
          }),
        ),
        isVerified: true,
      },
      select: {
        deviceToken: true,
        deviceType: true,
        deviceName: true,
        userId: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

    const seen: Set<string> = new Set<string>();
    const owners: Set<string> = new Set<string>();

    for (const row of rows || []) {
      const token: string = (row.deviceToken || "").trim();

      if (!token || seen.has(token)) {
        continue;
      }

      seen.add(token);

      if (row.userId) {
        owners.add(row.userId.toString());
      }

      const type: PushDeviceType = row.deviceType || PushDeviceType.Web;
      const devices: Array<PushDevice> = byType.get(type) || [];

      devices.push({ token, name: (row.deviceName || "").trim() || "Device" });
      byType.set(type, devices);
    }

    return {
      byType: byType,
      devices: seen.size,
      // A row that names no owner is still one of theirs: the query asked for theirs.
      masterAdminsWithDevices: Math.min(
        masterAdmins.length,
        Math.max(owners.size, seen.size > 0 ? 1 : 0),
      ),
    };
  }
}
