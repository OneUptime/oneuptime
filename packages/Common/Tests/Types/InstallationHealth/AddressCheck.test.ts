import { describe, expect, test } from "@jest/globals";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
} from "../../../Types/InstallationHealth/AddressCheck";

/*
 * WHAT THE PROXY IN FRONT OF ONEUPTIME LETS THROUGH, READ (#12976).
 *
 * The server asks and judges (rust/crates/ou-admin/src/address_check.rs, and
 * its tests); the pages read its answer with these.
 */

describe("what the check found, kept and read back", () => {
  const RESULT: AddressCheckResult = {
    checkedAt: "2026-12-06T09:00:00.000Z",
    address: "https://oneuptime.example.com",
    proxy: AddressCheckProxy.Nginx,
    server: "nginx/1.24.0",
    proxyHeaders: ["via"],
    forwardedForCount: 2,
    steps: [
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Dns,
        outcome: AddressCheckOutcome.Ok,
        value: "203.0.113.10",
      }),
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.WebSocket,
        outcome: AddressCheckOutcome.Failed,
        reason: AddressCheckReason.UpgradeDropped,
        status: 400,
      }),
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.RequestSize,
        outcome: AddressCheckOutcome.Failed,
        reason: AddressCheckReason.TooLarge,
        status: 413,
        bytes: 5000000,
      }),
    ],
  };

  test("reads back what it kept", () => {
    expect(AddressCheckUtil.parse(JSON.parse(JSON.stringify(RESULT)))).toEqual(
      RESULT,
    );
    expect(
      AddressCheckUtil.getStep(RESULT, AddressCheckStep.RequestSize)?.bytes,
    ).toBe(5000000);
    expect(AddressCheckUtil.getStep(RESULT, AddressCheckStep.Grpc)).toBeNull();
    expect(AddressCheckUtil.getStep(null, AddressCheckStep.Grpc)).toBeNull();
  });

  test("leaves out what is not one: unknown steps, proxies and headers, statuses out of range", () => {
    expect(AddressCheckUtil.parse(null)).toBeNull();
    expect(
      AddressCheckUtil.parse({ ...RESULT, checkedAt: "yesterday" }),
    ).toBeNull();
    expect(
      AddressCheckUtil.parse({ ...RESULT, address: "javascript:alert(1)" }),
    ).toBeNull();

    const parsed: AddressCheckResult | null = AddressCheckUtil.parse({
      ...RESULT,
      proxy: "squid",
      proxyHeaders: ["via", "authorization", "CF-RAY"],
      steps: [
        { step: "teleport", outcome: "ok" },
        { step: "websocket", outcome: "maybe" },
        { step: "grpc", outcome: "info", status: 1000, reason: "because" },
      ],
    });

    expect(parsed?.proxy).toBeNull();
    expect(parsed?.proxyHeaders).toEqual(["via", "cf-ray"]);
    expect(parsed?.steps).toEqual([
      {
        step: AddressCheckStep.Grpc,
        outcome: AddressCheckOutcome.Info,
        reason: null,
        status: null,
        error: null,
        bytes: null,
        value: null,
      },
    ]);
  });
});
