/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import i18next from "i18next";
import React from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";

jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageApi",
  () => {
    return {
      __esModule: true,
      default: {
        preview: () => {
          return new Promise(() => {});
        },
        send: () => {
          return new Promise(() => {});
        },
        getResult: () => {
          return new Promise(() => {});
        },
      },
    };
  },
);

import WhoWasToldCard from "../../../../App/FeatureSet/Dashboard/src/Components/WhoWasTold/WhoWasToldCard";
import WhoWasToldApi from "../../../../App/FeatureSet/Dashboard/src/Components/WhoWasTold/WhoWasToldApi";
import { getNotificationReason } from "../../../../App/FeatureSet/Dashboard/src/Components/WhoWasTold/WhoWasToldWords";
import {
  DELIVERY_REASON_LINK_TEST_ID,
  DeliveryReason,
  TWILIO_ERROR_CODE_LINK_TEXT,
  getDeliveryReason,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/DeliveryReason";
import { TWILIO_ERROR_CODE_LINK_TITLE } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/SmsErrorCodeWords";
import {
  LOG_CALL_OUTCOME_SENTENCES,
  LOG_PAGE_LINE_SENTENCES,
  LOG_PROVIDER_STATUS_SENTENCES,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import {
  TEST_PAGE_LINE_TEST_ID,
  TestPageResultView,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/TestPageResult";
import {
  TWILIO_ERROR_CODE_ACTIONS,
  TWILIO_ERROR_CODE_MEANINGS,
} from "../../../Types/CallAndSMS/TwilioErrorCode";
import NotificationLogKind from "../../../Types/Notification/NotificationLogKind";
import {
  WhoWasToldLogKind,
  WhoWasToldLogRow,
  WhoWasToldNotification,
  WhoWasToldResult,
  buildWhoWasTold,
} from "../../../Types/Notification/WhoWasTold";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  CallOutcomeLine,
  getCallOutcomeMessage,
  getCallAnsweredAndLastedMessage,
  getProviderDeliveryStatusMessage,
  CALL_RANG_OUT_MESSAGE,
} from "../../../Types/OnCallDutyPolicy/OnCallSentLine";
import {
  OnCallTestPageDelivery,
  OnCallTestPageDeliveryStatus,
  OnCallTestPageKind,
  OnCallTestPageRecordKind,
  OnCallTestPageResult,
  OnCallTestPageStatus,
  OnCallTestPageStepStatus,
} from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import CallStatus from "../../../Types/Call/CallStatus";
import SmsStatus from "../../../Types/SmsStatus";
import WhatsAppStatus from "../../../Types/WhatsAppStatus";
import ProjectUtil from "../../../UI/Utils/Project";
import { joinSentences } from "../../../UI/Utils/SentenceSeparator";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * WHY A MESSAGE FAILED, IN THE READER'S WORDS (#11524).
 *
 * Who Was Told and a test page's result said why a message failed, or how
 * a call ended, in its log's English as the provider or OneUptime wrote it:
 * "Delivery status: Undelivered. Message ID: SM1342…. Provider error code:
 * 30003." Now each is said in the reader's words: for every Twilio code
 * OneUptime explains, what it means and what to do, the code a link to
 * Twilio's page; any other report as the on-call logs word it; a call's
 * end; never the message's or the call's id. Checked from the Dashboard's
 * own locale files, in English, German, Persian and Japanese.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11524000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "11524000-0000-4000-8000-000000000002",
);
const SMS_SID: string = "SM1342fe1b2c904d1ab04f0fc7a58abca9";
const CALL_SID: string = "CA1342fe1b2c904d1ab04f0fc7a58abca9";
const LANGUAGES: Array<string> = ["en", "de", "fa", "ja"];

// Twilio's English for a number it refused as the SMS was sent.
const TWILIO_INVALID_NUMBER: string =
  "The 'To' number +15005550001 is not a valid phone number.";

// The marks a sentence read from the right sets a value apart with: invisible.
const ISOLATE_MARKS: RegExp = /[\u2066-\u2069]/g;

// What an element reads, its isolate marks left out.
function plainText(element: HTMLElement): string {
  return (element.textContent || "").replace(ISOLATE_MARKS, "");
}

const AT: (minute: number) => string = (minute: number): string => {
  return new Date(Date.UTC(2026, 10, 29, 10, minute, 0)).toISOString();
};

function translatorIn(language: string): Translator {
  const locale: Record<string, string> = readDashboardLocale(language);

  return createTranslator((text: string): string | undefined => {
    return locale[text];
  }, language);
}

// A sentence of the Dashboard's, in `language`: its own wording, or English.
function inLocale(language: string, sentence: string): string {
  return readDashboardLocale(language)[sentence] || sentence;
}

function undelivered(errorCode?: string): string {
  return getProviderDeliveryStatusMessage({
    status: SmsStatus.Undelivered,
    messageId: SMS_SID,
    ...(errorCode ? { errorCode: errorCode } : {}),
  });
}

const RANG_OUT: string = getCallOutcomeMessage({
  callId: CALL_SID,
  sentence: CALL_RANG_OUT_MESSAGE,
});

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      LANGUAGES.map((language: string) => {
        return [language, { translation: readDashboardLocale(language) }];
      }),
    ),
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

