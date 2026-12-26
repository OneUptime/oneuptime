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
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import fs from "fs";
import i18next from "i18next";
import path from "path";
import React from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A TEST PAGE STANDS IN FOR THE PAGE OF AN INCIDENT, AN ALERT, OR AN EPISODE
 * OF EITHER (#20121).
 *
 * An episode pages a person by How to Reach Me for episodes of its kind, so
 * the dialog offers a test of each kind, at each severity the project has
 * for it, sends the kind that is picked, and links How to Reach Me on the
 * rules that the test goes by.
 *
 * The dialog and its severities are the real ones, with the shipped
 * Dashboard locales; only the server's answers are stood in for.
 */

configure({ asyncUtilTimeout: 15000 });

const previewMock: MockFunction = getJestMockFunction();
const sendMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageApi",
  () => {
    return {
      __esModule: true,
      default: {
        preview: (...args: Array<unknown>) => {
          return previewMock(...args);
        },
        send: (...args: Array<unknown>) => {
          return sendMock(...args);
        },
        getResult: () => {
          return new Promise(() => {});
        },
      },
    };
  },
);

import SendTestPageModal from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/SendTestPageModal";
import { OnCallTestPageTarget } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageApi";
import {
  OnCallTestPageSeverityOption,
  buildSeverityOptions,
  fromSeverityOptionValue,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageSeverities";
import {
  OnCallTestPageFixLink,
  PAGE_KIND_WORDS,
  getFixLink,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageWords";
import { TestPageResultView } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/TestPageResult";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  ON_CALL_TEST_PAGE_RECORD_KINDS,
  OnCallTestPageDeliveryStatus,
  OnCallTestPageFix,
  OnCallTestPageKind,
  OnCallTestPagePreview,
  OnCallTestPageRecordKind,
  OnCallTestPageResult,
  OnCallTestPageStatus,
  OnCallTestPageStepStatus,
  getOnCallTestPageRuleType,
  getOnCallTestPageSeverityList,
} from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import { StateListType } from "../../../Utils/StateOrder";
import { getShownDropdownValue, openDropdown } from "../../DropdownPicks";
import { DASHBOARD_LANGUAGES } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

function readLocale(locale: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, string>;
}

const LANGUAGES: ReadonlyArray<string> = ["en", "de", "fa"];

const SELF: OnCallTestPageTarget = { kind: "self" };

const SEV_1: string = "7e5b5000-0000-4000-8000-0000000000d1";
const SEV_4: string = "7e5b5000-0000-4000-8000-0000000000d4";
const LOUD: string = "7e5b5000-0000-4000-8000-0000000000a1";

const HOW_TO_REACH_ME_TABS: ReadonlyArray<[OnCallTestPageRecordKind, string]> =
  [
    [OnCallTestPageRecordKind.Incident, ""],
    [OnCallTestPageRecordKind.IncidentEpisode, "?type=incident-episodes"],
    [OnCallTestPageRecordKind.Alert, "?type=alerts"],
    [OnCallTestPageRecordKind.AlertEpisode, "?type=alert-episodes"],
  ];

// Nobody is reached while the person opted out, so the line has its link.
function preview(isReached: boolean): OnCallTestPagePreview {
  return {
    kind: OnCallTestPageKind.Self,
    people: [
      {
        userId: "7e5b5000-0000-4000-8000-0000000000b1",
        userName: "You",
        methods: isReached
          ? [
              {
                channel: OnCallPageChannel.Email,
                address: "you@example.com",
                notifyAfterMinutes: 0,
                isVerified: true,
                canAcknowledge: true,
              },
            ]
          : [],
        hasNoRule: !isReached,
        isOptedOut: !isReached,
        warnings: [],
        warningCodes: [],
      },
    ],
    notPaged: [],
    notPagedCodes: [],
    cost: {
      isPaid: false,
      smsCount: 0,
      callCount: 0,
      whatsAppCount: 0,
      telegramCount: 0,
    },
  };
}

function severity<T extends IncidentSeverity | AlertSeverity>(
  model: T,
  id: string,
  name: string,
): T {
  model.id = new ObjectID(id);
  model.name = name;

  return model;
}

async function readIn(language: string): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });
}

async function openDialog(): Promise<void> {
  render(
    <MemoryRouter>
      <SendTestPageModal target={SELF} onClose={() => {}} />
    </MemoryRouter>,
  );

  await screen.findByTestId("test-page-preview");
}

function picker(): HTMLElement {
  return screen.getByRole("combobox");
}

function textOf(element: Element | null): string {
  return withoutIsolateMarks(element?.textContent || "");
}

