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
import { Location } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { allowStateChanges } from "./StateChangePermission";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return React.createElement("div", {
        "data-testid": "state-change-modal",
      });
    },
  };
});

import ChangeAlertState from "../../../../App/FeatureSet/Dashboard/src/Components/Alert/ChangeState";
import ChangeAlertEpisodeState from "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/ChangeState";
import { EVENT_HEADER_TEST_IDS } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout";
import ChangeIncidentState from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/ChangeState";
import ChangeIncidentEpisodeState from "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/ChangeState";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeStateTimeline from "../../../Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeStateTimeline from "../../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Label from "../../../Models/DatabaseModels/Label";
import Project from "../../../Models/DatabaseModels/Project";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * #13775: A STATE THAT IS ONLY FOR SOME LABELS IS NOWHERE IN THE HEADER OF A
 * RECORD THAT HAS NONE OF THEM.
 *
 * The project of the issue: between Acknowledged and Resolved stand the three
 * steps of a certificate's renewal, for the label "certificate" alone. A
 * header has three places that name a state - the step track, the main
 * button, and the Change State menu joined to it - and all three agree:
 *
 *   - on a full disk's alert there are Created, Acknowledged and Resolved,
 *     and the button after Acknowledge is Resolve;
 *   - on a certificate's there are all six, and the next one is the button;
 *   - a record that stands in a step it would no longer be offered shows it
 *     as its state, and is moved on from there;
 *   - labels nobody read limit nothing.
 *
 * An alert's and an incident's page hands the header the record's labels; an
 * episode's header reads the episode, and its labels with it.
 */

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const RECORD_ID: string = "11111111-1111-4111-8111-111111111111";
const CERTIFICATE_LABEL: string = "33333333-3333-4333-8333-333333333331";
const DISK_LABEL: string = "33333333-3333-4333-8333-333333333332";

const CREATED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const ACKNOWLEDGED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
const CSR_SENT: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3";
const RECEIVED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa4";
const DEPLOYED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa5";
const RESOLVED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa6";

const TITLE: string = "The certificate of shop.example.com expires";
const START: Date = new Date("2026-09-14T18:00:00.000Z");

const STATE_NAMES: Record<string, string> = {
  [CREATED]: "Created",
  [ACKNOWLEDGED]: "Acknowledged",
  [CSR_SENT]: "CSR Sent to Customer",
  [RECEIVED]: "Certificate Received",
  [DEPLOYED]: "Certificate Deployed",
  [RESOLVED]: "Resolved",
};

const EVERY_STATE: Array<string> = Object.values(STATE_NAMES);
const STATES_FOR_EVERY_RECORD: Array<string> = [
  "Created",
  "Acknowledged",
  "Resolved",
];

const FLAGS: Record<
  string,
  "isCreatedState" | "isAcknowledgedState" | "isResolvedState"
> = {
  [CREATED]: "isCreatedState",
  [ACKNOWLEDGED]: "isAcknowledgedState",
  [RESOLVED]: "isResolvedState",
};

function labelsOf(ids: Array<string>): Array<Label> {
  return ids.map((id: string): Label => {
    const label: Label = new Label();
    label.id = new ObjectID(id);
    return label;
  });
}

function statesOf<T extends IncidentState | AlertState>(
  stateModel: new () => T,
): Array<T> {
  return Object.keys(STATE_NAMES).map((id: string, index: number): T => {
    const state: T = new stateModel();
    state.id = new ObjectID(id);
    state.name = STATE_NAMES[id]!;
    state.color = new Color("#6366f1");
    state.order = index + 1;

    const flag:
      | "isCreatedState"
      | "isAcknowledgedState"
      | "isResolvedState"
      | undefined = FLAGS[id];

    if (flag) {
      state[flag] = true;
    }

    // The API answers a list of labels for every state, empty where it has none.
    state.onlyForLabels = flag ? [] : labelsOf([CERTIFICATE_LABEL]);
    return state;
  });
}

type StateTimeline =
  | IncidentStateTimeline
  | AlertStateTimeline
  | IncidentEpisodeStateTimeline
  | AlertEpisodeStateTimeline;

