import type { AxiosResponse } from "axios";
import apiClient from "./client";

export interface UserNotificationChannelItem {
  _id: string;
  kind: "push" | "email" | "sms" | "call";
  label: string;
  detail?: string;
  isVerified: boolean;
  isCriticalAlertEnabled?: boolean;
}

export interface UserNotificationRuleSummary {
  _id: string;
  ruleType: string;
  channelLabel: string;
}

export interface UserNotificationConfig {
  channels: UserNotificationChannelItem[];
  rules: UserNotificationRuleSummary[];
}

function readValue(raw: unknown): string {
  if (typeof raw === "string") {
    return raw.trim();
  }
  if (raw && typeof raw === "object" && "value" in raw) {
    const inner: unknown = (raw as { value?: unknown }).value;
    if (typeof inner === "string") {
      return inner.trim();
    }
  }
  return "";
}

async function safeGetList(
  path: string,
  projectId: string,
  userId: string,
  select: Record<string, unknown>,
): Promise<Array<Record<string, unknown>>> {
  try {
    const response: AxiosResponse = await apiClient.post(
      path,
      {
        query: { projectId, userId },
        select,
        skip: 0,
        limit: 50,
      },
      { headers: { tenantid: projectId } },
    );
    const data: unknown = response.data?.data;
    return Array.isArray(data) ? (data as Array<Record<string, unknown>>) : [];
  } catch {
    return [];
  }
}

/**
 * Loads the current responder's configured notification channels (Push, Email,
 * SMS, Call) and notification rules for a project. Every sub-query degrades
 * silently on permission/version mismatches so partial setups still display.
 */
export async function fetchUserNotificationConfig(
  projectId: string,
  userId: string,
): Promise<UserNotificationConfig> {
  const [pushRows, emailRows, smsRows, callRows, ruleRows]: [
    Array<Record<string, unknown>>,
    Array<Record<string, unknown>>,
    Array<Record<string, unknown>>,
    Array<Record<string, unknown>>,
    Array<Record<string, unknown>>,
  ] = await Promise.all([
    safeGetList("/api/user-push/get-list", projectId, userId, {
      _id: true,
      deviceName: true,
      deviceType: true,
      isVerified: true,
      isCriticalAlertEnabled: true,
    }),
    safeGetList("/api/user-email/get-list", projectId, userId, {
      _id: true,
      email: true,
      isVerified: true,
    }),
    safeGetList("/api/user-sms/get-list", projectId, userId, {
      _id: true,
      phone: true,
      isVerified: true,
    }),
    safeGetList("/api/user-call/get-list", projectId, userId, {
      _id: true,
      phone: true,
      isVerified: true,
    }),
    safeGetList("/api/user-notification-rule/get-list", projectId, userId, {
      _id: true,
      ruleType: true,
      userPush: { _id: true, deviceName: true },
      userEmail: { _id: true, email: true },
      userSms: { _id: true, phone: true },
      userCall: { _id: true, phone: true },
    }),
  ]);

  const channels: UserNotificationChannelItem[] = [];

  for (const row of pushRows) {
    const id: string = readValue(row["_id"]);
    if (!id) {
      continue;
    }
    channels.push({
      _id: id,
      kind: "push",
      label: readValue(row["deviceName"]) || "Push device",
      detail: readValue(row["deviceType"]) || undefined,
      isVerified: row["isVerified"] !== false,
      isCriticalAlertEnabled: row["isCriticalAlertEnabled"] === true,
    });
  }

  for (const row of emailRows) {
    const id: string = readValue(row["_id"]);
    const email: string = readValue(row["email"]);
    if (!id || !email) {
      continue;
    }
    channels.push({
      _id: id,
      kind: "email",
      label: email,
      isVerified: row["isVerified"] === true,
    });
  }

  for (const row of smsRows) {
    const id: string = readValue(row["_id"]);
    const phone: string = readValue(row["phone"]);
    if (!id || !phone) {
      continue;
    }
    channels.push({
      _id: id,
      kind: "sms",
      label: phone,
      isVerified: row["isVerified"] === true,
    });
  }

  for (const row of callRows) {
    const id: string = readValue(row["_id"]);
    const phone: string = readValue(row["phone"]);
    if (!id || !phone) {
      continue;
    }
    channels.push({
      _id: id,
      kind: "call",
      label: phone,
      isVerified: row["isVerified"] === true,
    });
  }

  const rules: UserNotificationRuleSummary[] = [];
  for (const row of ruleRows) {
    const id: string = readValue(row["_id"]);
    if (!id) {
      continue;
    }
    const ruleType: string = readValue(row["ruleType"]) || "On-call rule";
    const pushObj: Record<string, unknown> | undefined = row["userPush"] as
      | Record<string, unknown>
      | undefined;
    const emailObj: Record<string, unknown> | undefined = row["userEmail"] as
      | Record<string, unknown>
      | undefined;
    const smsObj: Record<string, unknown> | undefined = row["userSms"] as
      | Record<string, unknown>
      | undefined;
    const callObj: Record<string, unknown> | undefined = row["userCall"] as
      | Record<string, unknown>
      | undefined;

    const channelLabel: string =
      (pushObj
        ? `Push · ${readValue(pushObj["deviceName"]) || "Device"}`
        : "") ||
      (emailObj ? `Email · ${readValue(emailObj["email"])}` : "") ||
      (smsObj ? `SMS · ${readValue(smsObj["phone"])}` : "") ||
      (callObj ? `Call · ${readValue(callObj["phone"])}` : "") ||
      "Configured channel";

    rules.push({
      _id: id,
      ruleType,
      channelLabel,
    });
  }

  return { channels, rules };
}
