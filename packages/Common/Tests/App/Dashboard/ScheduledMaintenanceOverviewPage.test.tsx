/**
 * @timezone UTC
 */
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";

/*
 * The scheduled maintenance overview page, rendered for real with its heavy
 * children replaced by recorders. It covers what only the page decides: the
 * first-load skeleton, that a refresh never unmounts the page, the error and
 * not-found states, the header facts and stat bar, the feed refresh signal,
 * the compact details card (including a resend failure that used to be
 * swallowed) and the full set of affected resource relations.
 */

const EVENT_ID: string = "66666666-6666-4666-8666-666666666666";
const OTHER_EVENT_ID: string = "77777777-7777-4777-8777-777777777777";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const changeStateRenderMock: MockFunction = getJestMockFunction();
const changeStateMountMock: MockFunction = getJestMockFunction();
const feedRenderMock: MockFunction = getJestMockFunction();
const cardModelDetailRenderMock: MockFunction = getJestMockFunction();
const customFieldsRenderMock: MockFunction = getJestMockFunction();
const measurementsCardRenderMock: MockFunction = getJestMockFunction();

// Which item each stubbed CardModelDetail renders its field elements against.
const detailItemsByCardName: Record<string, unknown> = {};

/*
 * The event's owners, as the header's hook would read them from the event's
 * own owner tables (EventOwnersHook.test.tsx covers the reads themselves):
 * undefined until read, then the list.
 */
const useEventOwnersMock: MockFunction = getJestMockFunction();
let ownersForTest: Array<unknown> | undefined = undefined;
// Whether the reader may add an owner, as useEventOwners reads the permissions.
let mayAddOwnersForTest: boolean = true;
// The hook's own read again, which the header's Add owners list asks for.
const refreshOwnersMock: MockFunction = getJestMockFunction();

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
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      // The project's states, read with the event for whether it has started.
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      updateById: (...args: Array<any>) => {
        return updateByIdMock(...args);
      },
      // The project's header, for what the event's status pages do (#9920).
      getCommonHeaders: (): Record<string, string> => {
        return { tenantid: "88888888-8888-4888-8888-888888888888" };
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/EventView/useEventOwners",
  () => {
    return {
      __esModule: true,
      default: (
        options: Record<string, unknown>,
      ): {
        owners: unknown;
        error: string;
        canAddOwners: boolean;
        target: unknown;
        refresh: () => Promise<void>;
      } => {
        useEventOwnersMock(options);
        return {
          owners: ownersForTest,
          error: "",
          canAddOwners: mayAddOwnersForTest,
          // The record's owner tables, as the hook hands them on.
          target: options,
          refresh: (): Promise<void> => {
            refreshOwnersMock();
            return Promise.resolve();
          },
        };
      },
    };
  },
);

// Links render as plain anchors: the header's facts are read outside a router.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: {
        to?: { toString: () => string };
        children: React.ReactNode;
        className?: string;
        title?: string;
        dataTestId?: string;
      }): React.ReactElement => {
        return React.createElement(
          "a",
          {
            href: props.to?.toString(),
            className: props.className,
            title: props.title,
            "data-testid": props.dataTestId,
          },
          props.children,
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ChangeState",
  () => {
    return {
      __esModule: true,
      default: (props: {
        title?: string;
        onActionComplete: () => void;
      }): React.ReactElement => {
        changeStateRenderMock(props);
        React.useEffect(() => {
          changeStateMountMock();
        }, []);

        return React.createElement(
          "div",
          { "data-testid": "change-state" },
          React.createElement("h2", {}, props.title),
          React.createElement(
            "button",
            { type: "button", onClick: props.onActionComplete },
            "Complete action",
          ),
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenanceFeed",
  () => {
    return {
      __esModule: true,
      default: (props: {
        noteComposer?: React.ReactElement | null;
      }): React.ReactElement => {
        feedRenderMock(props);
        return React.createElement(
          "div",
          { "data-testid": "feed" },
          props.noteComposer,
        );
      },
    };
  },
);

/*
 * A form submission's follow-up, which reads its own route
 * (FormFollowUpRecordCard.test.tsx draws it): nothing on these records.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FollowUp/FormFollowUpRecordCard",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/EntityRunbooks",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return React.createElement("div", { "data-testid": "runbooks" });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CustomFields/OverviewCustomFields",
  () => {
    return {
      __esModule: true,
      default: (props: unknown): React.ReactElement => {
        customFieldsRenderMock(props);
        return React.createElement("div", { "data-testid": "custom-fields" });
      },
    };
  },
);

/*
 * The Measurements card reads its own rows; what the page decides is where
 * it goes and what it is told: which event, whether it is over, and when to
 * read again (EventMeasurementsCard.test.tsx covers the card itself).
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Measurement/EventMeasurementsCard",
  () => {
    return {
      __esModule: true,
      default: (props: unknown): React.ReactElement => {
        measurementsCardRenderMock(props);
        return React.createElement("div", {
          "data-testid": "event-measurements-card",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourcesPicker",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
      isAffectedResourcesPayload: (value: unknown): boolean => {
        return Boolean(
          value &&
            (value as { __affectedResourcesPayload?: boolean })
              .__affectedResourcesPayload,
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourcesDisplay",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return React.createElement("div", { "data-testid": "resources" });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPagesElement",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return React.createElement("div", { "data-testid": "status-pages" });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationStatus",
  () => {
    return {
      __esModule: true,
      default: (props: {
        onResendNotification: () => void;
        statusText?: string;
        isWaiting?: boolean;
      }): React.ReactElement => {
        return React.createElement(
          "span",
          {},
          React.createElement(
            "button",
            { type: "button", onClick: props.onResendNotification },
            "Resend notifications",
          ),
          // What the badge says in place of its status's own words, if anything.
          React.createElement(
            "span",
            {
              "data-testid": "subscriber-status-text",
              "data-waiting": props.isWaiting ? "true" : "false",
            },
            props.statusText || "",
          ),
        );
      },
    };
  },
);

/*
 * Renders each field's title, and its element when the test supplied an item
 * for that card, so element-typed fields are exercised for real.
 */
jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: {
      name: string;
      modelDetailProps: {
        fields: Array<{
          title?: string;
          getElement?: (item: unknown) => React.ReactElement;
        }>;
      };
    }): React.ReactElement => {
      cardModelDetailRenderMock(props);
      const item: unknown = detailItemsByCardName[props.name];

      return React.createElement(
        "section",
        { "data-testid": `card-${props.name}` },
        props.modelDetailProps.fields.map(
          (
            field: {
              title?: string;
              getElement?: (item: unknown) => React.ReactElement;
            },
            index: number,
          ): React.ReactElement => {
            return React.createElement(
              "div",
              { key: index, "data-testid": "detail-field" },
              React.createElement("span", {}, field.title),
              item && field.getElement ? field.getElement(item) : null,
            );
          },
        ),
      );
    },
  };
});

import ScheduledMaintenanceView, {
  STATUS_PAGES_NOT_SHOWN_NOTE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/View/Index";
import {
  MaintenanceRemindersReason,
  MaintenanceStatusPagesReason,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenanceReachLines";
import ChangeMonitorStatusToElement from "../../../../App/FeatureSet/Dashboard/src/Components/MonitorStatus/ChangeMonitorStatusToElement";
import StartedEventMonitorStatus from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/StartedEventMonitorStatus";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import ProjectUtil from "../../../UI/Utils/Project";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import { EventStatusFact } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import { SCHEDULED_MAINTENANCE_EVENT_MEASUREMENTS } from "../../../../App/FeatureSet/Dashboard/src/Utils/Measurement/EventMeasurements";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Permission from "../../../Types/Permission";
import API from "../../../UI/Utils/API/API";
import PermissionUtil from "../../../UI/Utils/Permission";
import Email from "../../../Types/Email";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import IconProp from "../../../Types/Icon/IconProp";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import StatusPageSubscriberNotificationStatus from "../../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import { DetailStyle } from "../../../UI/Components/Detail/Detail";
import Navigation from "../../../UI/Utils/Navigation";
import StatusPageEventType from "../../../Types/StatusPage/StatusPageEventType";
import {
  RecordStatusPageSuggestions,
  RecordStatusPageSuggestionsProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageSuggestions";
import {
  MAINTENANCE_NOTIFIES,
  SCHEDULED_MAINTENANCE_REACH_ROUTE,
  ScheduledMaintenanceReachAnswer,
  ScheduledMaintenanceReachAsk,
  answerScheduledMaintenanceReach,
  maintenanceNothingSent,
} from "./ScheduledMaintenanceReachAnswers";
import { PublicNoteNothingSentReason } from "../../../Types/StatusPage/PublicNoteReach";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * The event's own chat channels, which its header reads for Open in Slack:
 * left unanswered, as links that could not be read (no button). The
 * project's header is stood in for since #9920's band asks with it.
 */
refuseRequestsTo(["/workspace-channel-link/"]);

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: Error) => void;
}

function createDeferred<T>(): Deferred<T> {
  let resolvePromise: ((value: T) => void) | undefined;
  let rejectPromise: ((error: Error) => void) | undefined;
  const promise: Promise<T> = new Promise<T>(
    (resolve: (value: T) => void, reject: (error: Error) => void) => {
      resolvePromise = resolve;
      rejectPromise = reject;
    },
  );

  return {
    promise,
    resolve: (value: T): void => {
      resolvePromise!(value);
    },
    reject: (error: Error): void => {
      rejectPromise!(error);
    },
  };
}

interface ChangeStateProps {
  eventNumber?: string;
  title?: string;
  eventStartsAt?: Date;
  eventEndsAt?: Date;
  facts?: Array<EventStatusFact>;
}

interface FeedProps {
  refreshToken?: number;
}

interface DetailField {
  title?: string;
  description?: string;
  fieldType?: string;
  field: Record<string, unknown>;
  showIf?: (values: unknown) => boolean;
  getElement?: (item: ScheduledMaintenance) => React.ReactElement;
  getCustomElement?: (
    values: Record<string, unknown>,
    elementProps: { onChange?: (value: unknown) => void },
  ) => React.ReactElement;
  onChange?: (
    value: unknown,
    currentValues: Record<string, unknown>,
    setNewFormValues: (values: Record<string, unknown>) => void,
  ) => void;
}

interface CardProps {
  name: string;
  refresher?: boolean;
  isEditable?: boolean;
  editButtonText?: string;
  cardProps: {
    title?: string;
    description?: string;
    headerLayout?: string;
  };
  formFields: Array<DetailField>;
  onBeforeUpdate?: (
    item: ScheduledMaintenance,
    miscDataProps: Record<string, unknown>,
    formValues: Record<string, unknown>,
  ) => Promise<ScheduledMaintenance>;
  modelDetailProps: {
    style?: DetailStyle;
    showDetailsInNumberOfColumns?: number;
    onBeforeFetch?: unknown;
    selectMoreFields?: Record<string, unknown>;
    fields: Array<DetailField>;
  };
}

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route("/scheduled-maintenance-events"),
  currentProject: null,
  hasPaymentMethod: false,
} as unknown as PageComponentProps;

let currentEventId: string = EVENT_ID;

const PROJECT_ID: string = "88888888-8888-4888-8888-888888888888";

/*
 * The project's scheduled maintenance states, as the page reads them: in
 * their order, with their flags. Two custom states sit among the built-in
 * ones - one before the event starts, one while it runs.
 */
interface StateRecord {
  id: string;
  name: string;
  order: number;
  isScheduledState?: boolean;
  isOngoingState?: boolean;
  isEndedState?: boolean;
  isResolvedState?: boolean;
}

const SCHEDULED_STATE: StateRecord = {
  id: "99999999-9999-4999-8999-000000000001",
  name: "Scheduled",
  order: 1,
  isScheduledState: true,
};
const PREPARING_STATE: StateRecord = {
  id: "99999999-9999-4999-8999-000000000002",
  name: "Preparing",
  order: 2,
};
const ONGOING_STATE: StateRecord = {
  id: "99999999-9999-4999-8999-000000000003",
  name: "Ongoing",
  order: 3,
  isOngoingState: true,
};
const VERIFYING_STATE: StateRecord = {
  id: "99999999-9999-4999-8999-000000000004",
  name: "Verifying",
  order: 4,
};
const ENDED_STATE: StateRecord = {
  id: "99999999-9999-4999-8999-000000000005",
  name: "Ended",
  order: 5,
  isEndedState: true,
};
const COMPLETED_STATE: StateRecord = {
  id: "99999999-9999-4999-8999-000000000006",
  name: "Completed",
  order: 6,
  isResolvedState: true,
};

const PROJECT_STATES: Array<StateRecord> = [
  SCHEDULED_STATE,
  PREPARING_STATE,
  ONGOING_STATE,
  VERIFYING_STATE,
  ENDED_STATE,
  COMPLETED_STATE,
];

// A state as the API answers it: only what was selected, flags as stored.
function stateOf(record: StateRecord): ScheduledMaintenanceState {
  const state: ScheduledMaintenanceState = new ScheduledMaintenanceState();
  state._id = record.id;
  state.order = record.order;
  state.isScheduledState = Boolean(record.isScheduledState);
  state.isOngoingState = Boolean(record.isOngoingState);
  state.isEndedState = Boolean(record.isEndedState);
  state.isResolvedState = Boolean(record.isResolvedState);
  return state;
}

function makeEvent(overrides?: {
  title?: string;
  statusPageNames?: Array<string>;
  createdBy?: User | null;
  // In the project's completed state.
  isCompleted?: boolean;
  // In the project's ended state.
  isEnded?: boolean;
  // The id of the state it is in.
  stateId?: string;
}): ScheduledMaintenance {
  const now: number = Date.now();
  const event: ScheduledMaintenance = new ScheduledMaintenance();
  event.title = overrides?.title || "Primary database failover drill";
  event.scheduledMaintenanceNumber = 58;
  event.scheduledMaintenanceNumberWithPrefix = "#58";
  // Half a minute past the hour, so relative text is not on a boundary.
  event.startsAt = new Date(now + 2 * HOUR + 30 * 1000);
  event.endsAt = new Date(now + 4 * HOUR + 30 * 1000);
  event.statusPages = (
    overrides?.statusPageNames || ["Acme Internal Status", "Acme Public"]
  ).map((name: string): StatusPage => {
    const statusPage: StatusPage = new StatusPage();
    statusPage.name = name;
    return statusPage;
  });

  if (overrides?.createdBy !== null) {
    const user: User = overrides?.createdBy || new User();

    if (!overrides?.createdBy) {
      user.name = new Name("Jane Doe");
    }

    event.createdByUser = user;
  }

  if (
    overrides?.isCompleted !== undefined ||
    overrides?.isEnded !== undefined ||
    overrides?.stateId
  ) {
    const state: ScheduledMaintenanceState = new ScheduledMaintenanceState();
    state.isResolvedState = Boolean(overrides?.isCompleted);
    state.isEndedState = Boolean(overrides?.isEnded);

    if (overrides?.stateId) {
      state._id = overrides.stateId;
    }

    event.currentScheduledMaintenanceState = state;
  }

  return event;
}

/*
 * A header fact's value, drawn on its own: the page hands the header
 * elements (links, people), so the test draws the one it reads.
 */
let factView: RenderResult | null = null;

function cleanupFact(): void {
  factView?.unmount();
  factView = null;
}

function renderFact(label: string): HTMLElement {
  cleanupFact();

  const fact: EventStatusFact | undefined = (
    (
      changeStateRenderMock.mock.calls[
        changeStateRenderMock.mock.calls.length - 1
      ]![0] as { facts?: Array<EventStatusFact> }
    ).facts || []
  ).find((candidate: EventStatusFact): boolean => {
    return candidate.label === label;
  });

  if (!fact) {
    throw new Error(`No ${label} fact was handed to the header`);
  }

  factView = render(<div data-testid="fact-value">{fact.value}</div>);

  return factView.getByTestId("fact-value");
}

function factText(label: string): string {
  return renderFact(label).textContent || "";
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 20; i++) {
      await Promise.resolve();
    }
  });
}

