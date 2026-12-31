import "@testing-library/jest-dom";
import {
  afterEach,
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
import React, { ReactElement } from "react";

/*
 * A status page's Advanced -> Advanced Settings page, wired: the one "What
 * your status page shows" card for this page, then the forms it attaches,
 * then its JSON export, then Archive, last. It used to be six cards with an
 * Edit dialog each before the Archive card, and the JSON export lived on a
 * page no menu linked to. Two more cards with an Edit dialog - Overall
 * Uptime Percent and Downtime Monitor Statuses, from Branding's Overview Page
 * screen - sat under the card until they became rows of its uptime row,
 * where the number of days the uptime covers already was.
 *
 * The cards are recorded rather than drawn (each has a suite of its own);
 * what matters here is what the page hands them, in what order, and that
 * nothing else is on it.
 *
 * The Forms card (#13478) sits right under what the page shows: the forms
 * attached to the status page, so its visitors can submit requests and
 * follow them up in the Requests tab the page shows once one is attached.
 * It came in drawn, and the page sent its reads here - the status page and
 * the project's forms - which Tests/jest.setup.ts refuses. Its own suite
 * (StatusPageFormsCard.test.tsx) draws it over stand-ins for those reads;
 * here it is recorded like the rest, so the page sends nothing.
 *
 * What few pages use waits folded under More settings, between what the page
 * shows and the export: "Please audit the entire project for advanced
 * features just like these and move them to More as well" - the maintainer.
 * That is measuring the page's uptime during service hours (#1599), and
 * hiding the Powered by OneUptime line, an Enterprise feature. Folded, the
 * header names both, with the hours, and says "Off" while the line is
 * hidden; a link to #service-hours or #powered-by-oneuptime opens it there.
 */

type Recorded = { name: string; props: Record<string, unknown> };

const recorded: Array<Recorded> = [];

(
  globalThis as unknown as { __advancedSettingsRecorded: Array<Recorded> }
).__advancedSettingsRecorded = recorded;

type Recorder = (
  name: string,
) => (props: Record<string, unknown>) => ReactElement;

const mockRecorder: Recorder = (name: string) => {
  return (props: Record<string, unknown>): ReactElement => {
    (
      globalThis as unknown as { __advancedSettingsRecorded: Array<Recorded> }
    ).__advancedSettingsRecorded.push({ name: name, props: props });

    const react: typeof React = jest.requireActual("react") as typeof React;

    return react.createElement("div", {
      "data-testid": "recorded-card",
      "data-card":
        name === "card-model-detail"
          ? `${name}: ${String(props["name"])}`
          : name,
    });
  };
};

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageDisplaySettingsCard",
  () => {
    return { __esModule: true, default: mockRecorder("display-settings") };
  },
);

// The forms the status page attaches (#13478), right under what it shows.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageFormsCard",
  () => {
    return { __esModule: true, default: mockRecorder("forms") };
  },
);

