import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * SETTINGS > EMAILS: BOUNCES AND SPAM COMPLAINTS (#12950).
 *
 * The card names the mail services whose events the server reads: each
 * once everything its events are checked with is saved - Postmark's
 * username and its password both - since an event of any other is
 * refused. Its rates are written as the reader writes a percent: to the
 * hundredth below 1%, where the 0.1% complaint line is, else to the tenth.
 *
 * A box that is emptied takes away what was saved (#20646), a secret too.
 */

const mockGetItem: MockFunction = getJestMockFunction();
const mockCreateOrUpdate: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return mockCreateOrUpdate(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import EmailEventsCard, {
  formatEmailRate,
  getEmailEventProvidersSetUp,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Email/EmailEventsCard";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { EmailEventProvider } from "../../../Types/Email/EmailEvents";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import UserUtil from "../../../UI/Utils/User";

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

describe("its form", () => {
  const SAVED: Partial<GlobalConfig> = {
    amazonSesEventTopicArns: "arn:aws:sns:us-east-1:123456789012:ses-events",
    sendgridEventWebhookVerificationKey: "sendgrid-key",
    mailgunWebhookSigningKey: "mailgun-key",
    postmarkWebhookUsername: "oneuptime",
    postmarkWebhookPassword: "postmark-password",
    resendWebhookSigningSecret: "whsec_resend",
  };

  async function settle(): Promise<void> {
    for (let index: number = 0; index < 20; index++) {
      await act(async () => {
        await Promise.resolve();
      });
    }
  }

  beforeEach(() => {
    getJestSpyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);
    getJestSpyOn(API, "fetch").mockImplementation(
      async (): Promise<unknown> => {
        return new HTTPErrorResponse(500, { message: "Not in this test." }, {});
      },
    );
    mockGetItem.mockReset();
    mockGetItem.mockImplementation(async (): Promise<unknown> => {
      return Object.assign(new GlobalConfig(), SAVED);
    });
    mockCreateOrUpdate.mockReset();
    mockCreateOrUpdate.mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  test("shows what is saved, and takes away what is emptied", async () => {
    render(<EmailEventsCard />);
    await settle();
    fireEvent.click(
      screen.getByRole("button", {
        name: "pages.settings.email.eventsEditButton",
      }),
    );
    await settle();

    const dialog: HTMLElement = screen.getByRole("dialog");

    for (const saved of Object.values(SAVED)) {
      fireEvent.change(within(dialog).getByDisplayValue(saved as string), {
        target: { value: "" },
      });
    }

    fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
    await settle();

    expect(mockCreateOrUpdate).toHaveBeenCalledTimes(1);

    const { model } = mockCreateOrUpdate.mock.calls[0]![0] as {
      model: GlobalConfig;
    };
    const sent: JSONObject = GlobalConfig.toJSON(model, GlobalConfig);

    expect(sent).toMatchObject({
      amazonSesEventTopicArns: "",
      sendgridEventWebhookVerificationKey: "",
      mailgunWebhookSigningKey: null,
      postmarkWebhookUsername: "",
      postmarkWebhookPassword: null,
      resendWebhookSigningSecret: null,
    });
    expect(getEmailEventProvidersSetUp(model)).toEqual([]);
  });
});
