import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import SmsLogService from "Common/Server/Services/SmsLogService";
import logger from "Common/Server/Utils/Logger";
import { recordProviderReport } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import { getProviderConfigOfAccount } from "../../Utils/StatusCallbackProviderConfig";
import { SmppDeliverSm, SmppTlvTag } from "./SmppPdu";

/*
 * SMPP v3.4 DELIVERY RECEIPT (deliver_sm) PARSER & SmsLog UPDATER.
 *
 * Parses both:
 *   1. Standard SMPP Appendix B receipt body:
 *      id:IIIIIIIIII sub:SSS dlvrd:DDD submit date:YYMMDDhhmm done date:YYMMDDhhmm stat:DELIVRD err:000 text:...
 *   2. Optional SMPP v3.4 TLVs:
 *      receipted_message_id (0x001E) and message_state (0x0427).
 */

export const SMPP_ESM_CLASS_DELIVERY_RECEIPT: number = 0x04;

export interface ParsedSmppDlr {
  messageId: string;
  stat: string;
  err?: string | undefined;
  status: SmsStatus;
  isFinal: boolean;
  rawText: string;
}

const FINAL_SMS_STATUSES: ReadonlyArray<SmsStatus> = [
  SmsStatus.Delivered,
  SmsStatus.Undelivered,
  SmsStatus.Failed,
];

const ID_PATTERN: RegExp = /(?:^|\s)id:([^\s]+)/i;
const STAT_PATTERN: RegExp = /(?:^|\s)stat:([^\s]+)/i;
const ERR_PATTERN: RegExp = /(?:^|\s)err:([^\s]+)/i;

function mapMessageStateTlv(state: number): string {
  switch (state) {
    case 1:
      return "ENROUTE";
    case 2:
      return "DELIVRD";
    case 3:
      return "EXPIRED";
    case 4:
      return "DELETED";
    case 5:
      return "UNDELIV";
    case 6:
      return "ACCEPTD";
    case 7:
      return "UNKNOWN";
    case 8:
      return "REJECTD";
    default:
      return "UNKNOWN";
  }
}

export function mapSmppStatToSmsStatus(stat: string): {
  status: SmsStatus;
  isFinal: boolean;
} {
  switch ((stat || "").trim().toUpperCase()) {
    case "DELIVRD":
    case "DELIVERED":
      return { status: SmsStatus.Delivered, isFinal: true };
    case "EXPIRED":
    case "UNDELIV":
    case "UNDELIVERABLE":
    case "REJECTD":
    case "REJECTED":
      return { status: SmsStatus.Undelivered, isFinal: true };
    case "DELETED":
    case "UNKNOWN":
    case "FAILED":
      return { status: SmsStatus.Failed, isFinal: true };
    case "ACCEPTD":
    case "ACCEPTED":
    case "ENROUTE":
    default:
      return { status: SmsStatus.Sent, isFinal: false };
  }
}

export function parseSmppDeliveryReceipt(
  deliverSm: SmppDeliverSm,
): ParsedSmppDlr | null {
  const isReceiptByEsm: boolean =
    (deliverSm.esmClass & SMPP_ESM_CLASS_DELIVERY_RECEIPT) !== 0;
  const receiptedIdBuf: Buffer | undefined = deliverSm.tlvs.get(
    SmppTlvTag.ReceiptedMessageId,
  );
  const messageStateBuf: Buffer | undefined = deliverSm.tlvs.get(
    SmppTlvTag.MessageState,
  );

  const payloadBuf: Buffer =
    deliverSm.shortMessage.length > 0
      ? deliverSm.shortMessage
      : deliverSm.tlvs.get(SmppTlvTag.MessagePayload) || Buffer.alloc(0);

  const rawText: string =
    deliverSm.dataCoding === 0x08
      ? decodeUtf16Be(payloadBuf)
      : payloadBuf.toString("latin1");

  const idMatch: RegExpExecArray | null = ID_PATTERN.exec(rawText);
  const statMatch: RegExpExecArray | null = STAT_PATTERN.exec(rawText);
  const errMatch: RegExpExecArray | null = ERR_PATTERN.exec(rawText);

  const tlvMessageId: string = receiptedIdBuf
    ? receiptedIdBuf.toString("ascii").replace(/\0+$/, "").trim()
    : "";
  const tlvStat: string =
    messageStateBuf && messageStateBuf.length >= 1
      ? mapMessageStateTlv(messageStateBuf[0]!)
      : "";

  const messageId: string = tlvMessageId || (idMatch ? idMatch[1]!.trim() : "");
  const stat: string = (statMatch ? statMatch[1]!.trim() : "") || tlvStat;

  if (!isReceiptByEsm && !tlvMessageId && (!idMatch || !statMatch)) {
    return null;
  }

  if (!messageId || !stat) {
    return null;
  }

  const mapped: { status: SmsStatus; isFinal: boolean } =
    mapSmppStatToSmsStatus(stat);
  const err: string | undefined = errMatch ? errMatch[1]!.trim() : undefined;

  return {
    messageId,
    stat: stat.toUpperCase(),
    err,
    status: mapped.status,
    isFinal: mapped.isFinal,
    rawText,
  };
}

