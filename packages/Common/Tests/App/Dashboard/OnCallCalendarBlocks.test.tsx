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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHAT A BLOCK OF THE FINAL SCHEDULE'S CALENDAR SAYS (#16338).
 *
 * A block names who is on call and, for hours that are someone else's, whose,
 * on a line under it: "Bobby Banks" and "for Alice Archer". It said it on one
 * line, "⇄ Bobby Banks (covering Alice Archer)", which a day's column cut
 * after the first name, and a sentence over the calendar explained the
 * brackets nobody saw.
 *
 * The whole preview is drawn here, its calendar included, at a pinned clock,
 * with only ModelAPI stubbed: what each block shows, what a screen reader
 * hears of it, what a keyboard stops on, and in every language. How the words
 * fall in a block is Chromium's to show (E2E/OnCallPersonColors).
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return {
          toString: (): string => {
            return PROJECT_ID;
          },
        };
      },
    },
  };
});

import CalendarShiftTitle from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/CalendarShiftTitle";
import LayersPreview from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersPreview";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import User from "../../../Models/DatabaseModels/User";
import OneUptimeDate from "../../../Types/Date";
import {
  ENGLISH_DATE_LANGUAGE,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import Dictionary from "../../../Types/Dictionary";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import Timezone from "../../../Types/Timezone";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SCHEDULE_ID: string = "22222222-2222-4222-8222-222222222222";
const FIRST_LAYER: string = "33333333-3333-4333-8333-333333333331";
const SECOND_LAYER: string = "33333333-3333-4333-8333-333333333332";

const ALICE: string = "aaaaaaaa-1111-4111-8111-111111111111";
const BOBBY: string = "bbbbbbbb-2222-4222-8222-222222222222";
const EMORY: string = "cccccccc-3333-4333-8333-333333333333";

const NAMES: Dictionary<string> = {
  [ALICE]: "Alice Archer",
  [BOBBY]: "Bobby Banks",
  [EMORY]: "Emory Evans",
};

const FOR: string = "for {{name}}";
const TIMEOUT_MS: number = 10000;

// A Wednesday: the week drawn is Sunday 6 to Saturday 12 December.
const NOW: Date = new Date("2026-12-09T10:30:00.000Z");

const BLOCK_TEST_ID: string = "layers-preview-calendar-event";
const POPOVER_TEST_ID: string = "layers-preview-shift-popover";

function makeUser(id: string): User {
  const user: User = new User();
  user.id = new ObjectID(id);
  user.name = NAMES[id] as any;
  user.email = `${id}@example.com` as any;
  return user;
}

function aroundTheClock(): RestrictionTimes {
  const times: RestrictionTimes = new RestrictionTimes();
  times.restictionType = RestrictionType.None;
  times.dayRestrictionTimes = null;
  return times;
}

function hoursOfTheDay(from: string, to: string): RestrictionTimes {
  const times: RestrictionTimes = new RestrictionTimes();
  times.restictionType = RestrictionType.Daily;
  times.dayRestrictionTimes = {
    startTime: new Date(`2026-11-02T${from}:00.000Z`),
    endTime: new Date(`2026-11-02T${to}:00.000Z`),
  };
  times.weeklyRestrictionTimes = [];
  return times;
}

// A rotation of a day a person, handed over at 09:00.
function makeLayer(data: {
  id: string;
  order: number;
  hours: RestrictionTimes;
}): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();
  layer.id = new ObjectID(data.id);
  layer.projectId = new ObjectID(PROJECT_ID);
  layer.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
  layer.order = data.order;
  layer.name = `Layer ${data.order}` as any;
  layer.startsAt = new Date("2026-11-02T09:00:00.000Z");
  layer.handOffTime = new Date("2026-11-02T09:00:00.000Z");
  layer.rotation = Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Day,
      intervalCount: { _type: "PositiveNumber", value: 1 },
    },
  } as any) as any;
  layer.restrictionTimes = data.hours as any;
  return layer;
}

function usersOf(
  layerId: string,
  userIds: Array<string>,
): Array<OnCallDutyPolicyScheduleLayerUser> {
  return userIds.map(
    (userId: string, index: number): OnCallDutyPolicyScheduleLayerUser => {
      const layerUser: OnCallDutyPolicyScheduleLayerUser =
        new OnCallDutyPolicyScheduleLayerUser();
      layerUser.id = ObjectID.generate();
      layerUser.onCallDutyPolicyScheduleLayerId = new ObjectID(layerId);
      layerUser.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
      layerUser.projectId = new ObjectID(PROJECT_ID);
      layerUser.order = index + 1;
      layerUser.userId = new ObjectID(userId);
      layerUser.user = makeUser(userId);
      return layerUser;
    },
  );
}