async function pick(name: string): Promise<void> {
  openDropdown(picker());

  await act(async () => {
    fireEvent.click(
      screen.getAllByRole("option").find((option: HTMLElement): boolean => {
        return textOf(option) === name;
      })!,
    );
  });

  await waitFor(() => {
    expect(withoutIsolateMarks(getShownDropdownValue(picker()) || "")).toBe(
      name,
    );
  });
  await screen.findByTestId("test-page-preview");
}

function linkOf(testId: string): string {
  return (
    screen.getByTestId(testId).closest("a")?.getAttribute("href") || "no link"
  );
}

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};

  for (const language of LANGUAGES) {
    resources[language] = { translation: readLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  previewMock.mockReset();
  previewMock.mockResolvedValue(preview(true));
  sendMock.mockReset();
  sendMock.mockResolvedValue("7e5b5000-0000-4000-8000-0000000000e1");
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("7e5b5000-0000-4000-8000-000000000001"));
  jest.spyOn(ModelAPI, "getList").mockImplementation(((data: {
    modelType: unknown;
  }): Promise<unknown> => {
    const list: Array<IncidentSeverity | AlertSeverity> =
      data.modelType === AlertSeverity
        ? [severity(new AlertSeverity(), LOUD, "Loud")]
        : [
            severity(new IncidentSeverity(), SEV_1, "Sev 1"),
            severity(new IncidentSeverity(), SEV_4, "Sev 4"),
          ];

    return Promise.resolve({
      data: list,
      count: list.length,
      skip: 0,
      limit: 50,
    });
  }) as never);
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  await readIn("en");
});

describe("the kinds of page a test stands in for", () => {
  test("each runs the rules a real page of its kind runs, at a severity of its own records", () => {
    expect(
      ON_CALL_TEST_PAGE_RECORD_KINDS.map(
        (
          kind: OnCallTestPageRecordKind,
        ): [string, NotificationRuleType, StateListType] => {
          return [
            kind,
            getOnCallTestPageRuleType(kind),
            getOnCallTestPageSeverityList(kind),
          ];
        },
      ),
    ).toEqual([
      [
        "Incident",
        NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
        StateListType.IncidentSeverity,
      ],
      [
        "IncidentEpisode",
        NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
        StateListType.IncidentSeverity,
      ],
      [
        "Alert",
        NotificationRuleType.ON_CALL_EXECUTED_ALERT,
        StateListType.AlertSeverity,
      ],
      [
        "AlertEpisode",
        NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
        StateListType.AlertSeverity,
      ],
    ]);
  });

  test("each is offered at each of its severities, and an option's value names both", () => {
    const options: Array<OnCallTestPageSeverityOption> = buildSeverityOptions({
      incidentSeverities: [
        { id: SEV_1, name: "Sev 1" },
        { id: SEV_4, name: "Sev 4" },
      ],
      alertSeverities: [{ id: LOUD, name: "Loud" }],
    });

    expect(
      options.map((option: OnCallTestPageSeverityOption): string => {
        return `${option.recordKind} ${option.severityName}`;
      }),
    ).toEqual([
      "Incident Sev 1",
      "Incident Sev 4",
      "IncidentEpisode Sev 1",
      "IncidentEpisode Sev 4",
      "Alert Loud",
      "AlertEpisode Loud",
    ]);

    for (const option of options) {
      expect(fromSeverityOptionValue(option.value)).toEqual({
        recordKind: option.recordKind,
        severityId: option.severityId,
      });
    }

    expect(fromSeverityOptionValue(`Monitor:${SEV_1}`)).toBeNull();
    expect(fromSeverityOptionValue("IncidentEpisode:")).toBeNull();
  });

  test("a project whose alerts have no severity is offered no page of an alert or its episode", () => {
    expect(
      buildSeverityOptions({
        incidentSeverities: [{ id: SEV_1, name: "Sev 1" }],
        alertSeverities: [],
      }).map((option: OnCallTestPageSeverityOption): string => {
        return option.recordKind;
      }),
    ).toEqual(["Incident", "IncidentEpisode"]);
  });

  test("each is named in every Dashboard language", () => {
    const keys: Array<string> = Object.values(PAGE_KIND_WORDS).flatMap(
      (words: { group: string; option: string }): Array<string> => {
        return [words.group, words.option];
      },
    );

    for (const language of DASHBOARD_LANGUAGES) {
      const locale: Record<string, string> = readLocale(language);

      for (const key of keys) {
        expect({ language, key, worded: Boolean(locale[key]) }).toEqual({
          language,
          key,
          worded: true,
        });
      }

      // The four stay apart: a page of an episode never reads as its record's.
      expect(
        new Set(
          keys.map((key: string): string => {
            return locale[key]!;
          }),
        ).size,
      ).toBe(keys.length);
    }
  });
});

