import { isValidPort } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SmsStatus from "Common/Types/SmsStatus";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import SnppClient, { DEFAULT_SNPP_PORT, SnppSendResult } from "./SnppClient";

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

export function formatSnppPagerId(rawPhone: string): string {
  const trimmed: string = (rawPhone || "").trim();
  // Most SNPP gateways (Spok, PageGate, Amcom) expect pager IDs without a leading '+'.
  return trimmed.startsWith("+") ? trimmed.slice(1) : trimmed;
}

export class SnppSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Snpp;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const config: JSONObject = input.config.providerConfig || {};
    const secrets: JSONObject = input.config.providerSecrets || {};

    const host: string = readString(config, "host");
    const port: number = readNumber(config, "port") ?? DEFAULT_SNPP_PORT;
    const useTls: boolean = readBoolean(config, "useTls") ?? false;
    const loginId: string = readString(config, "loginId");
    const password: string = readRawString(secrets, "password");
    const useMultiLineData: boolean =
      readBoolean(config, "useMultiLineData") ?? false;
    const timeoutMs: number | undefined = readNumber(config, "timeoutMs");
    const customCaPem: string =
      readRawString(secrets, "customCaPem") ||
      readRawString(config, "customCaPem");
    const rejectUnauthorized: boolean | undefined = readBoolean(
      config,
      "rejectUnauthorized",
    );

    if (!host) {
      throw new BadDataException("SNPP: Host is required.").asUserError();
    }

    if (!isValidPort(port)) {
      throw new BadDataException(
        "SNPP: Port must be an integer between 1 and 65535.",
      ).asUserError();
    }

    const pagerId: string = formatSnppPagerId(input.to.toString());

    const result: SnppSendResult = await SnppClient.sendPage({
      host,
      port,
      useTls,
      loginId: loginId || undefined,
      password: password || undefined,
      pagerId,
      message: input.message,
      useMultiLineData,
      timeoutMs,
      customCaPem: customCaPem || undefined,
      rejectUnauthorized,
    });

    const messageId: string = (
      input.smsLogId || ObjectID.generate()
    ).toString();

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by SNPP server (${result.code} ${result.responseText}).`,
      providerMessageId: messageId,
      awaitsCallback: false,
    };
  }
}

export default new SnppSmsProvider();