// Emory covers for Alice, from Tuesday to Friday.
function emoryForAlice(): OnCallDutyPolicyUserOverride {
  const override: OnCallDutyPolicyUserOverride =
    new OnCallDutyPolicyUserOverride();
  override.id = new ObjectID("77777777-7777-4777-8777-777777777777");
  override.projectId = new ObjectID(PROJECT_ID);
  override.overrideUserId = new ObjectID(ALICE);
  override.routeAlertsToUserId = new ObjectID(EMORY);
  override.startsAt = new Date("2026-12-08T00:00:00.000Z");
  override.endsAt = new Date("2026-12-11T09:00:00.000Z");
  override.onCallDutyPolicyId = null as any;
  override.overrideUser = makeUser(ALICE);
  override.routeAlertsToUser = makeUser(EMORY);
  return override;
}

function answerReads(overrides: Array<OnCallDutyPolicyUserOverride>): void {
  getListMock.mockImplementation((args: any) => {
    const data: Array<OnCallDutyPolicyUserOverride> =
      args?.modelType?.name === "OnCallDutyPolicyUserOverride" ? overrides : [];

    return Promise.resolve({
      data: data,
      count: data.length,
      skip: 0,
      limit: data.length,
    });
  });
}

function inLanguage(element: ReactElement): ReactElement {
  return <I18nextProvider i18n={i18next}>{element}</I18nextProvider>;
}

/*
 * The preview of a rotation, or of Alice and Bobby taking a day each. The
 * calendar is drawn from the layers first and again once the overrides are
 * read, so with `overrides` it waits for the first cover on it.
 */
async function renderPreview(
  data: {
    overrides?: Array<OnCallDutyPolicyUserOverride> | undefined;
    layers?: Array<OnCallDutyPolicyScheduleLayer> | undefined;
    users?: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> | undefined;
  } = {},
): Promise<void> {
  const overrides: Array<OnCallDutyPolicyUserOverride> = data.overrides || [];

  answerReads(overrides);

  render(
    inLanguage(
      <LayersPreview
        layers={
          data.layers || [
            makeLayer({ id: FIRST_LAYER, order: 1, hours: aroundTheClock() }),
          ]
        }
        allLayerUsers={
          data.users || { [FIRST_LAYER]: usersOf(FIRST_LAYER, [ALICE, BOBBY]) }
        }
        timezone="UTC"
        onCallDutyPolicyScheduleId={new ObjectID(SCHEDULE_ID)}
      />,
    ),
  );

  await waitFor(
    () => {
      expect(screen.getByTestId("layers-preview")).toHaveAttribute(
        "data-overrides",
        "resolved",
      );

      const words: Array<string> = screen
        .getAllByTestId(BLOCK_TEST_ID)
        .map((button: HTMLElement): string => {
          return button.textContent || "";
        });

      expect(
        words.some((each: string): boolean => {
          return each.startsWith("⇄");
        }),
      ).toBe(overrides.length > 0);
    },
    { timeout: TIMEOUT_MS },
  );
}

// Every block's own control, by what it shows.
function blocksShowing(words: string): Array<HTMLElement> {
  return screen
    .getAllByTestId(BLOCK_TEST_ID)
    .filter((button: HTMLElement): boolean => {
      return button.textContent === words;
    });
}

beforeAll(async () => {
  await i18next.init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      ["en", ...DASHBOARD_LANGUAGES].map(
        (
          language: string,
        ): [string, { translation: Record<string, string> }] => {
          return [language, { translation: readDashboardLocale(language) }];
        },
      ),
    ),
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  // Only Date is pinned: timers and waitFor's polling stay real.
  jest.useFakeTimers({
    now: NOW,
    doNotFake: [
      "hrtime",
      "nextTick",
      "performance",
      "queueMicrotask",
      "requestAnimationFrame",
      "cancelAnimationFrame",
      "requestIdleCallback",
      "cancelIdleCallback",
      "setImmediate",
      "clearImmediate",
      "setInterval",
      "clearInterval",
      "setTimeout",
      "clearTimeout",
    ],
  });
  jest.spyOn(OneUptimeDate, "getUserPrefers12HourFormat").mockReturnValue(true);
  OneUptimeDate.setUserTimezone(Timezone.UTC);
  getListMock.mockReset();
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
  OneUptimeDate.setUserTimezone(null);
  setDateDisplayLanguage(ENGLISH_DATE_LANGUAGE);
  await i18next.changeLanguage("en");
});