async function renderPage(): Promise<RenderResult> {
  const result: RenderResult = render(
    <ScheduledMaintenanceView {...PAGE_PROPS} />,
  );
  await flush();
  return result;
}

function lastProps<T>(mock: MockFunction): T {
  return mock.mock.calls[mock.mock.calls.length - 1]![0] as T;
}

function cardProps(name: string): CardProps {
  const calls: Array<Array<CardProps>> = cardModelDetailRenderMock.mock
    .calls as Array<Array<CardProps>>;

  for (let i: number = calls.length - 1; i >= 0; i--) {
    if (calls[i]![0]!.name === name) {
      return calls[i]![0]!;
    }
  }

  throw new Error(`No CardModelDetail named ${name} was rendered`);
}

describe("Scheduled maintenance overview page", () => {
  beforeEach(() => {
    currentEventId = EVENT_ID;
    ownersForTest = undefined;
    mayAddOwnersForTest = true;
    useEventOwnersMock.mockReset();
    refreshOwnersMock.mockReset();
    jest.spyOn(Navigation, "getLastParamAsObjectID").mockImplementation(() => {
      return new ObjectID(currentEventId);
    });
    getItemMock.mockReset();
    getListMock.mockReset();
    getListMock.mockImplementation((async () => {
      const data: Array<ScheduledMaintenanceState> =
        PROJECT_STATES.map(stateOf);
      return { data, count: data.length, skip: 0, limit: LIMIT_PER_PROJECT };
    }) as never);
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockImplementation(() => {
      return new ObjectID(PROJECT_ID);
    });
    updateByIdMock.mockReset();
    changeStateRenderMock.mockReset();
    changeStateMountMock.mockReset();
    feedRenderMock.mockReset();
    cardModelDetailRenderMock.mockReset();
    customFieldsRenderMock.mockReset();
    measurementsCardRenderMock.mockReset();

    for (const key of Object.keys(detailItemsByCardName)) {
      delete detailItemsByCardName[key];
    }

    /*
     * The page asks what the status pages an event is on do with it, for
     * its header's band and its details card (#9920, #9974): they show it
     * and notify, unless a test says otherwise.
     */
    answerScheduledMaintenanceReach();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  describe("loading", () => {
    test("shows the overview skeleton until the event loads, then the page", async () => {
      const item: Deferred<ScheduledMaintenance> =
        createDeferred<ScheduledMaintenance>();
      getItemMock.mockReturnValue(item.promise);

      await renderPage();

      const skeleton: HTMLElement = screen.getByRole("status");

      expect(skeleton).toHaveTextContent("Loading maintenance event");
      expect(screen.queryByTestId("change-state")).toBe(null);
      expect(screen.queryByTestId("feed")).toBe(null);

      item.resolve(makeEvent());
      await flush();

      expect(screen.queryByText("Loading maintenance event")).toBe(null);
      expect(screen.getByTestId("change-state")).toBeInTheDocument();
      expect(screen.getByTestId("feed")).toBeInTheDocument();
      expect(changeStateMountMock).toHaveBeenCalledTimes(1);
    });

    test("asks for the header facts in the same request as the dates", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      expect(getItemMock).toHaveBeenCalledTimes(1);

      const request: {
        id: ObjectID;
        modelType: unknown;
        select: Record<string, unknown>;
      } = getItemMock.mock.calls[0]![0];

      expect(request.id.toString()).toBe(EVENT_ID);
      expect(request.modelType).toBe(ScheduledMaintenance);
      expect(request.select).toEqual({
        startsAt: true,
        endsAt: true,
        title: true,
        scheduledMaintenanceNumber: true,
        scheduledMaintenanceNumberWithPrefix: true,
        /*
         * Where the notify checkboxes start: the feed's public note follows
         * Event Created; the header's state change also follows Event
         * Ongoing / Event Ended for those moves.
         */
        shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
        shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing: true,
        shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded: true,
        /*
         * Whether it is on its status pages yet, and when it will be: the
         * header says so while it waits for its publish time (#5249) - and
         * whether its subscribers are told it is scheduled then.
         */
        isVisibleOnStatusPage: true,
        publishOnStatusPageAt: true,
        subscriberNotificationStatusOnEventScheduled: true,
        statusPages: { _id: true, name: true },
        createdByUser: { name: true, email: true },
        /*
         * When it was created: a new event's Slack or Teams channel arrives
         * a moment later, so Open in Slack / Teams looks again meanwhile.
         */
        createdAt: true,
        /*
         * Its state and whether it is completed, for the Measurements card;
         * with its place and the other flags, whether it has started, for
         * the Affected Resources card's Change Monitor Status to.
         */
        currentScheduledMaintenanceState: {
          _id: true,
          order: true,
          isScheduledState: true,
          isOngoingState: true,
          isEndedState: true,
          isResolvedState: true,
        },
      });
    });

    test("reads the project's states, in their order, together with the event", async () => {
      const item: Deferred<ScheduledMaintenance> =
        createDeferred<ScheduledMaintenance>();
      getItemMock.mockReturnValue(item.promise);

      await renderPage();

      // Out before the event's own read has answered.
      expect(getItemMock).toHaveBeenCalledTimes(1);
      expect(getListMock).toHaveBeenCalledTimes(1);

      const request: {
        modelType: unknown;
        query: Record<string, unknown>;
        select: Record<string, unknown>;
        sort: Record<string, unknown>;
        limit: number;
        skip: number;
      } = getListMock.mock.calls[0]![0];

      expect(request.modelType).toBe(ScheduledMaintenanceState);
      expect(String(request.query["projectId"])).toBe(PROJECT_ID);
      expect(request.select).toEqual({
        _id: true,
        order: true,
        isScheduledState: true,
        isOngoingState: true,
        isEndedState: true,
        isResolvedState: true,
      });
      expect(request.sort).toEqual({ order: SortOrder.Ascending });
      expect(request.limit).toBe(LIMIT_PER_PROJECT);
      expect(request.skip).toBe(0);

      item.resolve(makeEvent());
      await flush();

      expect(screen.getByTestId("change-state")).toBeInTheDocument();
      // Read once per load, not once per render.
      expect(getListMock).toHaveBeenCalledTimes(1);
    });

    test("a failed read of the states still shows the event", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);
      getListMock.mockRejectedValue(new Error("States exploded") as never);

      await renderPage();

      expect(screen.getByTestId("change-state")).toBeInTheDocument();
      expect(screen.queryByText("States exploded")).toBe(null);
    });

    test("without a project there are no states to read, and the event still shows", async () => {
      jest.spyOn(ProjectUtil, "getCurrentProjectId").mockImplementation(() => {
        return null;
      });
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      expect(getListMock).not.toHaveBeenCalled();
      expect(screen.getByTestId("change-state")).toBeInTheDocument();
    });

    test("a failed first load shows the error with a working retry", async () => {
      getItemMock.mockRejectedValueOnce(new Error("Server exploded") as never);

      await renderPage();

      expect(screen.getByText("Server exploded")).toBeInTheDocument();
      expect(screen.queryByTestId("change-state")).toBe(null);

      getItemMock.mockResolvedValueOnce(makeEvent() as never);
      fireEvent.click(screen.getByTestId("refresh-button"));
      await flush();

      expect(screen.queryByText("Server exploded")).toBe(null);
      expect(screen.getByTestId("change-state")).toBeInTheDocument();
      expect(getItemMock).toHaveBeenCalledTimes(2);
    });

    test("says so when the event does not exist", async () => {
      getItemMock.mockResolvedValue(null as never);

      await renderPage();

      expect(
        screen.getByText("This maintenance event could not be found."),
      ).toBeInTheDocument();
      expect(screen.queryByRole("status")).toBe(null);
    });

    test("ignores a slow response for the event the reader already left", async () => {
      const first: Deferred<ScheduledMaintenance> =
        createDeferred<ScheduledMaintenance>();
      const second: Deferred<ScheduledMaintenance> =
        createDeferred<ScheduledMaintenance>();
      getItemMock
        .mockReturnValueOnce(first.promise)
        .mockReturnValueOnce(second.promise);

      const view: RenderResult = await renderPage();

      currentEventId = OTHER_EVENT_ID;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(getItemMock).toHaveBeenCalledTimes(2);

      second.resolve(makeEvent({ title: "The event now on screen" }));
      await flush();
      first.resolve(makeEvent({ title: "The event left behind" }));
      await flush();

      expect(
        screen.getByRole("heading", { name: "The event now on screen" }),
      ).toBeInTheDocument();
      expect(screen.queryByText("The event left behind")).toBe(null);
    });

    test("switching to another event shows the skeleton again instead of the old event", async () => {
      const second: Deferred<ScheduledMaintenance> =
        createDeferred<ScheduledMaintenance>();
      getItemMock
        .mockResolvedValueOnce(makeEvent({ title: "First event" }) as never)
        .mockReturnValueOnce(second.promise);

      const view: RenderResult = await renderPage();

      expect(
        screen.getByRole("heading", { name: "First event" }),
      ).toBeInTheDocument();

      currentEventId = OTHER_EVENT_ID;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(screen.queryByText("First event")).toBe(null);
      expect(screen.getByRole("status")).toHaveTextContent(
        "Loading maintenance event",
      );

      second.resolve(makeEvent({ title: "Second event" }));
      await flush();

      expect(
        screen.getByRole("heading", { name: "Second event" }),
      ).toBeInTheDocument();
    });

    /*
     * The page stays mounted across events. A failed first load for the next
     * event used to fall back to the item still in state, which belonged to
     * the previous event: its title, number, dates and facts rendered under
     * the new URL, with a header whose actions acted on the new id.
     */
    test("a failed first load of the next event shows the error, not the previous event", async () => {
      getItemMock
        .mockResolvedValueOnce(makeEvent({ title: "First event" }) as never)
        .mockRejectedValueOnce(new Error("Server exploded") as never);

      const view: RenderResult = await renderPage();

      expect(
        screen.getByRole("heading", { name: "First event" }),
      ).toBeInTheDocument();
      expect(changeStateMountMock).toHaveBeenCalledTimes(1);

      const headerRendersBefore: number =
        changeStateRenderMock.mock.calls.length;

      currentEventId = OTHER_EVENT_ID;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(getItemMock).toHaveBeenCalledTimes(2);
      expect(screen.queryByText("First event")).toBe(null);
      expect(screen.getByText("Server exploded")).toBeInTheDocument();
      expect(screen.queryByTestId("change-state")).toBe(null);
      expect(screen.queryByTestId("feed")).toBe(null);
      expect(screen.queryByRole("group", { name: "Maintenance window" })).toBe(
        null,
      );
      // The header never rendered again, not even once, for the new id.
      expect(changeStateRenderMock.mock.calls.length).toBe(headerRendersBefore);

      // The retry recovers the event the reader is actually on.
      getItemMock.mockResolvedValueOnce(
        makeEvent({ title: "Second event" }) as never,
      );
      fireEvent.click(screen.getByTestId("refresh-button"));
      await flush();

      expect(screen.queryByText("Server exploded")).toBe(null);
      expect(
        screen.getByRole("heading", { name: "Second event" }),
      ).toBeInTheDocument();
      expect(
        (getItemMock.mock.calls[2]![0] as { id: ObjectID }).id.toString(),
      ).toBe(OTHER_EVENT_ID);
    });

    test("a failed first load of the next event is not replaced by the previous event on the way back", async () => {
      const backAgain: Deferred<ScheduledMaintenance> =
        createDeferred<ScheduledMaintenance>();

      getItemMock
        .mockResolvedValueOnce(makeEvent({ title: "First event" }) as never)
        .mockRejectedValueOnce(new Error("Server exploded") as never)
        .mockReturnValueOnce(backAgain.promise);

      const view: RenderResult = await renderPage();

      currentEventId = OTHER_EVENT_ID;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(screen.getByText("Server exploded")).toBeInTheDocument();

      // Back to the first event: a fresh first load, not the error, not stale data.
      currentEventId = EVENT_ID;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(screen.queryByText("Server exploded")).toBe(null);
      expect(screen.getByRole("status")).toHaveTextContent(
        "Loading maintenance event",
      );

      backAgain.resolve(makeEvent({ title: "First event, reloaded" }));
      await flush();

      expect(
        screen.getByRole("heading", { name: "First event, reloaded" }),
      ).toBeInTheDocument();
    });
  });

  describe("refreshing", () => {
    test("a state change refreshes the event, details and feed without unmounting the page", async () => {
      getItemMock.mockResolvedValueOnce(makeEvent() as never);

      await renderPage();

      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).toBe(0);
      const refresherBefore: boolean | undefined = cardProps(
        "Scheduled Maintenance Details",
      ).refresher;

      const refetch: Deferred<ScheduledMaintenance> =
        createDeferred<ScheduledMaintenance>();
      getItemMock.mockReturnValueOnce(refetch.promise);

      fireEvent.click(screen.getByRole("button", { name: "Complete action" }));
      await flush();

      // Still mounted while the refetch is in flight: no skeleton, no remount.
      expect(screen.queryByRole("status")).toBe(null);
      expect(screen.getByTestId("change-state")).toBeInTheDocument();
      expect(getItemMock).toHaveBeenCalledTimes(2);
      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).toBe(1);
      expect(cardProps("Scheduled Maintenance Details").refresher).toBe(
        !refresherBefore,
      );

      refetch.resolve(makeEvent({ title: "Renamed drill" }));
      await flush();

      expect(
        screen.getByRole("heading", { name: "Renamed drill" }),
      ).toBeInTheDocument();
      expect(changeStateMountMock).toHaveBeenCalledTimes(1);
    });

    test("a failed background refresh keeps the page on screen", async () => {
      getItemMock
        .mockResolvedValueOnce(makeEvent() as never)
        .mockRejectedValueOnce(new Error("Temporary glitch") as never);

      await renderPage();

      fireEvent.click(screen.getByRole("button", { name: "Complete action" }));
      await flush();

      expect(screen.queryByText("Temporary glitch")).toBe(null);
      expect(screen.getByTestId("change-state")).toBeInTheDocument();
      expect(changeStateMountMock).toHaveBeenCalledTimes(1);
    });

    test("saving either card refreshes the feed", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      await act(async () => {
        (
          cardProps("Scheduled Maintenance Details") as unknown as {
            onSaveSuccess: () => void;
          }
        ).onSaveSuccess();
      });
      await flush();

      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).toBe(1);

      await act(async () => {
        (
          cardProps("Affected Resources") as unknown as {
            onSaveSuccess: () => void;
          }
        ).onSaveSuccess();
      });
      await flush();

      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).toBe(2);
    });
  });

  describe("header", () => {
    test("passes the number, title, window and facts to the header", async () => {
      const event: ScheduledMaintenance = makeEvent();
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      const props: ChangeStateProps = lastProps<ChangeStateProps>(
        changeStateRenderMock,
      );

      expect(props.eventNumber).toBe("#58");
      expect(props.title).toBe("Primary database failover drill");
      expect(props.eventStartsAt).toBe(event.startsAt);
      expect(props.eventEndsAt).toBe(event.endsAt);
      // Owners are not read yet: the header says nothing about them.
      expect(
        (props.facts || []).map(
          (fact: EventStatusFact): [string, IconProp | undefined] => {
            return [fact.label, fact.icon];
          },
        ),
      ).toEqual([
        ["Status pages", IconProp.Globe],
        ["Created by", IconProp.User],
      ]);
      expect(factText("Status pages")).toBe("Acme Internal StatusAcme Public");
      expect(factText("Created by")).toBe("JDJane Doe");
    });

    /*
     * The status pages it shows on, one under another, each a link to its
     * page; the first two, then "+N more". An event on none says so.
     */
    const STATUS_PAGE_CASES: Array<[Array<string>, Array<string>, string]> = [
      [[], [], "Not shown on any status page"],
      [["Only page"], ["Only page"], ""],
      [["A", "B", "C"], ["A", "B"], "+1 more"],
      [["A", "B", "C", "D", "E"], ["A", "B"], "+3 more"],
      [["  ", "Named"], ["Named"], ""],
    ];

    test.each(STATUS_PAGE_CASES)(
      "lists status pages %j as %j, then %j",
      async (names: Array<string>, shown: Array<string>, rest: string) => {
        getItemMock.mockResolvedValue(
          makeEvent({ statusPageNames: names }) as never,
        );

        await renderPage();

        const value: HTMLElement = renderFact("Status pages");
        const list: HTMLElement = within(value).getByTestId(
          "event-status-page-links",
        );

        expect(
          Array.from(list.children)
            .map((child: Element): string => {
              return child.textContent || "";
            })
            .filter((text: string): boolean => {
              return (
                !text.startsWith("+") && text !== "Not shown on any status page"
              );
            }),
        ).toEqual(shown);
        if (rest) {
          expect(list).toHaveTextContent(rest);
        } else {
          expect(list.textContent).not.toContain("+");
        }
        if (
          names.filter((name: string) => {
            return name.trim();
          }).length === 0
        ) {
          expect(list).toHaveTextContent(/^Not shown on any status page$/);
          expect(list).toHaveClass("text-gray-500");
        }
      },
    );

    test("links each status page to its own page", async () => {
      const event: ScheduledMaintenance = makeEvent({
        statusPageNames: ["Acme Public"],
      });
      event.statusPages![0]!._id = "88888888-8888-4888-8888-888888888888";
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      const link: HTMLElement = within(renderFact("Status pages")).getByRole(
        "link",
        { name: "Acme Public" },
      );

      expect(link.getAttribute("href")).toContain(
        "/status-pages/88888888-8888-4888-8888-888888888888",
      );
      expect(link).toHaveClass("text-indigo-600", "hover:underline");
    });

    test("names the creator as the header names people, by email without a name, and leaves the fact out without a creator", async () => {
      const user: User = new User();
      user.email = new Email("jane@example.com");
      getItemMock
        .mockResolvedValueOnce(makeEvent({ createdBy: user }) as never)
        .mockResolvedValueOnce(makeEvent({ createdBy: null }) as never);

      await renderPage();

      const value: HTMLElement = renderFact("Created by");

      expect(within(value).getByTestId("event-person-name")).toHaveTextContent(
        "jane@example.com",
      );

      fireEvent.click(screen.getByRole("button", { name: "Complete action" }));
      await flush();

      expect(
        (lastProps<ChangeStateProps>(changeStateRenderMock).facts || []).map(
          (fact: EventStatusFact): string => {
            return fact.label;
          },
        ),
      ).toEqual(["Status pages"]);
    });

    test("reads the event's own owners, and names them first once read", async () => {
      ownersForTest = [];
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const options: {
        ownerUserModelType: { name: string };
        ownerTeamModelType: { name: string };
        resourceIdField: string;
        resourceId: ObjectID;
      } = useEventOwnersMock.mock.calls[0]![0] as never;

      expect(options.ownerUserModelType.name).toBe(
        "ScheduledMaintenanceOwnerUser",
      );
      expect(options.ownerTeamModelType.name).toBe(
        "ScheduledMaintenanceOwnerTeam",
      );
      expect(options.resourceIdField).toBe("scheduledMaintenanceId");
      expect(options.resourceId.toString()).toBe(EVENT_ID);
      expect(
        (lastProps<ChangeStateProps>(changeStateRenderMock).facts || []).map(
          (fact: EventStatusFact): string => {
            return fact.label;
          },
        ),
      ).toEqual(["Owners", "Status pages", "Created by"]);
    });

    test("offers to add owners until the event is over, right there in the header - not on its Owners page", async () => {
      ownersForTest = [];
      getItemMock
        .mockResolvedValueOnce(makeEvent({ isEnded: false }) as never)
        .mockResolvedValueOnce(makeEvent({ isEnded: true }) as never);

      await renderPage();

      const owners: HTMLElement = renderFact("Owners");
      const add: HTMLElement = within(owners).getByRole("button", {
        name: "Add owners",
      });

      expect(add).toHaveAttribute("data-testid", "event-owners-add");
      expect(add).toHaveAttribute("aria-haspopup", "dialog");
      expect(within(owners).queryByRole("link")).toBeNull();
      cleanupFact();

      fireEvent.click(screen.getByRole("button", { name: "Complete action" }));
      await flush();

      expect(renderFact("Owners")).toHaveTextContent(/^None$/);
    });

    test("the header's Add owners adds to the event's own owner tables, and an owner added reads the owners and the feed again", async () => {
      ownersForTest = [];
      getItemMock.mockResolvedValue(makeEvent({ isEnded: false }) as never);

      await renderPage();

      const fact: EventStatusFact | undefined = (
        lastProps<ChangeStateProps>(changeStateRenderMock).facts || []
      ).find((candidate: EventStatusFact): boolean => {
        return candidate.label === "Owners";
      });
      const addOwners: {
        target: {
          ownerUserModelType: { name: string };
          ownerTeamModelType: { name: string };
          resourceIdField: string;
          resourceId: ObjectID;
        };
        onOwnersChanged: (change: { wasAdded: boolean }) => Promise<void>;
      } = (
        (fact!.value as React.ReactElement).props as {
          addOwners: never;
        }
      ).addOwners;

      expect(addOwners.target.ownerUserModelType.name).toBe(
        "ScheduledMaintenanceOwnerUser",
      );
      expect(addOwners.target.ownerTeamModelType.name).toBe(
        "ScheduledMaintenanceOwnerTeam",
      );
      expect(addOwners.target.resourceIdField).toBe("scheduledMaintenanceId");
      expect(addOwners.target.resourceId.toString()).toBe(EVENT_ID);

      const feedToken: number | undefined =
        lastProps<FeedProps>(feedRenderMock).refreshToken;

      // Refused: the owners are read again, the feed has nothing new.
      await act(async () => {
        await addOwners.onOwnersChanged({ wasAdded: false });
      });

      expect(refreshOwnersMock).toHaveBeenCalledTimes(1);
      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).toBe(feedToken);

      // Added: the owners, and the feed, which says who added them.
      await act(async () => {
        await addOwners.onOwnersChanged({ wasAdded: true });
      });

      expect(refreshOwnersMock).toHaveBeenCalledTimes(2);
      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).toBe(
        (feedToken || 0) + 1,
      );
    });

    test("offers no Add owners to a reader who may not add one", async () => {
      ownersForTest = [];
      mayAddOwnersForTest = false;
      getItemMock.mockResolvedValue(makeEvent({ isEnded: false }) as never);

      await renderPage();

      const owners: HTMLElement = renderFact("Owners");

      expect(within(owners).queryByRole("link")).toBeNull();
      expect(within(owners).queryByRole("button")).toBeNull();
      expect(owners).toHaveTextContent(/^None$/);
    });
  });

  describe("stat bar", () => {
    test("shows start, end and window length with relative times, and the timezone inside the bar", async () => {
      const event: ScheduledMaintenance = makeEvent();
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      const bar: HTMLElement = screen.getByRole("group", {
        name: "Maintenance window",
      });
      const cells: Array<HTMLElement> = Array.from(
        bar.children,
      ) as Array<HTMLElement>;

      expect(cells).toHaveLength(3);
      expect(cells[0]).toHaveTextContent("Starts");
      expect(cells[0]).toHaveTextContent(
        OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          event.startsAt!,
        ),
      );
      expect(cells[0]).toHaveTextContent("in 2 hours");
      expect(cells[1]).toHaveTextContent("Ends");
      expect(cells[1]).toHaveTextContent("in 4 hours");
      expect(cells[2]).toHaveTextContent("Duration");
      expect(cells[2]).toHaveTextContent("2 hours");
      expect(cells[2]).not.toHaveTextContent("0 minutes");
      /*
       * The t() mocked above returns the template untouched, like
       * react-i18next's not-ready t(), so the page fills the zone in itself.
       * ScheduledMaintenanceWindowStatsTranslation covers a real translation.
       */
      expect(cells[2]).toHaveTextContent(
        "Planned window · times in " + OneUptimeDate.getCurrentTimezoneString(),
      );
      expect(cells[2]).not.toHaveTextContent("{{");

      // Segment cells: no card chrome of their own, values wrap.
      for (const cell of cells) {
        expect(cell).not.toHaveClass("rounded-xl");
        expect(cell).toHaveClass("px-5", "py-4");
      }

      /*
       * The timezone used to be a loose footnote floating under the bar. It
       * is said once, inside the Duration cell, and nowhere else.
       */
      expect(screen.queryByText(/^Times in /)).toBeNull();
      expect(screen.getAllByText(/times in /i)).toHaveLength(1);
      expect(bar.nextElementSibling).toBeNull();
    });

    test("is left out when the event has no window", async () => {
      const event: ScheduledMaintenance = makeEvent();
      delete event.endsAt;
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      expect(screen.queryByRole("group", { name: "Maintenance window" })).toBe(
        null,
      );
      expect(screen.getByTestId("change-state")).toBeInTheDocument();
    });
  });

  describe("details card", () => {
    /*
     * #9974: "Shown on Status Pages" lists the pages the event was put on,
     * and says - once the server has - that none of them shows it.
     */
    describe("the status pages it is on", () => {
      const PAGE_IDS: Array<string> = [
        "c0000000-0000-4000-8000-000000000001",
        "c0000000-0000-4000-8000-000000000002",
      ];

      function eventOnPages(): ScheduledMaintenance {
        const event: ScheduledMaintenance = makeEvent();

        (event.statusPages || []).forEach(
          (statusPage: StatusPage, index: number): void => {
            statusPage._id = PAGE_IDS[index]!;
          },
        );

        return event;
      }

      async function renderDetails(
        answer: ScheduledMaintenanceReachAnswer,
      ): Promise<HTMLElement> {
        answerScheduledMaintenanceReach(answer);
        const event: ScheduledMaintenance = eventOnPages();
        detailItemsByCardName["Scheduled Maintenance Details"] = event;
        getItemMock.mockResolvedValue(event as never);

        await renderPage();
        await flush();

        return screen.getByTestId("card-Scheduled Maintenance Details");
      }

      test("none of them shows maintenance events: the card says so under them", async () => {
        const card: HTMLElement = await renderDetails(
          maintenanceNothingSent(PublicNoteNothingSentReason.NoStatusPages),
        );

        expect(
          within(card).getByTestId(STATUS_PAGES_NOT_SHOWN_NOTE_TEST_ID),
        ).toHaveTextContent(
          "None of the status pages picked shows maintenance events.",
        );
      });

      test.each([
        ["they show it and notify", MAINTENANCE_NOTIFIES],
        [
          "they show it but notify nobody",
          maintenanceNothingSent(PublicNoteNothingSentReason.NotificationsOff),
        ],
        ["the answer is not known yet", "never"],
        [
          "they could not be asked about",
          new HTTPErrorResponse(403, { message: "No." }, {}),
        ],
      ] as Array<[string, ScheduledMaintenanceReachAnswer]>)(
        "%s: no note",
        async (_label: string, answer: ScheduledMaintenanceReachAnswer) => {
          const card: HTMLElement = await renderDetails(answer);

          expect(
            within(card).queryByTestId(STATUS_PAGES_NOT_SHOWN_NOTE_TEST_ID),
          ).toBeNull();
        },
      );
    });

    test("uses the compact style, one column, no timeline pre-fetch and the agreed field order", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const details: CardProps = cardProps("Scheduled Maintenance Details");

      expect(details.modelDetailProps.style).toBe(DetailStyle.Compact);
      expect(details.modelDetailProps.showDetailsInNumberOfColumns).toBe(1);
      expect(details.modelDetailProps.onBeforeFetch).toBe(undefined);
      expect(
        details.modelDetailProps.fields.map(
          (field: DetailField): string | undefined => {
            return field.title;
          },
        ),
      ).toEqual([
        "Starts At",
        "Ends At",
        "Created At",
        "Shown on Status Pages",
        // Listed only for an event that has a publish time (#5249).
        "Publish on Status Pages",
        "Subscriber Reminders",
        "Subscriber Notifications",
        "Labels",
        "Scheduled Maintenance Number",
        "Scheduled Maintenance ID",
      ]);
    });

    test("describes reminders in plain words", async () => {
      const withoutReminders: ScheduledMaintenance = makeEvent();
      detailItemsByCardName["Scheduled Maintenance Details"] = withoutReminders;
      getItemMock.mockResolvedValue(makeEvent() as never);

      const view: RenderResult = await renderPage();

      const card: () => HTMLElement = (): HTMLElement => {
        return screen.getByTestId("card-Scheduled Maintenance Details");
      };

      expect(
        within(card()).getByText("No reminders configured"),
      ).toBeInTheDocument();

      const reminder: Recurring = new Recurring();
      reminder.intervalType = EventInterval.Day;
      reminder.intervalCount = new PositiveNumber(2);

      const nextReminderAt: Date = new Date(Date.now() + HOUR);
      const withReminders: ScheduledMaintenance = makeEvent();
      withReminders.sendSubscriberNotificationsOnBeforeTheEvent = [reminder];
      withReminders.nextSubscriberNotificationBeforeTheEventAt = nextReminderAt;
      detailItemsByCardName["Scheduled Maintenance Details"] = withReminders;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(card()).toHaveTextContent("2 Days before the event begins");
      expect(card()).not.toHaveTextContent("is begins");
      expect(card()).toHaveTextContent(
        "Next reminder: " +
          OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            nextReminderAt,
          ),
      );

      const noUpcoming: ScheduledMaintenance = makeEvent();
      noUpcoming.sendSubscriberNotificationsOnBeforeTheEvent = [reminder];
      detailItemsByCardName["Scheduled Maintenance Details"] = noUpcoming;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(
        within(card()).getByText("No upcoming reminders"),
      ).toBeInTheDocument();
    });

    test("shows a failed resend instead of swallowing it, and clears it on success", async () => {
      detailItemsByCardName["Scheduled Maintenance Details"] = makeEvent();
      getItemMock.mockResolvedValue(makeEvent() as never);
      updateByIdMock.mockRejectedValueOnce(
        new Error("Permission denied") as never,
      );

      await renderPage();

      fireEvent.click(
        screen.getByRole("button", { name: "Resend notifications" }),
      );
      await flush();

      expect(screen.getByRole("alert")).toHaveTextContent(
        "Could not resend notifications: Permission denied",
      );
      expect(getItemMock).toHaveBeenCalledTimes(1);

      updateByIdMock.mockResolvedValueOnce({} as never);
      fireEvent.click(
        screen.getByRole("button", { name: "Resend notifications" }),
      );
      await flush();

      expect(screen.queryByRole("alert")).toBe(null);
      expect(updateByIdMock).toHaveBeenCalledTimes(2);

      const update: {
        id: ObjectID;
        modelType: unknown;
        data: Record<string, unknown>;
      } = updateByIdMock.mock.calls[1]![0];

      expect(update.id.toString()).toBe(EVENT_ID);
      expect(update.modelType).toBe(ScheduledMaintenance);
      expect(update.data).toEqual({
        subscriberNotificationStatusOnEventScheduled:
          StatusPageSubscriberNotificationStatus.Pending,
        subscriberNotificationStatusMessage:
          "Notification queued for resending",
      });
      // A successful resend refreshes the page to show the new status.
      expect(getItemMock).toHaveBeenCalledTimes(2);
    });

    test("a failed resend belongs to its event and is not shown on the next one", async () => {
      detailItemsByCardName["Scheduled Maintenance Details"] = makeEvent();
      getItemMock.mockResolvedValue(makeEvent() as never);
      updateByIdMock.mockRejectedValueOnce(
        new Error("Permission denied") as never,
      );

      const view: RenderResult = await renderPage();

      fireEvent.click(
        screen.getByRole("button", { name: "Resend notifications" }),
      );
      await flush();

      expect(screen.getByRole("alert")).toHaveTextContent(
        "Could not resend notifications: Permission denied",
      );

      currentEventId = OTHER_EVENT_ID;
      view.rerender(<ScheduledMaintenanceView {...PAGE_PROPS} />);
      await flush();

      expect(
        screen.getByRole("button", { name: "Resend notifications" }),
      ).toBeInTheDocument();
      expect(screen.queryByRole("alert")).toBe(null);
    });
  });

  describe("right column", () => {
    /*
     * The column is about 300px wide. The old side-by-side headers put "Edit
     * Scheduled Maintenance Event" beside each title and squeezed the title
     * and description into a column one word wide; two resource tiles per
     * row clipped every name.
     */
    test("every card stacks its header and edit buttons just say Edit", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const details: CardProps = cardProps("Scheduled Maintenance Details");
      const resources: CardProps = cardProps("Affected Resources");

      expect(details.cardProps).toEqual({
        title: "Maintenance Details",
        description: "Key facts about this maintenance event.",
        headerLayout: "stacked",
      });
      expect(resources.cardProps).toEqual({
        title: "Affected Resources",
        description:
          "Monitors, services and infrastructure this maintenance affects.",
        headerLayout: "stacked",
      });

      for (const card of [details, resources]) {
        expect(card.editButtonText).toBe("Edit");
        // The short label changes the words, not whether editing is offered.
        expect(card.isEditable).toBe(true);
      }

      expect(
        lastProps<{ headerLayout?: string }>(customFieldsRenderMock)
          .headerLayout,
      ).toBe("stacked");
    });

    test("affected resources render in a single column", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const display: React.ReactElement = cardProps("Affected Resources")
        .modelDetailProps.fields[0]!.getElement!(new ScheduledMaintenance());

      expect((display.props as { columns?: number }).columns).toBe(1);
    });

    /*
     * The incident and alert pages already did. The default style pulls its
     * one row out by -mx-3 at full width, so the display ended 24px short of
     * the card's right edge, and it washed the whole body in a rounded grey
     * box on hover: another box inside the card.
     */
    test("both cards use the compact detail style, the resources card too", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      for (const name of [
        "Scheduled Maintenance Details",
        "Affected Resources",
      ]) {
        const detail: CardProps = cardProps(name);

        expect({ name, style: detail.modelDetailProps.style }).toEqual({
          name,
          style: DetailStyle.Compact,
        });
        expect(detail.modelDetailProps.showDetailsInNumberOfColumns).toBe(1);
      }
    });
  });

  describe("measurements card", () => {
    interface MeasurementsCardProps {
      source: unknown;
      eventId: ObjectID;
      isEventOver: boolean;
      refreshKey?: string;
      headerLayout?: string;
    }

    const ONGOING_STATE_ID: string = "88888888-8888-4888-8888-888888888881";
    const COMPLETED_STATE_ID: string = "88888888-8888-4888-8888-888888888882";

    test("sits in the right column, under the details card and before the custom fields", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const details: HTMLElement = screen.getByTestId(
        "card-Scheduled Maintenance Details",
      );
      const measurements: HTMLElement = screen.getByTestId(
        "event-measurements-card",
      );
      const customFields: HTMLElement = screen.getByTestId("custom-fields");
      const feed: HTMLElement = screen.getByTestId("feed");

      expect(
        details.compareDocumentPosition(measurements) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      expect(
        measurements.compareDocumentPosition(customFields) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      // The right column comes after the feed's.
      expect(
        feed.compareDocumentPosition(measurements) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    });

    test("reads this event's maintenance measurements, in a stacked card", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const props: MeasurementsCardProps = lastProps<MeasurementsCardProps>(
        measurementsCardRenderMock,
      );

      expect(props.source).toBe(SCHEDULED_MAINTENANCE_EVENT_MEASUREMENTS);
      expect(props.eventId.toString()).toBe(EVENT_ID);
      expect(props.headerLayout).toBe("stacked");
    });

    test.each([
      { label: "a scheduled event", state: undefined, isOver: false },
      {
        label: "an event in a state that has not ended",
        state: { isCompleted: false, isEnded: false },
        isOver: false,
      },
      // The header's own "ended" kind: Ended, or Completed.
      {
        label: "an ended event",
        state: { isEnded: true },
        isOver: true,
      },
      {
        label: "a completed event",
        state: { isCompleted: true },
        isOver: true,
      },
    ])(
      "tells the card whether the event is over: $label",
      async ({
        state,
        isOver,
      }: {
        state: { isCompleted?: boolean; isEnded?: boolean } | undefined;
        isOver: boolean;
      }) => {
        getItemMock.mockResolvedValue(makeEvent(state || {}) as never);

        await renderPage();

        expect(
          lastProps<MeasurementsCardProps>(measurementsCardRenderMock)
            .isEventOver,
        ).toBe(isOver);
      },
    );

    /*
     * Over is the one rule (ScheduledMaintenanceStartUtil.hasEnded), as the
     * header and the server read it: Ended, Completed, or a state of the
     * project's own placed after Ended. The card used to be told by the
     * ended and completed flags alone, so an event moved on to "Reviewing"
     * read as still running there, its measurements' clocks still going.
     */
    const REVIEWING_STATE: StateRecord = {
      id: "99999999-9999-4999-8999-000000000007",
      name: "Reviewing",
      order: 6,
    };
    const LAST_COMPLETED_STATE: StateRecord = { ...COMPLETED_STATE, order: 7 };

    test.each([
      [
        "Preparing, a state of the project's own before Ongoing",
        PREPARING_STATE,
        false,
      ],
      ["Verifying, between Ongoing and Ended", VERIFYING_STATE, false],
      ["Ended", ENDED_STATE, true],
      [
        "Reviewing, a state of the project's own after Ended",
        REVIEWING_STATE,
        true,
      ],
      ["Completed", LAST_COMPLETED_STATE, true],
    ] as Array<[string, StateRecord, boolean]>)(
      "tells the card whether the event is over by its state's place: %s",
      async (_label: string, record: StateRecord, isOver: boolean) => {
        getListMock.mockImplementation((async () => {
          const data: Array<ScheduledMaintenanceState> = [
            SCHEDULED_STATE,
            PREPARING_STATE,
            ONGOING_STATE,
            VERIFYING_STATE,
            ENDED_STATE,
            REVIEWING_STATE,
            LAST_COMPLETED_STATE,
          ].map(stateOf);
          return {
            data,
            count: data.length,
            skip: 0,
            limit: LIMIT_PER_PROJECT,
          };
        }) as never);

        const event: ScheduledMaintenance = makeEvent();
        event.currentScheduledMaintenanceState = stateOf(record);
        getItemMock.mockResolvedValue(event as never);

        await renderPage();

        expect(
          lastProps<MeasurementsCardProps>(measurementsCardRenderMock)
            .isEventOver,
        ).toBe(isOver);
      },
    );

    test("reads again when the event moves to another state, and follows it once it is completed", async () => {
      getItemMock
        .mockResolvedValueOnce(
          makeEvent({ isCompleted: false, stateId: ONGOING_STATE_ID }) as never,
        )
        .mockResolvedValueOnce(
          makeEvent({
            isCompleted: true,
            stateId: COMPLETED_STATE_ID,
          }) as never,
        );

      await renderPage();

      const before: MeasurementsCardProps = lastProps<MeasurementsCardProps>(
        measurementsCardRenderMock,
      );

      expect(before.refreshKey).toContain(ONGOING_STATE_ID);
      expect(before.isEventOver).toBe(false);

      fireEvent.click(screen.getByRole("button", { name: "Complete action" }));
      await flush();

      const after: MeasurementsCardProps = lastProps<MeasurementsCardProps>(
        measurementsCardRenderMock,
      );

      expect(after.refreshKey).toContain(COMPLETED_STATE_ID);
      expect(after.refreshKey).not.toBe(before.refreshKey);
      expect(after.isEventOver).toBe(true);
    });

    /*
     * Measurements can start or end at the planned window ("started late
     * by", "ran over by"); the server works them out again when it moves.
     */
    test("reads again when the planned window is moved, the state unchanged", async () => {
      const event: ScheduledMaintenance = makeEvent({
        isCompleted: false,
        stateId: ONGOING_STATE_ID,
      });
      const rescheduled: ScheduledMaintenance = makeEvent({
        isCompleted: false,
        stateId: ONGOING_STATE_ID,
      });
      rescheduled.startsAt = new Date(event.startsAt!.getTime() + HOUR);
      rescheduled.endsAt = new Date(event.endsAt!.getTime() + HOUR);

      getItemMock
        .mockResolvedValueOnce(event as never)
        .mockResolvedValueOnce(rescheduled as never);

      await renderPage();

      const before: string | undefined = lastProps<MeasurementsCardProps>(
        measurementsCardRenderMock,
      ).refreshKey;

      await act(async () => {
        (
          cardProps("Scheduled Maintenance Details") as unknown as {
            onSaveSuccess: () => void;
          }
        ).onSaveSuccess();
      });
      await flush();

      const after: string | undefined = lastProps<MeasurementsCardProps>(
        measurementsCardRenderMock,
      ).refreshKey;

      expect(after).toContain(ONGOING_STATE_ID);
      expect(after).not.toBe(before);
    });

    test("an edit that leaves the state and the window alone does not make it read again", async () => {
      getItemMock.mockResolvedValue(
        makeEvent({ isCompleted: false, stateId: ONGOING_STATE_ID }) as never,
      );

      await renderPage();

      const before: string | undefined = lastProps<MeasurementsCardProps>(
        measurementsCardRenderMock,
      ).refreshKey;

      await act(async () => {
        (
          cardProps("Scheduled Maintenance Details") as unknown as {
            onSaveSuccess: () => void;
          }
        ).onSaveSuccess();
      });
      await flush();

      // The feed reads again; the measurements have nothing new to read.
      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).toBe(1);
      expect(
        lastProps<MeasurementsCardProps>(measurementsCardRenderMock).refreshKey,
      ).toBe(before);
    });
  });

  describe("affected resources card", () => {
    const RELATIONS: Array<string> = [
      "monitors",
      "hosts",
      "kubernetesClusters",
      "dockerHosts",
      "podmanHosts",
      "proxmoxClusters",
      "openStackClouds",
      "vmwareVCenters",
      "xcpNgPools",
      "cephClusters",
      "storageArrays",
      "dockerSwarmClusters",
      "iotFleets",
      "databaseServers",
      // A held cloud resource silences the monitors reading its metrics.
      "cloudResources",
      "networkSites",
      "services",
    ];

    /*
     * Split as Create Maintenance Event is: the monitors in a
     * picker of their own, the status they change to right under them,
     * every other resource the model supports in a second picker - together
     * each relation once.
     */
    test("offers every resource type the model supports, the monitors apart", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const resources: CardProps = cardProps("Affected Resources");
      const pickerPropsOf: (index: number) => Record<string, unknown> = (
        index: number,
      ): Record<string, unknown> => {
        const picker: React.ReactElement = resources.formFields[index]!
          .getCustomElement!({}, {});

        return picker.props as Record<string, unknown>;
      };

      const monitors: Record<string, unknown> = pickerPropsOf(0);
      const others: Record<string, unknown> = pickerPropsOf(2);

      expect(Object.keys(resources.formFields[0]!.field)).toEqual(["monitors"]);
      expect(monitors["resourceTypes"]).toEqual(["Monitor"]);
      expect(monitors).toHaveProperty("monitors");

      // The status the monitors change to, right under them.
      expect(Object.keys(resources.formFields[1]!.field)).toEqual([
        "changeMonitorStatusTo",
      ]);
      expect(resources.formFields[1]!.title).toBe("Change Monitor Status to");

      expect(Object.keys(resources.formFields[2]!.field)).toEqual(["hosts"]);
      expect(others["resourceTypes"]).toEqual([
        "Host",
        "KubernetesCluster",
        "DockerHost",
        "PodmanHost",
        "ProxmoxCluster",
        "OpenStackCloud",
        "VMwareVCenter",
        "XcpNgPool",
        "CephCluster",
        "StorageArray",
        "DockerSwarmCluster",
        "IoTFleet",
        "DatabaseServer",
        "CloudResource",
        "NetworkSite",
        "Service",
      ]);
      expect(others).not.toHaveProperty("monitors");

      for (const relation of RELATIONS) {
        if (relation !== "monitors") {
          expect(others).toHaveProperty(relation);
        }
      }

      // The status is asked once, in its own field.
      expect(
        resources.formFields.filter((field: DetailField): boolean => {
          return Object.keys(field.field)[0] === "changeMonitorStatusTo";
        }),
      ).toHaveLength(1);
    });

    test("each picker writes back its own relations from the payload, and only those", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const payload: Record<string, unknown> = {
        __affectedResourcesPayload: true,
      };

      for (const relation of RELATIONS) {
        payload[relation] = [`${relation}-id`];
      }

      const writtenBy: (
        index: number,
      ) => Promise<Record<string, unknown>> = async (
        index: number,
      ): Promise<Record<string, unknown>> => {
        const setNewFormValues: MockFunction = getJestMockFunction();

        cardProps("Affected Resources").formFields[index]!.onChange!(
          payload,
          { title: "kept" },
          setNewFormValues,
        );
        await flush();

        expect(setNewFormValues).toHaveBeenCalledTimes(1);

        return setNewFormValues.mock.calls[0]![0] as Record<string, unknown>;
      };

      const byMonitors: Record<string, unknown> = await writtenBy(0);

      expect(byMonitors).toEqual({
        title: "kept",
        monitors: ["monitors-id"],
      });

      const byOthers: Record<string, unknown> = await writtenBy(2);

      expect(byOthers["title"]).toBe("kept");
      expect(byOthers).not.toHaveProperty("monitors");

      for (const relation of RELATIONS) {
        if (relation !== "monitors") {
          expect(byOthers[relation]).toEqual([`${relation}-id`]);
        }
      }
    });

    test("registers, selects and displays every relation", async () => {
      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const resources: CardProps = cardProps("Affected Resources");
      /*
       * After the monitors and their status: the other picker, the data stores
       * under maintenance (kept by id, so no relation), then the picker's
       * registrations.
       */
      const registered: Array<string> = resources.formFields
        .slice(2)
        .map((field: DetailField): string => {
          return Object.keys(field.field)[0]!;
        });

      expect(registered).toEqual([
        "hosts",
        "dataStoreIds",
        ...RELATIONS.filter((relation: string): boolean => {
          return relation !== "monitors" && relation !== "hosts";
        }),
      ]);

      const displayField: DetailField = resources.modelDetailProps.fields[0]!;

      expect(Object.keys(displayField.field)).toEqual(RELATIONS);

      const display: React.ReactElement = displayField.getElement!(
        new ScheduledMaintenance(),
      );

      for (const relation of RELATIONS) {
        expect((display.props as Record<string, unknown>)[relation]).toEqual(
          [],
        );
      }
    });
  });

  /*
   * The maintainer's decision: an event's Change Monitor Status to can be
   * changed until the event starts, and is read-only once it is ongoing or
   * over, with a line saying why. The page tells the card which, from the
   * event's state read with its place among the project's states.
   */
  describe("Change Monitor Status to on the affected resources card", () => {
    const STATUS_ID: string = "55555555-5555-4555-8555-555555555555";
    const MONITOR_ID: string = "22222222-2222-4222-8222-222222222222";
    const BEFORE_START_DESCRIPTION: string =
      "When the event starts, its monitors change to this status, and back to operational when it ends.";
    const STARTED_DESCRIPTION: string =
      "The event has started, so this can no longer be changed.";

    function eventIn(record: StateRecord | null): ScheduledMaintenance {
      const event: ScheduledMaintenance = makeEvent();

      if (record) {
        event.currentScheduledMaintenanceState = stateOf(record);
      }

      return event;
    }

    function statusField(): DetailField {
      const field: DetailField = cardProps("Affected Resources").formFields[1]!;

      expect(Object.keys(field.field)).toEqual(["changeMonitorStatusTo"]);

      return field;
    }

    function expectEditable(): void {
      const field: DetailField = statusField();

      expect(field.fieldType).toBe(FormFieldSchemaType.Dropdown);
      expect(field.description).toBe(BEFORE_START_DESCRIPTION);
    }

    function expectReadOnly(): void {
      const field: DetailField = statusField();

      expect(field.fieldType).toBe(FormFieldSchemaType.CustomComponent);
      expect(field.description).toBe(STARTED_DESCRIPTION);
    }

    // The event an Edit is about to send, holding a status under both names.
    function itemWithStatus(): ScheduledMaintenance {
      const item: ScheduledMaintenance = new ScheduledMaintenance();
      const status: MonitorStatus = new MonitorStatus();
      status._id = STATUS_ID;
      item.changeMonitorStatusTo = status;
      item.changeMonitorStatusToId = new ObjectID(STATUS_ID);
      const monitor: Monitor = new Monitor();
      monitor._id = MONITOR_ID;
      item.monitors = [monitor];
      return item;
    }

    async function sentBy(
      formValues: Record<string, unknown>,
    ): Promise<ScheduledMaintenance> {
      const onBeforeUpdate: CardProps["onBeforeUpdate"] =
        cardProps("Affected Resources").onBeforeUpdate;

      expect(onBeforeUpdate).toBeDefined();

      return await onBeforeUpdate!(itemWithStatus(), {}, formValues);
    }

    test.each([
      ["Scheduled", SCHEDULED_STATE],
      ["a custom state before Ongoing", PREPARING_STATE],
    ])(
      "in %s it can be changed: the Edit asks it",
      async (_state: string, record: StateRecord) => {
        getItemMock.mockResolvedValue(eventIn(record) as never);

        await renderPage();

        expectEditable();
      },
    );

    test.each([
      ["Ongoing", ONGOING_STATE],
      ["a custom state while it runs", VERIFYING_STATE],
      ["Ended", ENDED_STATE],
      ["Completed", COMPLETED_STATE],
    ])(
      "in %s it has started: the Edit shows it read-only, with why",
      async (_state: string, record: StateRecord) => {
        getItemMock.mockResolvedValue(eventIn(record) as never);

        await renderPage();

        expectReadOnly();
      },
    );

    test("an event in no state yet has not started", async () => {
      getItemMock.mockResolvedValue(eventIn(null) as never);

      await renderPage();

      expectEditable();
    });

    test("without the states, a built-in state still decides by its flag", async () => {
      getListMock.mockRejectedValue(new Error("States exploded") as never);
      getItemMock.mockResolvedValue(eventIn(ONGOING_STATE) as never);

      await renderPage();

      expectReadOnly();
    });

    /*
     * Its place is unknown without the list, so the Edit asks it; the server
     * still refuses a change once the event has started.
     */
    test("without the states, a custom state is taken as not started", async () => {
      getListMock.mockRejectedValue(new Error("States exploded") as never);
      getItemMock.mockResolvedValue(eventIn(VERIFYING_STATE) as never);

      await renderPage();

      expectEditable();
    });

    test("once the event is marked ongoing, the next load shows it read-only", async () => {
      getItemMock
        .mockResolvedValueOnce(eventIn(SCHEDULED_STATE) as never)
        .mockResolvedValueOnce(eventIn(ONGOING_STATE) as never);

      await renderPage();

      expectEditable();

      fireEvent.click(screen.getByRole("button", { name: "Complete action" }));
      await flush();

      expect(getItemMock).toHaveBeenCalledTimes(2);
      expectReadOnly();
    });

    test.each([
      ["before the event starts", SCHEDULED_STATE],
      ["once it has started", ONGOING_STATE],
    ])(
      "%s, it is shown only while the Edit holds a monitor",
      async (_when: string, record: StateRecord) => {
        getItemMock.mockResolvedValue(eventIn(record) as never);

        await renderPage();

        const showIf: ((values: unknown) => boolean) | undefined =
          statusField().showIf;

        expect(showIf).toBeDefined();
        expect(showIf!({ monitors: [MONITOR_ID] })).toBe(true);
        expect(showIf!({ monitors: [] })).toBe(false);
        expect(showIf!({})).toBe(false);
      },
    );

    test("once it has started, the Edit draws the status the event holds", async () => {
      getItemMock.mockResolvedValue(eventIn(ONGOING_STATE) as never);

      await renderPage();

      const element: React.ReactElement = statusField().getCustomElement!(
        { changeMonitorStatusTo: STATUS_ID },
        {},
      );

      expect(element.type).toBe(StartedEventMonitorStatus);
      expect((element.props as { monitorStatus: unknown }).monitorStatus).toBe(
        STATUS_ID,
      );
    });

    test("before the event starts, a save with a monitor sends the status picked", async () => {
      getItemMock.mockResolvedValue(eventIn(SCHEDULED_STATE) as never);

      await renderPage();

      const sent: ScheduledMaintenance = await sentBy({
        monitors: [MONITOR_ID],
        changeMonitorStatusTo: STATUS_ID,
      });

      expect(String(sent.changeMonitorStatusTo?._id)).toBe(STATUS_ID);
      expect(String(sent.changeMonitorStatusToId)).toBe(STATUS_ID);
    });

    test("before the event starts, a save without a monitor sends no status", async () => {
      getItemMock.mockResolvedValue(eventIn(SCHEDULED_STATE) as never);

      await renderPage();

      const sent: ScheduledMaintenance = await sentBy({ monitors: [] });

      expect(sent.changeMonitorStatusTo).toBeUndefined();
      expect(sent.changeMonitorStatusToId).toBeUndefined();
    });

    test.each([
      ["Ongoing", ONGOING_STATE],
      ["Ended", ENDED_STATE],
      ["a custom state while it runs", VERIFYING_STATE],
    ])(
      "in %s, a save sends no status, and the monitors as picked",
      async (_state: string, record: StateRecord) => {
        getItemMock.mockResolvedValue(eventIn(record) as never);

        await renderPage();

        const sent: ScheduledMaintenance = await sentBy({
          monitors: [MONITOR_ID],
          changeMonitorStatusTo: STATUS_ID,
        });

        expect(sent.changeMonitorStatusTo).toBeUndefined();
        expect(sent.changeMonitorStatusToId).toBeUndefined();
        expect(
          (sent.monitors || []).map((monitor: Monitor): string => {
            return String(monitor._id);
          }),
        ).toEqual([MONITOR_ID]);
      },
    );

    /*
     * The card shows what its Edit asks under the monitors: the status they
     * change to when the event starts - left out while it has no monitor.
     */
    test("the card shows the status, with the monitors", async () => {
      getItemMock.mockResolvedValue(eventIn(SCHEDULED_STATE) as never);

      await renderPage();

      const field: DetailField =
        cardProps("Affected Resources").modelDetailProps.fields[1]!;

      expect(field.field).toEqual({
        changeMonitorStatusTo: { name: true, color: true },
      });
      expect(field.title).toBe("Change Monitor Status to");

      const withMonitor: ScheduledMaintenance = itemWithStatus();
      const withoutMonitor: ScheduledMaintenance = new ScheduledMaintenance();
      withoutMonitor.monitors = [];

      expect(field.showIf!(withMonitor)).toBe(true);
      expect(field.showIf!(withoutMonitor)).toBe(false);
      expect(field.showIf!(new ScheduledMaintenance())).toBe(false);

      const element: React.ReactElement = field.getElement!(withMonitor);

      expect(element.type).toBe(ChangeMonitorStatusToElement);
      expect(
        (element.props as { monitorStatus?: MonitorStatus }).monitorStatus,
      ).toBe(withMonitor.changeMonitorStatusTo);

      // With no status: the element says the monitors keep theirs.
      const none: React.ReactElement = field.getElement!(
        new ScheduledMaintenance(),
      );

      expect(
        (none.props as { monitorStatus?: MonitorStatus }).monitorStatus,
      ).toBeUndefined();
    });
  });

  /*
   * The details card's Edit puts what it edits where the create form does:
   * Event (title and window, labels under Advanced), then Status Pages (the
   * status pages and the reminders - on the create form they share
   * Resources Affected with the resources, which this page edits in a card
   * of their own, as it does the description and the owners). Whether
   * subscribers hear about the event when it is scheduled, starts and ends
   * cannot be changed after it is created (those columns take no updates).
   */
  describe("details card Edit", () => {
    interface EditField {
      field?: Record<string, unknown>;
      // A choice that stands for a column (ColumnChoice), and its own key.
      overrideField?: Record<string, unknown>;
      overrideFieldKey?: string;
      title?: string;
      stepId?: string;
      collapsibleSection?: { id: string; title: string };
      getDefaultValue?: unknown;
      defaultValue?: unknown;
      customValidation?: (values: Record<string, unknown>) => string | null;
      onChange?: (
        value: unknown,
        currentValues: Record<string, unknown>,
        setNewFormValues: (values: Record<string, unknown>) => void,
      ) => void;
      getFooterElement?: (
        values: Record<string, unknown>,
        error?: string,
        footer?: { setValue: (value: unknown) => void },
      ) => React.ReactElement | undefined;
    }

    interface EditCard {
      formSteps: Array<{ id: string; title: string }>;
      formFields: Array<EditField>;
    }

    async function editCard(): Promise<EditCard> {
      getItemMock.mockResolvedValue(makeEvent() as never);
      await renderPage();
      return cardProps("Scheduled Maintenance Details") as unknown as EditCard;
    }

    function keyOf(field: EditField): string {
      return (
        field.overrideFieldKey ||
        Object.keys(field.field || field.overrideField || {})[0]!
      );
    }

    function rowsOn(card: EditCard, stepId: string): Array<string> {
      const rows: Array<string> = [];

      for (const field of card.formFields) {
        if (field.stepId !== stepId) {
          continue;
        }

        const section: string | undefined = field.collapsibleSection?.title;
        const name: string = section
          ? `${section}: ${keyOf(field)}`
          : keyOf(field);

        rows.push(name);
      }

      return rows;
    }

    function fieldOf(card: EditCard, key: string): EditField {
      const found: EditField | undefined = card.formFields.find(
        (field: EditField): boolean => {
          return keyOf(field) === key;
        },
      );

      expect(found).toBeDefined();

      return found!;
    }

    test("walks Maintenance Details and Status Pages", async () => {
      const card: EditCard = await editCard();

      expect(
        card.formSteps.map((step: { id: string; title: string }): string => {
          return `${step.id}: ${step.title}`;
        }),
      ).toEqual(["event: Maintenance Details", "status-pages: Status Pages"]);

      expect(rowsOn(card, "event")).toEqual([
        "title",
        "startsAt",
        "endsAt",
        "More fields: labels",
      ]);
      /*
       * When it is published - Right away, or At a date and time - asked
       * open between the pages and the reminders (#5249).
       */
      expect(rowsOn(card, "status-pages")).toEqual([
        "statusPages",
        "publishOnStatusPagesChoice",
        "publishOnStatusPageAt",
        "sendSubscriberNotificationsOnBeforeTheEvent",
      ]);
      // Every field is on one of the two steps.
      expect(
        card.formFields.filter((field: EditField): boolean => {
          return field.stepId !== "event" && field.stepId !== "status-pages";
        }),
      ).toEqual([]);
    });

    test("leaves out the subscriber switches, which cannot change after the event is created", async () => {
      const card: EditCard = await editCard();

      const keys: Array<string> = card.formFields.map(keyOf);

      for (const key of [
        "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
        "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
        "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
      ]) {
        expect(keys).not.toContain(key);

        const columnAccess: { update?: Array<unknown> } | undefined = (
          new ScheduledMaintenance().getColumnAccessControlForAllColumns() as Record<
            string,
            { update?: Array<unknown> }
          >
        )[key];

        expect(columnAccess?.update || []).toEqual([]);
      }
    });

    /*
     * The pages that show the event's monitors are suggested under its
     * status page picker. This dialog does not hold the monitors (the
     * Affected Resources card edits them), so they are read from the event
     * - this event, the one the page is for.
     */
    test("suggests the status pages that show the event's monitors, read from the event", async () => {
      const card: EditCard = await editCard();
      const setValue: MockFunction = getJestMockFunction();

      const footer: React.ReactElement | undefined = fieldOf(
        card,
        "statusPages",
      ).getFooterElement!(
        { statusPages: ["88888888-8888-4888-8888-888888888888"] },
        undefined,
        { setValue: setValue as unknown as (value: unknown) => void },
      );

      expect(footer).toBeDefined();

      /*
       * The note that says what the pages picked will do (#9974), then the
       * suggestions.
       */
      const children: Array<React.ReactElement> = React.Children.toArray(
        (footer!.props as { children?: React.ReactNode }).children,
      ) as Array<React.ReactElement>;

      expect(
        children.map((child: React.ReactElement): unknown => {
          return child.type;
        }),
      ).toEqual([MaintenanceStatusPagesReason, RecordStatusPageSuggestions]);

      const suggestions: React.ReactElement = children[1]!;
      const props: RecordStatusPageSuggestionsProps =
        suggestions.props as RecordStatusPageSuggestionsProps;

      expect(props.modelType).toBe(ScheduledMaintenance);
      expect(props.modelId.toString()).toBe(EVENT_ID);
      expect(props.eventType).toBe(StatusPageEventType.ScheduledEvent);
      expect(props.statusPageIds).toEqual([
        "88888888-8888-4888-8888-888888888888",
      ]);

      // A page picked from the suggestions goes to the picker's value.
      props.onChange([
        "88888888-8888-4888-8888-888888888888",
        "99999999-9999-4999-8999-999999999999",
      ]);

      expect(setValue).toHaveBeenCalledWith([
        "88888888-8888-4888-8888-888888888888",
        "99999999-9999-4999-8999-999999999999",
      ]);

      /*
       * Nothing else on the dialog suggests anything: the reminders' footer
       * says which of them are not sent (#9974).
       */
      expect(
        card.formFields
          .filter((field: EditField): boolean => {
            return Boolean(field.getFooterElement);
          })
          .map(keyOf),
      ).toEqual(["statusPages", "sendSubscriberNotificationsOnBeforeTheEvent"]);
      expect(
        fieldOf(card, "sendSubscriberNotificationsOnBeforeTheEvent")
          .getFooterElement!({}, undefined, {
          setValue: setValue as unknown as (value: unknown) => void,
        })!.type,
      ).toBe(MaintenanceRemindersReason);
    });

    test("shows the event's own window: no default times on an Edit", async () => {
      const card: EditCard = await editCard();

      for (const key of ["startsAt", "endsAt"]) {
        expect(fieldOf(card, key).getDefaultValue).toBeUndefined();
        expect(fieldOf(card, key).defaultValue).toBeUndefined();
      }
    });

    test("moves the end with the start, as the create form does", async () => {
      const card: EditCard = await editCard();
      const setNewFormValues: MockFunction = getJestMockFunction();

      fieldOf(card, "startsAt").onChange!(
        "2026-10-05T14:00:00.000Z",
        {
          title: "Primary database failover drill",
          startsAt: "2026-10-03T10:00:00.000Z",
          endsAt: "2026-10-03T12:30:00.000Z",
        },
        setNewFormValues as unknown as (
          values: Record<string, unknown>,
        ) => void,
      );

      // The form writes the start itself first; the move lands after it.
      expect(setNewFormValues).not.toHaveBeenCalled();
      await act(async () => {});

      expect(setNewFormValues).toHaveBeenCalledWith({
        title: "Primary database failover drill",
        startsAt: "2026-10-05T14:00:00.000Z",
        endsAt: "2026-10-05T16:30:00.000Z",
      });
    });

    test("will not save an event that ends before it starts", async () => {
      const card: EditCard = await editCard();
      const validate: (values: Record<string, unknown>) => string | null =
        fieldOf(card, "endsAt").customValidation!;

      expect(
        validate({
          startsAt: "2026-10-03T10:00:00.000Z",
          endsAt: "2026-10-03T09:00:00.000Z",
        }),
      ).toBe("Ends At must be after Starts At.");
      expect(
        validate({
          startsAt: "2026-10-03T10:00:00.000Z",
          endsAt: "2026-10-03T10:00:00.000Z",
        }),
      ).toBe("Ends At must be after Starts At.");
      expect(
        validate({
          startsAt: "2026-10-03T10:00:00.000Z",
          endsAt: "2026-10-03T11:00:00.000Z",
        }),
      ).toBe(null);
    });
  });
  /*
   * An event kept to the team until its publish time (#5249): the header's
   * band says it is not on its status pages yet, and from when; the details
   * card says when it is published, and its subscriber notification that it
   * is sent then - not "Sending Soon" for weeks.
   */
  describe("an event kept to the team until its publish time", () => {
    const PUBLISH_IN: number = 30 * 24 * HOUR;

    interface NoticeProps {
      scheduledMaintenanceId: ObjectID;
      publishAt: Date;
      areSubscribersTold: boolean;
      onPublished: () => void;
    }

    const PAGE_IDS: Array<string> = [
      "b0000000-0000-4000-8000-000000000001",
      "b0000000-0000-4000-8000-000000000002",
    ];

    /*
     * What the server answers about the status pages it is on (#9920), and
     * what it was asked: pages that show maintenance events and notify,
     * unless a test says otherwise.
     */
    let reachAnswer: ScheduledMaintenanceReachAnswer = MAINTENANCE_NOTIFIES;
    let reachAsks: Array<ScheduledMaintenanceReachAsk> = [];

    beforeEach(() => {
      reachAnswer = MAINTENANCE_NOTIFIES;
      reachAsks = answerScheduledMaintenanceReach(
        (): ScheduledMaintenanceReachAnswer => {
          return reachAnswer;
        },
      );
    });

    function waitingEvent(): ScheduledMaintenance {
      const event: ScheduledMaintenance = makeEvent();
      event.isVisibleOnStatusPage = true;
      event.publishOnStatusPageAt = new Date(Date.now() + PUBLISH_IN);
      event.shouldStatusPageSubscribersBeNotifiedOnEventCreated = true;
      event.subscriberNotificationStatusOnEventScheduled =
        StatusPageSubscriberNotificationStatus.Pending;
      (event.statusPages || []).forEach(
        (statusPage: StatusPage, index: number): void => {
          statusPage._id = PAGE_IDS[index]!;
        },
      );
      return event;
    }

    function noticeElement(): React.ReactElement | undefined {
      return lastProps<{ publishingNotice?: React.ReactElement }>(
        changeStateRenderMock,
      ).publishingNotice;
    }

    function detailField(title: string): DetailField {
      const found: DetailField | undefined = cardProps(
        "Scheduled Maintenance Details",
      ).modelDetailProps.fields.find((field: DetailField): boolean => {
        return field.title === title;
      });

      expect(found).toBeDefined();

      return found!;
    }

    test("hands the header a band: not on its status pages yet, from its publish time", async () => {
      const event: ScheduledMaintenance = waitingEvent();
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      const notice: React.ReactElement | undefined = noticeElement();

      expect(notice).toBeDefined();

      const props: NoticeProps = notice!.props as NoticeProps;

      expect(props.publishAt.toISOString()).toBe(
        event.publishOnStatusPageAt!.toISOString(),
      );
      expect(props.scheduledMaintenanceId.toString()).toBe(EVENT_ID);
      // Its subscribers hear it is scheduled then, and the band says so.
      await waitFor(() => {
        expect((noticeElement()!.props as NoticeProps).areSubscribersTold).toBe(
          true,
        );
      });
      // Asked of the pages it is on, as its Edit would save them.
      expect(reachAsks).toHaveLength(1);
      expect(reachAsks[0]).toMatchObject({
        route: SCHEDULED_MAINTENANCE_REACH_ROUTE,
        statusPageIds: PAGE_IDS,
        recordId: EVENT_ID,
      });
    });

    /*
     * #9920: the 'scheduled' notification goes out at the publish time only
     * when one of the status pages it is on shows maintenance events and
     * notifies their subscribers - so the band says they are told only then,
     * and promises nothing while that is not known.
     */
    test.each([
      [
        "never notify",
        maintenanceNothingSent(PublicNoteNothingSentReason.NotificationsOff),
      ],
      [
        "hide maintenance events",
        maintenanceNothingSent(PublicNoteNothingSentReason.NoStatusPages),
      ],
      ["are not known yet", "never"],
      [
        "could not be asked about",
        new HTTPErrorResponse(403, { message: "No." }, {}),
      ],
    ] as Array<[string, ScheduledMaintenanceReachAnswer]>)(
      "status pages that %s: the band promises its subscribers nothing",
      async (_label: string, answer: ScheduledMaintenanceReachAnswer) => {
        reachAnswer = answer;
        getItemMock.mockResolvedValue(waitingEvent() as never);

        await renderPage();
        await flush();

        expect(reachAsks).toHaveLength(1);
        expect((noticeElement()!.props as NoticeProps).areSubscribersTold).toBe(
          false,
        );
      },
    );

    test("an event with no band asks about its status pages once, for its details card", async () => {
      const event: ScheduledMaintenance = waitingEvent();
      event.publishOnStatusPageAt = new Date(Date.now() - HOUR);
      getItemMock.mockResolvedValue(event as never);

      await renderPage();
      await flush();

      expect(noticeElement()).toBeUndefined();
      expect(reachAsks).toHaveLength(1);
      expect(reachAsks[0]).toMatchObject({
        route: SCHEDULED_MAINTENANCE_REACH_ROUTE,
        statusPageIds: PAGE_IDS,
        recordId: EVENT_ID,
      });
    });

    test("an event on no status page asks nothing", async () => {
      const event: ScheduledMaintenance = waitingEvent();
      event.statusPages = [];
      getItemMock.mockResolvedValue(event as never);

      await renderPage();
      await flush();

      expect(noticeElement()).toBeUndefined();
      expect(reachAsks).toEqual([]);
    });

    /*
     * #9974: the band says it shows on its pages from the publish time only
     * once the server has said one of them shows maintenance events - and
     * that none does, when none does.
     */
    test.each([
      ["show maintenance events and notify", MAINTENANCE_NOTIFIES, null],
      [
        "never notify",
        maintenanceNothingSent(PublicNoteNothingSentReason.NotificationsOff),
        PublicNoteNothingSentReason.NotificationsOff,
      ],
      [
        "hide maintenance events",
        maintenanceNothingSent(PublicNoteNothingSentReason.NoStatusPages),
        PublicNoteNothingSentReason.NoStatusPages,
      ],
      ["are not known yet", "never", undefined],
    ] as Array<[string, ScheduledMaintenanceReachAnswer, unknown]>)(
      "status pages that %s: the band is handed what the server said",
      async (
        _label: string,
        answer: ScheduledMaintenanceReachAnswer,
        handed: unknown,
      ) => {
        reachAnswer = answer;
        getItemMock.mockResolvedValue(waitingEvent() as never);

        await renderPage();
        await flush();

        expect(
          (
            noticeElement()!.props as NoticeProps & {
              statusPagesReason: unknown;
            }
          ).statusPagesReason,
        ).toBe(handed);
      },
    );

    test("an event whose subscribers are told nothing has a band that promises them nothing", async () => {
      const event: ScheduledMaintenance = waitingEvent();
      event.shouldStatusPageSubscribersBeNotifiedOnEventCreated = false;
      event.subscriberNotificationStatusOnEventScheduled =
        StatusPageSubscriberNotificationStatus.Skipped;
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      expect((noticeElement()!.props as NoticeProps).areSubscribersTold).toBe(
        false,
      );
    });

    test.each([
      [
        "published already",
        (event: ScheduledMaintenance): void => {
          event.publishOnStatusPageAt = new Date(Date.now() - HOUR);
        },
      ],
      [
        "published from the start",
        (event: ScheduledMaintenance): void => {
          delete (event as unknown as Record<string, unknown>)[
            "publishOnStatusPageAt"
          ];
        },
      ],
      [
        "hidden from its status pages",
        (event: ScheduledMaintenance): void => {
          event.isVisibleOnStatusPage = false;
        },
      ],
      [
        "on no status page",
        (event: ScheduledMaintenance): void => {
          event.statusPages = [];
        },
      ],
    ] as Array<[string, (event: ScheduledMaintenance) => void]>)(
      "no band for an event %s",
      async (_label: string, change: (event: ScheduledMaintenance) => void) => {
        const event: ScheduledMaintenance = waitingEvent();
        change(event);
        getItemMock.mockResolvedValue(event as never);

        await renderPage();

        expect(noticeElement()).toBeUndefined();
      },
    );

    test("publishing it from the band reads the event again, and its feed", async () => {
      getItemMock.mockResolvedValue(waitingEvent() as never);

      await renderPage();

      const readsBefore: number = getItemMock.mock.calls.length;
      const feedBefore: number | undefined =
        lastProps<FeedProps>(feedRenderMock).refreshToken;

      await act(async () => {
        (noticeElement()!.props as NoticeProps).onPublished();
      });
      await flush();

      expect(getItemMock.mock.calls.length).toBeGreaterThan(readsBefore);
      expect(lastProps<FeedProps>(feedRenderMock).refreshToken).not.toBe(
        feedBefore,
      );
    });

    test("the details card says when it is published - only for an event that has a time", async () => {
      const event: ScheduledMaintenance = waitingEvent();
      detailItemsByCardName["Scheduled Maintenance Details"] = event;
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      const field: DetailField = detailField("Publish on Status Pages");

      expect(field.field).toEqual({ publishOnStatusPageAt: true });
      expect(field.showIf!(event)).toBe(true);
      expect(field.showIf!(makeEvent())).toBe(false);
      expect(
        screen.getByTestId("scheduled-maintenance-publish-on-status-pages"),
      ).toHaveTextContent(
        OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          event.publishOnStatusPageAt!,
        ),
      );
    });

    test("its subscriber notification, queued until then, is sent when it is published - not Sending Soon", async () => {
      const event: ScheduledMaintenance = waitingEvent();
      getItemMock.mockResolvedValue(event as never);

      await renderPage();

      const field: DetailField = detailField("Subscriber Notifications");
      const view: RenderResult = render(<div>{field.getElement!(event)}</div>);
      const text: HTMLElement = view.getByTestId("subscriber-status-text");

      expect(text).toHaveTextContent("Sent when it is published");
      // Drawn as waiting - a clock - rather than about to go.
      expect(text).toHaveAttribute("data-waiting", "true");
      view.unmount();

      // Once its time has come, it is about to go as any other: its own words.
      const published: ScheduledMaintenance = waitingEvent();
      published.publishOnStatusPageAt = new Date(Date.now() - HOUR);
      const publishedView: RenderResult = render(
        <div>{field.getElement!(published)}</div>,
      );
      const publishedText: HTMLElement = publishedView.getByTestId(
        "subscriber-status-text",
      );

      expect(publishedText.textContent).toBe("");
      expect(publishedText).toHaveAttribute("data-waiting", "false");
      publishedView.unmount();
    });

    test("the details card says a reminder due before it is published is not sent, and one due after says nothing", async () => {
      getItemMock.mockResolvedValue(waitingEvent() as never);

      await renderPage();

      const field: DetailField = detailField("Subscriber Reminders");
      const reminder: Recurring = new Recurring();
      reminder.intervalType = EventInterval.Day;
      reminder.intervalCount = new PositiveNumber(1);

      const reminderAt: (event: ScheduledMaintenance, at: Date) => string = (
        event: ScheduledMaintenance,
        at: Date,
      ): string => {
        event.sendSubscriberNotificationsOnBeforeTheEvent = [reminder];
        event.nextSubscriberNotificationBeforeTheEventAt = at;
        const view: RenderResult = render(
          <div>{field.getElement!(event)}</div>,
        );
        const note: HTMLElement | null = view.queryByTestId(
          "scheduled-maintenance-next-reminder-not-sent",
        );
        const text: string = note ? note.textContent || "" : "";
        view.unmount();
        return text;
      };

      // Due in an hour, the event published in 30 days: skipped.
      expect(reminderAt(waitingEvent(), new Date(Date.now() + HOUR))).toBe(
        "Reminders due before the event is published are not sent.",
      );
      // Due after the publish time: sent, and nothing more is said.
      expect(
        reminderAt(waitingEvent(), new Date(Date.now() + PUBLISH_IN + HOUR)),
      ).toBe("");

      // Hidden from its status pages: no reminder goes out at all.
      const hidden: ScheduledMaintenance = waitingEvent();
      hidden.isVisibleOnStatusPage = false;
      expect(reminderAt(hidden, new Date(Date.now() + PUBLISH_IN + HOUR))).toBe(
        "Reminders are not sent while the event is hidden from its status pages.",
      );

      // Published from the start and shown: nothing more is said.
      const published: ScheduledMaintenance = makeEvent();
      published.isVisibleOnStatusPage = true;
      expect(reminderAt(published, new Date(Date.now() + HOUR))).toBe("");
    });

    test("the details card reads whether the event is shown with its other fields", async () => {
      getItemMock.mockResolvedValue(waitingEvent() as never);

      await renderPage();

      const selectMoreFields: Record<string, unknown> =
        cardProps("Scheduled Maintenance Details").modelDetailProps
          .selectMoreFields || {};

      expect(selectMoreFields["isVisibleOnStatusPage"]).toBe(true);
      expect(
        selectMoreFields["nextSubscriberNotificationBeforeTheEventAt"],
      ).toBe(true);
    });

    test("the details card selects the publish time with its other fields", async () => {
      getItemMock.mockResolvedValue(waitingEvent() as never);

      await renderPage();

      expect(
        cardProps("Scheduled Maintenance Details").modelDetailProps.fields.some(
          (field: DetailField): boolean => {
            return Object.keys(field.field || {}).includes(
              "publishOnStatusPageAt",
            );
          },
        ),
      ).toBe(true);
    });
  });

  describe("hero Post Update and ongoing progress bar (issue #11994)", () => {
    test("Post Update in the header opens the composer at the top of the feed, on a public note, with a private one a press away", async () => {
      jest
        .spyOn(PermissionUtil, "getAllPermissions")
        .mockReturnValue([Permission.ProjectOwner]);
      jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue({
        globalPermissions: [Permission.ProjectOwner],
      } as any);
      jest
        .spyOn(API, "post")
        .mockResolvedValue(new HTTPResponse(200, {}, {}) as any);

      getItemMock.mockResolvedValue(makeEvent() as never);

      await renderPage();

      const lastCall: {
        secondaryActions?: Array<{
          id: string;
          label: string;
          onClick: () => void;
        }>;
      } = changeStateRenderMock.mock.calls[
        changeStateRenderMock.mock.calls.length - 1
      ]![0] as {
        secondaryActions?: Array<{
          id: string;
          label: string;
          onClick: () => void;
        }>;
      };

      const postUpdateAction:
        | { id: string; label: string; onClick: () => void }
        | undefined = (lastCall.secondaryActions || []).find(
        (action: { id: string }): boolean => {
          return action.id === "scheduled-maintenance-post-update-btn";
        },
      );

      expect(postUpdateAction).toBeDefined();
      expect(postUpdateAction?.label).toBe("Post Update");

      await act(async () => {
        postUpdateAction?.onClick();
      });

      const composer: HTMLElement = within(
        screen.getByTestId("feed"),
      ).getByTestId("note-composer");

      expect(screen.queryByRole("dialog")).toBeNull();
      expect(
        within(composer).getByRole("button", { name: "Public", pressed: true }),
      ).toBeInTheDocument();
      expect(
        within(composer).getByRole("button", {
          name: "Private",
          pressed: false,
        }),
      ).toBeEnabled();
    });

    test("renders the live elapsed-vs-planned progress bar while the maintenance event is Ongoing", async () => {
      const ongoingState: ScheduledMaintenanceState =
        new ScheduledMaintenanceState();
      ongoingState._id = "a0000000-0000-4000-8000-000000000022";
      ongoingState.name = "Ongoing";
      ongoingState.order = 2;
      ongoingState.isOngoingState = true;

      const ongoingEvent: ScheduledMaintenance = makeEvent();
      ongoingEvent.currentScheduledMaintenanceState = ongoingState;
      ongoingEvent.startsAt = new Date(Date.now() - 30 * 60 * 1000);
      ongoingEvent.endsAt = new Date(Date.now() + 90 * 60 * 1000);
      getItemMock.mockResolvedValue(ongoingEvent as never);

      await renderPage();

      const progressBar: HTMLElement = screen.getByTestId(
        "scheduled-maintenance-window-progress",
      );
      expect(progressBar).toBeInTheDocument();
      expect(progressBar).toHaveAttribute("data-progress-tone", "normal");
      expect(screen.getByRole("progressbar")).toBeInTheDocument();
    });
  });
});