/*
 * The Powered by OneUptime line has a card of its own, folded under More
 * settings: hiding it is an Enterprise feature, behind a core shell
 * EnterpriseSettingShells holds.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPagePoweredBySettings",
  () => {
    return { __esModule: true, default: mockRecorder("powered-by") };
  },
);

// The hours the page's uptime is measured over, folded there too (#1599).
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ServiceHours/ServiceHoursCard",
  () => {
    return {
      ...(jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Components/ServiceHours/ServiceHoursCard",
      ) as Record<string, unknown>),
      __esModule: true,
      default: mockRecorder("service-hours"),
    };
  },
);

jest.mock("../../../UI/Components/ImportExport/ExportModelCard", () => {
  return { __esModule: true, default: mockRecorder("export") };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/ArchiveResourceCard",
  () => {
    return { __esModule: true, default: mockRecorder("archive") };
  },
);

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return { __esModule: true, default: mockRecorder("card-model-detail") };
});

import StatusPageSettings, {
  STATUS_PAGE_SETTINGS_MORE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/StatusPageSettings";
import { SERVICE_HOURS_TITLE } from "../../../../App/FeatureSet/Dashboard/src/Components/ServiceHours/ServiceHoursFormFields";
import StatusPagePoweredByCopy, {
  STATUS_PAGE_POWERED_BY_PLACE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPagePoweredByCopy";
import {
  listedNames,
  setChips,
} from "../../UI/Components/FoldedSection/FoldedSectionQueries";
import { STATUS_PAGE_ARCHIVE_COPY } from "../../../../App/FeatureSet/Dashboard/src/Components/Archive/ResourceArchiveCopy";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { ServiceHoursOfRecord } from "../../../Utils/ServiceHours";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const STATUS_PAGE_ID: string = "22222222-2222-4222-8222-222222222222";

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route("/dashboard"),
  currentProject: null,
  hasPaymentMethod: false,
};

beforeEach(() => {
  recorded.length = 0;

  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(STATUS_PAGE_ID));
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function renderPage(): Promise<void> {
  await act(async () => {
    render(<StatusPageSettings {...PAGE_PROPS} />);
  });
}

function propsOf(name: string): Record<string, unknown> {
  const card: Recorded | undefined = recorded.find((entry: Recorded) => {
    return entry.name === name;
  });

  expect(card).toBeDefined();

  return card!.props;
}

describe("Advanced Settings", () => {
  /*
   * The forms come right after what the page shows: attaching one adds to
   * the page its visitors see (a Requests tab), as the card above does, so
   * it comes before what is folded and what is done to the page as a whole.
   */
  test("is what the page shows, the forms its visitors submit requests through, its service hours, the Powered by line, its export, then Archive, in that order", async () => {
    await renderPage();

    expect(
      screen
        .getAllByTestId("recorded-card")
        .map((element: HTMLElement): string | null => {
          return element.getAttribute("data-card");
        }),
    ).toEqual([
      "display-settings",
      "forms",
      "service-hours",
      "powered-by",
      "export",
      "archive",
    ]);
  });

  test("the What your status page shows card is for this status page", async () => {
    await renderPage();

    expect(
      (propsOf("display-settings")["statusPageId"] as ObjectID).toString(),
    ).toBe(STATUS_PAGE_ID);
  });

  test("the Forms card, under it, attaches forms to this status page", async () => {
    await renderPage();

    expect((propsOf("forms")["statusPageId"] as ObjectID).toString()).toBe(
      STATUS_PAGE_ID,
    );
  });

  test("the Service Hours card, under it, is this status page's", async () => {
    await renderPage();

    const props: Record<string, unknown> = propsOf("service-hours");

    expect(props["modelType"]).toBe(StatusPage);
    expect((props["modelId"] as ObjectID).toString()).toBe(STATUS_PAGE_ID);
  });

  test("the Powered by OneUptime card, under it, is for this status page", async () => {
    await renderPage();

    expect((propsOf("powered-by")["statusPageId"] as ObjectID).toString()).toBe(
      STATUS_PAGE_ID,
    );
  });

  test("exports this status page", async () => {
    await renderPage();

    const props: Record<string, unknown> = propsOf("export");

    expect(props["modelType"]).toBe(StatusPage);
    expect((props["modelId"] as ObjectID).toString()).toBe(STATUS_PAGE_ID);
  });

  test("archives this status page, with the status page's own words, back to the list", async () => {
    await renderPage();

    const props: Record<string, unknown> = propsOf("archive");

    expect(props["modelType"]).toBe(StatusPage);
    expect((props["modelId"] as ObjectID).toString()).toBe(STATUS_PAGE_ID);
    expect(props["singularName"]).toBe(STATUS_PAGE_ARCHIVE_COPY.singularName);
    expect(props["archiveCardDescription"]).toBe(
      STATUS_PAGE_ARCHIVE_COPY.archiveCardDescription,
    );
    expect(props["unarchiveCardDescription"]).toBe(
      STATUS_PAGE_ARCHIVE_COPY.unarchiveCardDescription,
    );
    expect(props["archiveConfirmMessage"]).toBe(
      STATUS_PAGE_ARCHIVE_COPY.archiveConfirmMessage,
    );
    expect(props["unarchiveConfirmMessage"]).toBe(
      STATUS_PAGE_ARCHIVE_COPY.unarchiveConfirmMessage,
    );
    expect((props["listRoute"] as Route).toString()).toBe(
      `/dashboard/${PROJECT_ID}/status-pages`,
    );
  });

  /*
   * The overall uptime % and the downtime statuses are rows of the card's
   * uptime row (its own suite draws them): what the page shows has no card
   * with a dialog, so no card holds a column the project's plan may not
   * change beside one it may. The folded service hours have one
   * (ServiceHoursCard.test.tsx): their days, times and zone are only right
   * together, so they are changed, checked and saved as one.
   */
  test("has no card with an Edit dialog of its own", async () => {
    await renderPage();

    expect(
      recorded.filter((entry: Recorded) => {
        return entry.name === "card-model-detail";
      }),
    ).toEqual([]);
    expect(screen.queryByRole("button", { name: /edit/i })).toBeNull();
  });

  test("the card it hands the status page to is the only one about what the page shows", async () => {
    await renderPage();

    expect(
      recorded
        .map((entry: Recorded): string => {
          return entry.name;
        })
        .filter((name: string): boolean => {
          return name === "display-settings";
        }),
    ).toHaveLength(1);
  });
});

