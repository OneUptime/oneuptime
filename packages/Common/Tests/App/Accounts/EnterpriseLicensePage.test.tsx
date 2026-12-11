import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Mock } from "jest-mock";
import React from "react";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import Clipboard from "../../../UI/Utils/Clipboard";
import downloadFile from "../../../UI/Utils/DownloadFile";
import SensitiveUrlToken from "../../../UI/Utils/SensitiveUrlToken";
import i18n from "../../../../App/FeatureSet/Accounts/src/Utils/i18n";
import {
  ENTERPRISE_LICENSE_PAGE_DETAILS_API_URL,
  ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL,
  ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL,
  ENTERPRISE_LICENSE_PAGE_REQUEST_LINK_API_URL,
} from "../../../../App/FeatureSet/Accounts/src/Utils/ApiPaths";
import {
  LICENSE_KEY_FILE_NAME,
  LICENSE_TOKEN_FILE_NAME,
} from "../../../../App/FeatureSet/Accounts/src/Utils/EnterpriseLicensePage";
import EnterpriseLicensePage, {
  ENTERPRISE_LICENSE_PAGE_TEST_ID,
  LINK_DID_NOT_WORK_TEST_ID,
  LINK_NOTE_TEST_ID,
  LINK_SENT_TEST_ID,
  LOAD_FAILED_TEST_ID,
  REQUEST_LINK_FORM_TEST_ID,
} from "../../../../App/FeatureSet/Accounts/src/Pages/EnterpriseLicense";

jest.mock("../../../UI/Utils/DownloadFile", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

// Whether the server asks for a captcha, as Common/UI/Config reads it.
let captchaEnabledForTest: boolean = false;

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "CAPTCHA_ENABLED", {
    get: (): boolean => {
      return captchaEnabledForTest;
    },
  });

  Object.defineProperty(mocked, "CAPTCHA_SITE_KEY", {
    get: (): string => {
      return captchaEnabledForTest ? "site-key" : "";
    },
  });

  return mocked;
});

// The captcha widget, as a button that hands the page an answer.
jest.mock("../../../UI/Components/Captcha/Captcha", () => {
  return {
    __esModule: true,
    default: (props: { onTokenChange?: (token: string) => void }) => {
      const react: typeof React = jest.requireActual("react") as typeof React;

      return react.createElement(
        "button",
        {
          type: "button",
          "data-testid": "captcha",
          onClick: () => {
            props.onTokenChange?.("captcha-token");
          },
        },
        "I am not a robot",
      );
    },
  };
});

/*
 * THE ENTERPRISE LICENSE PAGE (#13779): where a license's contact, from the
 * link in their email, sees the license, copies or downloads its key,
 * learns how to apply it and makes an offline license token - and where,
 * without a working link, they ask for a new one.
 *
 * What it sends: the link's token in the body of each call, never in an
 * address; the key only when asked for, each time saying what for.
 */

const TOKEN: string = "ab".repeat(32);
const NOW: Date = new Date("2026-09-02T12:00:00.000Z");
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const LICENSE_KEY: string = "acme-license-key-0123456789";
const INSTANCE_ID: string = "3f2b6c1e-8d4a-4b7e-9c0f-1a2b3c4d5e6f";

type Answer = () => Promise<HTTPResponse<JSONObject>>;

const ok: (body: JSONObject) => Answer = (body: JSONObject): Answer => {
  return async (): Promise<HTTPResponse<JSONObject>> => {
    return new HTTPResponse<JSONObject>(200, body, {});
  };
};

const refused: (statusCode: number, message: string) => Answer = (
  statusCode: number,
  message: string,
): Answer => {
  return async (): Promise<HTTPResponse<JSONObject>> => {
    return new HTTPErrorResponse(statusCode, { message }, {});
  };
};

const detailsOf: (overrides?: JSONObject) => JSONObject = (
  overrides: JSONObject = {},
): JSONObject => {
  return {
    companyName: "Acme Inc",
    maskedLicenseKey: "acme••••6789",
    expiresAt: new Date(NOW.getTime() + 200 * DAY_IN_MS).toISOString(),
    graceEndsAt: new Date(NOW.getTime() + 230 * DAY_IN_MS).toISOString(),
    isEvaluation: false,
    canBeWhiteLabelled: false,
    userLimit: 100,
    userCount: 12,
    installations: [
      {
        host: "oneuptime.acme.com",
        version: "14.2.0",
        userCount: 12,
        lastReportedAt: new Date(NOW.getTime() - DAY_IN_MS).toISOString(),
      },
    ] as unknown as JSONObject,
    canIssueOfflineTokens: true,
    offlineInstallations: [] as unknown as JSONObject,
    offlineInstallationsLeft: 10,
    viewerEmail: "it@acme.com",
    linkExpiresAt: new Date(NOW.getTime() + 14 * DAY_IN_MS).toISOString(),
    ...overrides,
  };
};

