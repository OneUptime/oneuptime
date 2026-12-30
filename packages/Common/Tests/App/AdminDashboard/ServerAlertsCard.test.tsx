import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * WHERE MASTER ADMINS ARE TOLD WHEN EMAIL OR THE GLOBAL PROBES STOP (#6879),
 * on OneUptime Health > Outage Notifications (#18913).
 *
 * The card says what is told, when and through what, and shows where it
 * goes: the number texted (or none) and whether pushes go to the master
 * admins' devices - on, on a self-hosted server where nobody chose, as the
 * job reads it. Its edit form starts the switch there too. Every word is in
 * every language the Admin Dashboard speaks.
 *
 * #12787: it says how many devices push reaches, warns while nobody would
 * be told that the server's email stopped, and Send Test says what each
 * way did - in a dialog with one button.
 */

jest.setTimeout(60000);

const mockGetItem: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      createOrUpdate: async (): Promise<unknown> => {
        return { data: {} };
      },
      getList: async (): Promise<unknown> => {
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
      count: async (): Promise<number> => {
        return 0;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

/*
 * A self-hosted server, whatever config.env says: the suites run with
 * BILLING_ENABLED=true, OneUptime Cloud, where push stays off until its
 * operator turns it on.
 */
let mockIsBillingEnabled: boolean = false;

jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return mockIsBillingEnabled;
    },
  });

  return mockedConfig;
});

