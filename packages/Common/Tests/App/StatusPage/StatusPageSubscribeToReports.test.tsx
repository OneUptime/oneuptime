import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { FunctionComponent, ReactElement } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Route from "../../../Types/API/Route";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import Email from "../../../Types/Email";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import PositiveNumber from "../../../Types/PositiveNumber";
import StatusPageReportPeriodType from "../../../Types/StatusPage/StatusPageReportPeriodType";
import { StatusPageSubscriberUnsubscribeState } from "../../../Types/StatusPage/StatusPageSubscriberUnsubscribe";
import { createTranslator, Translator } from "../../../Types/Translator";
import StatusPageSubscriber from "../../../Models/DatabaseModels/StatusPageSubscriber";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE UPTIME REPORT, AS A CHOICE OF THE SUBSCRIBER'S (#12474).
 *
 * Every email subscriber of a page that sends reports got them, asked or
 * not, and the only way to stop them was to unsubscribe from everything,
 * incidents included. Now a page that sends reports has one checkbox for
 * them, on Subscribe by Email and on Update Subscription, with how often one
 * goes out and what the next one covers under it.
 *
 * It stands on the form, not in the folded Preferences, and does not wait
 * for the page to let subscribers choose resources or event types: those are
 * the page's switches, and most pages leave them off.
 *
 * These render the real pages with the real form; the page chrome, the
 * network and the page's own resources are stubbed. Copy resolves against
 * the status page's real locale files.
 */

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/StatusPage/src/Locales",
);

type Locale = Record<string, unknown>;

function readLocale(language: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  ) as Locale;
}

