import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";
import Stripe from "stripe";
import StripeBillingProvider from "../../../Server/Billing/StripeBillingProvider";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import AIBillingService from "Common/Server/Services/AIBillingService";
import BillingService from "Common/Server/Services/BillingService";
import NotificationService from "Common/Server/Services/NotificationService";
import Errors from "Common/Server/Utils/Errors";
import logger from "Common/Server/Utils/Logger";
import { getJestSpyOn } from "Common/Tests/Spy";
import {
  AiCreditsWorld,
  useAiCreditsWorld,
} from "Common/Tests/Server/TestingUtils/AiCreditsWorld";
import {
  MessagingBalanceWorld,
  useMessagingBalanceWorld,
} from "Common/Tests/Server/TestingUtils/MessagingBalanceWorld";
import Email from "Common/Types/Email";
import APIException from "Common/Types/Exception/ApiException";
import ObjectID from "Common/Types/ObjectID";

type MockBillingGlobal = typeof globalThis & {
  __topUpDiscountsTestBillingEnabled: boolean;
};

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__topUpDiscountsTestBillingEnabled = true;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return mockGlobal.__topUpDiscountsTestBillingEnabled;
    },
  });

  return mocked;
});

/*
 * Regression suite for #11862: a customer-level Stripe coupon must NEVER
 * discount prepaid balance top-ups (SMS, call, WhatsApp, Telegram, AI credits,
 * manual or auto-recharge).
 *
 * Defense-in-depth layers verified here:
 *   1. `stripe.invoices.create` sends `discounts: ""` (which stripe-node v10
 *      serializes on the wire as `discounts=`, unlike `discounts: []` which
 *      `qs.stringify` drops).
 *   2. `stripe.invoiceItems.create` sends `discountable: false` and integer
 *      cents (`Math.round(amountInUsd * 100)`).
 *   3. After `finalizeInvoice`, any unexpected non-zero
 *      `total_discount_amounts` refuses the charge (voiding if still open,
 *      never attempting to void if already paid) and throws so callers never
 *      credit unpaid balance, while leaving legitimate Stripe customer cash
 *      credit balances (`starting_balance` / `ending_balance`) unaffected.
 *   4. End-to-end verification through real `NotificationService`,
 *      `AIBillingService`, `BillingService`, `StripeBillingProvider`, and the
 *      real `stripe` SDK's HTTP serialization layer.
 */

const CUSTOMER_ID: string = "cus_customer_with_100_off_coupon";
const INVOICE_ID: string = "in_topup_no_discount";
const PAYMENT_METHOD_ID: string = "pm_topup_card_4242";
const PROJECT_ID: ObjectID = new ObjectID(
  "7e000000-0000-4000-8000-000000001186",
);