describe("a block of the final schedule's calendar", () => {
  test("names who is on call and, where someone covers, whose hours they are", async () => {
    await renderPreview({ overrides: [emoryForAlice()] });

    // Alice's turns outside her time away, and Bobby's, are their own.
    expect(blocksShowing("Alice Archer").length).toBeGreaterThan(0);
    expect(blocksShowing("Bobby Banks").length).toBeGreaterThan(0);

    const covers: Array<HTMLElement> = blocksShowing(
      "⇄ Emory Evans for Alice Archer",
    );

    expect(covers.length).toBeGreaterThan(0);

    // Nothing else is on any block.
    expect(
      new Set(
        screen
          .getAllByTestId(BLOCK_TEST_ID)
          .map((button: HTMLElement): string => {
            return button.textContent || "";
          }),
      ),
    ).toEqual(
      new Set([
        "Alice Archer",
        "Bobby Banks",
        "⇄ Emory Evans for Alice Archer",
      ]),
    );
  });

  test("puts no line through the name of whoever is covered: it is not read out, and reads as gone", async () => {
    await renderPreview({ overrides: [emoryForAlice()] });

    for (const block of screen.getAllByTestId(BLOCK_TEST_ID)) {
      expect(block.querySelector("s, del, .line-through")).toBeNull();
    }
  });

  test("no sentence over the calendar has to explain it any more", async () => {
    await renderPreview({ overrides: [emoryForAlice()] });

    expect(document.body.textContent).not.toContain("A block marked");
    expect(document.body.textContent).not.toContain("in brackets");
    // The legend still says who the substitute is there for.
    expect(screen.getByTestId("legend-covering-label")).toHaveTextContent(
      "Covering Alice Archer",
    );
  });

  test("a screen reader hears who, for whom and when, though the block's time is out of its button", async () => {
    await renderPreview({ overrides: [emoryForAlice()] });

    const labels: Array<string> = screen
      .getAllByTestId(BLOCK_TEST_ID)
      .map((button: HTMLElement): string => {
        return button.getAttribute("aria-label") || "";
      });

    expect(labels).toContain(
      "Emory Evans, for Alice Archer, Tue, Dec 8, 9:00 AM → Wed, Dec 9, 9:00 AM",
    );
    expect(labels).toContain(
      "Bobby Banks, Wed, Dec 9, 9:00 AM → Thu, Dec 10, 9:00 AM",
    );

    // The words a block shows are in what it is called (WCAG 2.5.3).
    for (const button of screen.getAllByTestId(BLOCK_TEST_ID)) {
      const label: string = button.getAttribute("aria-label") || "";

      for (const name of Object.values(NAMES)) {
        if (button.textContent?.includes(name)) {
          expect(label).toContain(name);
        }
      }
    }
  });

  test("a keyboard stops on a block once, on the button that opens it", async () => {
    await renderPreview({ overrides: [emoryForAlice()] });

    for (const button of screen.getAllByTestId(BLOCK_TEST_ID)) {
      const block: HTMLElement = button.closest<HTMLElement>(".rbc-event")!;

      expect(button.tagName).toBe("BUTTON");
      expect(within(block).getAllByRole("button")).toEqual([button]);
      expect(block).toHaveAttribute("tabindex", "-1");
      expect(block).not.toHaveAttribute("role");
    }
  });

  test("its button says it opens something, and whether that is open", async () => {
    await renderPreview();

    const [first, second] = screen.getAllByTestId(BLOCK_TEST_ID) as [
      HTMLElement,
      HTMLElement,
    ];

    expect(first).toHaveAttribute("aria-haspopup", "dialog");
    expect(first).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(first);
    await screen.findByTestId(POPOVER_TEST_ID);

    expect(first).toHaveAttribute("aria-expanded", "true");
    expect(second).toHaveAttribute("aria-expanded", "false");
    // The same button: the block was drawn again in place.
    expect(first).toBeInTheDocument();

    fireEvent.click(first);

    expect(first).toHaveAttribute("aria-expanded", "false");
  });

  /*
   * The engine ends a shift one second before a layer above it takes over.
   * Its block read "9:00 AM - 11:59 AM" right over one that starts at 12.
   */
  test("ends when the next begins, on the minute", async () => {
    await renderPreview({
      layers: [
        makeLayer({
          id: FIRST_LAYER,
          order: 1,
          hours: hoursOfTheDay("12:00", "14:00"),
        }),
        makeLayer({ id: SECOND_LAYER, order: 2, hours: aroundTheClock() }),
      ],
      users: {
        [FIRST_LAYER]: usersOf(FIRST_LAYER, [EMORY]),
        [SECOND_LAYER]: usersOf(SECOND_LAYER, [ALICE, BOBBY]),
      },
    });

    const times: Array<string> = Array.from(
      document.querySelectorAll(".rbc-event-label"),
    ).map((label: Element): string => {
      return label.textContent || "";
    });

    expect(times.length).toBeGreaterThan(0);

    for (const time of times) {
      expect(time).not.toContain(":59");
    }

    // The same in what a screen reader hears.
    for (const button of screen.getAllByTestId(BLOCK_TEST_ID)) {
      expect(button.getAttribute("aria-label")).not.toContain(":59");
    }

    expect(blocksShowing("Emory Evans")[0]!.getAttribute("aria-label")).toMatch(
      /, 12:00 PM – 2:00 PM$/,
    );
  });

  test("in a month its block says when only to a screen reader: the label is on the button there too", async () => {
    await renderPreview({ overrides: [emoryForAlice()] });

    fireEvent.click(screen.getByRole("button", { name: "Month" }));

    await waitFor(() => {
      expect(document.querySelector(".rbc-month-view")).not.toBeNull();
      expect(
        blocksShowing("⇄ Emory Evans for Alice Archer").length,
      ).toBeGreaterThan(0);
    });

    expect(
      blocksShowing("⇄ Emory Evans for Alice Archer")[0]!.getAttribute(
        "aria-label",
      ),
    ).toMatch(/^Emory Evans, for Alice Archer, .+ → .+$/);
  });
});