jest.mock("react-i18next", () => {
  const english: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/StatusPage/src/Locales/en.json",
  ) as Record<string, unknown>;

  const translate: (key: string) => string = (key: string): string => {
    let node: unknown = english;

    for (const part of key.split(".")) {
      node =
        node !== null && typeof node === "object"
          ? (node as Record<string, unknown>)[part]
          : undefined;
    }

    if (typeof node === "string") {
      return node;
    }

    // A flat key, as the shared form components look their words up.
    const flat: unknown = english[key];

    return typeof flat === "string" ? flat : key;
  };

  return {
    useTranslation: () => {
      return { t: translate };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Page/Page",
  () => {
    return {
      __esModule: true,
      default: (props: { children: ReactElement }): ReactElement => {
        return <div>{props.children}</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage", () => {
  return {
    __esModule: true,
    default: {
      // The page this tab shows, from where RouteMap reads it too.
      getStatusPageId: (): ObjectID | null => {
        return StatusPageInTab.get();
      },
      checkIfUserHasLoggedIn: (): void => {},
      isPreviewPage: (): boolean => {
        return false;
      },
    },
  };
});

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      // Whether the manage link opens a subscription.
      get: async (): Promise<HTTPResponse<JSONObject>> => {
        return new HTTPResponse<JSONObject>(
          200,
          { state: StatusPageSubscriberUnsubscribeState.Subscribed },
          {},
        );
      },
      getDefaultHeaders: (): Record<string, string> => {
        return {};
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
      getList: async (): Promise<{ data: Array<unknown>; count: number }> => {
        return { data: [], count: 0 };
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import EmailSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/EmailSubscribe";
import SmsSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SmsSubscribe";
import UpdateSubscription from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/UpdateSubscription";
import {
  getReportScheduleSentences,
  StatusPageReportsSettings,
} from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SubscribeReport";
import { SubscribePageProps } from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SubscribePageUtils";
import StatusPageInTab from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageInTab";
import English from "../../../../App/FeatureSet/StatusPage/src/Locales/en.json";

const STATUS_PAGE_ID: string = "11111111-1111-4111-8111-111111111111";
const SUBSCRIBER_ID: string = "22222222-2222-4222-8222-222222222222";
const TOKEN: string = "7d".repeat(32);

const REPORT: string = English.subscribe.report.title;

function every(intervalType: EventInterval, intervalCount: number): JSONObject {
  const recurring: Recurring = new Recurring();
  recurring.intervalType = intervalType;
  recurring.intervalCount = new PositiveNumber(intervalCount);
  // As the page's public settings carry it.
  return recurring.toJSON();
}

const NOW: Date = new Date("2026-10-04T12:00:00.000Z");

/*
 * A page's reports as statusPage.reports has them: every month on the 1st,
 * the calendar month before it.
 */
function reportsOf(
  overrides: StatusPageReportsSettings = {},
): StatusPageReportsSettings {
  return {
    reportStartDateTime: "2026-11-01T09:00:00.000Z",
    reportRecurringInterval: every(EventInterval.Month, 1),
    reportTimezone: "UTC",
    reportPeriodType: StatusPageReportPeriodType.PreviousCalendarPeriod,
    reportDataInDays: 30,
    sendNextReportBy: "2026-11-01T09:00:00.000Z",
    sendReportsToNewSubscribers: true,
    ...overrides,
  };
}

// The status page's own words in a language: flat keys, as useTranslator looks them up.
function translatorOf(language: string): Translator {
  const locale: Locale = readLocale(language);

  return createTranslator((text: string): string | undefined => {
    const wording: unknown = locale[text];

    return typeof wording === "string" ? wording : undefined;
  }, language);
}

function sentencesOf(
  reports: StatusPageReportsSettings,
  language: string = "en",
): Array<string> {
  setDateDisplayLanguage(language);

  return getReportScheduleSentences({
    reports: reports,
    translator: translatorOf(language),
    now: NOW,
  }).map((sentence: string): string => {
    // A no-break space reads as a space.
    return sentence.replace(/[\u00a0\u202f]/g, " ");
  });
}

afterEach(() => {
  cleanup();
  setDateDisplayLanguage("en");
});

describe("what the checkbox says about the page's schedule", () => {
  test("a monthly report on the 1st: how often, when the next one goes out and what it covers", () => {
    expect(sentencesOf(reportsOf())).toEqual([
      "A summary of uptime and incidents, every month.",
      "The next one is sent on Nov 1, 2026 and covers Oct 1, 2026 to Oct 31, 2026.",
    ]);
  });

  test("every other interval, one of them or several", () => {
    const howOften: (type: EventInterval, count: number) => string = (
      type: EventInterval,
      count: number,
    ): string => {
      return sentencesOf(
        reportsOf({ reportRecurringInterval: every(type, count) }),
      )[0]!;
    };

    expect(howOften(EventInterval.Hour, 1)).toBe(
      "A summary of uptime and incidents, every hour.",
    );
    expect(howOften(EventInterval.Day, 1)).toBe(
      "A summary of uptime and incidents, every day.",
    );
    expect(howOften(EventInterval.Week, 1)).toBe(
      "A summary of uptime and incidents, every week.",
    );
    expect(howOften(EventInterval.Year, 1)).toBe(
      "A summary of uptime and incidents, every year.",
    );
    expect(howOften(EventInterval.Hour, 6)).toBe(
      "A summary of uptime and incidents, every 6 hours.",
    );
    expect(howOften(EventInterval.Day, 3)).toBe(
      "A summary of uptime and incidents, every 3 days.",
    );
    expect(howOften(EventInterval.Week, 2)).toBe(
      "A summary of uptime and incidents, every 2 weeks.",
    );
    expect(howOften(EventInterval.Month, 3)).toBe(
      "A summary of uptime and incidents, every 3 months.",
    );
    expect(howOften(EventInterval.Year, 2)).toBe(
      "A summary of uptime and incidents, every 2 years.",
    );
  });

  test("a daily report covers the one day before it", () => {
    expect(
      sentencesOf(
        reportsOf({
          reportStartDateTime: "2026-10-05T09:00:00.000Z",
          reportRecurringInterval: every(EventInterval.Day, 1),
          sendNextReportBy: "2026-10-05T09:00:00.000Z",
        }),
      )[1],
    ).toBe("The next one is sent on Oct 5, 2026 and covers Oct 4, 2026.");
  });

  test("a report of a rolling number of days covers the days up to when it is sent", () => {
    expect(
      sentencesOf(
        reportsOf({
          reportPeriodType: StatusPageReportPeriodType.Rolling,
          reportDataInDays: 7,
        }),
      )[1],
    ).toBe(
      "The next one is sent on Nov 1, 2026 and covers Oct 25, 2026 to Nov 1, 2026.",
    );
  });

  test("the dates are the report's own, in its timezone and not the reader's", () => {
    // 09:00 on 1 November in Auckland is still 31 October in UTC.
    expect(
      sentencesOf(
        reportsOf({
          reportStartDateTime: "2026-10-31T20:00:00.000Z",
          sendNextReportBy: "2026-10-31T20:00:00.000Z",
          reportTimezone: "Pacific/Auckland",
        }),
      )[1],
    ).toBe(
      "The next one is sent on Nov 1, 2026 and covers Oct 1, 2026 to Oct 31, 2026.",
    );
  });

  test("a page opened just after a report went out names the one after it", () => {
    expect(
      sentencesOf(
        reportsOf({
          reportStartDateTime: "2026-09-01T09:00:00.000Z",
          sendNextReportBy: "2026-10-01T09:00:00.000Z",
        }),
      )[1],
    ).toBe(
      "The next one is sent on Nov 1, 2026 and covers Oct 1, 2026 to Oct 31, 2026.",
    );
  });

  test("a schedule that cannot be read says nothing rather than something wrong", () => {
    expect(
      sentencesOf(reportsOf({ reportRecurringInterval: { nothing: "here" } })),
    ).toEqual([]);
    expect(sentencesOf(reportsOf({ sendNextReportBy: null }))).toEqual([]);
  });

  const languages: Array<string> = fs
    .readdirSync(LOCALES_DIR)
    .filter((file: string): boolean => {
      return file.endsWith(".json") && file !== "en.json";
    })
    .map((file: string): string => {
      return file.slice(0, -".json".length);
    });

  test("is worded in the other 17 languages, checkbox and all", () => {
    expect(languages).toHaveLength(17);

    const schedules: Array<StatusPageReportsSettings> = [];

    for (const interval of Object.values(EventInterval)) {
      for (const count of [1, 2, 5, 21]) {
        schedules.push(
          reportsOf({ reportRecurringInterval: every(interval, count) }),
        );
      }
    }

    for (const language of languages) {
      const title: string = (readLocale(language) as unknown as typeof English)
        .subscribe.report.title;

      expect([language, title]).not.toEqual([language, REPORT]);

      for (const schedule of schedules) {
        const english: Array<string> = sentencesOf(schedule, "en");
        const worded: Array<string> = sentencesOf(schedule, language);

        expect([language, worded.length]).toEqual([language, 2]);

        for (const [index, sentence] of worded.entries()) {
          expect([language, sentence]).not.toEqual([language, english[index]]);
          // Every value is in its place, and nothing is left to fill in.
          expect([language, sentence]).not.toEqual([
            language,
            expect.stringMatching(/\{\{|\}\}|undefined/),
          ]);
        }
      }
    }
  });

  test("Russian writes 21 with its form for one, and still says 21", () => {
    // "раз в 21 месяц", never "каждый месяц".
    const sentence: string = sentencesOf(
      reportsOf({ reportRecurringInterval: every(EventInterval.Month, 21) }),
      "ru",
    )[0]!;

    expect(sentence).toContain("21");
    expect(sentence).not.toBe(sentencesOf(reportsOf(), "ru")[0]);
  });

  test("Persian writes the dates and the count in its own digits", () => {
    const sentences: Array<string> = sentencesOf(
      reportsOf({ reportRecurringInterval: every(EventInterval.Week, 2) }),
      "fa",
    );

    expect(sentences.join(" ")).not.toMatch(/[0-9]/);
    expect(sentences[0]).toContain("۲");
  });
});

interface PageChoices {
  reports?: StatusPageReportsSettings | null | undefined;
  letsChoose?: boolean | undefined;
}

async function renderPage(
  Page: FunctionComponent<SubscribePageProps>,
  choices: PageChoices,
): Promise<void> {
  await act(async () => {
    render(
      <Page
        pageRoute={new Route("/subscribe/email")}
        onLoadComplete={(): void => {}}
        enableEmailSubscribers={true}
        enableSMSSubscribers={true}
        enableSlackSubscribers={true}
        enableMicrosoftTeamsSubscribers={true}
        enableWebhookSubscribers={true}
        allowSubscribersToChooseResources={false}
        allowSubscribersToChooseEventTypes={Boolean(choices.letsChoose)}
        reports={choices.reports}
      />,
    );
  });
}

function reportCheckbox(): HTMLInputElement | null {
  return screen.queryByRole("checkbox", {
    name: REPORT,
    hidden: true,
  }) as HTMLInputElement | null;
}

async function click(element: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(element);
  });
}

async function submit(name: string): Promise<void> {
  await click(await screen.findByRole("button", { name: name }));

  await waitFor(() => {
    expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
  });
}

function sentSubscriber(): JSONObject {
  return (createOrUpdateMock.mock.calls[0] as Array<{ model: unknown }>)[0]!
    .model as JSONObject;
}

beforeEach(() => {
  StatusPageInTab.set(STATUS_PAGE_ID);
  createOrUpdateMock.mockReset();
  createOrUpdateMock.mockResolvedValue({ data: {} });
  getItemMock.mockReset();
  window.sessionStorage.clear();
});

describe("subscribing by email", () => {
  async function subscribe(): Promise<JSONObject> {
    await act(async () => {
      fireEvent.change(
        await screen.findByRole("textbox", { name: /^Your Email/ }),
        { target: { value: "reader@example.com" } },
      );
    });
    await submit("Subscribe");

    return sentSubscriber();
  }

  test("a page that sends reports says so, under the address, with its schedule", async () => {
    await renderPage(EmailSubscribe, {
      reports: reportsOf({
        // Far ahead, so the sentence holds whenever this runs.
        reportStartDateTime: "2126-11-01T09:00:00.000Z",
        sendNextReportBy: "2126-11-01T09:00:00.000Z",
      }),
    });

    const checkbox: HTMLInputElement | null = reportCheckbox();

    expect(checkbox).toBeVisible();
    expect(checkbox!.checked).toBe(true);
    expect(
      screen.getByText("A summary of uptime and incidents, every month."),
    ).toBeVisible();
    expect(
      screen.getByText(
        "The next one is sent on Nov 1, 2126 and covers Oct 1, 2126 to Oct 31, 2126.",
      ),
    ).toBeVisible();
    // Said to a screen reader too, as the checkbox's description.
    expect(checkbox).toHaveAccessibleDescription(/every month\./);
    // Not the API's words for the column.
    expect(document.body.textContent).not.toContain("API");
    // Right under the address it goes to.
    expect(
      screen
        .getByRole("textbox", { name: /^Your Email/ })
        .compareDocumentPosition(checkbox!) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("ticked, the subscriber gets the report", async () => {
    await renderPage(EmailSubscribe, { reports: reportsOf() });

    expect((await subscribe())["isSubscribedToReports"]).toBe(true);
  });

  test("unticked, they are subscribed to everything but the report", async () => {
    await renderPage(EmailSubscribe, { reports: reportsOf() });
    await click(reportCheckbox()!);

    const subscriber: JSONObject = await subscribe();

    expect(subscriber["isSubscribedToReports"]).toBe(false);
    expect(subscriber["subscriberEmail"]).toBe("reader@example.com");
  });

  test("starts unticked on a page that does not send reports to new subscribers, and can be ticked", async () => {
    await renderPage(EmailSubscribe, {
      reports: reportsOf({ sendReportsToNewSubscribers: false }),
    });

    expect(reportCheckbox()!.checked).toBe(false);

    await click(reportCheckbox()!);

    expect((await subscribe())["isSubscribedToReports"]).toBe(true);
  });

  test("left alone on such a page, the subscriber does not get the report", async () => {
    await renderPage(EmailSubscribe, {
      reports: reportsOf({ sendReportsToNewSubscribers: false }),
    });

    expect((await subscribe())["isSubscribedToReports"]).toBe(false);
  });

  test("on a page that lets subscribers choose event types, it is still in sight and not in the folded Preferences", async () => {
    await renderPage(EmailSubscribe, {
      reports: reportsOf(),
      letsChoose: true,
    });

    const preferences: HTMLElement = await screen.findByRole("button", {
      name: English.subscribe.preferences.title,
    });

    expect(preferences).toHaveAttribute("aria-expanded", "false");
    expect(reportCheckbox()).toBeVisible();
    expect(
      preferences
        .closest('[data-testid="folded-section"]')!
        .contains(reportCheckbox()),
    ).toBe(false);
  });

  test("a page that sends no reports offers none, and sends no answer about them", async () => {
    await renderPage(EmailSubscribe, { reports: null });

    expect(reportCheckbox()).toBeNull();
    expect((await subscribe())["isSubscribedToReports"]).toBeUndefined();
  });

  test("by SMS there is nothing to choose: a report is an email", async () => {
    await renderPage(SmsSubscribe, { reports: reportsOf() });

    await screen.findByRole("textbox", { name: /^Your Phone Number/ });
    expect(reportCheckbox()).toBeNull();
  });
});

describe("changing a subscription", () => {
  const SAVE: string = English.subscribe.update.submit;

  function subscriptionIs(values: {
    email?: string | undefined;
    phone?: string | undefined;
    isSubscribedToReports?: boolean | undefined;
  }): void {
    getItemMock.mockImplementation(async (): Promise<StatusPageSubscriber> => {
      const subscriber: StatusPageSubscriber = new StatusPageSubscriber();
      subscriber._id = SUBSCRIBER_ID;

      if (values.email) {
        subscriber.subscriberEmail = new Email(values.email);
      }

      if (values.phone) {
        subscriber.subscriberPhone = new Phone(values.phone);
      }

      if (values.isSubscribedToReports !== undefined) {
        subscriber.isSubscribedToReports = values.isSubscribedToReports;
      }

      subscriber.isUnsubscribed = false;
      return subscriber;
    });
  }

  async function open(choices: PageChoices): Promise<void> {
    window.sessionStorage.setItem(
      "oneuptime-sensitive-url-token",
      `${SUBSCRIBER_ID}-${TOKEN}`,
    );
    await renderPage(UpdateSubscription, choices);
    await screen.findByRole("button", { name: SAVE });
  }

  test("stopping the report alone: untick it, and nothing else changes", async () => {
    subscriptionIs({
      email: "reader@example.com",
      isSubscribedToReports: true,
    });
    await open({ reports: reportsOf() });

    await waitFor(() => {
      expect(reportCheckbox()?.checked).toBe(true);
    });
    await click(reportCheckbox()!);
    await submit(SAVE);

    expect(sentSubscriber()["isSubscribedToReports"]).toBe(false);
    expect(sentSubscriber()["isUnsubscribed"]).not.toBe(true);
    expect(
      await screen.findByText(English.subscribe.update.saved),
    ).toBeVisible();
  });

  test("someone who stopped it sees it unticked, although new subscribers of the page start with it", async () => {
    subscriptionIs({
      email: "reader@example.com",
      isSubscribedToReports: false,
    });
    await open({ reports: reportsOf({ sendReportsToNewSubscribers: true }) });

    await waitFor(() => {
      expect(reportCheckbox()).toBeVisible();
    });
    expect(reportCheckbox()!.checked).toBe(false);

    // Saving something else keeps it that way.
    await submit(SAVE);
    expect(sentSubscriber()["isSubscribedToReports"]).toBe(false);
  });

  test("someone who gets it sees it ticked, although new subscribers of the page start without it", async () => {
    subscriptionIs({
      email: "reader@example.com",
      isSubscribedToReports: true,
    });
    await open({ reports: reportsOf({ sendReportsToNewSubscribers: false }) });

    await waitFor(() => {
      expect(reportCheckbox()?.checked).toBe(true);
    });
  });

  test("the choice is read with the subscription", async () => {
    subscriptionIs({
      email: "reader@example.com",
      isSubscribedToReports: true,
    });
    await open({ reports: reportsOf() });

    expect(
      (getItemMock.mock.calls[0] as Array<{ select: JSONObject }>)[0]!.select[
        "isSubscribedToReports"
      ],
    ).toBe(true);
  });

  test("a subscription by SMS has no report to choose, and saving it changes nothing about one", async () => {
    subscriptionIs({ phone: "+15555550123", isSubscribedToReports: false });
    await open({ reports: reportsOf({ sendReportsToNewSubscribers: true }) });

    expect(reportCheckbox()).toBeNull();

    await submit(SAVE);
    expect(sentSubscriber()["isSubscribedToReports"]).toBe(false);
  });

  test("a page that sends no reports has none to choose either", async () => {
    subscriptionIs({
      email: "reader@example.com",
      isSubscribedToReports: true,
    });
    await open({ reports: null });

    expect(reportCheckbox()).toBeNull();
  });
});
