import {
  getProviderConfigOfAccount,
  getProviderConfigOfCallback,
  PROVIDER_CONFIG_QUERY_PARAMETER,
  withProviderConfig,
} from "../../FeatureSet/Notification/Utils/StatusCallbackProviderConfig";
import { buildProviderStatusCallbackUrl } from "../../FeatureSet/Notification/Utils/ProviderCallbackUrl";
import { NotificationProviderConfig } from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import { describe, expect, test } from "@jest/globals";

/*
 * WHOSE TWILIO ACCOUNT AN SMS OR A CALL WENT OUT ON, AS ITS STATUS CALLBACK
 * TELLS IT (issue #6648).
 *
 * Neither the SMS log nor the call log keeps whose Twilio account a message
 * went out on, so the address Twilio calls back on says it: a project's own
 * account adds ?providerConfig=project, the installation's adds nothing -
 * its address is as it always was, and one sent before this read back as
 * the installation's. Anything else in the query is the installation's: the
 * attribute only ever takes one of its two values.
 */

const CALLBACK_URL: string =
  "https://oneuptime.example.com/notification/sms/status-callback/5e5e0000-0000-4000-8000-0000000000a1/5e5e0000-0000-4000-8000-0000000000f1";

describe("withProviderConfig", () => {
  test("a project's own account says so in the query", () => {
    expect(
      withProviderConfig(CALLBACK_URL, NotificationProviderConfig.Project),
    ).toBe(`${CALLBACK_URL}?providerConfig=project`);
  });

  test("the installation's account leaves the address as it was", () => {
    expect(
      withProviderConfig(CALLBACK_URL, NotificationProviderConfig.Global),
    ).toBe(CALLBACK_URL);
  });

  test("the query's name is providerConfig", () => {
    expect(PROVIDER_CONFIG_QUERY_PARAMETER).toBe("providerConfig");
  });
});

describe("getProviderConfigOfCallback", () => {
  test("project: the project's account", () => {
    expect(getProviderConfigOfCallback({ providerConfig: "project" })).toBe(
      NotificationProviderConfig.Project,
    );
  });

  test.each([
    ["no query", undefined],
    ["null", null],
    ["an empty query", {}],
    ["global", { providerConfig: "global" }],
    ["another case", { providerConfig: "Project" }],
    ["padded", { providerConfig: " project" }],
    ["anything else", { providerConfig: "anything" }],
    ["a list of values", { providerConfig: ["project", "project"] }],
    ["an object", { providerConfig: { value: "project" } }],
    ["a number", { providerConfig: 1 }],
    ["a string query", "providerConfig=project"],
  ])("%s: the installation's account", (_name: string, query: unknown) => {
    expect(getProviderConfigOfCallback(query)).toBe(
      NotificationProviderConfig.Global,
    );
  });

  test("reads back what withProviderConfig wrote, for either account", () => {
    for (const config of [
      NotificationProviderConfig.Global,
      NotificationProviderConfig.Project,
    ]) {
      const query: Record<string, string> = Object.fromEntries(
        new URL(withProviderConfig(CALLBACK_URL, config)).searchParams,
      );

      expect(getProviderConfigOfCallback(query)).toBe(config);
    }
  });
});

/*
 * The other SMS and call providers call back on an address of their own,
 * made from the one SmsService and CallService prepare: it keeps whose
 * account the message went out on, so a project's own Telnyx, Vonage,
 * Plivo, Sinch, Azure or SIP gateway is counted as the project's (#13346
 * dropped the query, and every final status read as the installation's).
 */
describe("buildProviderStatusCallbackUrl", () => {
  const RETRY_FRAGMENT: string = "#rc=3&rp=ct,5xx";
  const SMS_BASE: string =
    "https://oneuptime.example.com/notification/sms/status-callback/log-1/token-1";
  const CALL_BASE: string =
    "https://oneuptime.example.com/notification/call/status-callback/log-2/token-2";

  test("keeps a project's account, on the provider's own path, without Twilio's retry fragment", () => {
    expect(
      buildProviderStatusCallbackUrl(
        `${SMS_BASE}?providerConfig=project${RETRY_FRAGMENT}`,
        "sms",
        "telnyx-status-callback",
      ),
    ).toBe(
      "https://oneuptime.example.com/notification/sms/telnyx-status-callback/log-1/token-1?providerConfig=project",
    );
    expect(
      buildProviderStatusCallbackUrl(
        `${CALL_BASE}?providerConfig=project${RETRY_FRAGMENT}`,
        "call",
        "sip-status-callback",
      ),
    ).toBe(
      "https://oneuptime.example.com/notification/call/sip-status-callback/log-2/token-2?providerConfig=project",
    );
  });

  test("leaves the installation's address with no query, as before", () => {
    expect(
      buildProviderStatusCallbackUrl(
        `${SMS_BASE}${RETRY_FRAGMENT}`,
        "sms",
        "vonage-status-callback",
      ),
    ).toBe(
      "https://oneuptime.example.com/notification/sms/vonage-status-callback/log-1/token-1",
    );
  });

  test("drops every other query parameter", () => {
    expect(
      buildProviderStatusCallbackUrl(
        `${SMS_BASE}?pc=global&providerConfig=project&b=2${RETRY_FRAGMENT}`,
        "sms",
        "plivo-status-callback",
      ),
    ).toBe(
      "https://oneuptime.example.com/notification/sms/plivo-status-callback/log-1/token-1?providerConfig=project",
    );
    expect(
      buildProviderStatusCallbackUrl(
        `${SMS_BASE}?providerConfig=global&pc=1`,
        "sms",
        "sinch-status-callback",
      ),
    ).toBe(
      "https://oneuptime.example.com/notification/sms/sinch-status-callback/log-1/token-1",
    );
  });

  test("keeps an address that is not the default status callback, and has none without one", () => {
    expect(
      buildProviderStatusCallbackUrl(
        "https://gateway.internal/hook?providerConfig=project",
        "call",
        "azure-acs-call-events",
      ),
    ).toBe("https://gateway.internal/hook?providerConfig=project");
    expect(
      buildProviderStatusCallbackUrl(
        undefined,
        "sms",
        "telnyx-status-callback",
      ),
    ).toBeUndefined();
  });

  test("is read back by the provider's callback as the account it went out on", () => {
    for (const config of [
      NotificationProviderConfig.Global,
      NotificationProviderConfig.Project,
    ]) {
      const url: string = buildProviderStatusCallbackUrl(
        `${withProviderConfig(CALL_BASE, config)}${RETRY_FRAGMENT}`,
        "call",
        "telnyx-status-callback",
      ) as string;

      expect(
        getProviderConfigOfCallback(
          Object.fromEntries(new URL(url).searchParams),
        ),
      ).toBe(config);
    }
  });
});

describe("getProviderConfigOfAccount", () => {
  test("a report that came in on a project's account is the project's", () => {
    expect(getProviderConfigOfAccount(NotificationProviderConfig.Project)).toBe(
      NotificationProviderConfig.Project,
    );
  });

  test.each([
    ["the installation's", NotificationProviderConfig.Global],
    ["none named", undefined],
    ["null", null],
  ])(
    "%s: the installation's account",
    (_name: string, account: NotificationProviderConfig | null | undefined) => {
      expect(getProviderConfigOfAccount(account)).toBe(
        NotificationProviderConfig.Global,
      );
    },
  );
});