let get: SpyInstance<typeof WhoWasToldApi.get>;

beforeEach(async () => {
  await act(async () => {
    await i18next.changeLanguage("en");
  });
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(PROJECT_ID as never);
  get = jest.spyOn(WhoWasToldApi, "get");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function inLanguage(language: string): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });
}

describe.each(LANGUAGES)("in %s, why an SMS failed", (language: string) => {
  const translator: Translator = translatorIn(language);

  test.each(Object.keys(TWILIO_ERROR_CODE_MEANINGS))(
    "Twilio's %s, reported by the carrier: what it means and what to do, the code linked, never the message's id",
    (code: string) => {
      const reason: DeliveryReason | null = getDeliveryReason(translator, {
        statusMessage: undelivered(code),
      });

      expect(reason).toEqual({
        sentences: [
          inLocale(language, TWILIO_ERROR_CODE_MEANINGS[code]!),
          inLocale(language, TWILIO_ERROR_CODE_ACTIONS[code]!),
        ],
        asWritten: null,
        twilioErrorCode: code,
      });
      expect(JSON.stringify(reason)).not.toContain(SMS_SID);
    },
  );

  test.each(Object.keys(TWILIO_ERROR_CODE_MEANINGS))(
    "Twilio's %s, refused as it was sent: the same words from its log's code, never Twilio's English",
    (code: string) => {
      const reason: DeliveryReason | null = getDeliveryReason(translator, {
        statusMessage: TWILIO_INVALID_NUMBER,
        errorCode: code,
      });

      expect(reason!.sentences).toEqual([
        inLocale(language, TWILIO_ERROR_CODE_MEANINGS[code]!),
        inLocale(language, TWILIO_ERROR_CODE_ACTIONS[code]!),
      ]);
      expect(reason!.asWritten).toBeNull();
      expect(reason!.twilioErrorCode).toBe(code);
    },
  );

  test("a Twilio code OneUptime does not explain (63016): what the provider said, the code linked", () => {
    expect(
      getDeliveryReason(translator, { statusMessage: undelivered("63016") }),
    ).toEqual({
      sentences: [
        inLocale(language, LOG_PROVIDER_STATUS_SENTENCES["Undelivered"]!),
      ],
      asWritten: null,
      twilioErrorCode: "63016",
    });

    // Refused as it was sent: Twilio's own words, as written, the code linked.
    expect(
      getDeliveryReason(translator, {
        statusMessage: TWILIO_INVALID_NUMBER,
        errorCode: "63016",
      }),
    ).toEqual({
      sentences: [],
      asWritten: TWILIO_INVALID_NUMBER,
      twilioErrorCode: "63016",
    });
  });

  test("a report with no code: what the provider said, alone", () => {
    expect(
      getDeliveryReason(translator, { statusMessage: undelivered() }),
    ).toEqual({
      sentences: [
        inLocale(language, LOG_PROVIDER_STATUS_SENTENCES["Undelivered"]!),
      ],
      asWritten: null,
      twilioErrorCode: null,
    });
  });

  test("a code that is not Twilio's - the gateway's HTTP status - is said, never linked", () => {
    const reason: DeliveryReason | null = getDeliveryReason(translator, {
      statusMessage: getProviderDeliveryStatusMessage({
        status: SmsStatus.Failed,
        errorCode: "500",
      }),
    });

    expect(reason!.twilioErrorCode).toBeNull();
    expect(reason!.sentences).toHaveLength(2);
    expect(reason!.sentences[1]).toContain("500");
    expect(reason!.sentences[0]).toBe(
      inLocale(language, LOG_PROVIDER_STATUS_SENTENCES["Failed"]!),
    );
    expect(reason!.sentences[1]!).not.toBe(
      LOG_PAGE_LINE_SENTENCES.providerErrorCode,
    );
  });

  test("a WhatsApp message Meta could not deliver: what Meta said, in a sentence of the reader's", () => {
    const reason: DeliveryReason | null = getDeliveryReason(translator, {
      statusMessage: getProviderDeliveryStatusMessage({
        status: WhatsAppStatus.Failed,
        messageId: "wamid.HBgLMTU1NTU1NTAxNDI",
        providerError: "Message undeliverable (code 131026)",
      }),
    });

    expect(reason!.twilioErrorCode).toBeNull();
    expect(reason!.sentences[0]).toBe(
      inLocale(language, LOG_PROVIDER_STATUS_SENTENCES["Failed"]!),
    );
    expect(reason!.sentences[1]).toContain(
      "Message undeliverable (code 131026)",
    );
    expect(JSON.stringify(reason)).not.toContain("wamid.");
  });
});