interface Posted {
  url: string;
  data: JSONObject;
}

let posted: Array<Posted> = [];
let stashedToken: string = "";
let answers: {
  details: Answer;
  licenseKey: Answer;
  offlineToken: Answer;
  requestLink: Answer;
};
let copied: Array<string> = [];
let copyWorks: boolean = true;

const sentTo: (url: { toString: () => string }) => Array<JSONObject> = (url: {
  toString: () => string;
}): Array<JSONObject> => {
  return posted
    .filter((request: Posted): boolean => {
      return request.url === url.toString();
    })
    .map((request: Posted): JSONObject => {
      return request.data;
    });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    for (let tick: number = 0; tick < 20; tick++) {
      await Promise.resolve();
    }
  });
};

const openPage: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    render(<EnterpriseLicensePage />);
  });
  await settle();
};

const click: (element: HTMLElement) => Promise<void> = async (
  element: HTMLElement,
): Promise<void> => {
  await act(async () => {
    fireEvent.click(element);
  });
  await settle();
};

const type: (testId: string, value: string) => Promise<void> = async (
  testId: string,
  value: string,
): Promise<void> => {
  await act(async () => {
    fireEvent.change(screen.getByTestId(testId), { target: { value } });
  });
};

const say: (key: string, values?: Record<string, unknown>) => string = (
  key: string,
  values?: Record<string, unknown>,
): string => {
  return i18n.t(`enterpriseLicense.${key}`, values || {});
};

beforeEach(() => {
  captchaEnabledForTest = false;
  posted = [];
  copied = [];
  copyWorks = true;
  stashedToken = TOKEN;
  answers = {
    details: ok(detailsOf()),
    licenseKey: ok({ licenseKey: LICENSE_KEY }),
    offlineToken: ok({
      token: "eyJhbGciOiJFZERTQSJ9.eyJpbnN0YW5jZUlkIjoiM2YyYiJ9.c2ln",
      instanceId: INSTANCE_ID,
      expiresAt: new Date(NOW.getTime() + 200 * DAY_IN_MS).toISOString(),
    }),
    requestLink: ok({}),
  };

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  jest.spyOn(SensitiveUrlToken, "read").mockImplementation((): string => {
    return stashedToken;
  });
  jest.spyOn(SensitiveUrlToken, "clear").mockImplementation((): void => {
    stashedToken = "";
  });
  jest
    .spyOn(Clipboard, "copyToClipboard")
    .mockImplementation(async (text: string): Promise<boolean> => {
      copied.push(text);
      return copyWorks;
    });
  jest
    .spyOn(API, "post")
    .mockImplementation(
      async (
        options: Parameters<typeof API.post>[0],
      ): Promise<HTTPResponse<JSONObject>> => {
        const url: string = options.url.toString();
        posted.push({ url, data: options.data as JSONObject });

        if (url === ENTERPRISE_LICENSE_PAGE_DETAILS_API_URL.toString()) {
          return answers.details();
        }

        if (url === ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL.toString()) {
          return answers.licenseKey();
        }

        if (url === ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL.toString()) {
          return answers.offlineToken();
        }

        if (url === ENTERPRISE_LICENSE_PAGE_REQUEST_LINK_API_URL.toString()) {
          return answers.requestLink();
        }

        throw new Error(`Unexpected request to ${url}`);
      },
    ) as unknown as Mock<typeof API.post>;
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  (downloadFile as unknown as Mock<typeof downloadFile>).mockClear();

  if (i18n.language !== "en") {
    await i18n.changeLanguage("en");
  }
});