function timelineOf<T extends StateTimeline>(
  timelineModel: new () => T,
  stateIdField: "incidentStateId" | "alertStateId",
  path: Array<string>,
): Array<T> {
  return path.map((stateId: string, index: number): T => {
    const row: T = new timelineModel();
    (row as unknown as Record<string, unknown>)[stateIdField] = new ObjectID(
      stateId,
    );
    row.startsAt = new Date(START.getTime() + index * 10 * 60 * 1000);
    return row;
  });
}

interface Shown {
  // The states the record went through, in order.
  path: Array<string>;
  // The record's labels; undefined: nobody read them.
  labels: Array<string> | undefined;
}

interface HeaderKind {
  noun: string;
  // How the ids of its buttons start.
  buttons: string;
  stateModel: typeof IncidentState | typeof AlertState;
  // An episode's header reads the episode, and with it the labels.
  episodeModel?: typeof IncidentEpisode | typeof AlertEpisode | undefined;
  element: (shown: Shown) => ReactElement;
  // On its own, as it is drawn where no page reads for it.
  elementOnItsOwn: () => ReactElement;
}

const KINDS: Array<HeaderKind> = [
  {
    noun: "incident",
    buttons: "incident",
    stateModel: IncidentState,
    element: (shown: Shown): ReactElement => {
      return (
        <ChangeIncidentState
          incidentId={new ObjectID(RECORD_ID)}
          title={TITLE}
          eventStartsAt={START}
          states={statesOf(IncidentState)}
          stateTimeline={timelineOf(
            IncidentStateTimeline,
            "incidentStateId",
            shown.path,
          )}
          labels={shown.labels && labelsOf(shown.labels)}
          onActionComplete={(): void => {}}
        />
      );
    },
    elementOnItsOwn: (): ReactElement => {
      return (
        <ChangeIncidentState
          incidentId={new ObjectID(RECORD_ID)}
          title={TITLE}
          onActionComplete={(): void => {}}
        />
      );
    },
  },
  {
    noun: "alert",
    buttons: "alert",
    stateModel: AlertState,
    element: (shown: Shown): ReactElement => {
      return (
        <ChangeAlertState
          alertId={new ObjectID(RECORD_ID)}
          title={TITLE}
          eventStartsAt={START}
          states={statesOf(AlertState)}
          stateTimeline={timelineOf(
            AlertStateTimeline,
            "alertStateId",
            shown.path,
          )}
          labels={shown.labels && labelsOf(shown.labels)}
          onActionComplete={(): void => {}}
        />
      );
    },
    elementOnItsOwn: (): ReactElement => {
      return (
        <ChangeAlertState
          alertId={new ObjectID(RECORD_ID)}
          title={TITLE}
          onActionComplete={(): void => {}}
        />
      );
    },
  },
  {
    noun: "incident episode",
    buttons: "episode",
    stateModel: IncidentState,
    episodeModel: IncidentEpisode,
    element: (shown: Shown): ReactElement => {
      return (
        <ChangeIncidentEpisodeState
          episodeId={new ObjectID(RECORD_ID)}
          states={statesOf(IncidentState)}
          stateTimeline={timelineOf(
            IncidentEpisodeStateTimeline,
            "incidentStateId",
            shown.path,
          )}
          onActionComplete={(): void => {}}
        />
      );
    },
    elementOnItsOwn: (): ReactElement => {
      return (
        <ChangeIncidentEpisodeState
          episodeId={new ObjectID(RECORD_ID)}
          onActionComplete={(): void => {}}
        />
      );
    },
  },
  {
    noun: "alert episode",
    buttons: "episode",
    stateModel: AlertState,
    episodeModel: AlertEpisode,
    element: (shown: Shown): ReactElement => {
      return (
        <ChangeAlertEpisodeState
          episodeId={new ObjectID(RECORD_ID)}
          states={statesOf(AlertState)}
          stateTimeline={timelineOf(
            AlertEpisodeStateTimeline,
            "alertStateId",
            shown.path,
          )}
          onActionComplete={(): void => {}}
        />
      );
    },
    elementOnItsOwn: (): ReactElement => {
      return (
        <ChangeAlertEpisodeState
          episodeId={new ObjectID(RECORD_ID)}
          onActionComplete={(): void => {}}
        />
      );
    },
  },
];