describe.each(LANGUAGES)("in %s, how a call ended", (language: string) => {
  const translator: Translator = translatorIn(language);

  test.each(Object.values(CallOutcomeLine))(
    "%s: the outcome in the reader's words, never the call's id",
    (outcome: CallOutcomeLine) => {
      const english: string = LOG_CALL_OUTCOME_SENTENCES[outcome];
      const reason: DeliveryReason | null = getDeliveryReason(translator, {
        statusMessage: getCallOutcomeMessage({
          callId: CALL_SID,
          sentence: english,
        }),
      });

      expect(reason).toEqual({
        sentences: [inLocale(language, english)],
        asWritten: null,
        twilioErrorCode: null,
      });
    },
  );

  test("an answered call says how long it lasted", () => {
    const reason: DeliveryReason | null = getDeliveryReason(translator, {
      statusMessage: getCallOutcomeMessage({
        callId: CALL_SID,
        sentence: getCallAnsweredAndLastedMessage(42),
      }),
    });

    expect(reason!.sentences).toHaveLength(1);
    // In the language's own digits: ۴۲ in Persian.
    expect(reason!.sentences[0]).toContain(translator.formatNumber(42));
    expect(reason!.sentences[0]).not.toContain(CALL_SID);
  });

  test("a line it cannot read is left to its caller", () => {
    expect(
      getDeliveryReason(translator, { statusMessage: "Something else." }),
    ).toBeNull();
    expect(getDeliveryReason(translator, { statusMessage: "" })).toBeNull();
  });
});