describe("the dialog", () => {
  test("offers the four kinds as How to Reach Me lays its rules out, and starts with the first severity of an incident", async () => {
    await openDialog();

    expect(getShownDropdownValue(picker())).toBe("Incident: Sev 1");

    openDropdown(picker());

    expect(
      Array.from(document.querySelectorAll(".ou-select__group-heading")).map(
        textOf,
      ),
    ).toEqual(["Incidents", "Incident Episodes", "Alerts", "Alert Episodes"]);
    expect(screen.getAllByRole("option").map(textOf)).toEqual([
      "Incident: Sev 1",
      "Incident: Sev 4",
      "Incident episode: Sev 1",
      "Incident episode: Sev 4",
      "Alert: Loud",
      "Alert episode: Loud",
    ]);
  });

  test.each([
    [
      "Incident episode: Sev 4",
      OnCallTestPageRecordKind.IncidentEpisode,
      SEV_4,
    ],
    ["Alert episode: Loud", OnCallTestPageRecordKind.AlertEpisode, LOUD],
  ])(
    "%s: what it sends is read, and the test is sent, as the page of that episode",
    async (
      name: string,
      recordKind: OnCallTestPageRecordKind,
      severityId: string,
    ) => {
      await openDialog();
      await pick(name);

      expect(previewMock).toHaveBeenLastCalledWith({
        target: SELF,
        severity: { recordKind: recordKind, severityId: severityId },
      });

      await act(async () => {
        fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
      });

      expect(sendMock).toHaveBeenCalledTimes(1);
      expect(sendMock.mock.calls[0]![0]).toMatchObject({
        target: SELF,
        severity: { recordKind: recordKind, severityId: severityId },
      });
    },
  );

  test("links How to Reach Me on the rules that the test goes by", async () => {
    previewMock.mockResolvedValue(preview(false));
    await openDialog();

    expect(linkOf("test-page-how-to-reach-me")).toMatch(
      /\/user-settings\/on-call-rules$/,
    );
    expect(linkOf("test-page-reaches-nobody-fix")).toMatch(
      /\/user-settings\/on-call-rules$/,
    );

    await pick("Alert episode: Loud");

    expect(linkOf("test-page-how-to-reach-me")).toMatch(
      /\/user-settings\/on-call-rules\?type=alert-episodes$/,
    );
    expect(linkOf("test-page-reaches-nobody-fix")).toMatch(
      /\/user-settings\/on-call-rules\?type=alert-episodes$/,
    );
  });

  test.each(["de", "fa"])(
    "in %s, the four kinds are the reader's",
    async (language: string) => {
      await readIn(language);
      await openDialog();
      openDropdown(picker());

      const locale: Record<string, string> = readLocale(language);

      expect(
        Array.from(document.querySelectorAll(".ou-select__group-heading")).map(
          textOf,
        ),
      ).toEqual(
        Object.values(PAGE_KIND_WORDS).map(
          (words: { group: string }): string => {
            return locale[words.group]!;
          },
        ),
      );
    },
  );
});

describe("Open How to Reach Me, beside a message that a rule can put right", () => {
  test.each(HOW_TO_REACH_ME_TABS)(
    "of a test of the page of %s, opens the rules for it",
    (recordKind: OnCallTestPageRecordKind, query: string) => {
      const link: OnCallTestPageFixLink = getFixLink({
        fix: OnCallTestPageFix.OnCallRules,
        channel: OnCallPageChannel.SMS,
        recordKind: recordKind,
      });

      expect(link.pageMap).toBe(PageMap.USER_SETTINGS_ON_CALL_RULES);
      expect(new URLSearchParams(link.query).toString()).toBe(
        query.replace("?", ""),
      );

      const result: OnCallTestPageResult = {
        executionLogId: "7e5b5000-0000-4000-8000-0000000000e1",
        kind: OnCallTestPageKind.Self,
        recordKind: recordKind,
        severityName: "Loud",
        walksEscalation: false,
        status: OnCallTestPageStatus.Failed,
        statusMessage: "",
        startedAt: "2026-12-26T09:00:00.000Z",
        endsAt: "2026-12-26T09:15:00.000Z",
        steps: [
          {
            id: "line-you",
            userName: "You",
            status: OnCallTestPageStepStatus.Failed,
            statusMessage: "",
            deliveries: [
              {
                id: "no-rule",
                channel: OnCallPageChannel.SMS,
                status: OnCallTestPageDeliveryStatus.Failed,
                statusMessage: "",
                canAcknowledge: true,
                sentAt: "2026-12-26T09:00:00.000Z",
                fix: OnCallTestPageFix.OnCallRules,
              },
            ],
          },
        ],
      };

      render(
        <MemoryRouter>
          <TestPageResultView result={result} />
        </MemoryRouter>,
      );

      expect(
        screen
          .getByText("Open How to Reach Me")
          .closest("a")
          ?.getAttribute("href"),
      ).toMatch(
        new RegExp(
          `/user-settings/on-call-rules${query.replace("?", "\\?")}$`,
          "u",
        ),
      );
    },
  );
});