// The episode as the server answers the header's own read of it.
function serveEpisode(
  kind: HeaderKind,
  labels: Array<string> | undefined,
): void {
  getItemMock.mockImplementation(() => {
    const episode: IncidentEpisode | AlertEpisode = new kind.episodeModel!();
    episode.id = new ObjectID(RECORD_ID);
    episode.title = TITLE;
    episode.createdAt = START;

    if (labels) {
      episode.labels = labelsOf(labels);
    }

    return Promise.resolve(episode);
  });
}

async function show(kind: HeaderKind, shown: Shown): Promise<void> {
  if (kind.episodeModel) {
    serveEpisode(kind, shown.labels);
  }

  render(kind.element(shown));
  await screen.findByRole("heading", { level: 2, name: TITLE });
  await act(async () => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

// The steps of the track under the title, in order.
function trackNames(): Array<string> {
  return Array.from(
    screen.getByTestId(EVENT_HEADER_TEST_IDS.track).querySelectorAll("li"),
  ).map((step: HTMLElement): string => {
    return step.textContent || "";
  });
}

function currentStep(): string | undefined {
  return (
    screen
      .getByTestId(EVENT_HEADER_TEST_IDS.track)
      .querySelector('[aria-current="step"]')?.textContent || undefined
  );
}

// The states in the menu joined to the main button, in order.
function menuNames(): Array<string> {
  fireEvent.click(screen.getByRole("button", { name: "Change State" }));

  return Array.from(
    screen.getByRole("menu").querySelectorAll<HTMLElement>('[role="menuitem"]'),
  )
    .filter((element: HTMLElement): boolean => {
      return !element.querySelector('[role="menuitem"]');
    })
    .map((element: HTMLElement): string => {
      return element.textContent?.trim() || "";
    });
}

// Every button that moves the record, in order, by its words.
function buttonNames(): Array<string> {
  return within(screen.getByRole("group", { name: "Event actions" }))
    .getAllByRole("button")
    .map((button: HTMLElement): string => {
      return button.getAttribute("aria-label") || button.textContent || "";
    })
    .filter((name: string): boolean => {
      return name !== "Change State" && name !== "Declare Incident";
    });
}

function lastSelectOf(mock: MockFunction): Record<string, unknown> {
  const calls: Array<Array<unknown>> = mock.mock.calls as Array<Array<unknown>>;

  return (calls[calls.length - 1]![0] as { select: Record<string, unknown> })
    .select;
}

beforeEach(() => {
  PermissionGate.clearPermissionPropsCache();

  const project: Project = new Project();
  project.id = new ObjectID(PROJECT_ID);

  jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(project);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  allowStateChanges();

  // The note templates of the dialog, and nothing else.
  getListMock.mockImplementation(() => {
    return Promise.resolve({ data: [], count: 0, skip: 0, limit: 99 });
  });

  const path: string = `/dashboard/${PROJECT_ID}/alerts/${RECORD_ID}`;

  window.history.pushState({}, "", path);
  Navigation.setLocation({
    pathname: path,
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);
});

afterEach(() => {
  cleanup();
  getItemMock.mockReset();
  getListMock.mockReset();
  jest.restoreAllMocks();
});

describe.each(KINDS)(
  "the $noun header, in a project with states for one label",
  (kind: HeaderKind) => {
    test.each([
      { which: "another label", labels: [DISK_LABEL] },
      { which: "no label at all", labels: [] },
    ])(
      "a record with $which walks down the states that are for every record",
      async (record: { labels: Array<string> }) => {
        await show(kind, {
          path: [CREATED, ACKNOWLEDGED],
          labels: record.labels,
        });

        expect(trackNames()).toEqual(STATES_FOR_EVERY_RECORD);
        expect(currentStep()).toBe("Acknowledged");
        // Never "Mark as CSR Sent to Customer": the next state is not its own.
        expect(buttonNames()).toEqual(["Resolve"]);
        expect(
          document.getElementById(`${kind.buttons}-next-state-btn`),
        ).toBeNull();

        for (const name of [
          "CSR Sent to Customer",
          "Certificate Received",
          "Certificate Deployed",
        ]) {
          expect(document.body).not.toHaveTextContent(name);
        }
      },
    );

    test("a record with the label walks down all of them, the next one its main button", async () => {
      await show(kind, {
        path: [CREATED, ACKNOWLEDGED],
        labels: [DISK_LABEL, CERTIFICATE_LABEL],
      });

      expect(trackNames()).toEqual(EVERY_STATE);
      expect(buttonNames()).toEqual([
        "Mark as CSR Sent to Customer",
        "Resolve",
      ]);
      expect(
        document.getElementById(`${kind.buttons}-next-state-btn`),
      ).not.toBeNull();

      expect(menuNames()).toEqual(
        expect.arrayContaining([
          "Certificate Received",
          "Certificate Deployed",
        ]),
      );
    });

    test("a record in a step it would no longer be offered shows it, and moves on", async () => {
      await show(kind, {
        path: [CREATED, ACKNOWLEDGED, CSR_SENT],
        labels: [DISK_LABEL],
      });

      // Where it stands is true whatever its labels are by now.
      expect(trackNames()).toEqual([
        "Created",
        "Acknowledged",
        "CSR Sent to Customer",
        "Resolved",
      ]);
      expect(currentStep()).toBe("CSR Sent to Customer");
      expect(buttonNames()).toEqual(["Resolve"]);

      fireEvent.click(screen.getByRole("button", { name: "Resolve" }));
      expect(screen.getByTestId("state-change-modal")).toBeInTheDocument();
    });

    test("labels nobody read limit nothing", async () => {
      await show(kind, { path: [CREATED, ACKNOWLEDGED], labels: undefined });

      expect(trackNames()).toEqual(EVERY_STATE);
      expect(buttonNames()).toEqual([
        "Mark as CSR Sent to Customer",
        "Resolve",
      ]);
    });

    test("on its own, it reads the labels each state is only for", async () => {
      if (kind.episodeModel) {
        serveEpisode(kind, []);
      }

      render(kind.elementOnItsOwn());
      await screen.findByRole("heading", { level: 2, name: TITLE });

      const stateReads: Array<Record<string, unknown>> = (
        getListMock.mock.calls as Array<Array<unknown>>
      )
        .map((call: Array<unknown>) => {
          return call[0] as {
            modelType: unknown;
            select: Record<string, unknown>;
          };
        })
        .filter((read: { modelType: unknown }): boolean => {
          return read.modelType === kind.stateModel;
        })
        .map((read: { select: Record<string, unknown> }) => {
          return read.select;
        });

      expect(stateReads).toHaveLength(1);
      expect(stateReads[0]!["onlyForLabels"]).toEqual({ _id: true });
    });
  },
);

describe.each(
  KINDS.filter((kind: HeaderKind): boolean => {
    return Boolean(kind.episodeModel);
  }),
)("the $noun header's own read", (kind: HeaderKind) => {
  test("asks for the episode's labels: no page hands them down", async () => {
    await show(kind, { path: [CREATED], labels: [] });

    expect(lastSelectOf(getItemMock)["labels"]).toEqual({ _id: true });
  });
});

describe.each(
  KINDS.filter((kind: HeaderKind): boolean => {
    return !kind.episodeModel;
  }),
)("the $noun header, when the record's labels change", (kind: HeaderKind) => {
  test("offers the certificate's steps as soon as the page hands the label down", async () => {
    const view: ReturnType<typeof render> = render(
      kind.element({ path: [CREATED, ACKNOWLEDGED], labels: [] }),
    );

    await screen.findByRole("heading", { level: 2, name: TITLE });
    expect(trackNames()).toEqual(STATES_FOR_EVERY_RECORD);

    view.rerender(
      kind.element({
        path: [CREATED, ACKNOWLEDGED],
        labels: [CERTIFICATE_LABEL],
      }),
    );

    expect(trackNames()).toEqual(EVERY_STATE);
    expect(buttonNames()).toEqual(["Mark as CSR Sent to Customer", "Resolve"]);
  });
});