import ServerAlertsCard, {
  SERVER_ALERTS_CARD_TEST_ID,
  SERVER_ALERTS_COPY,
  SERVER_ALERTS_DIGEST_TEST_ID,
  SERVER_ALERTS_HEARTBEAT_TEST_ID,
  SERVER_ALERTS_NOBODY_TEST_ID,
  SERVER_ALERTS_REACH_TEST_ID,
  SERVER_ALERTS_TEST_RESULTS_TEST_ID,
  SERVER_ALERTS_TOLD_TEST_ID,
  isServerAlertPushOn,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ServerAlertsCard";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import Phone from "../../../Types/Phone";
import { ServerAlertReach } from "../../../Types/ServerSending/ServerAlertReach";
import {
  SERVER_ALERTS_ROUTE,
  SERVER_ALERTS_TEST_ROUTE,
  ServerAlertTestResult,
  ServerAlertToldRow,
} from "../../../Types/ServerSending/ServerAlertsAnswer";
import {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import API from "../../../UI/Utils/API/API";
import { writeReaderMoment } from "../../../UI/Utils/ReaderMoments";
import UserUtil from "../../../UI/Utils/User";
import serverAlertReach from "../../Helpers/ServerAlertReach";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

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

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

let stored: Partial<GlobalConfig> = {};

/*
 * Whom outage notifications reach, as GET /global-config/server-alerts
 * answers (#12787): null answers 500, as a server that could not read it.
 */
let reach: ServerAlertReach | null = null;
// What each subject last told, as the same answer gives it (#12788).
let told: Array<ServerAlertToldRow> | null = null;
// What POST /global-config/server-alerts/test answers.
let testResults: Array<ServerAlertTestResult> = [];
let fetched: Array<{ method: string; url: string }> = [];

async function settle(): Promise<void> {
  for (let index: number = 0; index < 20; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function renderIn(locale: string = "en"): Promise<void> {
  const translation: i18n = createInstance();

  await translation.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={translation}>
      <ServerAlertsCard />
    </I18nextProvider>,
  );

  await settle();
}

beforeEach(() => {
  mockIsBillingEnabled = false;
  stored = {};
  mockGetItem.mockReset();
  mockGetItem.mockImplementation(async (): Promise<unknown> => {
    const item: GlobalConfig = new GlobalConfig();
    Object.assign(item, stored);
    return item;
  });

  reach = null;
  told = null;
  testResults = [];
  fetched = [];

  getJestSpyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);
  getJestSpyOn(API, "fetch").mockImplementation(
    async (options: unknown): Promise<unknown> => {
      const request: { method?: unknown; url?: unknown } = options as {
        method?: unknown;
        url?: unknown;
      };
      const url: string = String(request.url);

      fetched.push({ method: String(request.method), url: url });

      if (url.endsWith(SERVER_ALERTS_TEST_ROUTE)) {
        return new HTTPResponse<JSONObject>(
          200,
          { results: testResults } as unknown as JSONObject,
          {},
        );
      }

      if (url.endsWith(SERVER_ALERTS_ROUTE) && reach) {
        return new HTTPResponse<JSONObject>(
          200,
          { reach: reach, told: told } as unknown as JSONObject,
          {},
        );
      }

      return new HTTPErrorResponse(500, { message: "Not in this test." }, {});
    },
  );
});

afterEach(() => {
  cleanup();
});

describe("the card", () => {
  test("says what is told, when, and never through the channel that stopped", async () => {
    await renderIn();

    const card: HTMLElement = screen.getByTestId(SERVER_ALERTS_CARD_TEST_ID);

    expect(card).toHaveTextContent(SERVER_ALERTS_COPY.title);
    expect(card).toHaveTextContent("never through the channel that stopped");
    // That it works again goes out at once (#13065); the guide says how the hour holds for what follows.
    expect(card).toHaveTextContent("as soon as it works again");
    expect(card).not.toHaveTextContent("at most once an hour");
  });

  test("reads the two choices it shows, and nothing it does not", async () => {
    await renderIn();

    const select: Record<string, unknown> = (
      mockGetItem.mock.calls[0]![0] as { select: Record<string, unknown> }
    ).select;

    expect(select).toMatchObject({
      serverAlertPhoneNumber: true,
      isServerAlertPushOn: true,
      isWeeklyHealthDigestOn: true,
    });
    expect(select).not.toHaveProperty("serverAlertState");
  });

  test("with nobody's choice on a self-hosted server, pushes are on and no number is texted", async () => {
    await renderIn();

    const card: HTMLElement = screen.getByTestId(SERVER_ALERTS_CARD_TEST_ID);

    expect(card).toHaveTextContent(SERVER_ALERTS_COPY.pushTitle);
    expect(card).toHaveTextContent(SERVER_ALERTS_COPY.on);
    expect(card).toHaveTextContent(SERVER_ALERTS_COPY.none);
  });

  test("shows the number texted, and pushes a master admin turned off", async () => {
    stored = {
      serverAlertPhoneNumber: new Phone("+15550100"),
      isServerAlertPushOn: false,
    };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(SERVER_ALERTS_CARD_TEST_ID);

    expect(card).toHaveTextContent("+15550100");
    expect(card).toHaveTextContent(SERVER_ALERTS_COPY.off);
  });

  test("the weekly health digest: on with nobody's choice on a self-hosted server, off once a master admin turns it off (#12801)", async () => {
    await renderIn();

    expect(screen.getByTestId(SERVER_ALERTS_CARD_TEST_ID)).toHaveTextContent(
      SERVER_ALERTS_COPY.digestTitle,
    );
    expect(screen.getByTestId(SERVER_ALERTS_DIGEST_TEST_ID)).toHaveTextContent(
      SERVER_ALERTS_COPY.on,
    );

    cleanup();
    stored = { isWeeklyHealthDigestOn: false };
    await renderIn();

    expect(screen.getByTestId(SERVER_ALERTS_DIGEST_TEST_ID)).toHaveTextContent(
      SERVER_ALERTS_COPY.off,
    );
  });

  test("the push switch reads as the job reads it", () => {
    expect(isServerAlertPushOn(undefined)).toBe(true);
    expect(isServerAlertPushOn(null)).toBe(true);
    expect(isServerAlertPushOn(true)).toBe(true);
    expect(isServerAlertPushOn(false)).toBe(false);
  });

  test("a German reader reads it in German", async () => {
    await renderIn("de");

    const german: Locale = readLocale("de");
    const card: HTMLElement = screen.getByTestId(SERVER_ALERTS_CARD_TEST_ID);

    expect(card).toHaveTextContent(german[SERVER_ALERTS_COPY.title] as string);
    expect(card).toHaveTextContent(
      german[SERVER_ALERTS_COPY.pushTitle] as string,
    );
  });
});

/*
 * #12787: a new server's push reaches no device until a master admin signs
 * in to the OneUptime app, and no number is texted - the card says so.
 */
describe("whom it reaches", () => {
  test("how many devices push reaches, in the count's own form", async () => {
    reach = serverAlertReach({ devices: 2 });
    await renderIn();

    expect(screen.getByTestId(SERVER_ALERTS_REACH_TEST_ID)).toHaveTextContent(
      "Push reaches 2 devices of master admins.",
    );
    expect(screen.queryByTestId(SERVER_ALERTS_NOBODY_TEST_ID)).toBeNull();
    expect(
      fetched.some((one: { method: string; url: string }): boolean => {
        return one.url.endsWith(SERVER_ALERTS_ROUTE);
      }),
    ).toBe(true);

    cleanup();
    reach = serverAlertReach({ devices: 1 });
    await renderIn();

    expect(screen.getByTestId(SERVER_ALERTS_REACH_TEST_ID)).toHaveTextContent(
      "Push reaches 1 device of master admins.",
    );
  });

  test("a new server: push reaches no device, and nobody would be told that email stopped", async () => {
    reach = serverAlertReach({ devices: 0 });
    await renderIn();

    expect(screen.getByTestId(SERVER_ALERTS_REACH_TEST_ID)).toHaveTextContent(
      SERVER_ALERTS_COPY.pushReachesNoDevice,
    );
    expect(screen.getByTestId(SERVER_ALERTS_NOBODY_TEST_ID)).toHaveTextContent(
      SERVER_ALERTS_COPY.reachesNobody,
    );
  });

  test("a number to text reaches someone: no warning", async () => {
    reach = serverAlertReach({ hasNumber: true });
    await renderIn();

    expect(screen.queryByTestId(SERVER_ALERTS_NOBODY_TEST_ID)).toBeNull();
  });

  test("whom it reaches, unread, says nothing of it", async () => {
    await renderIn();

    expect(screen.queryByTestId(SERVER_ALERTS_REACH_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SERVER_ALERTS_NOBODY_TEST_ID)).toBeNull();
  });
});

/*
 * #13075: when OneUptime itself stops, or its PostgreSQL does, no outage
 * notification goes out. Whoever sets them up reads so before the list of
 * what they do tell, and is one click from what does tell of that.
 */
describe("the outage it cannot tell of", () => {
  const SENTENCE: string =
    "A OneUptime that stops cannot say so itself. Send a heartbeat to another OneUptime, or to OneUptime Cloud, to hear when it stops.";

  test("says so before what it tells, and opens Monitor This OneUptime", async () => {
    await renderIn();

    const line: HTMLElement = screen.getByTestId(
      SERVER_ALERTS_HEARTBEAT_TEST_ID,
    );

    expect(line).toHaveTextContent(SENTENCE);
    expect(
      within(line).getByRole("link", { name: "Monitor This OneUptime" }),
    ).toHaveAttribute(
      "href",
      String(RouteMap[PageMap.SETTINGS_SELF_MONITORING]),
    );
    expect(
      line.compareDocumentPosition(
        screen.getByTestId(SERVER_ALERTS_TOLD_TEST_ID),
      ) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("in the reader's language", async () => {
    await renderIn("de");

    const german: Locale = readLocale("de");
    const line: HTMLElement = screen.getByTestId(
      SERVER_ALERTS_HEARTBEAT_TEST_ID,
    );

    expect(line).toHaveTextContent(german[SENTENCE] as string);
    expect(
      within(line).getByRole("link", {
        name: german["Monitor This OneUptime"] as string,
      }),
    ).toBeInTheDocument();
  });

  test("not on OneUptime Cloud, which its own team watches", async () => {
    mockIsBillingEnabled = true;
    await renderIn();

    expect(screen.getByTestId(SERVER_ALERTS_TOLD_TEST_ID)).toBeInTheDocument();
    expect(screen.queryByTestId(SERVER_ALERTS_HEARTBEAT_TEST_ID)).toBeNull();
  });
});

/*
 * #12788: every subject, what it tells, when it last told it, and where a
 * message about it goes now - a list, read top to bottom.
 */
describe("what master admins are told", () => {
  const STOPPED_AT: string = "2026-12-04T09:00:00.000Z";
  const OVER_AT: string = "2026-12-03T18:30:00.000Z";

  test("each subject, when it last told and of what, and where it goes", async () => {
    reach = serverAlertReach({ devices: 1 });
    told = [
      {
        subject: ServerAlertSubject.Email,
        told: ServerAlertCondition.Working,
        toldAt: OVER_AT,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
      },
      {
        subject: ServerAlertSubject.Backups,
        told: ServerAlertCondition.Failing,
        toldAt: STOPPED_AT,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.MasterAdmins],
      },
      {
        subject: ServerAlertSubject.HealthFindings,
        told: null,
        toldAt: null,
        channels: [],
      },
    ];
    await renderIn();

    const list: HTMLElement = screen.getByTestId(SERVER_ALERTS_TOLD_TEST_ID);
    const itemOf: (subject: ServerAlertSubject) => HTMLElement = (
      subject: ServerAlertSubject,
    ): HTMLElement => {
      return list.querySelector(`[data-subject="${subject}"]`) as HTMLElement;
    };

    expect(list).toHaveTextContent(SERVER_ALERTS_COPY.toldTitle);

    expect(itemOf(ServerAlertSubject.Email)).toHaveTextContent(
      SERVER_ALERTS_COPY.subjects[ServerAlertSubject.Email],
    );
    expect(itemOf(ServerAlertSubject.Email)).toHaveTextContent(
      `Last told ${writeReaderMoment(new Date(OVER_AT))}, that it was over. Goes to: Push, SMS.`,
    );

    expect(itemOf(ServerAlertSubject.Backups)).toHaveTextContent(
      SERVER_ALERTS_COPY.subjects[ServerAlertSubject.Backups],
    );
    expect(itemOf(ServerAlertSubject.Backups)).toHaveTextContent(
      `Last told ${writeReaderMoment(new Date(STOPPED_AT))}, that it stopped. Goes to: Push, Master admins' own email.`,
    );

    expect(itemOf(ServerAlertSubject.HealthFindings)).toHaveTextContent(
      SERVER_ALERTS_COPY.subjects[ServerAlertSubject.HealthFindings],
    );
    expect(itemOf(ServerAlertSubject.HealthFindings)).toHaveTextContent(
      `${SERVER_ALERTS_COPY.toldNever} ${SERVER_ALERTS_COPY.goesNowhere}`,
    );

    // A subject the server did not answer: its sentence, and nothing of when.
    expect(itemOf(ServerAlertSubject.GlobalProbes)).toHaveTextContent(
      SERVER_ALERTS_COPY.subjects[ServerAlertSubject.GlobalProbes],
    );
    expect(itemOf(ServerAlertSubject.GlobalProbes)).not.toHaveTextContent(
      SERVER_ALERTS_COPY.toldNever,
    );
  });

  test("what was told, unread, still names every subject, without when", async () => {
    reach = serverAlertReach({ devices: 1 });
    await renderIn();

    const list: HTMLElement = screen.getByTestId(SERVER_ALERTS_TOLD_TEST_ID);

    expect(screen.getByTestId(SERVER_ALERTS_REACH_TEST_ID)).toBeTruthy();
    expect(within(list).getAllByRole("listitem")).toHaveLength(
      Object.values(ServerAlertSubject).length,
    );
    expect(list).not.toHaveTextContent(SERVER_ALERTS_COPY.toldNever);
  });

  /*
   * #12804: the card named email and the probes alone while the job told of
   * Valkey, PostgreSQL and ClickHouse too. Every subject the job can send
   * has a sentence of its own, drawn in the job's order, so a subject added
   * without one fails here.
   */
  test("every subject the job can send has a sentence of its own on the card", async () => {
    reach = serverAlertReach({ devices: 1 });
    await renderIn();

    const list: HTMLElement = screen.getByTestId(SERVER_ALERTS_TOLD_TEST_ID);
    const sentences: Array<string> = [];

    expect(
      within(list)
        .getAllByRole("listitem")
        .map((item: HTMLElement): string | null => {
          return item.getAttribute("data-subject");
        }),
    ).toEqual(Object.values(ServerAlertSubject));

    for (const subject of Object.values(ServerAlertSubject)) {
      const sentence: string | undefined = SERVER_ALERTS_COPY.subjects[subject];

      expect({ subject, sentence: (sentence || "").trim().length > 0 }).toEqual(
        { subject, sentence: true },
      );
      expect(
        list.querySelector(`[data-subject="${subject}"]`),
      ).toHaveTextContent(sentence || "");
      sentences.push(sentence || "");
    }

    // One sentence each: no two subjects said alike.
    expect(new Set(sentences).size).toBe(sentences.length);
  });
});

describe("Send Test", () => {
  async function sendTest(): Promise<HTMLElement> {
    fireEvent.click(
      within(screen.getByTestId(SERVER_ALERTS_CARD_TEST_ID)).getByText(
        SERVER_ALERTS_COPY.sendTest,
      ),
    );

    await waitFor(() => {
      expect(screen.getByTestId("modal")).toBeInTheDocument();
    });
    await settle();

    return screen.getByTestId("modal");
  }

  test("says what each way did and what its provider said, in a dialog with one button", async () => {
    reach = serverAlertReach({ devices: 1 });
    testResults = [
      { channel: ServerAlertChannel.Push, took: true, said: null },
      {
        channel: ServerAlertChannel.SMS,
        took: false,
        said: "Twilio error 21608: the number is unverified.",
      },
      {
        channel: ServerAlertChannel.MasterAdmins,
        took: false,
        said: "Your account has no email address.",
      },
    ];
    await renderIn();

    const dialog: HTMLElement = await sendTest();

    expect(
      fetched.filter((one: { method: string; url: string }): boolean => {
        return one.url.endsWith(SERVER_ALERTS_TEST_ROUTE);
      }),
    ).toHaveLength(1);
    expect(
      within(dialog).getByText(SERVER_ALERTS_COPY.testTitle),
    ).toBeVisible();

    const rows: Array<HTMLElement> = within(
      within(dialog).getByTestId(SERVER_ALERTS_TEST_RESULTS_TEST_ID),
    ).getAllByRole("listitem");

    expect(
      rows.map((row: HTMLElement): string => {
        return row.textContent || "";
      }),
    ).toEqual([
      "Push to master admins' devices: sent.",
      "SMS to the number above: not sent. Twilio error 21608: the number is unverified.",
      "Master admins' own email, sent to you alone for the test: not sent. Your account has no email address.",
    ]);

    // One button, which only closes it.
    expect(
      within(dialog).getAllByRole("button", { name: "Close" }),
    ).toHaveLength(1);
    expect(within(dialog).queryByRole("button", { name: "Cancel" })).toBeNull();

    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await settle();

    expect(screen.queryByTestId("modal")).toBeNull();
  });

  test("with nothing chosen, says so", async () => {
    await renderIn();

    const dialog: HTMLElement = await sendTest();

    expect(dialog).toHaveTextContent(SERVER_ALERTS_COPY.testNothingChosen);
  });
});

describe("in every language", () => {
  const WORDS: Array<string> = [
    SERVER_ALERTS_COPY.title,
    SERVER_ALERTS_COPY.description,
    SERVER_ALERTS_COPY.editButton,
    SERVER_ALERTS_COPY.phoneTitle,
    SERVER_ALERTS_COPY.phoneDescription,
    SERVER_ALERTS_COPY.pushTitle,
    SERVER_ALERTS_COPY.pushDescription,
    // #12787: whom it reaches, and Send Test.
    SERVER_ALERTS_COPY.pushReaches.other,
    `${SERVER_ALERTS_COPY.pushReaches.other}_one`,
    SERVER_ALERTS_COPY.pushReachesNoDevice,
    SERVER_ALERTS_COPY.reachesNobody,
    SERVER_ALERTS_COPY.testTitle,
    SERVER_ALERTS_COPY.testSending,
    SERVER_ALERTS_COPY.testNothingChosen,
    SERVER_ALERTS_COPY.testTook,
    SERVER_ALERTS_COPY.testNotTaken,
    ...Object.values(SERVER_ALERTS_COPY.channels),
    // #12788: what each subject tells, when it last did, and where it goes.
    SERVER_ALERTS_COPY.toldTitle,
    SERVER_ALERTS_COPY.toldNever,
    SERVER_ALERTS_COPY.toldStopped,
    SERVER_ALERTS_COPY.toldOver,
    SERVER_ALERTS_COPY.goesTo,
    SERVER_ALERTS_COPY.goesNowhere,
    ...Object.values(SERVER_ALERTS_COPY.subjects),
    ...Object.values(SERVER_ALERTS_COPY.goesToChannels),
  ];

  test("English holds every word as itself", () => {
    const english: Locale = readLocale("en");

    for (const word of WORDS) {
      expect(english[word]).toBe(
        word.endsWith("_one") ? SERVER_ALERTS_COPY.pushReaches.one : word,
      );
    }
  });

  /*
   * Words a language writes as English does, as AdminOwnPagesStringsLocales
   * reads them: French and German say "SMS".
   */
  const WRITTEN_AS_ENGLISH_IN: Readonly<Record<string, ReadonlyArray<string>>> =
    {
      de: [SERVER_ALERTS_COPY.goesToChannels[ServerAlertChannel.SMS]],
      fr: [SERVER_ALERTS_COPY.goesToChannels[ServerAlertChannel.SMS]],
    };

  test.each(
    ADMIN_DASHBOARD_LANGUAGES.map((code: string) => {
      return [code];
    }),
  )("%s words every one of them", (code: string) => {
    const locale: Locale = readLocale(code);
    const asEnglish: ReadonlyArray<string> = WRITTEN_AS_ENGLISH_IN[code] || [];

    for (const word of WORDS) {
      expect(locale[word]).toBeTruthy();

      if (!asEnglish.includes(word)) {
        expect(locale[word]).not.toBe(word);
      }
    }
  });
});