describe("Who Was Told says why, in the reader's language", () => {
  function log(
    data: Partial<WhoWasToldLogRow> & { id: string },
  ): WhoWasToldLogRow {
    return {
      kind: WhoWasToldLogKind.SMS,
      status: SmsStatus.Undelivered,
      createdAt: AT(1),
      isOnCallPage: true,
      userId: "ana",
      userName: "Ana Lopez",
      ...data,
    };
  }

  const LOGS: ReadonlyArray<WhoWasToldLogRow> = [
    log({ id: "undelivered", statusMessage: undelivered("30003") }),
    log({
      id: "no-line",
      statusMessage: undelivered("63016"),
      createdAt: AT(2),
    }),
    log({
      id: "refused",
      status: SmsStatus.Error,
      statusMessage: TWILIO_INVALID_NUMBER,
      errorCode: "21211",
      createdAt: AT(3),
    }),
    log({
      id: "rang-out",
      kind: WhoWasToldLogKind.Call,
      status: CallStatus.MissedCall,
      statusMessage: RANG_OUT,
      createdAt: AT(4),
    }),
  ];

  function answer(): WhoWasToldResult {
    return buildWhoWasTold({
      recordKind: OnCallTestPageRecordKind.Incident,
      recordId: INCIDENT_ID.toString(),
      checkedAt: AT(30),
      runs: [
        {
          id: "run-1",
          policyId: "policy-1",
          policyName: "Primary",
          isDirectPage: false,
          status: OnCallDutyPolicyStatus.Executing,
          statusMessage: "",
          startedAt: AT(0),
        },
      ],
      steps: [],
      logs: LOGS,
      hiddenNotificationCount: 0,
      hiddenRunCount: 0,
      isTruncated: false,
    });
  }

  async function reasons(): Promise<Array<HTMLElement>> {
    get.mockResolvedValue(answer());

    render(
      <MemoryRouter>
        <WhoWasToldCard
          recordKind={OnCallTestPageRecordKind.Incident}
          recordId={INCIDENT_ID}
          isLive={false}
        />
      </MemoryRouter>,
    );

    fireEvent.click(await screen.findByTestId("who-was-told-details-toggle"));

    return screen
      .getAllByTestId("who-was-told-notification")
      .map((line: HTMLElement): HTMLElement => {
        return within(line).getByTestId("who-was-told-reason");
      });
  }

  test("the server carries an SMS log's code with the line of one that failed, and only then", () => {
    const result: WhoWasToldResult = answer();
    const notifications: Array<WhoWasToldNotification> =
      result.people[0]!.notifications;

    expect(
      notifications.map(
        (notification: WhoWasToldNotification): string | undefined => {
          return notification.errorCode;
        },
      ),
    ).toEqual([undefined, undefined, "21211", undefined]);

    // A delivered SMS carries neither its line nor a code.
    const delivered: WhoWasToldResult = buildWhoWasTold({
      ...{
        recordKind: OnCallTestPageRecordKind.Incident,
        recordId: INCIDENT_ID.toString(),
        checkedAt: AT(30),
        runs: [],
        steps: [],
        hiddenNotificationCount: 0,
        hiddenRunCount: 0,
        isTruncated: false,
      },
      logs: [
        log({
          id: "delivered",
          status: SmsStatus.Delivered,
          statusMessage: getProviderDeliveryStatusMessage({
            status: SmsStatus.Delivered,
            messageId: SMS_SID,
          }),
          errorCode: "30003",
        }),
      ],
    });

    expect(
      delivered.people[0]!.notifications[0]!.statusMessage,
    ).toBeUndefined();
    expect(delivered.people[0]!.notifications[0]!.errorCode).toBeUndefined();
  });

  test.each(["en", "de", "fa"])(
    "in %s: an undelivered SMS, one whose code has no line, one Twilio refused, and a call that rang out",
    async (language: string) => {
      await inLanguage(language);

      const lines: Array<HTMLElement> = await reasons();

      expect(lines).toHaveLength(4);

      // 30003: what it means and what to do, in the reader's words.
      expect(lines[0]).toHaveTextContent(
        joinSentences([
          inLocale(language, TWILIO_ERROR_CODE_MEANINGS["30003"]!),
          inLocale(language, TWILIO_ERROR_CODE_ACTIONS["30003"]!),
        ]),
      );

      // 63016: what the provider said, its code linked.
      expect(lines[1]).toHaveTextContent(
        inLocale(language, LOG_PROVIDER_STATUS_SENTENCES["Undelivered"]!),
      );

      // 21211, refused as it was sent: never Twilio's English.
      expect(lines[2]).toHaveTextContent(
        inLocale(language, TWILIO_ERROR_CODE_MEANINGS["21211"]!),
      );
      expect(lines[2]).not.toHaveTextContent(TWILIO_INVALID_NUMBER);

      // A call that rang out: how it ended, with no link.
      expect(lines[3]).toHaveTextContent(
        inLocale(language, CALL_RANG_OUT_MESSAGE),
      );
      expect(
        within(lines[3]!).queryByTestId(DELIVERY_REASON_LINK_TEST_ID),
      ).not.toBeInTheDocument();

      // No line names the message's or the call's id.
      for (const line of lines) {
        expect(line).not.toHaveTextContent(SMS_SID);
        expect(line).not.toHaveTextContent(CALL_SID);
      }

      // Each Twilio code opens Twilio's page for it, in a new tab.
      for (const [index, code] of [
        [0, "30003"],
        [1, "63016"],
        [2, "21211"],
      ] as Array<[number, string]>) {
        const link: HTMLElement = within(lines[index]!).getByTestId(
          DELIVERY_REASON_LINK_TEST_ID,
        );

        expect(link).toHaveAttribute(
          "href",
          `https://www.twilio.com/docs/api/errors/${code}`,
        );
        expect(link).toHaveAttribute("target", "_blank");
        expect(link).toHaveTextContent(code);
        expect(plainText(link)).toContain(
          inLocale(language, TWILIO_ERROR_CODE_LINK_TEXT)
            .split("{{code}}")
            .join(code),
        );
        expect(link).toHaveAccessibleName(
          inLocale(language, TWILIO_ERROR_CODE_LINK_TITLE)
            .split("{{code}}")
            .join(code),
        );
      }
    },
  );

  test("the words are the language's own, never the English, in German and Persian", async () => {
    for (const language of ["de", "fa"]) {
      for (const sentence of [
        TWILIO_ERROR_CODE_ACTIONS["30003"]!,
        TWILIO_ERROR_CODE_LINK_TEXT,
      ]) {
        expect({
          language,
          sentence,
          isEnglish: inLocale(language, sentence) === sentence,
        }).toEqual({
          language,
          sentence,
          isEnglish: false,
        });
      }
    }
  });

  test("a workspace's refusal and any other line keep their behaviour", () => {
    const translator: Translator = translatorIn("en");

    expect(
      getNotificationReason(translator, {
        statusMessage: "The number is unreachable.",
        status: OnCallTestPageDeliveryStatus.Failed,
        channel: OnCallPageChannel.SMS,
      }),
    ).toEqual({
      sentences: [],
      asWritten: "The number is unreachable.",
      twilioErrorCode: null,
    });
  });
});