describe("opened from the link in the email", () => {
  test("reads the license with the link's token, in the body of the request", async () => {
    await openPage();

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_DETAILS_API_URL)).toEqual([
      { token: TOKEN },
    ]);

    for (const request of posted) {
      expect(request.url).not.toContain(TOKEN);
    }
  });

  test("shows the license: company, standing, expiry, users and installations", async () => {
    await openPage();

    expect(screen.getByTestId(ENTERPRISE_LICENSE_PAGE_TEST_ID)).toBeInTheDocument();
    expect(screen.getByText(say("title"))).toBeInTheDocument();
    expect(screen.getByTestId("enterprise-license-company")).toHaveTextContent(
      "Acme Inc",
    );
    expect(screen.getByText(say("active"))).toBeInTheDocument();
    // Its date is said once, under Valid until: an active license needs nothing done.
    expect(
      screen.queryByTestId("enterprise-license-standing"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("enterprise-license-users")).toHaveTextContent(
      "12 of 100 in use",
    );
    expect(
      screen.getByTestId("enterprise-license-installation"),
    ).toHaveTextContent("oneuptime.acme.com");
    expect(screen.getByTestId("enterprise-license-key")).toHaveTextContent(
      "acme••••6789",
    );
    expect(document.body.textContent).not.toContain(LICENSE_KEY);
  });

  test("says whose link it is and that it is not to be forwarded", async () => {
    await openPage();

    const note: HTMLElement = screen.getByTestId(LINK_NOTE_TEST_ID);

    expect(note).toHaveTextContent("it@acme.com");
    expect(note).toHaveTextContent("Please don't forward it");
  });

  test.each([
    [
      "expiring soon",
      { expiresAt: new Date(NOW.getTime() + 10 * DAY_IN_MS).toISOString() },
      "Expires in 10 days",
      "Renew it before then to keep enterprise features running.",
    ],
    [
      "in its grace period",
      {
        expiresAt: new Date(NOW.getTime() - 2 * DAY_IN_MS).toISOString(),
        graceEndsAt: new Date(NOW.getTime() + 28 * DAY_IN_MS).toISOString(),
      },
      "Grace Period",
      "Enterprise features keep working until",
    ],
    [
      "expired",
      {
        expiresAt: new Date(NOW.getTime() - 40 * DAY_IN_MS).toISOString(),
        graceEndsAt: new Date(NOW.getTime() - 10 * DAY_IN_MS).toISOString(),
      },
      "Expired",
      "Enterprise features are off on your installations until it is renewed. Monitoring keeps working.",
    ],
  ])(
    "a license %s says so first",
    async (
      _label: string,
      overrides: JSONObject,
      pill: string,
      sentence: string,
    ) => {
      answers.details = ok(detailsOf(overrides));

      await openPage();

      expect(screen.getByText(pill)).toBeInTheDocument();
      expect(
        screen.getByTestId("enterprise-license-standing"),
      ).toHaveTextContent(sentence);
    },
  );

  test("an evaluation license says it is for evaluation", async () => {
    answers.details = ok(detailsOf({ isEvaluation: true }));

    await openPage();

    expect(
      screen.getByTestId("enterprise-license-evaluation"),
    ).toBeInTheDocument();
  });

  test("more users than the license allows says what to do", async () => {
    answers.details = ok(detailsOf({ userCount: 130 }));

    await openPage();

    expect(
      screen.getByTestId("enterprise-license-over-limit"),
    ).toBeInTheDocument();
  });
});

describe("the license key", () => {
  test("is asked for only when shown, saying what for, and shown in place of the masked one", async () => {
    await openPage();

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL)).toEqual([]);

    await click(screen.getByTestId("enterprise-license-key-show"));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL)).toEqual([
      { token: TOKEN, action: "show" },
    ]);
    expect(screen.getByTestId("enterprise-license-key")).toHaveTextContent(
      LICENSE_KEY,
    );

    await click(screen.getByTestId("enterprise-license-key-show"));

    expect(screen.getByTestId("enterprise-license-key")).not.toHaveTextContent(
      LICENSE_KEY,
    );
  });

  test("copies, and asks the server once", async () => {
    await openPage();

    await click(screen.getByTestId("enterprise-license-key-copy"));

    expect(copied).toEqual([LICENSE_KEY]);
    expect(sentTo(ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL)).toEqual([
      { token: TOKEN, action: "copy" },
    ]);

    await click(screen.getByTestId("enterprise-license-key-copy"));

    expect(copied).toEqual([LICENSE_KEY, LICENSE_KEY]);
    expect(sentTo(ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL)).toHaveLength(
      1,
    );
  });

  test("a copy the browser refuses shows the key, to be copied by hand", async () => {
    copyWorks = false;

    await openPage();
    await click(screen.getByTestId("enterprise-license-key-copy"));

    expect(screen.getByTestId("enterprise-license-key")).toHaveTextContent(
      LICENSE_KEY,
    );
  });

  test("downloads as a text file", async () => {
    await openPage();
    await click(screen.getByTestId("enterprise-license-key-download"));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL)).toEqual([
      { token: TOKEN, action: "download" },
    ]);
    expect(downloadFile).toHaveBeenCalledWith({
      content: `${LICENSE_KEY}\n`,
      filename: LICENSE_KEY_FILE_NAME,
    });
  });

  test("one the server will not give says why, and shows nothing", async () => {
    answers.licenseKey = refused(
      429,
      "Too many license requests from this address. Please try again later.",
    );

    await openPage();
    await click(screen.getByTestId("enterprise-license-key-show"));

    expect(screen.getByTestId("enterprise-license-key-error")).toHaveTextContent(
      "Too many license requests",
    );
    expect(document.body.textContent).not.toContain(LICENSE_KEY);
  });
});

