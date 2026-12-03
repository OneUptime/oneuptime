import type { AxiosResponse } from "axios";
import apiClient from "./client";
import type { LoginResponse } from "./auth";

function readSerializedString(value: unknown): string {
  if (typeof value === "string") {
    return value.trim();
  }
  if (value && typeof value === "object" && "value" in value) {
    const inner: unknown = (value as { value?: unknown }).value;
    if (typeof inner === "string") {
      return inner.trim();
    }
  }
  return "";
}

/**
 * Fetches the signed-in user's profile (`name`, `email`, `timezone`) from
 * `/api/user/:id/get-item`. Returns null on network errors, 403/404, or
 * unexpected shapes so profile enrichment is strictly best-effort.
 */
export async function fetchCurrentUserProfile(
  userId: string,
): Promise<Partial<LoginResponse["user"]> | null> {
  if (!userId) {
    return null;
  }

  try {
    const response: AxiosResponse = await apiClient.post(
      `/api/user/${encodeURIComponent(userId)}/get-item`,
      {
        select: {
          _id: true,
          name: true,
          email: true,
          timezone: true,
        },
      },
    );

    const record: unknown = response.data?.data ?? response.data;
    if (!record || typeof record !== "object" || Array.isArray(record)) {
      return null;
    }

    const obj: Record<string, unknown> = record as Record<string, unknown>;
    const id: string = readSerializedString(obj["_id"]) || userId;
    const name: string = readSerializedString(obj["name"]);
    const email: string = readSerializedString(obj["email"]);
    const timezone: string = readSerializedString(obj["timezone"]);

    return {
      _id: id,
      ...(name ? { name } : {}),
      ...(email ? { email } : {}),
      ...(timezone ? { timezone } : {}),
    };
  } catch {
    return null;
  }
}