describe("in the reader's language", () => {
  // A cover's words as its block shows them, without the marker.
  async function coverIn(language: string): Promise<HTMLElement> {
    await i18next.changeLanguage(language);
    setDateDisplayLanguage(language);

    return render(
      inLanguage(
        <CalendarShiftTitle
          userName={NAMES[EMORY]!}
          coversForUserName={NAMES[ALICE]}
        />,
      ),
    ).container;
  }

  test.each(
    DASHBOARD_LANGUAGES.map((language: string): [string] => {
      return [language];
    }),
  )("%s says whose hours they are", async (language: string) => {
    expect(isWordedInDashboardLocale(FOR, language)).toBe(true);

    const words: string = readDashboardLocale(language)[FOR]!;

    expect(placeholdersOf(words)).toEqual(["{{name}}"]);

    const container: HTMLElement = await coverIn(language);

    expect(container).toHaveTextContent(
      `⇄ Emory Evans ${words.replace("{{name}}", "Alice Archer")}`,
    );

    /*
     * A block one line high lays the subtitle's pieces side by side: each is
     * an element, and one left as bare text would not give way or be cut.
     */
    const subtitle: Element = container.querySelector(
      ".oneuptime-calendar-event-subtitle",
    )!;

    for (const piece of Array.from(subtitle.childNodes)) {
      expect({
        piece: piece.textContent,
        isElement: piece.nodeType === Node.ELEMENT_NODE,
      }).toEqual({ piece: piece.textContent, isElement: true });
    }

    // The name in it keeps its own reading on a page of either direction.
    expect(subtitle.querySelector("bdi")).toHaveTextContent("Alice Archer");
  });

  test("German reads the block and its button's name in German", async () => {
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(false);
    await i18next.changeLanguage("de");
    setDateDisplayLanguage("de");
    await renderPreview({ overrides: [emoryForAlice()] });

    const [cover] = blocksShowing("⇄ Emory Evans vertritt Alice Archer");

    expect(cover).toBeDefined();
    expect(cover!.getAttribute("aria-label")).toMatch(
      /^Emory Evans, vertritt Alice Archer, D[io]\., /,
    );
  });

  test("Persian joins what its button is called with its own comma", async () => {
    await i18next.changeLanguage("fa");
    setDateDisplayLanguage("fa");
    await renderPreview({ overrides: [emoryForAlice()] });

    const [cover] = blocksShowing("⇄ Emory Evans به‌جای Alice Archer");

    expect(cover).toBeDefined();
    expect(cover!.getAttribute("aria-label")).toMatch(
      /^Emory Evans، به‌جای Alice Archer، /,
    );
  });
});
