import { describe, expect, test } from "@jest/globals";
import {
  formatEmailRate,
  getEmailEventProvidersSetUp,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Email/EmailEventsCard";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import { EmailEventProvider } from "../../../Types/Email/EmailEvents";

/*
 * SETTINGS > EMAILS: BOUNCES AND SPAM COMPLAINTS (#12950).
 *
 * The card names the mail services whose events the server reads: each
 * once everything its events are checked with is saved - Postmark's
 * username and its password both - since an event of any other is
 * refused. Its rates are written as the reader writes a percent: to the
 * hundredth below 1%, where the 0.1% complaint line is, else to the tenth.
 */

describe("the mail services whose events are read", () => {
  test("none until something is saved, and each once all it signs with is", () => {
    const config: GlobalConfig = new GlobalConfig();

    expect(getEmailEventProvidersSetUp(config)).toEqual([]);

    config.sendgridEventWebhookVerificationKey = "MFkwEwYHKoZIzj0CAQYIKoZIzj0D";
    config.postmarkWebhookUsername = "oneuptime";
    config.amazonSesEventTopicArns = "   ";

    expect(getEmailEventProvidersSetUp(config)).toEqual([
      EmailEventProvider.SendGrid,
    ]);

    config.postmarkWebhookPassword = "a-long-random-password";

    expect(getEmailEventProvidersSetUp(config)).toEqual([
      EmailEventProvider.SendGrid,
      EmailEventProvider.Postmark,
    ]);
  });
});

describe("a rate, as the card writes it", () => {
  test("to the hundredth below 1%, else to the tenth, with no trailing zero", () => {
    expect(formatEmailRate(0.25)).toBe("0.25%");
    expect(formatEmailRate(0.1)).toBe("0.1%");
    expect(formatEmailRate(6.25)).toBe("6.3%");
    expect(formatEmailRate(0)).toBe("0%");
  });
});
