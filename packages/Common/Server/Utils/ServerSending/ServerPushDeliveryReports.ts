import ServerSendingOutcomes from "./ServerSendingOutcomes";
import type { ExpoPushDeliveryPath } from "../../Infrastructure/ExpoPushReceiptQueue";
import { ServerDeliveryFailureKind } from "../../../Types/ServerSending/ServerDeliveryHealth";
import { ServerSendingChannel } from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * WHAT EXPO'S RECEIPTS SAY OF THE SERVER'S PUSHES (#12936).
 *
 * Expo accepts every push of an app whose push credentials Apple or Google
 * refuse; only the push's receipt, a quarter of an hour later, says
 * InvalidCredentials. Each such receipt turned that push's log and its
 * on-call timeline row to Error and wrote a log line, and Push still read
 * Working, every page accepted again. Now the receipts a run reads tell
 * the server's push channel (ServerSendingOutcomes, ServerDeliveryHealth):
 *
 *   - credentials refused (InvalidCredentials, MismatchSenderId,
 *     InvalidProviderToken): push fails, at once - every push of the app
 *     on that kind of phone fails - until a receipt says a push on it was
 *     delivered, as a push Expo accepts never does;
 *   - delivered: what failed before on that kind of phone is over;
 *   - anything else - a phone that is gone, a message too big, one phone
 *     sent to too often, a code this version does not know - is that
 *     phone's or that push's, and says nothing of the server's.
 *
 * Once a way a run read, not once a receipt: a run reads up to 9,000, and
 * a credentials outage refuses every one. In the order the pushes were
 * sent, so a push delivered after the credentials were mended ends what
 * one refused before it said. A push token is somebody's phone: none is
 * ever told.
 *
 * A receipt of a push sent the way the server no longer sends - through
 * the push relay, read after EXPO_ACCESS_TOKEN was set, or the other way
 * round - says nothing of how pushes go now, and is left out.
 */

// Expo's codes for push credentials Apple or Google refuse: the server's.
export const EXPO_PUSH_CREDENTIALS_CODES: ReadonlyArray<string> = [
  "InvalidCredentials",
  "MismatchSenderId",
  "InvalidProviderToken",
];

// One receipt a run read, as this needs it.
export interface ServerPushReceiptReading {
  // How the push went: with this server's Expo access token, or through the relay.
  via: ExpoPushDeliveryPath;
  // The kind of phone it went to (PushDeviceType), when the push kept it.
  deviceType?: string | undefined;
  // When Expo accepted it, in milliseconds since the epoch.
  sentAt: number;
  // Apple or Google took it.
  isDelivered: boolean;
  // Expo's code, for one that was not delivered.
  code?: string | undefined;
}

// What a run's receipts say of one way: the latest delivered, and the latest refused.
interface WayReading {
  deviceType: string | undefined;
  deliveredAt: number | null;
  refused: ServerPushReceiptReading | null;
}

export default class ServerPushDeliveryReports {
  // Whether a receipt's code says the push credentials were refused.
  public static isCredentialsCode(code: string | undefined): boolean {
    return Boolean(code && EXPO_PUSH_CREDENTIALS_CODES.includes(code));
  }

  /*
   * Why the server's pushes fail, in words its admins can act on: through
   * the push relay, the relay's credentials are OneUptime's, so OneUptime's
   * support mends them (self-hosted/push-notifications); with the server's
   * own EXPO_ACCESS_TOKEN, its own Expo project's are refused.
   */
  public static describeCredentialsFailure(data: {
    code: string;
    via: ExpoPushDeliveryPath;
  }): string {
    if (data.via === "relay") {
      return `Apple or Google refused the push credentials of the OneUptime push relay (${data.code}). Contact OneUptime support.`;
    }

    return `Apple or Google refused the push credentials of the Expo project of EXPO_ACCESS_TOKEN (${data.code}). Check that project's push credentials in Expo.`;
  }

  /*
   * Tells the server's push channel what a run's receipts say, once a way,
   * in the order the pushes were sent. Never throws.
   */
  public static async record(data: {
    readings: Array<ServerPushReceiptReading>;
    // How the server sends pushes now.
    currentVia: ExpoPushDeliveryPath;
  }): Promise<void> {
    const ways: Map<string, WayReading> = new Map<string, WayReading>();

    for (const reading of data.readings) {
      if (reading.via !== data.currentVia) {
        continue;
      }

      const isRefused: boolean =
        !reading.isDelivered &&
        ServerPushDeliveryReports.isCredentialsCode(reading.code);

      if (!reading.isDelivered && !isRefused) {
        continue;
      }

      const key: string = reading.deviceType || "";
      const way: WayReading = ways.get(key) || {
        deviceType: reading.deviceType,
        deliveredAt: null,
        refused: null,
      };

      if (reading.isDelivered) {
        way.deliveredAt = Math.max(way.deliveredAt ?? 0, reading.sentAt);
      } else if (!way.refused || reading.sentAt > way.refused.sentAt) {
        way.refused = reading;
      }

      ways.set(key, way);
    }

    for (const way of ways.values()) {
      const delivered: () => Promise<void> = async (): Promise<void> => {
        await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.Push, {
          path: way.deviceType,
        });
      };

      const refused: (
        reading: ServerPushReceiptReading,
      ) => Promise<void> = async (
        reading: ServerPushReceiptReading,
      ): Promise<void> => {
        await ServerSendingOutcomes.recordNotDelivered(
          ServerSendingChannel.Push,
          ServerPushDeliveryReports.describeCredentialsFailure({
            code: reading.code!,
            via: reading.via,
          }),
          {
            kind: ServerDeliveryFailureKind.Account,
            path: way.deviceType,
          },
        );
      };

      if (!way.refused) {
        await delivered();
        continue;
      }

      if (way.deliveredAt === null) {
        await refused(way.refused);
        continue;
      }

      // Both: the later says how it stands now.
      if (way.deliveredAt > way.refused.sentAt) {
        await refused(way.refused);
        await delivered();
      } else {
        await delivered();
        await refused(way.refused);
      }
    }
  }
}
