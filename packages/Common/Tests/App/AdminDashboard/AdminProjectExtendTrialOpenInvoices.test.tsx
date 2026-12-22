import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * ADMIN DASHBOARD > PROJECTS > (PROJECT) > SUBSCRIPTION > EXTEND TRIAL
 * WITH OPEN INVOICES (#11861), on the real page, in the real locales.
 *
 * When staff extend a trial for a project whose trial has ended, invoices
 * raised before the extension stay open and Stripe keeps retrying them. The
 * Subscription page notice says already-raised invoices are not waived and
 * links to Invoices, and the Extend Trial dialog loads the project's open
 * invoices live, shows them with a direct link to Invoices, and offers an
 * explicit opt-in switch (off by default) to void them as part of extending
 * the trial.
 */

jest.setTimeout(60000);

const PROJECT_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194165009";
const WAIT: { timeout: number } = { timeout: 20000 };

const mockGetItem: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Utils/ModelAPI",
  () => {
    return {
      __esModule: true,
      default: {
        getItem: (...args: Array<unknown>): unknown => {
          return mockGetItem(...args);
        },
        getList: async (): Promise<unknown> => {
          return { data: [], count: 0, skip: 0, limit: 0 };
        },
        updateById: async (): Promise<unknown> => {
          return {};
        },
        createOrUpdate: async (): Promise<unknown> => {
          return { data: {} };
        },
      },
    };
  },
);

jest.mock("../../../UI/Config", () => {
  const mocked: Record<string, unknown> = {
    ...(jest.requireActual("../../../UI/Config") as Record<string, unknown>),
  };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return true;
    },
  });

  mocked["getAllEnvVars"] = (): Record<string, string> => {
    return {
      SUBSCRIPTION_PLAN_GROWTH:
        "Growth,price_growth_month,price_growth_year,22,20,2,14",
    };
  };

  return mocked;
});

jest.mock("../../../UI/Components/Page/Page", () => {
  const react: typeof React = jest.requireActual("react") as typeof React;

  return {
    __esModule: true,
    default: (props: { children?: React.ReactNode }) => {
      return react.createElement("div", null, props.children);
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Projects/View/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

import ProjectSubscription from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Projects/View/Subscription";
import { InvoiceStatus } from "../../../Models/DatabaseModels/BillingInvoice";
import Project from "../../../Models/DatabaseModels/Project";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { InvoiceBilledFor } from "../../../Types/Billing/AdminProjectInvoice";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import SubscriptionStatus from "../../../Types/Billing/SubscriptionStatus";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import BaseAPI from "../../../UI/Utils/API/API";
import UserUtil from "../../../UI/Utils/User";

const LOCALES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
  "Locales",
);

type Locale = {
  pages: {
    projectSubscription: Record<string, string>;
    projectInvoices: Record<string, string>;
  };
};

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

type SpiedRequest<F extends (...args: Array<never>) => unknown> = SpyInstance<
  (...args: Parameters<F>) => ReturnType<F>
>;

interface Request {
  url: { toString: () => string };
  data?: JSONObject | undefined;
}

let getSpy: SpiedRequest<typeof BaseAPI.get>;
let putSpy: SpiedRequest<typeof BaseAPI.put>;
let storedInvoices: Array<JSONObject> = [];

function onProject(status: SubscriptionStatus): void {
  mockGetItem.mockImplementation(async (): Promise<Project> => {
    const project: Project = new Project();
    project._id = PROJECT_ID;
    project.name = "Acme Production";
    project.paymentProviderPlanId = "price_growth_month";
    project.planName = PlanType.Growth;
    project.trialEndsAt = OneUptimeDate.getSomeDaysAfter(30);
    project.paymentProviderSubscriptionStatus = status;
    project.paymentProviderMeteredSubscriptionStatus = status;
    return project;
  });
}

function openInvoice(overrides?: Partial<JSONObject>): JSONObject {
  return {
    id: "in_open_plan",
    invoiceNumber: "ACME-0011",
    invoiceDate: "2026-11-13T20:31:00.000Z",
    amount: 2200,
    currencyCode: "usd",
    status: InvoiceStatus.Open,
    billedFor: InvoiceBilledFor.Plan,
    ...overrides,
  };
}

function lastPutRequest(): Request {
  const calls: Array<Array<Request>> = putSpy.mock.calls as unknown as Array<
    Array<Request>
  >;
  return calls[calls.length - 1]![0]!;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function renderPage(locale: string = "en"): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <ProjectSubscription />
    </I18nextProvider>,
  );

  await flush();

  await waitFor(() => {
    expect(mockGetItem).toHaveBeenCalled();
    const card: HTMLElement | null = document.querySelector(
      "#model-detail-project-subscription",
    );
    expect(card).not.toBeNull();
    expect(within(card!).getByText(PlanType.Growth)).toBeInTheDocument();
  }, WAIT);
}

async function openExtendTrial(
  buttonName: string = "Extend Trial",
): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole("button", { name: buttonName }));
  await flush();

  return await screen.findByRole("dialog", {}, WAIT);
}