const INVOICES_CREATE_CALL: RegExp = /\binvoices\.create\s*\(/;
const INVOICE_ITEMS_CREATE_CALL: RegExp = /\binvoiceItems\.create\s*\(/;
const TYPESCRIPT_EXTENSION: RegExp = /\.ts$/;

interface RecordedStripeHttpRequest {
  method: string;
  path: string;
  requestData: string | null;
}

class FakeStripeHttpResponse implements Stripe.HttpClientResponse {
  private readonly statusCode: number;
  private readonly headers: { [key: string]: string };
  private readonly payload: Record<string, unknown>;

  public constructor(statusCode: number, payload: Record<string, unknown>) {
    this.statusCode = statusCode;
    this.headers = {
      "content-type": "application/json",
      "request-id": "req_topup_discount_test",
      "stripe-version": "2022-08-01",
    };
    this.payload = payload;
  }

  public getStatusCode(): number {
    return this.statusCode;
  }

  public getHeaders(): { [key: string]: string } {
    return this.headers;
  }

  public getRawResponse(): Record<string, unknown> {
    return this.payload;
  }

  public toStream(streamCompleteCallback: () => void): Record<string, unknown> {
    streamCompleteCallback();
    return this.payload;
  }

  public async toJSON(): Promise<Record<string, unknown>> {
    return this.payload;
  }
}

interface SimulatedStripeOptions {
  customerHas100PercentCoupon: boolean;
  forceFinalizedDiscountInCents?: number;
  forceFinalizedStatus?: Stripe.Invoice.Status;
}

interface SimulatedStripeHarness {
  stripe: Stripe;
  requests: Array<RecordedStripeHttpRequest>;
  getLastPaidAmountInCents: () => number | null;
  getVoidedInvoiceIds: () => Array<string>;
}

function createSimulatedStripeHarness(
  options: SimulatedStripeOptions,
): SimulatedStripeHarness {
  const requests: Array<RecordedStripeHttpRequest> = [];
  let invoiceInheritedCustomerCoupon: boolean = false;
  let itemAmountInCents: number = 0;
  let itemDiscountable: boolean = true;
  let invoiceFinalizedTotalInCents: number = 0;
  let lastPaidAmountInCents: number | null = null;
  const voidedInvoiceIds: Array<string> = [];

  const httpClient: Stripe.HttpClient = {
    getClientName: (): string => {
      return "topup-discount-test-http-client";
    },
    makeRequest: async (
      _host: string,
      _port: string | number,
      requestPath: string,
      method: "GET" | "POST" | "PUT" | "DELETE",
      _headers: Record<string, unknown>,
      requestData: string | null,
    ): Promise<Stripe.HttpClientResponse> => {
      requests.push({
        method,
        path: requestPath,
        requestData,
      });

      const params: URLSearchParams = new URLSearchParams(requestData || "");

      if (method === "POST" && requestPath === "/v1/invoices") {
        const explicitlyClearedDiscounts: boolean =
          params.has("discounts") && params.get("discounts") === "";

        invoiceInheritedCustomerCoupon =
          options.customerHas100PercentCoupon && !explicitlyClearedDiscounts;

        return new FakeStripeHttpResponse(200, {
          id: INVOICE_ID,
          object: "invoice",
          customer: params.get("customer") || CUSTOMER_ID,
          status: "draft",
          currency: "usd",
          discounts: invoiceInheritedCustomerCoupon
            ? ["di_customer_100_off"]
            : [],
          total_discount_amounts: [],
        });
      }

      if (method === "POST" && requestPath === "/v1/invoiceitems") {
        itemAmountInCents = Number(params.get("amount") || "0");
        itemDiscountable = params.get("discountable") !== "false";

        return new FakeStripeHttpResponse(200, {
          id: "ii_topup_item",
          object: "invoiceitem",
          invoice: params.get("invoice") || INVOICE_ID,
          customer: params.get("customer") || CUSTOMER_ID,
          amount: itemAmountInCents,
          discountable: itemDiscountable,
          description: params.get("description") || "",
        });
      }

      if (
        method === "POST" &&
        requestPath === `/v1/invoices/${INVOICE_ID}/finalize`
      ) {
        let appliedDiscountInCents: number = 0;

        if (
          typeof options.forceFinalizedDiscountInCents === "number" &&
          options.forceFinalizedDiscountInCents > 0
        ) {
          appliedDiscountInCents = options.forceFinalizedDiscountInCents;
        } else if (invoiceInheritedCustomerCoupon && itemDiscountable) {
          appliedDiscountInCents = itemAmountInCents;
        }

        invoiceFinalizedTotalInCents = Math.max(
          0,
          itemAmountInCents - appliedDiscountInCents,
        );

        const status: Stripe.Invoice.Status =
          options.forceFinalizedStatus ||
          (invoiceFinalizedTotalInCents === 0 ? "paid" : "open");

        return new FakeStripeHttpResponse(200, {
          id: INVOICE_ID,
          object: "invoice",
          customer: CUSTOMER_ID,
          status,
          currency: "usd",
          subtotal: itemAmountInCents,
          total: invoiceFinalizedTotalInCents,
          amount_due: invoiceFinalizedTotalInCents,
          amount_paid: status === "paid" ? invoiceFinalizedTotalInCents : 0,
          total_discount_amounts:
            appliedDiscountInCents > 0
              ? [
                  {
                    amount: appliedDiscountInCents,
                    discount: "di_customer_100_off",
                  },
                ]
              : [],
        });
      }

      if (method === "GET" && requestPath.startsWith("/v1/payment_methods")) {
        const query: URLSearchParams = new URLSearchParams(
          requestPath.split("?")[1] || "",
        );
        const type: string | null = query.get("type");

        return new FakeStripeHttpResponse(200, {
          object: "list",
          data:
            type === "card"
              ? [
                  {
                    id: PAYMENT_METHOD_ID,
                    object: "payment_method",
                    type: "card",
                    card: {
                      brand: "visa",
                      last4: "4242",
                    },
                  },
                ]
              : [],
          has_more: false,
        });
      }

      if (method === "GET" && requestPath === `/v1/customers/${CUSTOMER_ID}`) {
        return new FakeStripeHttpResponse(200, {
          id: CUSTOMER_ID,
          object: "customer",
          invoice_settings: {
            default_payment_method: PAYMENT_METHOD_ID,
          },
          discount: options.customerHas100PercentCoupon
            ? {
                id: "di_customer_100_off",
                object: "discount",
                coupon: {
                  id: "FREE_FOREVER_100",
                  percent_off: 100,
                },
              }
            : null,
        });
      }

      if (
        method === "POST" &&
        requestPath === `/v1/invoices/${INVOICE_ID}/pay`
      ) {
        lastPaidAmountInCents = invoiceFinalizedTotalInCents;

        return new FakeStripeHttpResponse(200, {
          id: INVOICE_ID,
          object: "invoice",
          customer: CUSTOMER_ID,
          status: "paid",
          currency: "usd",
          subtotal: itemAmountInCents,
          total: invoiceFinalizedTotalInCents,
          amount_due: invoiceFinalizedTotalInCents,
          amount_paid: invoiceFinalizedTotalInCents,
          total_discount_amounts: [],
          created: 1757635200,
          number: "TOPUP-0001",
          invoice_pdf: "https://pay.stripe.com/invoice/topup.pdf",
        });
      }

      if (
        method === "POST" &&
        requestPath === `/v1/invoices/${INVOICE_ID}/void`
      ) {
        voidedInvoiceIds.push(INVOICE_ID);

        return new FakeStripeHttpResponse(200, {
          id: INVOICE_ID,
          object: "invoice",
          customer: CUSTOMER_ID,
          status: "void",
          currency: "usd",
        });
      }

      throw new Error(
        `Unexpected Stripe HTTP request in test: ${method} ${requestPath}`,
      );
    },
  };

  const stripe: Stripe = new Stripe("sk_test_topup_discount_guard", {
    apiVersion: "2022-08-01",
    maxNetworkRetries: 0,
    httpClient,
  });

  return {
    stripe,
    requests,
    getLastPaidAmountInCents: (): number | null => {
      return lastPaidAmountInCents;
    },
    getVoidedInvoiceIds: (): Array<string> => {
      return voidedInvoiceIds;
    },
  };
}

function stripeInvoice(overrides?: Partial<Stripe.Invoice>): Stripe.Invoice {
  return {
    id: INVOICE_ID,
    amount_due: 5000,
    amount_paid: 5000,
    subtotal: 5000,
    total: 5000,
    total_discount_amounts: [],
    currency: "usd",
    status: "open",
    customer: CUSTOMER_ID,
    created: 1757635200,
    number: "TOPUP-0001",
    invoice_pdf: null,
    ...overrides,
  } as unknown as Stripe.Invoice;
}

function listTypeScriptFiles(dirPath: string): Array<string> {
  const results: Array<string> = [];

  for (const entry of fs.readdirSync(dirPath, { withFileTypes: true })) {
    const fullPath: string = path.join(dirPath, entry.name);

    if (entry.isDirectory()) {
      results.push(...listTypeScriptFiles(fullPath));
    } else if (entry.isFile() && TYPESCRIPT_EXTENSION.test(entry.name)) {
      results.push(fullPath);
    }
  }

  return results;
}

describe("StripeBillingProvider prepaid balance top-ups ignore customer-level Stripe coupons (#11862)", () => {
  let provider: StripeBillingProvider;
  let createInvoice: jest.Mock;
  let createInvoiceItem: jest.Mock;
  let finalizeInvoice: jest.Mock;
  let payStripeInvoice: jest.Mock;
  let voidStripeInvoice: jest.Mock;
  let listPaymentMethods: jest.Mock;
  let retrieveCustomer: jest.Mock;

  beforeEach(() => {
    (globalThis as MockBillingGlobal).__topUpDiscountsTestBillingEnabled = true;

    provider = new StripeBillingProvider();
    createInvoice = jest
      .fn()
      .mockResolvedValue(stripeInvoice({ status: "draft" }));
    createInvoiceItem = jest.fn().mockResolvedValue({ id: "ii_123" });
    finalizeInvoice = jest
      .fn()
      .mockResolvedValue(stripeInvoice({ status: "open" }));
    payStripeInvoice = jest
      .fn()
      .mockResolvedValue(stripeInvoice({ status: "paid" }));
    voidStripeInvoice = jest
      .fn()
      .mockResolvedValue(stripeInvoice({ status: "void" }));
    listPaymentMethods = jest
      .fn()
      .mockImplementation((params: Stripe.PaymentMethodListParams) => {
        return Promise.resolve({
          data:
            params.type === "card"
              ? [
                  {
                    id: PAYMENT_METHOD_ID,
                    type: "card",
                    card: { brand: "visa", last4: "4242" },
                  },
                ]
              : [],
        });
      });
    retrieveCustomer = jest.fn().mockResolvedValue({
      id: CUSTOMER_ID,
      invoice_settings: { default_payment_method: PAYMENT_METHOD_ID },
    });

    (provider as unknown as { stripe: unknown }).stripe = {
      invoices: {
        create: createInvoice,
        finalizeInvoice,
        pay: payStripeInvoice,
        voidInvoice: voidStripeInvoice,
      },
      invoiceItems: {
        create: createInvoiceItem,
      },
      paymentMethods: {
        list: listPaymentMethods,
      },
      customers: {
        retrieve: retrieveCustomer,
      },
    };

    getJestSpyOn(logger, "error").mockImplementation((): void => {});
    getJestSpyOn(logger, "warn").mockImplementation((): void => {});
    getJestSpyOn(logger, "debug").mockImplementation((): void => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("Stripe API parameters passed by generateInvoiceAndChargeCustomer", () => {
    it('passes discounts: "" to stripe.invoices.create and discountable: false to stripe.invoiceItems.create', async () => {
      await provider.generateInvoiceAndChargeCustomer(
        CUSTOMER_ID,
        "SMS or Call Balance Recharge",
        50,
      );

      expect(createInvoice).toHaveBeenCalledTimes(1);
      expect(createInvoice).toHaveBeenCalledWith({
        customer: CUSTOMER_ID,
        auto_advance: true,
        collection_method: "charge_automatically",
        discounts: "",
      });

      expect(createInvoiceItem).toHaveBeenCalledTimes(1);
      expect(createInvoiceItem).toHaveBeenCalledWith({
        invoice: INVOICE_ID,
        amount: 5000,
        description: "SMS or Call Balance Recharge",
        customer: CUSTOMER_ID,
        discountable: false,
      });

      expect(finalizeInvoice).toHaveBeenCalledWith(INVOICE_ID);
      expect(payStripeInvoice).toHaveBeenCalledWith(INVOICE_ID, {
        payment_method: PAYMENT_METHOD_ID,
      });
      expect(voidStripeInvoice).not.toHaveBeenCalled();
    });

    it("rounds fractional USD amounts cleanly to integer cents for Stripe", async () => {
      await provider.generateInvoiceAndChargeCustomer(
        CUSTOMER_ID,
        "AI Balance Recharge",
        19.99,
      );

      expect(createInvoiceItem).toHaveBeenCalledWith({
        invoice: INVOICE_ID,
        amount: 1999,
        description: "AI Balance Recharge",
        customer: CUSTOMER_ID,
        discountable: false,
      });
    });

    it("throws INVOICE_NOT_GENERATED and stops before creating an item when invoice creation returns no id", async () => {
      createInvoice.mockResolvedValue({ id: undefined });

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "SMS or Call Balance Recharge",
          20,
        ),
      ).rejects.toThrow(Errors.BillingService.INVOICE_NOT_GENERATED);

      expect(createInvoiceItem).not.toHaveBeenCalled();
      expect(finalizeInvoice).not.toHaveBeenCalled();
      expect(payStripeInvoice).not.toHaveBeenCalled();
    });

    it("sends the invoice email after a full-price payment when sendInvoiceByEmail is true", async () => {
      const sendEmailSpy: jest.SpyInstance = getJestSpyOn(
        provider,
        "sendInvoiceByEmail",
      ).mockResolvedValue(undefined);
      const recipients: Array<Email> = [new Email("finance@example.com")];

      await provider.generateInvoiceAndChargeCustomer(
        CUSTOMER_ID,
        "AI Balance Recharge",
        25,
        {
          sendInvoiceByEmail: true,
          recipientEmails: recipients,
          projectId: PROJECT_ID,
        },
      );

      expect(sendEmailSpy).toHaveBeenCalledTimes(1);
      expect(sendEmailSpy).toHaveBeenCalledWith(
        INVOICE_ID,
        recipients,
        PROJECT_ID,
      );
    });

    it("voids the invoice and skips emailing when payment fails", async () => {
      const sendEmailSpy: jest.SpyInstance = getJestSpyOn(
        provider,
        "sendInvoiceByEmail",
      ).mockResolvedValue(undefined);
      const paymentFailure: Error = new Error(
        "Your card has insufficient funds.",
      );
      payStripeInvoice.mockRejectedValue(paymentFailure);

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "SMS or Call Balance Recharge",
          50,
          {
            sendInvoiceByEmail: true,
            recipientEmails: [new Email("finance@example.com")],
            projectId: PROJECT_ID,
          },
        ),
      ).rejects.toBe(paymentFailure);

      expect(voidStripeInvoice).toHaveBeenCalledTimes(1);
      expect(voidStripeInvoice).toHaveBeenCalledWith(INVOICE_ID);
      expect(sendEmailSpy).not.toHaveBeenCalled();
    });
  });

  describe("defense-in-depth verification on finalized invoice discounts", () => {
    it("refuses a finalized invoice with a 100%-off discount (already status=paid at $0) without calling pay or void", async () => {
      const sendEmailSpy: jest.SpyInstance = getJestSpyOn(
        provider,
        "sendInvoiceByEmail",
      ).mockResolvedValue(undefined);

      finalizeInvoice.mockResolvedValue(
        stripeInvoice({
          status: "paid",
          subtotal: 5000,
          total: 0,
          amount_due: 0,
          amount_paid: 0,
          total_discount_amounts: [
            {
              amount: 5000,
              discount: "di_customer_100_off",
            },
          ],
        }),
      );

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "SMS or Call Balance Recharge",
          50,
          {
            sendInvoiceByEmail: true,
            recipientEmails: [new Email("finance@example.com")],
            projectId: PROJECT_ID,
          },
        ),
      ).rejects.toThrow(APIException);

      expect(payStripeInvoice).not.toHaveBeenCalled();
      expect(voidStripeInvoice).not.toHaveBeenCalled();
      expect(sendEmailSpy).not.toHaveBeenCalled();
    });

    it("voids and refuses an open finalized invoice with a partial (e.g. 50%-off) discount before paying", async () => {
      const sendEmailSpy: jest.SpyInstance = getJestSpyOn(
        provider,
        "sendInvoiceByEmail",
      ).mockResolvedValue(undefined);

      finalizeInvoice.mockResolvedValue(
        stripeInvoice({
          status: "open",
          subtotal: 5000,
          total: 2500,
          amount_due: 2500,
          amount_paid: 0,
          total_discount_amounts: [
            {
              amount: 2500,
              discount: "di_customer_50_off",
            },
          ],
        }),
      );

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "AI Balance Recharge",
          50,
          {
            sendInvoiceByEmail: true,
            recipientEmails: [new Email("finance@example.com")],
            projectId: PROJECT_ID,
          },
        ),
      ).rejects.toThrow(APIException);

      expect(voidStripeInvoice).toHaveBeenCalledTimes(1);
      expect(voidStripeInvoice).toHaveBeenCalledWith(INVOICE_ID);
      expect(payStripeInvoice).not.toHaveBeenCalled();
      expect(sendEmailSpy).not.toHaveBeenCalled();
    });

    it("refuses and voids when multiple discounts sum to a positive amount", async () => {
      finalizeInvoice.mockResolvedValue(
        stripeInvoice({
          status: "open",
          subtotal: 5000,
          total: 3500,
          total_discount_amounts: [
            { amount: 1000, discount: "di_1" },
            { amount: 500, discount: "di_2" },
          ],
        }),
      );

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "SMS or Call Balance Recharge",
          50,
        ),
      ).rejects.toThrow(APIException);

      expect(voidStripeInvoice).toHaveBeenCalledWith(INVOICE_ID);
      expect(payStripeInvoice).not.toHaveBeenCalled();
    });

    it("still throws the discount refusal APIException even if voiding the open discounted invoice fails", async () => {
      finalizeInvoice.mockResolvedValue(
        stripeInvoice({
          status: "open",
          subtotal: 5000,
          total: 2500,
          total_discount_amounts: [{ amount: 2500, discount: "di_50_off" }],
        }),
      );
      voidStripeInvoice.mockRejectedValue(new Error("Stripe void failed"));

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "SMS or Call Balance Recharge",
          50,
        ),
      ).rejects.toThrow(
        "A discount was unexpectedly applied to this prepaid balance invoice. The balance was not credited.",
      );

      expect(voidStripeInvoice).toHaveBeenCalledWith(INVOICE_ID);
      expect(payStripeInvoice).not.toHaveBeenCalled();
    });

    it("does not re-void a finalized discounted invoice that is already void", async () => {
      finalizeInvoice.mockResolvedValue(
        stripeInvoice({
          status: "void",
          total_discount_amounts: [{ amount: 5000, discount: "di_100_off" }],
        }),
      );

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "AI Balance Recharge",
          50,
        ),
      ).rejects.toThrow(APIException);

      expect(voidStripeInvoice).not.toHaveBeenCalled();
      expect(payStripeInvoice).not.toHaveBeenCalled();
    });

    it("does not block a legitimate Stripe customer cash credit balance (no discount applied)", async () => {
      finalizeInvoice.mockResolvedValue(
        stripeInvoice({
          status: "open",
          subtotal: 5000,
          total: 5000,
          starting_balance: -5000,
          ending_balance: 0,
          amount_due: 5000,
          amount_paid: 0,
          amount_remaining: 0,
          total_discount_amounts: [],
        }),
      );

      await expect(
        provider.generateInvoiceAndChargeCustomer(
          CUSTOMER_ID,
          "SMS or Call Balance Recharge",
          50,
        ),
      ).resolves.toBeUndefined();

      expect(payStripeInvoice).toHaveBeenCalledTimes(1);
      expect(voidStripeInvoice).not.toHaveBeenCalled();
    });

    it("allows finalized invoices with null, empty, or zero-amount discount entries", async () => {
      for (const discountAmounts of [
        null,
        [],
        [{ amount: 0, discount: "di_zero" }],
      ] as Array<Stripe.Invoice["total_discount_amounts"]>) {
        payStripeInvoice.mockClear();
        finalizeInvoice.mockResolvedValue(
          stripeInvoice({
            status: "open",
            total_discount_amounts: discountAmounts,
          }),
        );

        await expect(
          provider.generateInvoiceAndChargeCustomer(
            CUSTOMER_ID,
            "AI Balance Recharge",
            20,
          ),
        ).resolves.toBeUndefined();

        expect(payStripeInvoice).toHaveBeenCalledTimes(1);
      }
    });
  });

  describe("real stripe-node SDK wire serialization", () => {
    it("serializes discounts= on POST /v1/invoices and discountable=false on POST /v1/invoiceitems, charging full price even when customer has a 100%-off coupon", async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
      });
      (provider as unknown as { stripe: Stripe }).stripe = harness.stripe;

      await provider.generateInvoiceAndChargeCustomer(
        CUSTOMER_ID,
        "SMS or Call Balance Recharge",
        50,
      );

      const createInvoiceRequest: RecordedStripeHttpRequest | undefined =
        harness.requests.find((req: RecordedStripeHttpRequest): boolean => {
          return req.method === "POST" && req.path === "/v1/invoices";
        });
      const createItemRequest: RecordedStripeHttpRequest | undefined =
        harness.requests.find((req: RecordedStripeHttpRequest): boolean => {
          return req.method === "POST" && req.path === "/v1/invoiceitems";
        });

      expect(createInvoiceRequest).toBeDefined();
      const invoiceBody: URLSearchParams = new URLSearchParams(
        createInvoiceRequest!.requestData || "",
      );
      expect(invoiceBody.has("discounts")).toBe(true);
      expect(invoiceBody.get("discounts")).toBe("");
      expect(invoiceBody.get("customer")).toBe(CUSTOMER_ID);
      expect(invoiceBody.get("auto_advance")).toBe("true");
      expect(invoiceBody.get("collection_method")).toBe("charge_automatically");

      expect(createItemRequest).toBeDefined();
      const itemBody: URLSearchParams = new URLSearchParams(
        createItemRequest!.requestData || "",
      );
      expect(itemBody.get("invoice")).toBe(INVOICE_ID);
      expect(itemBody.get("customer")).toBe(CUSTOMER_ID);
      expect(itemBody.get("amount")).toBe("5000");
      expect(itemBody.get("discountable")).toBe("false");
      expect(itemBody.get("description")).toBe("SMS or Call Balance Recharge");

      expect(harness.getLastPaidAmountInCents()).toBe(5000);
      expect(harness.getVoidedInvoiceIds()).toEqual([]);
    });

    it('proves why discounts: "" (not discounts: []) is required in stripe-node v10: an empty array is dropped on the wire', async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
      });

      await harness.stripe.invoices.create({
        customer: CUSTOMER_ID,
        auto_advance: true,
        collection_method: "charge_automatically",
        discounts: [],
      });

      const emptyArrayRequest: RecordedStripeHttpRequest = harness.requests[0]!;
      expect(
        new URLSearchParams(emptyArrayRequest.requestData || "").has(
          "discounts",
        ),
      ).toBe(false);

      await harness.stripe.invoices.create({
        customer: CUSTOMER_ID,
        auto_advance: true,
        collection_method: "charge_automatically",
        discounts: "",
      });

      const emptyStringRequest: RecordedStripeHttpRequest =
        harness.requests[1]!;
      const emptyStringParams: URLSearchParams = new URLSearchParams(
        emptyStringRequest.requestData || "",
      );
      expect(emptyStringParams.has("discounts")).toBe(true);
      expect(emptyStringParams.get("discounts")).toBe("");
    });
  });

  describe("end-to-end prepaid balance recharge flows (manual and auto-recharge)", () => {
    function wireRealBillingProvider(
      harness: SimulatedStripeHarness,
    ): StripeBillingProvider {
      const liveProvider: StripeBillingProvider = new StripeBillingProvider();
      (liveProvider as unknown as { stripe: Stripe }).stripe = harness.stripe;
      jest
        .spyOn(EnterpriseEdition, "getBillingProvider")
        .mockReturnValue(liveProvider);

      return liveProvider;
    }

    function restoreGenerateInvoiceSpy(): void {
      (
        BillingService.generateInvoiceAndChargeCustomer as unknown as jest.SpyInstance
      ).mockRestore();
    }

    it("manual SMS/call/WhatsApp top-up (NotificationService.rechargeBalance) suppresses customer coupons and charges full price", async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
      });
      const world: MessagingBalanceWorld = useMessagingBalanceWorld(
        PROJECT_ID,
        {
          paymentProviderCustomerId: CUSTOMER_ID,
          smsOrCallCurrentBalanceInUSDCents: 0,
        },
      );
      restoreGenerateInvoiceSpy();
      wireRealBillingProvider(harness);

      const newBalance: number = await NotificationService.rechargeBalance(
        PROJECT_ID,
        40,
      );

      expect(newBalance).toBe(4000);
      expect(world.row.smsOrCallCurrentBalanceInUSDCents).toBe(4000);
      expect(harness.getLastPaidAmountInCents()).toBe(4000);

      const invoiceReq: RecordedStripeHttpRequest | undefined =
        harness.requests.find((req: RecordedStripeHttpRequest): boolean => {
          return req.method === "POST" && req.path === "/v1/invoices";
        });
      const itemReq: RecordedStripeHttpRequest | undefined =
        harness.requests.find((req: RecordedStripeHttpRequest): boolean => {
          return req.method === "POST" && req.path === "/v1/invoiceitems";
        });
      expect(
        new URLSearchParams(invoiceReq!.requestData || "").get("discounts"),
      ).toBe("");
      expect(
        new URLSearchParams(itemReq!.requestData || "").get("discountable"),
      ).toBe("false");
    });

    it("auto-recharge SMS/call/WhatsApp (NotificationService.rechargeIfBalanceIsLow) suppresses customer coupons and charges full price", async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
      });
      const world: MessagingBalanceWorld = useMessagingBalanceWorld(
        PROJECT_ID,
        {
          paymentProviderCustomerId: CUSTOMER_ID,
          smsOrCallCurrentBalanceInUSDCents: 200,
          enableAutoRechargeSmsOrCallBalance: true,
          autoRechargeSmsOrCallByBalanceInUSD: 30,
          autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD: 10,
        },
      );
      restoreGenerateInvoiceSpy();
      wireRealBillingProvider(harness);

      const newBalance: number =
        await NotificationService.rechargeIfBalanceIsLow(PROJECT_ID);

      expect(newBalance).toBe(3200);
      expect(world.row.smsOrCallCurrentBalanceInUSDCents).toBe(3200);
      expect(harness.getLastPaidAmountInCents()).toBe(3000);
    });

    it("manual SMS/call/WhatsApp top-up credits $0 when Stripe unexpectedly finalizes a 100%-off invoice", async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
        forceFinalizedDiscountInCents: 4000,
        forceFinalizedStatus: "paid",
      });
      const world: MessagingBalanceWorld = useMessagingBalanceWorld(
        PROJECT_ID,
        {
          paymentProviderCustomerId: CUSTOMER_ID,
          smsOrCallCurrentBalanceInUSDCents: 500,
        },
      );
      restoreGenerateInvoiceSpy();
      wireRealBillingProvider(harness);

      await expect(
        NotificationService.rechargeBalance(PROJECT_ID, 40),
      ).rejects.toThrow(APIException);

      expect(world.row.smsOrCallCurrentBalanceInUSDCents).toBe(500);
      expect(harness.getLastPaidAmountInCents()).toBeNull();
    });

    it("manual AI credits top-up (AIBillingService.rechargeBalance) suppresses customer coupons and charges full price", async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
      });
      const world: AiCreditsWorld = useAiCreditsWorld(PROJECT_ID, {
        paymentProviderCustomerId: CUSTOMER_ID,
        aiCurrentBalanceInUSDCents: 0,
      });
      restoreGenerateInvoiceSpy();
      wireRealBillingProvider(harness);

      const newBalance: number = await AIBillingService.rechargeBalance(
        PROJECT_ID,
        50,
      );

      expect(newBalance).toBe(5000);
      expect(world.row.aiCurrentBalanceInUSDCents).toBe(5000);
      expect(harness.getLastPaidAmountInCents()).toBe(5000);

      const invoiceReq: RecordedStripeHttpRequest | undefined =
        harness.requests.find((req: RecordedStripeHttpRequest): boolean => {
          return req.method === "POST" && req.path === "/v1/invoices";
        });
      const itemReq: RecordedStripeHttpRequest | undefined =
        harness.requests.find((req: RecordedStripeHttpRequest): boolean => {
          return req.method === "POST" && req.path === "/v1/invoiceitems";
        });
      expect(
        new URLSearchParams(invoiceReq!.requestData || "").get("discounts"),
      ).toBe("");
      expect(
        new URLSearchParams(itemReq!.requestData || "").get("discountable"),
      ).toBe("false");
    });

    it("auto-recharge AI credits (AIBillingService.rechargeIfBalanceIsLow) suppresses customer coupons and charges full price", async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
      });
      const world: AiCreditsWorld = useAiCreditsWorld(PROJECT_ID, {
        paymentProviderCustomerId: CUSTOMER_ID,
        aiCurrentBalanceInUSDCents: 100,
        enableAutoRechargeAiBalance: true,
        autoAiRechargeByBalanceInUSD: 25,
        autoRechargeAiWhenCurrentBalanceFallsInUSD: 10,
      });
      restoreGenerateInvoiceSpy();
      wireRealBillingProvider(harness);

      const newBalance: number =
        await AIBillingService.rechargeIfBalanceIsLow(PROJECT_ID);

      expect(newBalance).toBe(2600);
      expect(world.row.aiCurrentBalanceInUSDCents).toBe(2600);
      expect(harness.getLastPaidAmountInCents()).toBe(2500);
    });

    it("auto-recharge AI credits credits $0 and voids when Stripe unexpectedly finalizes a 50%-off open invoice", async () => {
      const harness: SimulatedStripeHarness = createSimulatedStripeHarness({
        customerHas100PercentCoupon: true,
        forceFinalizedDiscountInCents: 1250,
        forceFinalizedStatus: "open",
      });
      const world: AiCreditsWorld = useAiCreditsWorld(PROJECT_ID, {
        paymentProviderCustomerId: CUSTOMER_ID,
        aiCurrentBalanceInUSDCents: 100,
        enableAutoRechargeAiBalance: true,
        autoAiRechargeByBalanceInUSD: 25,
        autoRechargeAiWhenCurrentBalanceFallsInUSD: 10,
      });
      restoreGenerateInvoiceSpy();
      wireRealBillingProvider(harness);

      await expect(
        AIBillingService.rechargeIfBalanceIsLow(PROJECT_ID),
      ).rejects.toThrow(APIException);

      expect(world.row.aiCurrentBalanceInUSDCents).toBe(100);
      expect(harness.getLastPaidAmountInCents()).toBeNull();
      expect(harness.getVoidedInvoiceIds()).toEqual([INVOICE_ID]);
    });
  });

  describe("audit of all Stripe invoice creation call sites in ee/Server", () => {
    it("confirms StripeBillingProvider.ts is the only standalone invoice and invoice item creation site in ee/Server", () => {
      const eeServerDir: string = path.resolve(
        __dirname,
        "..",
        "..",
        "..",
        "Server",
      );
      const serverFiles: Array<string> = listTypeScriptFiles(eeServerDir);

      const invoiceCreateFiles: Array<string> = [];
      const invoiceItemCreateFiles: Array<string> = [];

      for (const filePath of serverFiles) {
        const contents: string = fs.readFileSync(filePath, "utf8");
        const relativePath: string = path
          .relative(eeServerDir, filePath)
          .replace(/\\/g, "/");

        if (INVOICES_CREATE_CALL.test(contents)) {
          invoiceCreateFiles.push(relativePath);
        }

        if (INVOICE_ITEMS_CREATE_CALL.test(contents)) {
          invoiceItemCreateFiles.push(relativePath);
        }
      }

      expect(invoiceCreateFiles).toEqual(["Billing/StripeBillingProvider.ts"]);
      expect(invoiceItemCreateFiles).toEqual([
        "Billing/StripeBillingProvider.ts",
      ]);
    });
  });
});
