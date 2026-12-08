import {
  isValidPort,
  SmppBindMode,
  VALID_SMPP_BIND_MODES,
} from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import SmppConnectionPool, {
  SmppSession,
  SmppSessionConfig,
} from "./SmppConnectionPool";
import { handleSmppDeliveryReceipt } from "./SmppDlrParser";
import { segmentSmsMessage, SmppEncodedMessage } from "./SmppEncoding";
import { SmppDeliverSm } from "./SmppPdu";

const DEFAULT_SMPP_PORT: number = 2775;
const DIGITS_ONLY_PATTERN: RegExp = /^\d+$/;

function readString(
  obj: JSONObject | undefined,
  ...keys: Array<string>
): string {
  if (!obj) {
    return "";
  }

  for (const key of keys) {
    const val: unknown = obj[key];

    if (typeof val === "string" && val.trim().length > 0) {
      return val.trim();
    }
  }

  return "";
}

function readRawString(
  obj: JSONObject | undefined,
  ...keys: Array<string>
): string {
  if (!obj) {
    return "";
  }

  for (const key of keys) {
    const val: unknown = obj[key];

    if (typeof val === "string" && val.length > 0) {
      return val;
    }
  }

  return "";
}

function readNumber(
  obj: JSONObject | undefined,
  key: string,
): number | undefined {
  if (!obj) {
    return undefined;
  }

  const val: unknown = obj[key];

  if (typeof val === "number" && Number.isFinite(val)) {
    return val;
  }

  if (typeof val === "string" && val.trim().length > 0) {
    const parsed: number = Number(val.trim());
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  return undefined;
}

function readBoolean(
  obj: JSONObject | undefined,
  key: string,
): boolean | undefined {
  if (!obj) {
    return undefined;
  }

  const val: unknown = obj[key];

  if (typeof val === "boolean") {
    return val;
  }

  if (typeof val === "string") {
    const lower: string = val.trim().toLowerCase();

    if (lower === "true") {
      return true;
    }

    if (lower === "false") {
      return false;
    }
  }

  return undefined;
}

function inferAddressTonNpi(
  rawAddr: string,
  explicitTon: number | undefined,
  explicitNpi: number | undefined,
): { addr: string; ton: number; npi: number } {
  const trimmed: string = rawAddr.trim();

  if (!trimmed) {
    return {
      addr: "",
      ton: explicitTon ?? 0,
      npi: explicitNpi ?? 0,
    };
  }

  const stripped: string = trimmed.startsWith("+") ? trimmed.slice(1) : trimmed;

  if (DIGITS_ONLY_PATTERN.test(stripped)) {
    const isShortCode: boolean =
      !trimmed.startsWith("+") && stripped.length <= 6;
    return {
      addr: stripped,
      ton: explicitTon ?? (isShortCode ? 0 : 1),
      npi: explicitNpi ?? 1,
    };
  }

  // Alphanumeric Sender ID (SMPP TON = 5, NPI = 0)
  return {
    addr: trimmed.slice(0, 11),
    ton: explicitTon ?? 5,
    npi: explicitNpi ?? 0,
  };
}

export class SmppSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Smpp;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const config: JSONObject = input.config.providerConfig || {};
    const secrets: JSONObject = input.config.providerSecrets || {};

    const host: string = readString(config, "host");
    const port: number = readNumber(config, "port") ?? DEFAULT_SMPP_PORT;
    const systemId: string = readString(config, "systemId");
    const password: string = readRawString(secrets, "password");
    const systemType: string = readString(config, "systemType");
    const rawBindMode: string = readString(config, "bindMode") || "transceiver";
    const useTls: boolean = readBoolean(config, "useTls") ?? false;
    const enquireLinkIntervalMs: number | undefined = readNumber(
      config,
      "enquireLinkIntervalMs",
    );
    const responseTimeoutMs: number | undefined = readNumber(
      config,
      "responseTimeoutMs",
    );
    const customCaPem: string =
      readRawString(secrets, "customCaPem") ||
      readRawString(config, "customCaPem");
    const rejectUnauthorized: boolean | undefined = readBoolean(
      config,
      "rejectUnauthorized",
    );

    if (!host) {
      throw new BadDataException("SMPP: Host is required.").asUserError();
    }

    if (!isValidPort(port)) {
      throw new BadDataException(
        "SMPP: Port must be an integer between 1 and 65535.",
      ).asUserError();
    }

    if (!systemId) {
      throw new BadDataException("SMPP: System ID is required.").asUserError();
    }

    if (!password) {
      throw new BadDataException("SMPP: Password is required.").asUserError();
    }

    if (
      !(VALID_SMPP_BIND_MODES as ReadonlyArray<string>).includes(rawBindMode)
    ) {
      throw new BadDataException(
        'SMPP: Bind Mode must be "transceiver" or "transmitter".',
      ).asUserError();
    }

    const bindMode: SmppBindMode = rawBindMode as SmppBindMode;

    // Support both API field sourceAddr and UI field fromNumber.
    const rawSourceAddr: string = readString(
      config,
      "sourceAddr",
      "fromNumber",
    );
    const source: { addr: string; ton: number; npi: number } =
      inferAddressTonNpi(
        rawSourceAddr,
        readNumber(config, "sourceAddrTon"),
        readNumber(config, "sourceAddrNpi"),
      );

    const dest: { addr: string; ton: number; npi: number } = inferAddressTonNpi(
      input.to.toString(),
      readNumber(config, "destAddrTon"),
      readNumber(config, "destAddrNpi"),
    );

    const sessionConfig: SmppSessionConfig = {
      host,
      port,
      useTls,
      systemId,
      password,
      systemType: systemType || undefined,
      bindMode,
      enquireLinkIntervalMs,
      responseTimeoutMs,
      customCaPem: customCaPem || undefined,
      rejectUnauthorized,
      /*
       * A session is its SMPP account's: the pool keys it by the account's
       * server and credentials, so its receipts are that account's.
       */
      onDeliverSm: async (deliverSm: SmppDeliverSm): Promise<void> => {
        await handleSmppDeliveryReceipt(deliverSm, {
          account: input.providerConfig,
        });
      },
    };

    const session: SmppSession =
      await SmppConnectionPool.acquire(sessionConfig);

    const encoded: SmppEncodedMessage = segmentSmsMessage(input.message);
    const messageIds: Array<string> = [];

    for (let idx: number = 0; idx < encoded.segments.length; idx++) {
      const segment: Buffer = encoded.segments[idx]!;
      // Request SMSC delivery receipt (registered_delivery = 1) in transceiver mode.
      const registeredDelivery: number =
        bindMode === "transceiver" && idx === 0 ? 1 : 0;

      const resp: { messageId: string } = await session.submitSm({
        sourceAddrTon: source.ton,
        sourceAddrNpi: source.npi,
        sourceAddr: source.addr,
        destAddrTon: dest.ton,
        destAddrNpi: dest.npi,
        destAddr: dest.addr,
        esmClass: encoded.esmClass,
        registeredDelivery,
        dataCoding: encoded.dataCoding,
        shortMessage: segment,
      });

      if (resp.messageId) {
        messageIds.push(resp.messageId);
      }
    }

    const primaryMessageId: string =
      messageIds[0] || (input.smsLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    if (rawSourceAddr && rawSourceAddr.startsWith("+")) {
      try {
        fromNumber = new Phone(rawSourceAddr);
      } catch {
        fromNumber = undefined;
      }
    }

    const partsNote: string =
      encoded.segments.length > 1
        ? ` (${encoded.segments.length} parts, ${encoded.encoding.toUpperCase()})`
        : "";

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by SMPP SMSC${partsNote}. Message ID: ${primaryMessageId}`,
      providerMessageId: primaryMessageId,
      fromNumber,
      awaitsCallback: bindMode === "transceiver",
    };
  }
}

export default new SmppSmsProvider();
