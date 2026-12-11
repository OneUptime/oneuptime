import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";

/*
 * WHAT A MASTER ADMIN SEES OF A LICENSE'S CUSTOMER (#13779): who the
 * license's contacts are, whether its license email has gone, and the two
 * things to do for them - send the license email now, and revoke every link
 * to the license page. Then what the customer did and was sent.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: Record<string, unknown>): string => {
          return options && "count" in options
            ? `${key}:${String(options["count"])}`
            : key;
        },
      };
    },
  };
});

import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseActivity from "Common/Models/DatabaseModels/EnterpriseLicenseActivity";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Email from "Common/Types/Email";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import EnterpriseLicenseReminderStage from "Common/Types/EnterpriseLicense/EnterpriseLicenseReminderStage";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/UI/Utils/API/API";
import CustomerAccessCard, {
  CustomerAccessAction,
  getCustomerAccessRoute,
  getLicensePageAddress,
} from "../../../AdminDashboard/EnterpriseLicenses/Components/CustomerAccessCard";
import {
  ACTIVITY_NAMES,
  DELIVERY_CHIPS,
  getActivityPeople,
  REMINDER_STAGE_NAMES,
} from "../../../AdminDashboard/EnterpriseLicenses/Components/CustomerActivityTable";

type MockedFn = ReturnType<typeof jest.fn>;

const LICENSE_ID: ObjectID = new ObjectID(
  "4a1f0c2d-5e6b-4c7d-8e9f-a0b1c2d3e4f5",
);

const licenseWith: (fields: Partial<EnterpriseLicense>) => EnterpriseLicense = (
  fields: Partial<EnterpriseLicense>,
): EnterpriseLicense => {
  return Object.assign(new EnterpriseLicense(), fields);
};

const ACME: EnterpriseLicense = licenseWith({
  email: new Email("buyer@acme.com"),
  otherContactEmails: "it@acme.com, ops@acme.com",
});

let postSpy: ReturnType<typeof jest.spyOn>;
let onChanged: MockedFn;

const answer: (data: JSONObject) => void = (data: JSONObject): void => {
  postSpy.mockResolvedValue(
    new HTTPResponse<JSONObject>(200, data, {}) as never,
  );
};

const drawCard: (license: EnterpriseLicense | null) => void = (
  license: EnterpriseLicense | null,
): void => {
  render(
    <CustomerAccessCard
      licenseId={LICENSE_ID}
      license={license}
      onChanged={onChanged as unknown as () => void}
    />,
  );
};

const press: (name: string) => Promise<void> = async (
  name: string,
): Promise<void> => {
  await userEvent.click(screen.getByRole("button", { name }));
};

const confirm: () => Promise<void> = async (): Promise<void> => {
  await userEvent.click(screen.getByTestId("modal-footer-submit-button"));
};

beforeEach(() => {
  jest.clearAllMocks();
  onChanged = jest.fn();
  postSpy = jest.spyOn(API, "post");
  answer({
    deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
    recipients: ["buyer@acme.com", "it@acme.com", "ops@acme.com"],
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the customer access card", () => {
  test("names every contact of the license, the main address first", () => {
    drawCard(ACME);

    expect(
      Array.from(
        screen
          .getByTestId("enterprise-license-contacts")
          .querySelectorAll("li"),
      ).map((item: Element): string => {
        return item.textContent || "";
      }),
    ).toEqual(["buyer@acme.com", "it@acme.com", "ops@acme.com"]);
  });

  test("says where a contact asks for a new link to the page", () => {
    drawCard(ACME);

    expect(getLicensePageAddress()).toMatch(/\/accounts\/enterprise-license$/);
  });

  test("a license with no contacts says so, and cannot send the license email", () => {
    drawCard(licenseWith({}));

    expect(
      screen.getByTestId("enterprise-license-no-contacts"),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: "pages.enterpriseLicenseView.sendLicenseEmailButton",
      }),
    ).toBeDisabled();
  });

  test.each([
    [
      "a license email still to go to its contacts",
      licenseWith({ ...ACME, isLicenseEmailPending: true }),
      "pages.enterpriseLicenseView.licenseEmailPending",
    ],
    [
      "one waiting for a contact to send it to",
      licenseWith({ isLicenseEmailPending: true }),
      "pages.enterpriseLicenseView.licenseEmailWaiting",
    ],
  ])(
    "says when %s",
    (_label: string, license: EnterpriseLicense, said: string) => {
      drawCard(license);

      expect(
        screen.getByTestId("enterprise-license-email-status"),
      ).toHaveTextContent(said);
    },
  );

  test("says nothing of the license email once it has gone", () => {
    drawCard(licenseWith({ ...ACME, isLicenseEmailPending: false }));

    expect(
      screen.queryByTestId("enterprise-license-email-status"),
    ).not.toBeInTheDocument();
  });

  test("sends the license email only once confirmed, then says to how many and reads the license again", async () => {
    drawCard(ACME);

    await press("pages.enterpriseLicenseView.sendLicenseEmailButton");

    expect(postSpy).not.toHaveBeenCalled();
    expect(screen.getByTestId("confirm-modal-description")).toHaveTextContent(
      "pages.enterpriseLicenseView.sendLicenseEmailDescription",
    );

    await confirm();

    await waitFor(() => {
      expect(
        screen.getByTestId("enterprise-license-customer-access-notice"),
      ).toHaveTextContent("pages.enterpriseLicenseView.licenseEmailSent:3");
    });
    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(
      (
        postSpy.mock.calls[0]?.[0] as { url: { toString: () => string } }
      ).url.toString(),
    ).toBe(
      getCustomerAccessRoute(
        LICENSE_ID,
        CustomerAccessAction.SendLicenseEmail,
      ).toString(),
    );
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  test("an email nobody got is an error, and one some got says so", async () => {
    answer({
      deliveryStatus: EnterpriseLicenseEmailDelivery.Failed,
      recipients: ["buyer@acme.com"],
    });
    drawCard(ACME);

    await press("pages.enterpriseLicenseView.sendLicenseEmailButton");
    await confirm();

    expect(
      await screen.findByText("pages.enterpriseLicenseView.licenseEmailFailed"),
    ).toBeInTheDocument();

    answer({
      deliveryStatus: EnterpriseLicenseEmailDelivery.PartlySent,
      recipients: ["buyer@acme.com", "it@acme.com"],
    });

    await press("pages.enterpriseLicenseView.sendLicenseEmailButton");
    await confirm();

    await waitFor(() => {
      expect(
        screen.getByTestId("enterprise-license-customer-access-notice"),
      ).toHaveTextContent("pages.enterpriseLicenseView.licenseEmailPartlySent");
    });
  });

  test("revokes the page's links once confirmed, and says how many", async () => {
    answer({ revokedCount: 2 });
    drawCard(ACME);

    await press("pages.enterpriseLicenseView.revokePageLinksButton");

    expect(postSpy).not.toHaveBeenCalled();

    await confirm();

    await waitFor(() => {
      expect(
        screen.getByTestId("enterprise-license-customer-access-notice"),
      ).toHaveTextContent("pages.enterpriseLicenseView.pageLinksRevoked:2");
    });
    expect(
      (
        postSpy.mock.calls[0]?.[0] as { url: { toString: () => string } }
      ).url.toString(),
    ).toBe(
      getCustomerAccessRoute(
        LICENSE_ID,
        CustomerAccessAction.RevokePageLinks,
      ).toString(),
    );
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  test("closing the confirmation does nothing", async () => {
    drawCard(ACME);

    await press("pages.enterpriseLicenseView.revokePageLinksButton");
    await userEvent.click(screen.getByTestId("modal-footer-close-button"));

    expect(postSpy).not.toHaveBeenCalled();
    expect(onChanged).not.toHaveBeenCalled();
  });

  test("a refusal from the server is shown as it says it", async () => {
    postSpy.mockResolvedValue(
      new HTTPErrorResponse(
        400,
        {
          message:
            "This license has no contacts to email. Add the customer's email address to the license first.",
        },
        {},
      ) as never,
    );
    drawCard(ACME);

    await press("pages.enterpriseLicenseView.sendLicenseEmailButton");
    await confirm();

    expect(
      await screen.findByText(
        "This license has no contacts to email. Add the customer's email address to the license first.",
      ),
    ).toBeInTheDocument();
    expect(onChanged).not.toHaveBeenCalled();
  });
});

describe("the customer activity table", () => {
  test("names every activity, reminder and delivery", () => {
    for (const type of Object.values(EnterpriseLicenseActivityType)) {
      expect({ type, name: ACTIVITY_NAMES[type] }).toEqual({
        type,
        name: expect.any(String),
      });
    }

    for (const stage of Object.values(EnterpriseLicenseReminderStage)) {
      expect({ stage, name: REMINDER_STAGE_NAMES[stage] }).toEqual({
        stage,
        name: expect.any(String),
      });
    }

    for (const delivery of Object.values(EnterpriseLicenseEmailDelivery)) {
      expect(DELIVERY_CHIPS[delivery]?.text).toEqual(expect.any(String));
    }
  });

  test("names the people an email went to, or else the person who acted", () => {
    expect(
      getActivityPeople(
        Object.assign(new EnterpriseLicenseActivity(), {
          recipients: ["buyer@acme.com", "it@acme.com"],
          actorEmail: new Email("it@acme.com"),
        }),
      ),
    ).toEqual(["buyer@acme.com", "it@acme.com"]);
    expect(
      getActivityPeople(
        Object.assign(new EnterpriseLicenseActivity(), {
          recipients: [],
          actorEmail: new Email("it@acme.com"),
        }),
      ),
    ).toEqual(["it@acme.com"]);
    expect(getActivityPeople(new EnterpriseLicenseActivity())).toEqual([]);
  });
});
