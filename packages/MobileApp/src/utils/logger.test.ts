import { describe, expect, test } from "@jest/globals";
import { sanitizeLogArg } from "./logger";

describe("logger sanitizeLogArg", () => {
  test("strips Authorization, SSO, and Cookie headers from AxiosError objects", () => {
    const axiosError: Error & {
      isAxiosError: boolean;
      code: string;
      config: {
        method: string;
        url: string;
        headers: Record<string, string>;
        data: string;
      };
      response: { status: number; data: { secret: string } };
    } = Object.assign(new Error("Request failed with status code 401"), {
      isAxiosError: true,
      code: "ERR_BAD_REQUEST",
      config: {
        method: "post",
        url: "https://oneuptime.example.com/api/incident?token=secret-query",
        headers: {
          Authorization: "Bearer super-secret-jwt",
          "x-sso-tokens": '{"p1":"sso-secret"}',
          "x-global-sso-token": "global-sso-secret",
          Cookie: "user-refresh-token=refresh-secret",
        },
        data: '{"password":"raw-password"}',
      },
      response: {
        status: 401,
        data: { secret: "should-not-appear" },
      },
    });

    const sanitized: Record<string, unknown> = sanitizeLogArg(
      axiosError,
    ) as Record<string, unknown>;
    const serialized: string = JSON.stringify(sanitized);

    expect(sanitized).toEqual({
      name: "Error",
      message: "Request failed with status code 401",
      code: "ERR_BAD_REQUEST",
      status: 401,
      method: "POST",
      url: "https://oneuptime.example.com/api/incident",
    });
    expect(serialized).not.toContain("super-secret-jwt");
    expect(serialized).not.toContain("sso-secret");
    expect(serialized).not.toContain("refresh-secret");
    expect(serialized).not.toContain("secret-query");
    expect(serialized).not.toContain("raw-password");
  });

  test("redacts sensitive keys on plain objects", () => {
    const sanitized: unknown = sanitizeLogArg({
      Authorization: "Bearer abc",
      refreshToken: "rt-123",
      safeField: "ok",
    });

    expect(sanitized).toEqual({
      Authorization: "[REDACTED]",
      refreshToken: "[REDACTED]",
      safeField: "ok",
    });
  });
});