describe("the service hours and the Powered by OneUptime line, under More settings", () => {
  function fold(): HTMLElement {
    return screen.getByTestId(STATUS_PAGE_SETTINGS_MORE_TEST_ID);
  }

  function header(): HTMLElement {
    return within(fold()).getByRole("button", { name: "More settings" });
  }

  // What the Powered by shell reads, handed to the page as the shell would.
  async function report(isShown: boolean): Promise<void> {
    const onPoweredByChange: (isShown: boolean) => void = propsOf("powered-by")[
      "onPoweredByChange"
    ] as (isShown: boolean) => void;

    await act(async () => {
      onPoweredByChange(isShown);
    });
  }

  // What the Service Hours card reads, handed to the page as it would.
  async function readHours(record: ServiceHoursOfRecord): Promise<void> {
    const onRead: (record: ServiceHoursOfRecord) => void = propsOf(
      "service-hours",
    )["onRead"] as (record: ServiceHoursOfRecord) => void;

    await act(async () => {
      onRead(record);
    });
  }

  function cardsIn(container: HTMLElement): Array<string | null> {
    return within(container)
      .getAllByTestId("recorded-card")
      .map((element: HTMLElement): string | null => {
        return element.getAttribute("data-card");
      });
  }

  afterEach(() => {
    window.history.replaceState(null, "", "#");
  });

  test("holds those two cards alone: what the page shows, its forms, the export and Archive stay outside", async () => {
    await renderPage();

    expect(cardsIn(fold())).toEqual(["service-hours", "powered-by"]);
    expect(fold()).not.toHaveTextContent("display-settings");
  });

  /*
   * Open, the header is its title alone: each card under it says what it
   * is ("Whether the footer of this status page says Powered by
   * OneUptime."), so a line of the fold's own would say it twice.
   */
  test("is folded, names the cards it holds, and once open lets each speak for itself", async () => {
    await renderPage();

    expect(header()).toHaveAttribute("aria-expanded", "false");
    expect(listedNames(header())).toEqual([
      SERVICE_HOURS_TITLE,
      StatusPagePoweredByCopy.cardTitle,
    ]);
    expect(setChips(fold())).toEqual([]);

    fireEvent.click(header());

    expect(header()).toHaveAttribute("aria-expanded", "true");
    expect(header()).toHaveTextContent(/^More settings$/);
    expect(
      within(header()).queryByTestId("folded-section-description"),
    ).toBeNull();
    // The title sits level with the icon beside it.
    expect(header().className).toContain("items-center");
  });

  test("a page measured during service hours says which, folded: Service Hours: Mon–Fri 09:00–17:00", async () => {
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(false);

    await renderPage();
    await readHours({
      serviceHours: WorkingHours.getDefaultHours({ timezone: "Europe/London" }),
      serviceHoursTimezone: "Europe/London",
    });

    expect(
      setChips(fold()).map((chip: string): string => {
        // The marks that keep a range on one line.
        return chip.replace(/\u2060/g, "");
      }),
    ).toEqual(["Service Hours: Mon–Fri 09:00–17:00"]);
    expect(header()).toHaveAttribute("aria-expanded", "false");

    // Around the clock again: no longer marked.
    await readHours({ serviceHours: null });

    expect(setChips(fold())).toEqual([]);
  });

  test("the shell is handed a way to say whether visitors see the line", async () => {
    await renderPage();

    expect(typeof propsOf("powered-by")["onPoweredByChange"]).toBe("function");
  });

  test("while the line is shown - where every page starts - nothing is marked", async () => {
    await renderPage();
    await report(true);

    expect(setChips(fold())).toEqual([]);
  });

  test("while the line is hidden, folded, it says so: Powered by OneUptime: Off", async () => {
    await renderPage();
    await report(false);

    expect(setChips(fold())).toEqual([
      `${StatusPagePoweredByCopy.cardTitle}: Off`,
    ]);
    // Saying so does not open it.
    expect(header()).toHaveAttribute("aria-expanded", "false");

    // Shown again: no longer marked.
    await report(true);

    expect(setChips(fold())).toEqual([]);
  });

  test("opened at #service-hours or #powered-by-oneuptime, it opens there", async () => {
    expect(STATUS_PAGE_POWERED_BY_PLACE).toBe("powered-by-oneuptime");

    for (const place of ["service-hours", STATUS_PAGE_POWERED_BY_PLACE]) {
      window.history.replaceState(null, "", `#${place}`);

      await renderPage();

      expect(header()).toHaveAttribute("aria-expanded", "true");
      cleanup();
    }
  });

  test("opened at any other place, it stays folded", async () => {
    window.history.replaceState(null, "", "#what-your-status-page-shows");

    await renderPage();

    expect(header()).toHaveAttribute("aria-expanded", "false");
  });
});
