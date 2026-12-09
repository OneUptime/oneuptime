import CustomNotificationChannelService from "../../Services/CustomNotificationChannelService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import CustomChannelEdition from "./CustomChannelEdition";
import CustomNotificationChannel from "../../../Models/DatabaseModels/CustomNotificationChannel";
import CustomChannelHealthUtil, {
  CustomChannelHealthFact,
} from "../../../Types/CustomNotificationChannel/CustomChannelHealth";
import LIMIT_MAX from "../../../Types/Database/LimitMax";

/*
 * THE CUSTOM CHANNELS THAT ARE ON, AND HOW THEIR PAGES GO (#12943), for
 * OneUptime Health (App/API/AdminHealth) and the master admins' Outage
 * Notifications (Workers/Jobs/ServerAlerts): their names, whether they
 * page everyone, and where each stands (CustomChannelHealth) - never a
 * URL or a secret.
 *
 * Null while custom channels are not active (CustomChannelEdition):
 * nothing is sent to them then, so how their pages last went is not news,
 * and a channel turned off is not read at all.
 */
export default class CustomChannelHealthReader {
  @CaptureSpan()
  public static async readChannelsThatAreOn(): Promise<Array<CustomChannelHealthFact> | null> {
    if (!CustomChannelEdition.isActive()) {
      return null;
    }

    const channels: Array<CustomNotificationChannel> =
      await CustomNotificationChannelService.findBy({
        query: {
          isEnabled: true,
        },
        select: {
          _id: true,
          name: true,
          pageEveryoneByDefault: true,
          deliveryHealth: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    return channels.map(
      (channel: CustomNotificationChannel): CustomChannelHealthFact => {
        return CustomChannelHealthUtil.getFact({
          id: channel.id?.toString() || "",
          name: channel.name,
          pagesEveryone: channel.pageEveryoneByDefault !== false,
          deliveryHealth: channel.deliveryHealth,
        });
      },
    );
  }
}