async function submitDialog(dialog: HTMLElement): Promise<void> {
  fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
  await flush();
}

describe("Admin > Project > Subscription > Extend Trial open invoices", () => {
  beforeEach(() => {
    window.history.pushState(
      {},
      "",
      `/admin/projects/${PROJECT_ID}/subscription`,
    );
    mockGetItem.mockReset();
    getJestSpyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);

    storedInvoices = [];
    onProject(SubscriptionStatus.PastDue);

    getSpy = jest.spyOn(BaseAPI, "get");
    getSpy.mockImplementation((async (
      request: Request,
    ): Promise<HTTPResponse<JSONObject>> => {
      if (request.url.toString().includes("/admin-invoices")) {
        return new HTTPResponse<JSONObject>(
          200,
          { invoices: storedInvoices },
          {},
        );
      }

      return new HTTPResponse<JSONObject>(200, {}, {});
    }) as unknown as typeof BaseAPI.get);

    putSpy = jest.spyOn(BaseAPI, "put");
    putSpy.mockImplementation((async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(
        200,
        { voidedInvoiceIds: [], failedToVoidInvoices: [] },
        {},
      );
    }) as unknown as typeof BaseAPI.put);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("the not-currently-trialing notice says already-raised invoices are not waived and links to Invoices", async () => {
    await renderPage();

    expect(
      await screen.findByText(
        "Invoices already raised are not waived automatically.",
        {},
        WAIT,
      ),
    ).toBeInTheDocument();

    const invoicesLink: HTMLElement = screen.getByTestId(
      "not-trialing-invoices-link",
    );

    expect(invoicesLink).toHaveAttribute(
      "href",
      `/admin/projects/${PROJECT_ID}/invoices`,
    );
    expect(invoicesLink).toHaveTextContent("View Invoices");
    // Does not call admin-invoices just by visiting the Subscription page.
    expect(getSpy).not.toHaveBeenCalled();
  });

  test("with 0 open invoices (only paid/void/uncollectible), the dialog stays clean and sends voidOpenInvoices: false", async () => {
    storedInvoices = [
      openInvoice({ id: "in_paid", status: InvoiceStatus.Paid }),
      openInvoice({ id: "in_void", status: InvoiceStatus.Void }),
      openInvoice({ id: "in_draft", status: InvoiceStatus.Draft }),
      openInvoice({
        id: "in_uncollectible",
        status: InvoiceStatus.Uncollectible,
      }),
    ];

    await renderPage();

    const dialog: HTMLElement = await openExtendTrial();

    await waitFor(() => {
      expect(getSpy).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(
      within(dialog).queryByTestId("extend-trial-open-invoices-panel"),
    ).not.toBeInTheDocument();
    expect(
      within(dialog).queryByTestId("extend-trial-void-open-invoices-toggle"),
    ).not.toBeInTheDocument();

    await submitDialog(dialog);

    await waitFor(() => {
      expect(putSpy).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(lastPutRequest().url.toString()).toContain(
      `/project/${PROJECT_ID}/extend-trial`,
    );
    expect(
      (lastPutRequest().data!["data"] as JSONObject)["voidOpenInvoices"],
    ).toBe(false);
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }, WAIT);
  });

  test("with 1 open invoice, lists it with link to Invoices and toggle off by default; leaving toggle off sends voidOpenInvoices: false", async () => {
    storedInvoices = [openInvoice()];

    await renderPage();

    const dialog: HTMLElement = await openExtendTrial();

    const panel: HTMLElement = await within(dialog).findByTestId(
      "extend-trial-open-invoices-panel",
      {},
      WAIT,
    );

    expect(
      within(panel).getByTestId("extend-trial-open-invoices-heading"),
    ).toHaveTextContent("1 open invoice (22.00 USD)");
    expect(within(panel).getByText("ACME-0011")).toBeInTheDocument();
    expect(within(panel).getByText("22.00 USD")).toBeInTheDocument();
    expect(within(panel).getByText("Plan")).toBeInTheDocument();
    expect(
      within(panel).getByTestId("extend-trial-invoices-link"),
    ).toHaveAttribute("href", `/admin/projects/${PROJECT_ID}/invoices`);

    const toggle: HTMLElement = within(panel).getByTestId(
      "extend-trial-void-open-invoices-toggle",
    );

    expect(toggle).toHaveAttribute("aria-checked", "false");

    await submitDialog(dialog);

    await waitFor(() => {
      expect(putSpy).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(
      (lastPutRequest().data!["data"] as JSONObject)["voidOpenInvoices"],
    ).toBe(false);
    expect(
      await screen.findByText(
        /The payment provider has been updated\./,
        {},
        WAIT,
      ),
    ).toBeInTheDocument();
  });

  test("toggling void open invoices ON sends voidOpenInvoices: true and confirms voided count", async () => {
    storedInvoices = [openInvoice()];
    putSpy.mockImplementation((async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(
        200,
        {
          voidedInvoiceIds: ["in_open_plan"],
          failedToVoidInvoices: [],
        },
        {},
      );
    }) as unknown as typeof BaseAPI.put);

    await renderPage();

    const dialog: HTMLElement = await openExtendTrial();
    const toggle: HTMLElement = await within(dialog).findByTestId(
      "extend-trial-void-open-invoices-toggle",
      {},
      WAIT,
    );

    fireEvent.click(toggle);
    await flush();

    expect(toggle).toHaveAttribute("aria-checked", "true");

    await submitDialog(dialog);

    await waitFor(() => {
      expect(putSpy).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(
      (lastPutRequest().data!["data"] as JSONObject)["voidOpenInvoices"],
    ).toBe(true);
    expect(
      await screen.findByText(/and 1 open invoice was voided\./, {}, WAIT),
    ).toBeInTheDocument();
  });

  test("caps the inline open invoices list at 5 rows and sums all open invoices", async () => {
    storedInvoices = Array.from({ length: 7 }, (_item: unknown, i: number) => {
      return openInvoice({
        id: `in_open_${i + 1}`,
        invoiceNumber: `ACME-00${i + 1}`,
        amount: 1000,
      });
    });

    putSpy.mockImplementation((async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(
        200,
        {
          voidedInvoiceIds: storedInvoices.map((inv: JSONObject) => {
            return inv["id"] as string;
          }),
          failedToVoidInvoices: [],
        },
        {},
      );
    }) as unknown as typeof BaseAPI.put);

    await renderPage();

    const dialog: HTMLElement = await openExtendTrial();
    const panel: HTMLElement = await within(dialog).findByTestId(
      "extend-trial-open-invoices-panel",
      {},
      WAIT,
    );

    expect(
      within(panel).getByTestId("extend-trial-open-invoices-heading"),
    ).toHaveTextContent("7 open invoices (70.00 USD)");
    expect(
      within(panel).getByTestId("extend-trial-open-invoice-row-in_open_1"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByTestId("extend-trial-open-invoice-row-in_open_5"),
    ).toBeInTheDocument();
    expect(
      within(panel).queryByTestId("extend-trial-open-invoice-row-in_open_6"),
    ).not.toBeInTheDocument();
    expect(
      within(panel).getByTestId("extend-trial-open-invoices-more"),
    ).toHaveTextContent("+2 more on the Invoices page");

    fireEvent.click(
      within(panel).getByTestId("extend-trial-void-open-invoices-toggle"),
    );
    await flush();

    await submitDialog(dialog);

    expect(
      await screen.findByText(/and 7 open invoices were voided\./, {}, WAIT),
    ).toBeInTheDocument();
  });

  test("shows an amber warning with failed invoice names and Invoices link on partial void failure", async () => {
    storedInvoices = [
      openInvoice({ id: "in_open_1", invoiceNumber: "ACME-0011" }),
      openInvoice({ id: "in_open_2", invoiceNumber: "ACME-0012" }),
    ];

    putSpy.mockImplementation((async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(
        200,
        {
          voidedInvoiceIds: ["in_open_1"],
          failedToVoidInvoices: [
            {
              invoiceId: "in_open_2",
              invoiceNumber: "ACME-0012",
              error: "Rate limited",
            },
          ],
        },
        {},
      );
    }) as unknown as typeof BaseAPI.put);

    await renderPage();

    const dialog: HTMLElement = await openExtendTrial();
    const toggle: HTMLElement = await within(dialog).findByTestId(
      "extend-trial-void-open-invoices-toggle",
      {},
      WAIT,
    );

    fireEvent.click(toggle);
    await flush();
    await submitDialog(dialog);

    const warning: HTMLElement = await screen.findByTestId(
      "extend-trial-warning",
      {},
      WAIT,
    );

    expect(warning).toHaveTextContent(/Some open invoices were voided \(1\)/);
    expect(warning).toHaveTextContent(/ACME-0012/);
    expect(
      within(warning).getByTestId("extend-trial-warning-invoices-link"),
    ).toHaveAttribute("href", `/admin/projects/${PROJECT_ID}/invoices`);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  test("shows an amber warning with Invoices link when voidOpenInvoicesError is returned", async () => {
    storedInvoices = [openInvoice()];

    putSpy.mockImplementation((async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(
        200,
        {
          voidedInvoiceIds: [],
          failedToVoidInvoices: [],
          voidOpenInvoicesError: "Stripe timed out",
        },
        {},
      );
    }) as unknown as typeof BaseAPI.put);

    await renderPage();

    const dialog: HTMLElement = await openExtendTrial();

    fireEvent.click(
      await within(dialog).findByTestId(
        "extend-trial-void-open-invoices-toggle",
        {},
        WAIT,
      ),
    );
    await flush();
    await submitDialog(dialog);

    const warning: HTMLElement = await screen.findByTestId(
      "extend-trial-warning",
      {},
      WAIT,
    );

    expect(warning).toHaveTextContent(
      /open invoices could not be voided automatically/,
    );
    expect(
      within(warning).getByTestId("extend-trial-warning-invoices-link"),
    ).toHaveAttribute("href", `/admin/projects/${PROJECT_ID}/invoices`);
  });

  test("when reading open invoices fails, still warns about existing invoices, links to Invoices, and allows extending", async () => {
    getSpy.mockImplementation((async (): Promise<HTTPErrorResponse> => {
      return new HTTPErrorResponse(500, { message: "Provider offline" }, {});
    }) as unknown as typeof BaseAPI.get);

    await renderPage();

    const dialog: HTMLElement = await openExtendTrial();
    const fallbackNotice: HTMLElement = await within(dialog).findByTestId(
      "extend-trial-open-invoices-error",
      {},
      WAIT,
    );

    expect(fallbackNotice).toHaveTextContent(
      /Extending the trial does not waive invoices already raised/,
    );
    expect(
      within(fallbackNotice).getByTestId("extend-trial-invoices-link"),
    ).toHaveAttribute("href", `/admin/projects/${PROJECT_ID}/invoices`);
    // No blind toggle when invoices could not be inspected.
    expect(
      within(dialog).queryByTestId("extend-trial-void-open-invoices-toggle"),
    ).not.toBeInTheDocument();

    await submitDialog(dialog);

    await waitFor(() => {
      expect(putSpy).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(
      (lastPutRequest().data!["data"] as JSONObject)["voidOpenInvoices"],
    ).toBe(false);
  });

  test("German locale renders open invoices warning, toggle and link in German", async () => {
    storedInvoices = [openInvoice()];

    await renderPage("de");

    const de: Locale = readLocale("de");
    const dialog: HTMLElement = await openExtendTrial(
      de.pages.projectSubscription["extendTitle"]!,
    );

    const panel: HTMLElement = await within(dialog).findByTestId(
      "extend-trial-open-invoices-panel",
      {},
      WAIT,
    );

    expect(
      within(panel).getByTestId("extend-trial-open-invoices-heading"),
    ).toHaveTextContent("1 offene Rechnung (22.00 USD)");
    expect(
      within(panel).getByText(
        de.pages.projectSubscription["voidOpenInvoiceToggleTitleOne"]!,
      ),
    ).toBeInTheDocument();
    expect(
      within(panel).getByTestId("extend-trial-invoices-link"),
    ).toHaveTextContent(de.pages.projectSubscription["viewInvoicesLink"]!);
  });
});