describe("a test page's result says why, in the reader's language", () => {
  function delivery(
    data: Partial<OnCallTestPageDelivery> & { id: string },
  ): OnCallTestPageDelivery {
    return {
      channel: OnCallPageChannel.SMS,
      status: OnCallTestPageDeliveryStatus.Failed,
      statusMessage: "",
      canAcknowledge: true,
      sentAt: AT(1),
      ...data,
    };
  }

  const DELIVERIES: Array<OnCallTestPageDelivery> = [
    delivery({
      id: "undelivered",
      statusMessage: undelivered("30003"),
      logStatus: {
        kind: NotificationLogKind.SMS,
        status: SmsStatus.Undelivered,
      },
    }),
    delivery({
      id: "no-line",
      statusMessage: undelivered("63016"),
    }),
    delivery({
      id: "refused",
      statusMessage: TWILIO_INVALID_NUMBER,
      errorCode: "21211",
    }),
    delivery({
      id: "rang-out",
      channel: OnCallPageChannel.Call,
      status: OnCallTestPageDeliveryStatus.NotAnswered,
      statusMessage: RANG_OUT,
      logStatus: {
        kind: NotificationLogKind.Call,
        status: CallStatus.MissedCall,
      },
    }),
  ];

  function lines(): Array<HTMLElement> {
    render(
      <MemoryRouter>
        <TestPageResultView
          result={
            {
              executionLogId: "11524000-0000-4000-8000-000000000003",
              kind: OnCallTestPageKind.Self,
              recordKind: OnCallTestPageRecordKind.Incident,
              severityName: "Critical",
              walksEscalation: false,
              status: OnCallTestPageStatus.Paging,
              statusMessage: "",
              startedAt: AT(0),
              endsAt: AT(15),
              steps: [
                {
                  id: "step-ana",
                  status: OnCallTestPageStepStatus.Paged,
                  statusMessage: "",
                  userId: "ana",
                  userName: "Ana Lopez",
                  deliveries: DELIVERIES,
                },
              ],
            } as unknown as OnCallTestPageResult
          }
        />
      </MemoryRouter>,
    );

    return screen
      .getAllByTestId("test-page-delivery")
      .map((line: HTMLElement): HTMLElement => {
        return within(line).getByTestId(TEST_PAGE_LINE_TEST_ID);
      });
  }

  test.each(["en", "de", "fa"])(
    "in %s: an undelivered SMS, one whose code has no line, one Twilio refused, and a call that rang out",
    async (language: string) => {
      await inLanguage(language);

      const drawn: Array<HTMLElement> = lines();

      expect(drawn).toHaveLength(4);
      expect(drawn[0]).toHaveTextContent(
        joinSentences([
          inLocale(language, TWILIO_ERROR_CODE_MEANINGS["30003"]!),
          inLocale(language, TWILIO_ERROR_CODE_ACTIONS["30003"]!),
        ]),
      );
      expect(drawn[1]).toHaveTextContent(
        inLocale(language, LOG_PROVIDER_STATUS_SENTENCES["Undelivered"]!),
      );
      expect(drawn[2]).toHaveTextContent(
        inLocale(language, TWILIO_ERROR_CODE_MEANINGS["21211"]!),
      );
      expect(drawn[2]).not.toHaveTextContent(TWILIO_INVALID_NUMBER);
      expect(drawn[3]).toHaveTextContent(
        inLocale(language, CALL_RANG_OUT_MESSAGE),
      );

      for (const [index, code] of [
        [0, "30003"],
        [1, "63016"],
        [2, "21211"],
      ] as Array<[number, string]>) {
        expect(
          within(drawn[index]!).getByTestId(DELIVERY_REASON_LINK_TEST_ID),
        ).toHaveAttribute(
          "href",
          `https://www.twilio.com/docs/api/errors/${code}`,
        );
      }

      for (const line of drawn) {
        expect(line).not.toHaveTextContent(SMS_SID);
        expect(line).not.toHaveTextContent(CALL_SID);
      }
    },
  );

  test("a line the result has no words for is drawn as written", () => {
    const drawn: Array<HTMLElement> = (() => {
      render(
        <MemoryRouter>
          <TestPageResultView
            result={
              {
                executionLogId: "11524000-0000-4000-8000-000000000004",
                kind: OnCallTestPageKind.Self,
                recordKind: OnCallTestPageRecordKind.Incident,
                severityName: "Critical",
                walksEscalation: false,
                status: OnCallTestPageStatus.Paging,
                statusMessage: "",
                startedAt: AT(0),
                endsAt: AT(15),
                steps: [
                  {
                    id: "step-ana",
                    status: OnCallTestPageStepStatus.Paged,
                    statusMessage: "",
                    deliveries: [
                      delivery({
                        id: "other",
                        statusMessage: "The relay said no.",
                      }),
                    ],
                  },
                ],
              } as unknown as OnCallTestPageResult
            }
          />
        </MemoryRouter>,
      );

      return screen.getAllByTestId(TEST_PAGE_LINE_TEST_ID);
    })();

    expect(drawn[0]).toHaveTextContent("The relay said no.");
  });
});
