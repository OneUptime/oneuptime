import StripeBillingProvider, {
  DEFAULT_STRIPE_INVOICE_FOOTER,
} from "../../../Server/Billing/StripeBillingProvider";
import MailService from "Common/Server/Services/MailService";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ObjectID from "Common/Types/ObjectID";
import { getJestSpyOn } from "Common/Tests/Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import Stripe from "stripe";

jest.mock("stripe", () => {
  return jest.fn(() => {
    return {};
  });
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    DashboardClientUrl: {
      toString: (): string => {
        return "https://oneuptime.example.test";
      },
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/Server/Services/PayAsYouGoBillingService", () => {
  return { __esModule: true, default: {} };
});

describe("StripeBillingProvider invoice footer and invoice email links", () => {
  let service: StripeBillingProvider;
  let createCustomerMock: jest.Mock;
  let retrieveInvoiceMock: jest.Mock;
  let sendMailSpy: jest.SpyInstance;

  beforeEach(() => {
    service = new StripeBillingProvider();
    createCustomerMock = jest.fn().mockResolvedValue({
      id: "cus_footer_test",
    });
    retrieveInvoiceMock = jest.fn().mockResolvedValue({
      id: "in_test_123",
      number: "INV-0042",
      created: 1712275200,
      amount_due: 192810,
      currency: "usd",
      invoice_pdf: "https://stripe.example.test/invoices/in_test_123.pdf",
      description: "Monthly usage",
      customer_email: "finance@example.com",
    } as Partial<Stripe.Invoice>);

    (service as unknown as { stripe: unknown }).stripe = {
      customers: { create: createCustomerMock },
      invoices: { retrieve: retrieveInvoiceMock },
    };

    getJestSpyOn(service, "isBillingEnabled").mockReturnValue(true);
    sendMailSpy = getJestSpyOn(MailService, "sendMail").mockResolvedValue(
      undefined,
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("sets a default metered-unit explanation footer when creating a Stripe customer", async () => {
    const id: ObjectID = ObjectID.generate();
    const customerId: string = await service.createCustomer({
      name: "Acme Corp",
      id,
      email: new Email("billing@acme.example"),
    });

    expect(customerId).toBe("cus_footer_test");
    expect(DEFAULT_STRIPE_INVOICE_FOOTER).toContain("$0.01 units");
    expect(DEFAULT_STRIPE_INVOICE_FOOTER).toContain(
      "Project Settings > Telemetry & APM > Usage",
    );
    expect(createCustomerMock).toHaveBeenCalledWith({
      name: "Acme Corp",
      email: "billing@acme.example",
      metadata: {
        id: id.toString(),
      },
      invoice_settings: {
        footer: DEFAULT_STRIPE_INVOICE_FOOTER,
      },
    });
  });

  it("includes dashboardLink and usageLink in Invoice emails when projectId is present", async () => {
    const projectId: ObjectID = new ObjectID(
      "671eece5-2301-4b44-b5e2-6b615cb88837",
    );

    await service.sendInvoiceByEmail(
      "in_test_123",
      [new Email("finance@acme.example")],
      projectId,
    );

    expect(sendMailSpy).toHaveBeenCalledTimes(1);
    const mailPayload: Record<string, unknown> = sendMailSpy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(mailPayload["templateType"]).toBe(EmailTemplateType.Invoice);
    const vars: Record<string, string> = mailPayload["vars"] as Record<
      string,
      string
    >;
    expect(vars["dashboardLink"]).toBe(
      `https://oneuptime.example.test/dashboard/${projectId.toString()}/settings/billing`,
    );
    expect(vars["usageLink"]).toBe(
      `https://oneuptime.example.test/dashboard/${projectId.toString()}/settings/usage-history`,
    );
  });

  it("omits dashboardLink and usageLink in Invoice emails when projectId is absent", async () => {
    await service.sendInvoiceByEmail("in_test_123", [
      new Email("finance@acme.example"),
    ]);

    expect(sendMailSpy).toHaveBeenCalledTimes(1);
    const mailPayload: Record<string, unknown> = sendMailSpy.mock
      .calls[0]![0] as Record<string, unknown>;
    const vars: Record<string, string> = mailPayload["vars"] as Record<
      string,
      string
    >;
    expect(vars["dashboardLink"]).toBe("");
    expect(vars["usageLink"]).toBe("");
  });
});