describe("applying the license", () => {
  test("gives the real settings for Docker Compose and Kubernetes", async () => {
    await openPage();

    expect(
      screen.getByTestId("enterprise-license-compose-image"),
    ).toHaveTextContent("APP_TAG=enterprise-release");

    await click(screen.getByTestId("tab-Kubernetes"));

    expect(
      screen.getByTestId("enterprise-license-helm-image"),
    ).toHaveTextContent("type: enterprise-edition");
  });

  test("makes an offline license token for an installation, and offers it as the file the docs name", async () => {
    await openPage();
    await click(screen.getByTestId(`tab-${say("offline")}`));
    await type("enterprise-license-instance-id", INSTANCE_ID.toUpperCase());
    await click(screen.getByRole("button", { name: say("createToken") }));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL)).toEqual([
      { token: TOKEN, instanceId: INSTANCE_ID },
    ]);
    expect(
      screen.getByTestId("enterprise-license-offline-token"),
    ).toHaveTextContent(INSTANCE_ID);

    await click(
      screen.getByTestId("enterprise-license-offline-token-download"),
    );

    expect(downloadFile).toHaveBeenCalledWith(
      expect.objectContaining({ filename: LICENSE_TOKEN_FILE_NAME }),
    );
    // The page reads the license again: the installation is now listed.
    expect(sentTo(ENTERPRISE_LICENSE_PAGE_DETAILS_API_URL)).toHaveLength(2);
  });

  test("an instance ID that is not one is refused before anything is sent", async () => {
    await openPage();
    await click(screen.getByTestId(`tab-${say("offline")}`));
    await type("enterprise-license-instance-id", "my-server");
    await click(screen.getByRole("button", { name: say("createToken") }));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL)).toEqual([]);
    expect(
      screen.getByText(say("instanceIdNotValid")),
    ).toBeInTheDocument();
  });

  test("past the installations it may make tokens for, says whom to write to - and still makes one for an installation that has one", async () => {
    answers.details = ok(
      detailsOf({
        offlineInstallationsLeft: 0,
        offlineInstallations: [
          {
            instanceId: INSTANCE_ID,
            lastIssuedAt: NOW.toISOString(),
          },
        ] as unknown as JSONObject,
      }),
    );

    await openPage();
    await click(screen.getByTestId(`tab-${say("offline")}`));

    expect(
      screen.getByTestId("enterprise-license-offline-token-limit"),
    ).toHaveTextContent("sales@oneuptime.com");

    await type(
      "enterprise-license-instance-id",
      "00000000-0000-4000-8000-000000000001",
    );
    await click(screen.getByRole("button", { name: say("createToken") }));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL)).toEqual([]);

    await type("enterprise-license-instance-id", INSTANCE_ID);
    await click(screen.getByRole("button", { name: say("createToken") }));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_OFFLINE_TOKEN_API_URL)).toHaveLength(
      1,
    );
  });

  test("when tokens cannot be made here, says whom to write to instead", async () => {
    answers.details = ok(detailsOf({ canIssueOfflineTokens: false }));

    await openPage();
    await click(screen.getByTestId(`tab-${say("offline")}`));

    expect(
      screen.getByTestId("enterprise-license-offline-token-unavailable"),
    ).toHaveTextContent("sales@oneuptime.com");
    expect(
      screen.queryByTestId("enterprise-license-instance-id"),
    ).not.toBeInTheDocument();
  });
});