function decodeUtf16Be(buf: Buffer): string {
  let out: string = "";

  for (let i: number = 0; i + 1 < buf.length; i += 2) {
    out += String.fromCharCode(buf.readUInt16BE(i));
  }

  return out;
}

export async function handleSmppDeliveryReceipt(
  deliverSm: SmppDeliverSm,
  session?: {
    // Whose SMPP account the session that received the receipt is.
    account?: NotificationProviderConfig | undefined;
  },
): Promise<boolean> {
  const dlr: ParsedSmppDlr | null = parseSmppDeliveryReceipt(deliverSm);

  if (!dlr) {
    return false;
  }

  try {
    const smsLog: SmsLog | null = await SmsLogService.findOneBy({
      query: {
        providerMessageId: dlr.messageId,
      },
      select: {
        _id: true,
        projectId: true,
        status: true,
        userOnCallLogTimelineId: true,
        createdAt: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!smsLog || !smsLog.id) {
      return false;
    }

    if (
      smsLog.status &&
      FINAL_SMS_STATUSES.includes(smsLog.status) &&
      !dlr.isFinal
    ) {
      return true;
    }

    const errSuffix: string =
      dlr.err && dlr.err !== "000" ? ` (err: ${dlr.err})` : "";
    const statusMessage: string = `SMPP delivery receipt: ${dlr.stat}${errSuffix}. Message ID: ${dlr.messageId}`;

    await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
      id: smsLog.id,
      data: {
        status: dlr.status,
        statusMessage,
        ...(dlr.err && dlr.err !== "000" ? { errorCode: dlr.err } : {}),
      },
      expectedData: {
        status: smsLog.status!,
      },
    });

    if (dlr.isFinal) {
      NotificationDeliveryMetrics.recordDelivery({
        channel: NotificationDeliveryChannel.SMS,
        provider: NotificationDeliveryProvider.Smpp,
        providerConfig: getProviderConfigOfAccount(session?.account),
        isOnCallPage: Boolean(smsLog.userOnCallLogTimelineId),
        status:
          dlr.status === SmsStatus.Delivered
            ? NotificationDeliveryStatus.Delivered
            : dlr.status === SmsStatus.Undelivered
              ? NotificationDeliveryStatus.Undelivered
              : NotificationDeliveryStatus.Failed,
        timeToStatusInMs: NotificationDeliveryMetrics.getMillisecondsSince(
          smsLog.createdAt,
        ),
        projectId: smsLog.projectId,
      });
    }

    if (smsLog.userOnCallLogTimelineId) {
      if (dlr.status === SmsStatus.Delivered) {
        await recordProviderReport({
          userOnCallLogTimelineId: smsLog.userOnCallLogTimelineId,
          status: UserNotificationStatus.Sent,
          statusMessage,
        });
      } else if (
        dlr.status === SmsStatus.Undelivered ||
        dlr.status === SmsStatus.Failed
      ) {
        await recordProviderReport({
          userOnCallLogTimelineId: smsLog.userOnCallLogTimelineId,
          status: UserNotificationStatus.Error,
          statusMessage,
        });
      }
    }

    return true;
  } catch (err: unknown) {
    logger.error("SMPP: failed to process delivery receipt.");
    logger.error(err);
    return false;
  }
}