describe("without a link that works", () => {
  test("a link that opens nothing says so, and asks for an email address", async () => {
    answers.details = refused(404, "This link has expired or no longer works.");

    await openPage();

    expect(screen.getByTestId(LINK_DID_NOT_WORK_TEST_ID)).toHaveTextContent(
      say("linkDidNotWork"),
    );
    expect(screen.getByTestId(REQUEST_LINK_FORM_TEST_ID)).toBeInTheDocument();
  });

  test("with no link at all, asks for an email address and sends nothing", async () => {
    stashedToken = "";

    await openPage();

    expect(posted).toEqual([]);
    expect(screen.getByTestId(REQUEST_LINK_FORM_TEST_ID)).toBeInTheDocument();
    expect(
      screen.queryByTestId(LINK_DID_NOT_WORK_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("a stashed value that is not a link's token is not sent anywhere", async () => {
    stashedToken = "../../etc/passwd";

    await openPage();

    expect(posted).toEqual([]);
  });

  test("asking for a link says to check the inbox, whatever the address", async () => {
    stashedToken = "";

    await openPage();
    await type("email", "it@acme.com");
    await click(screen.getByRole("button", { name: say("requestLinkButton") }));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_REQUEST_LINK_API_URL)).toEqual([
      { email: "it@acme.com" },
    ]);

    const sent: HTMLElement = screen.getByTestId(LINK_SENT_TEST_ID);

    expect(sent).toHaveTextContent(say("linkSentTitle"));
    expect(sent).toHaveTextContent("it@acme.com");
    expect(sent).toHaveTextContent("14 days");

    await click(screen.getByTestId("enterprise-license-send-another"));

    expect(screen.getByTestId(REQUEST_LINK_FORM_TEST_ID)).toBeInTheDocument();
  });

  test("where the server asks for a captcha, the request carries its answer, and waits for it", async () => {
    captchaEnabledForTest = true;
    stashedToken = "";

    await openPage();
    await type("email", "it@acme.com");
    await click(screen.getByRole("button", { name: say("requestLinkButton") }));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_REQUEST_LINK_API_URL)).toEqual([]);
    expect(screen.queryByTestId(LINK_SENT_TEST_ID)).not.toBeInTheDocument();

    await click(screen.getByTestId("captcha"));
    await click(screen.getByRole("button", { name: say("requestLinkButton") }));

    expect(sentTo(ENTERPRISE_LICENSE_PAGE_REQUEST_LINK_API_URL)).toEqual([
      { email: "it@acme.com", captchaToken: "captcha-token" },
    ]);
    expect(screen.getByTestId(LINK_SENT_TEST_ID)).toHaveTextContent(
      "it@acme.com",
    );
  });

  test("too many links asked for: says so, and when to try again", async () => {
    stashedToken = "";
    answers.requestLink = refused(
      429,
      "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later.",
    );

    await openPage();
    await type("email", "it@acme.com");
    await click(screen.getByRole("button", { name: say("requestLinkButton") }));

    expect(screen.queryByTestId(LINK_SENT_TEST_ID)).not.toBeInTheDocument();
    expect(document.body.textContent).toContain(
      "Please use the link in the latest email",
    );
  });

  test("Get a New Link forgets this tab's link and asks for an address", async () => {
    await openPage();
    await click(screen.getByTestId("enterprise-license-new-link"));

    expect(SensitiveUrlToken.clear).toHaveBeenCalled();
    expect(screen.getByTestId(REQUEST_LINK_FORM_TEST_ID)).toBeInTheDocument();
    expect(
      screen.queryByTestId(ENTERPRISE_LICENSE_PAGE_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("a license that cannot be loaded offers to try again", async () => {
    answers.details = refused(500, "Something went wrong.");

    await openPage();

    expect(screen.getByTestId(LOAD_FAILED_TEST_ID)).toHaveTextContent(
      say("couldNotLoad"),
    );

    answers.details = ok(detailsOf());
    await click(screen.getByTestId("enterprise-license-try-again"));

    expect(
      screen.getByTestId(ENTERPRISE_LICENSE_PAGE_TEST_ID),
    ).toBeInTheDocument();
  });

  test("an answer that is not a license's details is not shown as one", async () => {
    answers.details = ok({ companyName: "Acme Inc" });

    await openPage();

    expect(screen.getByTestId(LOAD_FAILED_TEST_ID)).toHaveTextContent(
      say("couldNotBeRead"),
    );
  });
});

describe("in the reader's language", () => {
  test("German: the page and its server refusals", async () => {
    await act(async () => {
      await i18n.changeLanguage("de");
    });
    stashedToken = "";
    answers.requestLink = refused(
      429,
      "Too many license page links asked for from your network. Please wait a few minutes and try again.",
    );

    await openPage();

    expect(screen.getByText("Ihre Enterprise-Lizenz")).toBeInTheDocument();

    await type("email", "it@acme.com");
    await click(screen.getByRole("button", { name: say("requestLinkButton") }));

    const translated: string = i18n.t(
      "Too many license page links asked for from your network. Please wait a few minutes and try again.",
      { keySeparator: false, nsSeparator: false },
    );

    expect(translated).not.toContain("Too many");
    expect(document.body.textContent).toContain(translated);
  });
});
