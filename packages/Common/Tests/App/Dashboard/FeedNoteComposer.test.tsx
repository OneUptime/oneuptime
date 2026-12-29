/** @timezone UTC */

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
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Writing a note on an event's own page (#21625): one line at the top of the
 * feed that opens where it is into the Notes page's composer, so the event
 * stays in sight while the note about it is written. It was a dialog over
 * the page, and leaving it lost the text (#21626).
 *
 * Rendered here as the page puts them together (EventPage), with the real
 * feeds, hook, composer, template menu, permission gates, note models and
 * drafts; only the data layer is an in-memory store, and the rich text
 * editor, file picker, AI dialog, audience summary and preview button are
 * stand-ins with the same props.
 *
 * Pinned, for every kind of note on every feed: no dialog; the note is saved
 * on this event and project with the posting time now unless it was
 * backdated, and - on a public note - the notify flag the box showed, always
 * sent; the composer folds and the feed is read again; what was written is
 * there again until it is posted or discarded; an internal remark never
 * turns up in a public note; and nobody is offered a note their permissions
 * will refuse.
 */

type Row = Record<string, unknown>;

const store: Map<string, Array<Row>> = new Map();
const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const audienceRenderMock: MockFunction = getJestMockFunction();
const previewRenderMock: MockFunction = getJestMockFunction();
const templateVariablesMock: MockFunction = getJestMockFunction();

let currentPermissions: Array<string> = [];
let isMasterAdmin: boolean = true;
let currentUserId: string = "80000000-0000-4000-8000-000000000001";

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
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return createMock(...args);
      },
      getItem: async (): Promise<null> => {
        return null;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const ObjectIDClass: any = jest.requireActual(
          "../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(
          "10000000-0000-4000-8000-000000000001",
        );
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return currentPermissions;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
      getProjectPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return isMasterAdmin;
      },
      getUserId: (): unknown => {
        const ObjectIDClass: any = jest.requireActual(
          "../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(currentUserId);
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
      },
      getName: (): string => {
        return "Maya Chen";
      },
      getEmail: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

// The rich text editor as a textarea that takes `initialValue` once per mount.
jest.mock("../../../UI/Components/Markdown.tsx/MarkdownEditor", () => {
  const ReactModule: typeof React = jest.requireActual("react") as typeof React;
  return {
    __esModule: true,
    default: (props: {
      initialValue?: string;
      placeholder?: string;
      onChange?: (value: string) => void;
    }): ReactElement => {
      const [value, setValue] = ReactModule.useState<string>(
        props.initialValue || "",
      );
      return (
        <textarea
          aria-label="Note text"
          placeholder={props.placeholder}
          value={value}
          onChange={(event: React.ChangeEvent<HTMLTextAreaElement>) => {
            setValue(event.target.value);
            props.onChange?.(event.target.value);
          }}
        />
      );
    },
  };
});

jest.mock("../../../UI/Components/FilePicker/FilePicker", () => {
  return {
    __esModule: true,
    default: (props: {
      initialValue?: Array<unknown>;
      onChange?: (files: Array<unknown>) => void;
    }): ReactElement => {
      return (
        <div data-testid="file-picker">
          <button
            type="button"
            onClick={() => {
              const FileModelClass: any = jest.requireActual(
                "../../../Models/DatabaseModels/File",
              ) as any;
              const file: any = new FileModelClass.default();
              file._id = "72000000-0000-4000-8000-000000000009";
              file.name = "trace.log";
              file.fileType = "text/plain";
              props.onChange?.([...(props.initialValue || []), file]);
            }}
          >
            Add fake file
          </button>
        </div>
      );
    },
  };
});

jest.mock("../../../UI/Components/AI/GenerateFromAIModal", () => {
  return {
    __esModule: true,
    default: (props: {
      title: string;
      onSuccess: (text: string) => void;
    }): ReactElement => {
      return (
        <div data-testid="ai-modal">
          <span>{props.title}</span>
          <button
            type="button"
            onClick={() => {
              props.onSuccess("Drafted by AI.");
            }}
          >
            Use AI draft
          </button>
        </div>
      );
    },
  };
});

// Keep the tests about the note, not the timeline's markdown.
jest.mock("../../../UI/Components/Feed/Feed", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <div data-testid="rendered-feed" />;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/RunbookPicker",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/SubscriberAudienceSummary",
  () => {
    return {
      __esModule: true,
      default: (props: {
        request: { incidentId: { toString: () => string } };
        dataTestId?: string;
      }): ReactElement => {
        audienceRenderMock(props);
        return (
          <div data-testid={props.dataTestId}>
            Will notify the incident&apos;s status pages
          </div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/SubscriberNotificationPreviewButton",
  () => {
    return {
      __esModule: true,
      default: (props: {
        dataTestId?: string;
        getRequest: () => unknown;
      }): ReactElement => {
        previewRenderMock(props);
        return (
          <button
            type="button"
            data-testid={props.dataTestId}
            aria-label="Preview notification"
          >
            Preview
          </button>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentNoteTemplateVariables",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentNoteTemplateVariables",
    ) as Record<string, unknown>;
    return {
      ...actual,
      fetchIncidentNoteTemplateVariables: (...args: Array<unknown>) => {
        return templateVariablesMock(...args);
      },
    };
  },
);

import AlertFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/Alert/AlertFeed";
import AlertEpisodeFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/AlertEpisodeFeed";
import { getAlertEpisodePrivateNoteKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/AlertEpisodeNoteKinds";
import { getAlertPrivateNoteKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/AlertNoteKinds";
import {
  getIncidentEpisodePrivateNoteKind,
  getIncidentEpisodePublicNoteKind,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/IncidentEpisodeNoteKinds";
import {
  getIncidentPrivateNoteKind,
  getIncidentPublicNoteKind,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/IncidentNoteKinds";
import {
  getScheduledMaintenancePrivateNoteKind,
  getScheduledMaintenancePublicNoteKind,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/ScheduledMaintenanceNoteKinds";
import { resetEventNoteDraftsForTests } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteDraftStorage";
import IncidentFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentFeed";
import IncidentEpisodeFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/IncidentEpisodeFeed";
import ScheduledMaintenanceFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenanceFeed";
import AlertEpisodeFeed from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import AlertEpisodeInternalNote from "../../../Models/DatabaseModels/AlertEpisodeInternalNote";
import AlertFeed from "../../../Models/DatabaseModels/AlertFeed";
import AlertInternalNote from "../../../Models/DatabaseModels/AlertInternalNote";
import AlertNoteTemplate from "../../../Models/DatabaseModels/AlertNoteTemplate";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentEpisodeFeed from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentEpisodeInternalNote from "../../../Models/DatabaseModels/IncidentEpisodeInternalNote";
import IncidentEpisodePublicNote from "../../../Models/DatabaseModels/IncidentEpisodePublicNote";
import IncidentFeed from "../../../Models/DatabaseModels/IncidentFeed";
import IncidentInternalNote from "../../../Models/DatabaseModels/IncidentInternalNote";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import IncidentPublicNote from "../../../Models/DatabaseModels/IncidentPublicNote";
import ScheduledMaintenanceFeed from "../../../Models/DatabaseModels/ScheduledMaintenanceFeed";
import ScheduledMaintenanceInternalNote from "../../../Models/DatabaseModels/ScheduledMaintenanceInternalNote";
import ScheduledMaintenanceNoteTemplate from "../../../Models/DatabaseModels/ScheduledMaintenanceNoteTemplate";
import ScheduledMaintenancePublicNote from "../../../Models/DatabaseModels/ScheduledMaintenancePublicNote";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PublicNoteSubscriberNotificationDefault from "../../../Types/StatusPage/PublicNoteSubscriberNotificationDefault";
import PrivateRecordPublicNotes, {
  PrivateRecordKind,
} from "../../../Types/StatusPage/PrivateRecordPublicNotes";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";
import {
  closeComposer,
  EventPage,
  EventPageProps,
  FeedNoteKinds,
  FeedParts,
  flush,
  HEADER_ACTION_ID,
  noteEditor,
  noteLine,
  notifyCheckbox,
  notifyDescription,
  NOTIFY_FLAG,
  NOTIFYING_DESCRIPTION,
  openComposer,
  openPrivateNote,
  openPublicNote,
  postedModelType,
  postedPayload,
  postNote,
  renderAndSettle,
  UNTICKED_ON_NOTIFYING_EVENT_DESCRIPTION,
  writeNote,
} from "./FeedNoteComposerHelpers";
import { answerPublicNoteReach } from "./PublicNoteReachAnswers";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo([
  "/incident-episode-public-note/approval/policy",
  "/incident-public-note/approval/policy",
  "/scheduled-maintenance-public-note/approval/policy",
]);

const NOW: Date = new Date("2026-09-14T18:20:00.000Z");
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const EVENT_ID: string = "20000000-0000-4000-8000-000000001042";
const OTHER_EVENT_ID: string = "20000000-0000-4000-8000-000000001029";
const USER_ID: string = "80000000-0000-4000-8000-000000000001";
const OTHER_USER_ID: string = "80000000-0000-4000-8000-000000000002";

type ModelClass = { new (): BaseModel };

interface NoteCase {
  visibility: "public" | "private";
  modelType: ModelClass;
  parentIdField: string;
  submitLabel: string;
  templateModel: ModelClass;
  hasAttachments: boolean;
  hasAI: boolean;
  quietDescription?: string | undefined;
}

interface PageOptions {
  eventId?: string | undefined;
  isNotifyingByDefault?: boolean | undefined;
  isPrivate?: boolean | undefined;
  showFeed?: EventPageProps["showFeed"];
}

interface FeedCase {
  name: string;
  // "Only people who can see this alert can read this", on its private note.
  privateAudience: string;
  feedModel: ModelClass;
  // The Actions menu beside the feed's title, in order; one is a button.
  actions: Array<string>;
  kinds: (eventId: ObjectID, options: PageOptions) => FeedNoteKinds;
  renderFeed: (eventId: ObjectID, parts: FeedParts) => ReactElement;
  notes: Array<NoteCase>;
}

const INCIDENT: FeedCase = {
  name: "Incident Feed",
  privateAudience: "Only people who can see this incident can read this",
  feedModel: IncidentFeed,
  actions: ["Execute Runbook", "Execute On-Call Policy"],
  kinds: (incidentId: ObjectID, options: PageOptions): FeedNoteKinds => {
    return {
      actionLabel: "Post Update",
      publicNoteKind: getIncidentPublicNoteKind({
        incidentId,
        isNotifyingByDefault: options.isNotifyingByDefault ?? true,
        isPrivate: options.isPrivate,
      }),
      privateNoteKind: getIncidentPrivateNoteKind({ incidentId }),
    };
  },
  renderFeed: (incidentId: ObjectID, parts: FeedParts): ReactElement => {
    return <IncidentFeedElement incidentId={incidentId} {...parts} />;
  },
  notes: [
    {
      visibility: "public",
      modelType: IncidentPublicNote,
      parentIdField: "incidentId",
      submitLabel: "Post update",
      templateModel: IncidentNoteTemplate,
      hasAttachments: true,
      hasAI: true,
      quietDescription:
        PublicNoteSubscriberNotificationDefault.quietIncidentDescription,
    },
    {
      visibility: "private",
      modelType: IncidentInternalNote,
      parentIdField: "incidentId",
      submitLabel: "Add note",
      templateModel: IncidentNoteTemplate,
      hasAttachments: true,
      hasAI: true,
    },
  ],
};

const ALERT: FeedCase = {
  name: "Alert Feed",
  privateAudience: "Only people who can see this alert can read this",
  feedModel: AlertFeed,
  actions: ["Execute Runbook", "Execute On-Call Policy"],
  kinds: (alertId: ObjectID): FeedNoteKinds => {
    return {
      actionLabel: "Add Note",
      privateNoteKind: getAlertPrivateNoteKind({ alertId }),
    };
  },
  renderFeed: (alertId: ObjectID, parts: FeedParts): ReactElement => {
    return <AlertFeedElement alertId={alertId} {...parts} />;
  },
  notes: [
    {
      visibility: "private",
      modelType: AlertInternalNote,
      parentIdField: "alertId",
      submitLabel: "Add note",
      templateModel: AlertNoteTemplate,
      hasAttachments: true,
      hasAI: true,
    },
  ],
};

const SCHEDULED_MAINTENANCE: FeedCase = {
  name: "Scheduled Maintenance Feed",
  privateAudience:
    "Only people who can see this maintenance event can read this",
  feedModel: ScheduledMaintenanceFeed,
  actions: ["Execute Runbook"],
  kinds: (
    scheduledMaintenanceId: ObjectID,
    options: PageOptions,
  ): FeedNoteKinds => {
    return {
      actionLabel: "Post Update",
      publicNoteKind: getScheduledMaintenancePublicNoteKind({
        scheduledMaintenanceId,
        isNotifyingByDefault: options.isNotifyingByDefault ?? true,
      }),
      privateNoteKind: getScheduledMaintenancePrivateNoteKind({
        scheduledMaintenanceId,
      }),
    };
  },
  renderFeed: (
    scheduledMaintenanceId: ObjectID,
    parts: FeedParts,
  ): ReactElement => {
    return (
      <ScheduledMaintenanceFeedElement
        scheduledMaintenanceId={scheduledMaintenanceId}
        {...parts}
      />
    );
  },
  notes: [
    {
      visibility: "public",
      modelType: ScheduledMaintenancePublicNote,
      parentIdField: "scheduledMaintenanceId",
      submitLabel: "Post update",
      templateModel: ScheduledMaintenanceNoteTemplate,
      hasAttachments: true,
      hasAI: true,
      quietDescription:
        PublicNoteSubscriberNotificationDefault.quietScheduledMaintenanceDescription,
    },
    {
      visibility: "private",
      modelType: ScheduledMaintenanceInternalNote,
      parentIdField: "scheduledMaintenanceId",
      submitLabel: "Add note",
      templateModel: ScheduledMaintenanceNoteTemplate,
      hasAttachments: true,
      hasAI: true,
    },
  ],
};

const INCIDENT_EPISODE: FeedCase = {
  name: "Incident Episode Feed",
  privateAudience: "Only people who can see this episode can read this",
  feedModel: IncidentEpisodeFeed,
  actions: ["Execute On-Call Policy"],
  kinds: (incidentEpisodeId: ObjectID, options: PageOptions): FeedNoteKinds => {
    return {
      actionLabel: "Post Update",
      publicNoteKind: getIncidentEpisodePublicNoteKind({
        incidentEpisodeId,
        isNotifyingByDefault: options.isNotifyingByDefault ?? true,
        isPrivate: options.isPrivate,
      }),
      privateNoteKind: getIncidentEpisodePrivateNoteKind({ incidentEpisodeId }),
    };
  },
  renderFeed: (incidentEpisodeId: ObjectID, parts: FeedParts): ReactElement => {
    return (
      <IncidentEpisodeFeedElement
        incidentEpisodeId={incidentEpisodeId}
        {...parts}
      />
    );
  },
  notes: [
    {
      visibility: "public",
      modelType: IncidentEpisodePublicNote,
      parentIdField: "incidentEpisodeId",
      submitLabel: "Post update",
      templateModel: IncidentNoteTemplate,
      hasAttachments: true,
      hasAI: false,
      quietDescription:
        PublicNoteSubscriberNotificationDefault.quietIncidentEpisodeDescription,
    },
    {
      visibility: "private",
      modelType: IncidentEpisodeInternalNote,
      parentIdField: "incidentEpisodeId",
      submitLabel: "Add note",
      templateModel: IncidentNoteTemplate,
      // Episode private notes have no download route.
      hasAttachments: false,
      hasAI: false,
    },
  ],
};

const ALERT_EPISODE: FeedCase = {
  name: "Alert Episode Feed",
  privateAudience: "Only people who can see this episode can read this",
  feedModel: AlertEpisodeFeed,
  actions: ["Execute On-Call Policy"],
  kinds: (alertEpisodeId: ObjectID): FeedNoteKinds => {
    return {
      actionLabel: "Add Note",
      privateNoteKind: getAlertEpisodePrivateNoteKind({ alertEpisodeId }),
    };
  },
  renderFeed: (alertEpisodeId: ObjectID, parts: FeedParts): ReactElement => {
    return (
      <AlertEpisodeFeedElement alertEpisodeId={alertEpisodeId} {...parts} />
    );
  },
  notes: [
    {
      visibility: "private",
      modelType: AlertEpisodeInternalNote,
      parentIdField: "alertEpisodeId",
      submitLabel: "Add note",
      templateModel: AlertNoteTemplate,
      hasAttachments: false,
      hasAI: false,
    },
  ],
};

const FEEDS: Array<FeedCase> = [
  INCIDENT,
  ALERT,
  SCHEDULED_MAINTENANCE,
  INCIDENT_EPISODE,
  ALERT_EPISODE,
];

// The events that have public notes as well.
const FEEDS_WITH_BOTH: Array<FeedCase> = FEEDS.filter(
  (feed: FeedCase): boolean => {
    return feed.notes.length === 2;
  },
);

interface WritingCase {
  feed: FeedCase;
  note: NoteCase;
  label: string;
}

const NOTES: Array<WritingCase> = FEEDS.flatMap(
  (feed: FeedCase): Array<WritingCase> => {
    return feed.notes.map((note: NoteCase): WritingCase => {
      return { feed, note, label: `${feed.name}: a ${note.visibility} note` };
    });
  },
);

function tableOf(modelType: ModelClass): Array<Row> {
  const name: string = new modelType().tableName || "";
  if (!store.has(name)) {
    store.set(name, []);
  }
  return store.get(name)!;
}

function seedTemplates(modelType: ModelClass): void {
  tableOf(modelType).push(
    {
      _id: "71000000-0000-4000-8000-000000000001",
      templateName: "Identified",
      note: "**Identified.** {{incident.title}} has a known cause.",
    },
    {
      _id: "71000000-0000-4000-8000-000000000002",
      templateName: "Resolved",
      note: "**Resolved.** Everything is back to normal.",
    },
  );
}

interface ListRequest {
  modelType: ModelClass;
  query: Record<string, unknown>;
}

function serveStore(): void {
  getListMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: ListRequest = args[0] as ListRequest;
    const rows: Array<Row> = tableOf(request.modelType);
    return {
      data: rows.map((row: Row) => {
        return Object.assign(new request.modelType(), row);
      }),
      count: rows.length,
      skip: 0,
      limit: 50,
    };
  });

  createMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: { model: BaseModel } = args[0] as { model: BaseModel };
    return { data: request.model };
  });
}

function listRequestsFor(modelType: ModelClass): Array<ListRequest> {
  return getListMock.mock.calls
    .map((args: Array<unknown>): ListRequest => {
      return args[0] as ListRequest;
    })
    .filter((request: ListRequest): boolean => {
      return request.modelType === modelType;
    });
}

function pageOf(feed: FeedCase, options: PageOptions = {}): ReactElement {
  const eventId: ObjectID = new ObjectID(options.eventId || EVENT_ID);

  return (
    <EventPage
      {...feed.kinds(eventId, options)}
      showFeed={options.showFeed}
      renderFeed={(parts: FeedParts): ReactElement => {
        return feed.renderFeed(eventId, parts);
      }}
    />
  );
}

async function openNote(writing: WritingCase): Promise<HTMLElement> {
  return writing.note.visibility === "public"
    ? await openPublicNote()
    : await openPrivateNote();
}

async function openPageAndNote(
  writing: WritingCase,
  options: PageOptions = {},
): Promise<HTMLElement> {
  await renderAndSettle(pageOf(writing.feed, options));
  return await openNote(writing);
}

// The page is closed and opened anew: what only it held is gone.
function leaveThePage(): void {
  cleanup();
  resetEventNoteDraftsForTests();
}

function audienceButton(visibility: "public" | "private"): HTMLElement {
  return screen.getByTestId(`note-audience-${visibility}`);
}

beforeEach(() => {
  // Whether a status page shows the event: one does, and notifies (#9735).
  answerPublicNoteReach();
  store.clear();
  window.localStorage.clear();
  resetEventNoteDraftsForTests();
  currentUserId = USER_ID;
  currentPermissions = [Permission.ProjectOwner];
  isMasterAdmin = true;
  serveStore();
  templateVariablesMock.mockResolvedValue({
    "incident.title": "Checkout API returning 502s",
  } as never);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(NOW.getTime());
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  createMock.mockReset();
  audienceRenderMock.mockReset();
  previewRenderMock.mockReset();
  templateVariablesMock.mockReset();
  jest.restoreAllMocks();
});

describe("where a note is written on an event's page", () => {
  test.each(FEEDS)(
    "$name: one line at its top, and no note in its Actions",
    async (feed: FeedCase) => {
      await renderAndSettle(pageOf(feed));

      expect(screen.queryByTestId("note-composer")).toBeNull();
      expect(noteLine()).toHaveTextContent("Write a private note");
      // Above everything the note is added to.
      expect(
        screen
          .getByTestId("note-composer-prompt")
          .compareDocumentPosition(screen.getByTestId("rendered-feed")) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();

      if (feed.actions.length === 1) {
        expect(screen.getByTestId("feed-action-button")).toHaveTextContent(
          feed.actions[0]!,
        );
        expect(screen.queryByTestId("feed-actions-button")).toBeNull();
        return;
      }

      fireEvent.click(
        screen
          .getByText("Actions")
          .closest('[aria-haspopup="menu"]') as HTMLElement,
      );
      const menu: HTMLElement = await screen.findByRole("menu");

      expect(
        within(menu)
          .getAllByRole("menuitem")
          .map((item: HTMLElement): string => {
            return item.textContent || "";
          }),
      ).toEqual(feed.actions);
    },
  );

  test.each([ALERT, ALERT_EPISODE])(
    "$name has private notes only: no public one is offered, and nothing to switch",
    async (feed: FeedCase) => {
      await renderAndSettle(pageOf(feed));

      expect(screen.queryByTestId("feed-add-public-note")).toBeNull();

      const composer: HTMLElement = await openPrivateNote();

      expect(within(composer).queryByTestId("note-audience-switch")).toBeNull();
      // The badge says who reads it, as on the event's Notes page.
      expect(within(composer).getByTestId("note-audience")).toHaveTextContent(
        "Private",
      );
    },
  );

  test.each(FEEDS)(
    "$name: the header's button opens it too, and a feed behind a tab is shown first",
    async (feed: FeedCase) => {
      const shown: Array<string> = [];

      await renderAndSettle(
        pageOf(feed, {
          showFeed: (run: () => void): void => {
            shown.push(
              screen.queryByTestId("note-composer") ? "open" : "folded",
            );
            run();
          },
        }),
      );

      const button: HTMLElement = screen.getByTestId(HEADER_ACTION_ID);

      expect(button).toHaveTextContent(
        feed.notes.length === 2 ? "Post Update" : "Add Note",
      );
      // U, from anywhere on the page (EventStatusPanel).
      expect(button).toHaveAttribute("data-shortcut", "U");

      fireEvent.click(button);
      await flush();

      expect(shown).toEqual(["folded"]);
      // "Post Update" is for the people outside: it opens a public note.
      expect(
        within(openComposer()).getByTestId("note-submit"),
      ).toHaveTextContent(feed.notes[0]!.submitLabel);
    },
  );

  test("the header's button on a composer that is open puts the cursor back in it", async () => {
    await renderAndSettle(pageOf(INCIDENT));
    fireEvent.click(screen.getByTestId(HEADER_ACTION_ID));
    await flush();

    writeNote(openComposer(), "Half an update.");
    screen.getByTestId(HEADER_ACTION_ID).focus();
    fireEvent.click(screen.getByTestId(HEADER_ACTION_ID));
    await flush();

    expect(noteEditor(openComposer())).toHaveValue("Half an update.");
    expect(document.activeElement).toBe(noteEditor(openComposer()));
  });
});

describe.each(NOTES)("$label", (writing: WritingCase) => {
  const feed: FeedCase = writing.feed;
  const note: NoteCase = writing.note;

  test("opens where it is, with no dialog, and says who will read it", async () => {
    const composer: HTMLElement = await openPageAndNote(writing);

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByTestId("note-composer-prompt")).toBeNull();
    // The feed it adds to stays below it.
    expect(screen.getByTestId("rendered-feed")).toBeInTheDocument();
    expect(within(composer).getByTestId("note-submit")).toHaveTextContent(
      note.submitLabel,
    );
    // Once the server says a status page shows the event (#9735).
    await waitFor(() => {
      expect(
        within(composer).getByTestId("note-audience-hint").textContent,
      ).toBe(
        note.visibility === "public"
          ? "Visible on your status page"
          : feed.privateAudience,
      );
    });

    if (feed.notes.length === 2) {
      expect(audienceButton(note.visibility)).toHaveAttribute(
        "aria-pressed",
        "true",
      );
      expect(
        audienceButton(note.visibility === "public" ? "private" : "public"),
      ).toHaveAttribute("aria-pressed", "false");
    }
  });

  test("puts the cursor in the note", async () => {
    const composer: HTMLElement = await openPageAndNote(writing);

    expect(document.activeElement).toBe(noteEditor(composer));
  });

  test("cannot post an empty or whitespace-only note", async () => {
    const composer: HTMLElement = await openPageAndNote(writing);
    const submit: () => HTMLElement = (): HTMLElement => {
      return within(composer).getByTestId("note-submit");
    };

    expect(submit()).toBeDisabled();

    writeNote(composer, "   \n ");
    expect(submit()).toBeDisabled();

    writeNote(composer, "Something real.");
    expect(submit()).toBeEnabled();
  });

  test("posts the note on this event and project, folds, and reads the feed again", async () => {
    const composer: HTMLElement = await openPageAndNote(writing);
    const feedReadsBefore: number = listRequestsFor(feed.feedModel).length;

    writeNote(composer, "We have rolled back the deploy.");
    await postNote(composer);

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(postedModelType(createMock)).toBe(note.modelType);

    const payload: Record<string, unknown> = postedPayload(createMock);
    expect(payload["note"]).toBe("We have rolled back the deploy.");
    expect(payload[note.parentIdField]).toMatchObject({ value: EVENT_ID });
    expect(payload["projectId"]).toMatchObject({ value: PROJECT_ID });
    expect(payload["attachments"]).toBeUndefined();

    expect(screen.queryByTestId("note-composer")).toBeNull();
    // The keyboard goes on from where the composer folded to.
    expect(document.activeElement).toBe(noteLine());
    await waitFor(() => {
      expect(listRequestsFor(feed.feedModel).length).toBeGreaterThan(
        feedReadsBefore,
      );
    });
  });

  test("a posted note is no draft: opened again, it is empty", async () => {
    let composer: HTMLElement = await openPageAndNote(writing);

    writeNote(composer, "Posted once.");
    await postNote(composer);

    expect(screen.queryByTestId("note-draft-pill")).toBeNull();

    composer = await openNote(writing);
    expect(noteEditor(composer)).toHaveValue("");
    expect(within(composer).queryByTestId("note-draft-saved")).toBeNull();
  });

  test("Ctrl+Enter in the note posts it, and its button says so", async () => {
    const composer: HTMLElement = await openPageAndNote(writing);

    expect(within(composer).getByTestId("note-submit")).toHaveTextContent(
      /Enter/,
    );

    writeNote(composer, "Posted from the keyboard.");
    await act(async () => {
      fireEvent.keyDown(noteEditor(composer), { key: "Enter", ctrlKey: true });
    });
    await flush();

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(postedPayload(createMock)["note"]).toBe("Posted from the keyboard.");
  });

  test("a refused post says why in the composer and keeps the note", async () => {
    createMock.mockRejectedValueOnce(
      new Error("The note was refused.") as never,
    );

    const composer: HTMLElement = await openPageAndNote(writing);

    writeNote(composer, "Keep me.");
    await postNote(composer);

    expect(
      within(openComposer()).getByTestId("note-composer-error"),
    ).toHaveTextContent("The note was refused.");
    expect(noteEditor(openComposer())).toHaveValue("Keep me.");

    // And nothing of it is lost with the page.
    leaveThePage();
    await renderAndSettle(pageOf(feed));
    expect(noteEditor(await openNote(writing))).toHaveValue("Keep me.");
  });

  test("Escape closes an empty note, and never one with words in it", async () => {
    let composer: HTMLElement = await openPageAndNote(writing);

    fireEvent.keyDown(noteEditor(composer), { key: "Escape" });
    await flush();

    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(document.activeElement).toBe(noteLine());

    composer = await openNote(writing);
    writeNote(composer, "Half an update.");
    fireEvent.keyDown(noteEditor(composer), { key: "Escape" });
    await flush();

    expect(noteEditor(openComposer())).toHaveValue("Half an update.");
  });

  test("Close asks nothing and loses nothing: the note is a draft", async () => {
    let composer: HTMLElement = await openPageAndNote(writing);

    writeNote(composer, "Half an update.");
    expect(within(composer).getByTestId("note-draft-saved")).toHaveTextContent(
      "Draft saved",
    );

    await closeComposer(composer);

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(screen.getByTestId("note-draft-pill")).toHaveTextContent("Draft");

    composer = await openNote(writing);
    expect(noteEditor(composer)).toHaveValue("Half an update.");
    expect(createMock).not.toHaveBeenCalled();
  });

  test("it is there after the page is closed, on this event only", async () => {
    writeNote(await openPageAndNote(writing), "Half an update.");
    leaveThePage();

    const view: RenderResult = await renderAndSettle(
      pageOf(feed, { eventId: OTHER_EVENT_ID }),
    );

    expect(screen.queryByTestId("note-draft-pill")).toBeNull();
    expect(noteEditor(await openNote(writing))).toHaveValue("");

    view.unmount();
    await renderAndSettle(pageOf(feed));

    expect(screen.getByTestId("note-draft-pill")).toBeInTheDocument();
    expect(noteEditor(await openNote(writing))).toHaveValue("Half an update.");
  });

  test("Discard asks first; Keep writing keeps every word", async () => {
    const composer: HTMLElement = await openPageAndNote(writing);

    // Nothing to discard yet.
    expect(
      within(composer).queryByTestId("note-draft-discard-button"),
    ).toBeNull();

    writeNote(composer, "Half an update.");
    fireEvent.click(within(composer).getByTestId("note-draft-discard-button"));

    fireEvent.click(
      within(
        screen.getByRole("dialog", { name: "Discard this draft?" }),
      ).getByText("Keep writing"),
    );
    await flush();

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(noteEditor(openComposer())).toHaveValue("Half an update.");
  });

  test("discarded, it is gone for good and nothing is posted", async () => {
    const composer: HTMLElement = await openPageAndNote(writing);

    writeNote(composer, "Half an update.");
    fireEvent.click(within(composer).getByTestId("note-draft-discard-button"));
    fireEvent.click(
      within(
        screen.getByRole("dialog", { name: "Discard this draft?" }),
      ).getByText("Discard draft"),
    );
    await flush();

    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(screen.queryByTestId("note-draft-pill")).toBeNull();
    expect(createMock).not.toHaveBeenCalled();

    leaveThePage();
    await renderAndSettle(pageOf(feed));
    expect(noteEditor(await openNote(writing))).toHaveValue("");
  });

  test("offers the note's templates, and a picked one goes into the note", async () => {
    seedTemplates(note.templateModel);
    const composer: HTMLElement = await openPageAndNote(writing);

    writeNote(composer, "Our words first.");
    fireEvent.click(within(composer).getByTestId("note-template-menu-button"));

    const menu: HTMLElement = await screen.findByTestId("note-template-menu");
    // Drawn over the page: no card it is in cuts it off.
    expect(composer.contains(menu)).toBe(false);

    fireEvent.click(
      (await within(menu).findAllByText("Resolved"))[0]!.closest("button")!,
    );

    await waitFor(() => {
      expect(noteEditor(openComposer())).toHaveValue(
        "Our words first.\n\n**Resolved.** Everything is back to normal.",
      );
    });
    expect(screen.queryByTestId("note-template-menu")).toBeNull();

    const templateRequest: ListRequest = listRequestsFor(
      note.templateModel,
    )[0]!;
    expect(String(templateRequest.query["projectId"])).toBe(PROJECT_ID);
  });

  if (note.hasAI) {
    test("drafts with AI into the note", async () => {
      const composer: HTMLElement = await openPageAndNote(writing);

      fireEvent.click(within(composer).getByTestId("note-ai-button"));
      fireEvent.click(await screen.findByText("Use AI draft"));
      await flush();

      expect(screen.queryByTestId("ai-modal")).toBeNull();
      expect(noteEditor(openComposer())).toHaveValue("Drafted by AI.");
    });
  } else {
    test("offers no Draft with AI, as its Notes page does not", async () => {
      const composer: HTMLElement = await openPageAndNote(writing);

      expect(within(composer).queryByTestId("note-ai-button")).toBeNull();
    });
  }

  if (note.hasAttachments) {
    test("attaches files to the note, and never keeps them in the browser", async () => {
      const composer: HTMLElement = await openPageAndNote(writing);

      fireEvent.click(within(composer).getByTestId("note-attach-button"));
      fireEvent.click(within(composer).getByText("Add fake file"));
      writeNote(composer, "With a log.");

      expect(JSON.stringify({ ...window.localStorage })).toContain(
        "With a log.",
      );
      expect(JSON.stringify({ ...window.localStorage })).not.toContain(
        "trace.log",
      );

      await postNote(composer);

      expect(postedPayload(createMock)["attachments"]).toEqual([
        expect.objectContaining({
          _id: "72000000-0000-4000-8000-000000000009",
        }),
      ]);
    });

    test("holds the files for as long as the page is open", async () => {
      let composer: HTMLElement = await openPageAndNote(writing);

      fireEvent.click(within(composer).getByTestId("note-attach-button"));
      fireEvent.click(within(composer).getByText("Add fake file"));
      writeNote(composer, "With a log.");
      await closeComposer(composer);

      composer = await openNote(writing);
      expect(
        within(composer).getByTestId("note-attachment-summary"),
      ).toHaveTextContent("trace.log");
    });
  } else {
    test("offers no attachments, which this note could never serve back", async () => {
      const composer: HTMLElement = await openPageAndNote(writing);

      expect(within(composer).queryByTestId("note-attach-button")).toBeNull();
    });
  }

  if (note.visibility === "public") {
    test("the posting time is now, behind 'Posted now', closed until asked", async () => {
      const composer: HTMLElement = await openPageAndNote(writing);

      expect(
        within(composer).getByTestId("note-posted-at-button"),
      ).toHaveTextContent("Posted now");
      expect(within(composer).queryByTestId("note-posted-at-input")).toBeNull();

      writeNote(composer, "Now.");
      await postNote(composer);

      expect(postedPayload(createMock)["postedAt"]).toMatchObject({
        value: NOW.toISOString(),
      });
    });

    test("backdates the note to the time chosen, which a draft keeps", async () => {
      let composer: HTMLElement = await openPageAndNote(writing);

      writeNote(composer, "Catching the status page up.");
      fireEvent.click(within(composer).getByTestId("note-posted-at-button"));
      fireEvent.change(within(composer).getByTestId("note-posted-at-input"), {
        target: { value: "2026-09-14T17:05" },
      });

      leaveThePage();
      await renderAndSettle(pageOf(feed));
      composer = await openNote(writing);
      await postNote(composer);

      expect(postedPayload(createMock)["postedAt"]).toMatchObject({
        value: "2026-09-14T17:05:00.000Z",
      });
    });
  } else {
    test("is never sent to subscribers and has no posting time to set", async () => {
      const composer: HTMLElement = await openPageAndNote(writing);

      expect(within(composer).queryByTestId("note-notify-checkbox")).toBeNull();
      expect(
        within(composer).queryByTestId("note-posted-at-button"),
      ).toBeNull();

      writeNote(composer, "For the team.");
      await postNote(composer);

      const payload: Record<string, unknown> = postedPayload(createMock);
      expect(Object.keys(payload)).not.toContain(NOTIFY_FLAG);
      expect(payload["postedAt"]).toBeUndefined();
    });
  }
});

/*
 * An internal remark must never reach a status page. The two kinds are two
 * drafts, each found only where that kind is written; words change from one
 * to the other only by the switch in front of the person who wrote them.
 */
describe.each(FEEDS_WITH_BOTH)(
  "$name: private and public are kept apart",
  (feed: FeedCase) => {
    test("a private draft is not in the public note, whichever way that is opened", async () => {
      await renderAndSettle(pageOf(feed));
      let composer: HTMLElement = await openPrivateNote();
      writeNote(composer, "The new hire broke it.");
      await closeComposer(composer);

      composer = await openPublicNote();
      expect(noteEditor(composer)).toHaveValue("");
      await closeComposer(composer);

      fireEvent.click(screen.getByTestId(HEADER_ACTION_ID));
      await flush();
      expect(noteEditor(openComposer())).toHaveValue("");
      expect(within(openComposer()).getByTestId("note-submit")).toBeDisabled();
    });

    test("the switch takes the words along when the other kind has none", async () => {
      await renderAndSettle(pageOf(feed));
      writeNote(await openPrivateNote(), "We are looking into it.");

      fireEvent.click(audienceButton("public"));
      await flush();

      const composer: HTMLElement = openComposer();
      expect(noteEditor(composer)).toHaveValue("We are looking into it.");
      expect(within(composer).getByTestId("note-submit")).toHaveTextContent(
        "Post update",
      );
      expect(document.activeElement).toBe(noteEditor(composer));

      await postNote(composer);
      expect(postedModelType(createMock)).toBe(feed.notes[0]!.modelType);
      expect(postedPayload(createMock)["note"]).toBe("We are looking into it.");

      // They were moved, not copied.
      expect(noteEditor(await openPrivateNote())).toHaveValue("");
    });

    test("the switch leaves the words where they are when the other kind was started too", async () => {
      await renderAndSettle(pageOf(feed));
      let composer: HTMLElement = await openPublicNote();
      writeNote(composer, "We are looking into it.");
      await closeComposer(composer);

      // The line shows the private note's place; the button beside it says there is a draft.
      expect(
        within(screen.getByTestId("feed-add-public-note")).getByTestId(
          "note-draft-pill",
        ),
      ).toBeInTheDocument();

      composer = await openPrivateNote();
      writeNote(composer, "The new hire broke it.");
      expect(audienceButton("public")).toHaveTextContent("Draft");

      fireEvent.click(audienceButton("public"));
      await flush();
      expect(noteEditor(openComposer())).toHaveValue("We are looking into it.");

      fireEvent.click(audienceButton("private"));
      await flush();
      expect(noteEditor(openComposer())).toHaveValue("The new hire broke it.");
    });

    test("the kind that is written already is not picked again", async () => {
      await renderAndSettle(pageOf(feed));
      writeNote(await openPublicNote(), "We are looking into it.");

      fireEvent.click(audienceButton("public"));
      await flush();

      expect(noteEditor(openComposer())).toHaveValue("We are looking into it.");
      expect(audienceButton("public")).toHaveAttribute("aria-pressed", "true");
    });

    test("a note on its way stays the kind it was sent as, and the other can be written meanwhile", async () => {
      let answer: (value: unknown) => void = (): void => {
        // Set below.
      };
      createMock.mockImplementationOnce((): unknown => {
        return new Promise<unknown>((resolve: (value: unknown) => void) => {
          answer = resolve;
        });
      });

      await renderAndSettle(pageOf(feed));
      writeNote(await openPrivateNote(), "For the team.");
      await postNote(openComposer());

      // Its words do not go to a public note while they are sent.
      expect(audienceButton("public")).toHaveAttribute("aria-disabled", "true");
      fireEvent.click(audienceButton("public"));
      await flush();
      expect(audienceButton("private")).toHaveAttribute("aria-pressed", "true");

      // The header's button opens a public one, which is another note.
      fireEvent.click(screen.getByTestId(HEADER_ACTION_ID));
      await flush();
      expect(noteEditor(openComposer())).toHaveValue("");
      writeNote(openComposer(), "We are looking into it.");

      await act(async () => {
        answer({ data: new feed.notes[1]!.modelType() });
      });
      await flush();

      // The one being written stays open; the posted one is no draft.
      expect(noteEditor(openComposer())).toHaveValue("We are looking into it.");
      expect(audienceButton("public")).toHaveAttribute("aria-pressed", "true");
      expect(audienceButton("private")).not.toHaveTextContent("Draft");
    });
  },
);

/*
 * An event created without notifying status page subscribers should not have
 * its first public note be what tells them: "Notify status page subscribers"
 * starts unticked on it, says why in the event's own words, and the note is
 * posted with an explicit false - never left out for the server to decide.
 */
describe.each(FEEDS_WITH_BOTH)(
  "$name: a public note notifies as its event did",
  (feed: FeedCase) => {
    const quietDescription: string = feed.notes[0]!.quietDescription!;

    test("on an event nobody was told of, the box starts unticked, says why, and posts false", async () => {
      await renderAndSettle(pageOf(feed, { isNotifyingByDefault: false }));
      const composer: HTMLElement = await openPublicNote();

      expect(notifyCheckbox(composer)).not.toBeChecked();
      expect(notifyDescription(composer)).toBe(quietDescription);

      writeNote(composer, "We have identified the cause.");
      await postNote(composer);

      expect(postedPayload(createMock)[NOTIFY_FLAG]).toBe(false);
    });

    test("ticked there, it notifies after all", async () => {
      await renderAndSettle(pageOf(feed, { isNotifyingByDefault: false }));
      const composer: HTMLElement = await openPublicNote();

      fireEvent.click(notifyCheckbox(composer));
      expect(notifyCheckbox(composer)).toBeChecked();
      expect(notifyDescription(composer)).toBe(NOTIFYING_DESCRIPTION);

      writeNote(composer, "Telling them now.");
      await postNote(composer);

      expect(postedPayload(createMock)[NOTIFY_FLAG]).toBe(true);
    });

    test("on an event they were told of, it starts ticked, says so, and posts true", async () => {
      await renderAndSettle(pageOf(feed, { isNotifyingByDefault: true }));
      const composer: HTMLElement = await openPublicNote();

      expect(notifyCheckbox(composer)).toBeChecked();
      expect(notifyDescription(composer)).toBe(NOTIFYING_DESCRIPTION);

      writeNote(composer, "An update.");
      await postNote(composer);

      expect(postedPayload(createMock)[NOTIFY_FLAG]).toBe(true);
    });

    test("unticked there, it says the note is still on the status page, and posts false", async () => {
      await renderAndSettle(pageOf(feed, { isNotifyingByDefault: true }));
      const composer: HTMLElement = await openPublicNote();

      fireEvent.click(notifyCheckbox(composer));
      expect(notifyDescription(composer)).toBe(
        UNTICKED_ON_NOTIFYING_EVENT_DESCRIPTION,
      );

      writeNote(composer, "A small fix.");
      await postNote(composer);

      expect(postedPayload(createMock)[NOTIFY_FLAG]).toBe(false);
    });

    test("untouched, it follows the event, which may load, or change, after the note was started", async () => {
      const view: RenderResult = await renderAndSettle(
        pageOf(feed, { isNotifyingByDefault: true }),
      );
      writeNote(await openPublicNote(), "Half an update.");

      view.rerender(pageOf(feed, { isNotifyingByDefault: false }));
      await flush();

      expect(notifyCheckbox(openComposer())).not.toBeChecked();
      expect(notifyDescription(openComposer())).toBe(quietDescription);
    });

    test("chosen by the writer, it stays as chosen, in the draft too", async () => {
      await renderAndSettle(pageOf(feed, { isNotifyingByDefault: true }));
      let composer: HTMLElement = await openPublicNote();
      writeNote(composer, "Half an update.");
      fireEvent.click(notifyCheckbox(composer));

      leaveThePage();
      await renderAndSettle(pageOf(feed, { isNotifyingByDefault: true }));
      composer = await openPublicNote();

      expect(notifyCheckbox(composer)).not.toBeChecked();
      await postNote(composer);
      expect(postedPayload(createMock)[NOTIFY_FLAG]).toBe(false);
    });
  },
);

describe("the incident's public note says who it reaches", () => {
  test("shows the incident's audience and Preview notification while notifying", async () => {
    await renderAndSettle(pageOf(INCIDENT));
    const composer: HTMLElement = await openPublicNote();

    // Beside the box's label, on its line; who it reaches is said under it.
    const line: HTMLElement = within(composer).getByTestId("note-notify-line");
    expect(line).toContainElement(
      within(composer).getByTestId("incident-public-note-preview-notification"),
    );
    expect(line).not.toContainElement(
      within(composer).getByTestId("incident-public-note-audience"),
    );

    const audience: { request: { incidentId: { toString: () => string } } } =
      audienceRenderMock.mock.calls[
        audienceRenderMock.mock.calls.length - 1
      ]![0] as {
        request: { incidentId: { toString: () => string } };
      };
    expect(audience.request.incidentId.toString()).toBe(EVENT_ID);

    // Unticked, there is no one to show.
    fireEvent.click(within(composer).getByTestId("note-notify-checkbox"));
    expect(
      within(composer).queryByTestId("incident-public-note-audience"),
    ).toBeNull();
    expect(
      within(composer).queryByTestId(
        "incident-public-note-preview-notification",
      ),
    ).toBeNull();
  });

  test("the preview is asked for the note as it is being written", async () => {
    await renderAndSettle(pageOf(INCIDENT));
    writeNote(await openPublicNote(), "Preview me.");

    const preview: { getRequest: () => Record<string, unknown> | null } =
      previewRenderMock.mock.calls[
        previewRenderMock.mock.calls.length - 1
      ]![0] as {
        getRequest: () => Record<string, unknown> | null;
      };
    const request: Record<string, unknown> | null = preview.getRequest();

    expect(request).not.toBeNull();
    expect(JSON.stringify(request)).toContain("Preview me.");
    expect(JSON.stringify(request)).toContain(EVENT_ID);
  });

  test("a picked template's placeholders are filled with the incident's values", async () => {
    seedTemplates(IncidentNoteTemplate);
    await renderAndSettle(pageOf(INCIDENT));
    const composer: HTMLElement = await openPublicNote();

    fireEvent.click(within(composer).getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");
    fireEvent.click(
      (await within(menu).findAllByText("Identified"))[0]!.closest("button")!,
    );

    await waitFor(() => {
      expect(noteEditor(openComposer())).toHaveValue(
        "**Identified.** Checkout API returning 502s has a known cause.",
      );
    });
    expect(String(templateVariablesMock.mock.calls[0]![0])).toBe(EVENT_ID);
  });

  test("the other events' public notes show no incident audience", async () => {
    for (const feed of [SCHEDULED_MAINTENANCE, INCIDENT_EPISODE]) {
      await renderAndSettle(pageOf(feed));

      expect(
        within(await openPublicNote()).queryByTestId(
          "incident-public-note-audience",
        ),
      ).toBeNull();
      cleanup();
    }
  });

  test("asks nothing of the server until the note is opened", async () => {
    await renderAndSettle(pageOf(INCIDENT));

    expect(audienceRenderMock).not.toHaveBeenCalled();
    expect(templateVariablesMock).not.toHaveBeenCalled();
  });
});

describe("the page goes on to another event", () => {
  test.each(NOTES)(
    "$label: the composer folds, and the draft stays with the event it is about",
    async (writing: WritingCase) => {
      const view: RenderResult = await renderAndSettle(pageOf(writing.feed));
      writeNote(await openNote(writing), "Written on the first event.");

      view.rerender(pageOf(writing.feed, { eventId: OTHER_EVENT_ID }));
      await flush();

      expect(screen.queryByTestId("note-composer")).toBeNull();
      expect(screen.queryByTestId("note-draft-pill")).toBeNull();

      view.rerender(pageOf(writing.feed, { eventId: EVENT_ID }));
      await flush();

      // Not open by itself, but there.
      expect(screen.queryByTestId("note-composer")).toBeNull();
      expect(screen.getByTestId("note-draft-pill")).toBeInTheDocument();
      expect(noteEditor(await openNote(writing))).toHaveValue(
        "Written on the first event.",
      );
      expect(createMock).not.toHaveBeenCalled();
    },
  );
});

test("whoever signs in next on the same computer does not find the draft", async () => {
  await renderAndSettle(pageOf(INCIDENT));
  writeNote(await openPrivateNote(), "The new hire broke it.");
  leaveThePage();

  currentUserId = OTHER_USER_ID;
  await renderAndSettle(pageOf(INCIDENT));

  expect(screen.queryByTestId("note-draft-pill")).toBeNull();
  expect(noteEditor(await openPrivateNote())).toHaveValue("");
});

describe("nobody is offered a note their permissions will refuse", () => {
  test.each(FEEDS)(
    "$name: for someone who may only read, no line, and the header's button locked saying why",
    async (feed: FeedCase) => {
      isMasterAdmin = false;
      currentPermissions = [Permission.Viewer];

      await renderAndSettle(pageOf(feed));

      expect(screen.queryByTestId("note-composer-prompt")).toBeNull();

      const button: HTMLElement = screen.getByTestId(HEADER_ACTION_ID);
      expect(button).toBeDisabled();
      expect(button.getAttribute("data-tooltip")).toMatch(
        /You do not have permission to create/,
      );
    },
  );

  test.each(FEEDS)(
    "$name: nothing is offered while the permissions have not arrived, and nobody is accused",
    async (feed: FeedCase) => {
      isMasterAdmin = false;
      currentPermissions = [];

      await renderAndSettle(pageOf(feed));

      expect(screen.queryByTestId("note-composer-prompt")).toBeNull();
      expect(screen.queryByTestId(HEADER_ACTION_ID)).toBeNull();
      // The other actions are not the notes' to hide.
      expect(
        screen.queryByTestId("feed-action-button") ||
          screen.queryByTestId("feed-actions-button"),
      ).not.toBeNull();
    },
  );

  test.each(NOTES)(
    "$label: a project member writes through the real permission checks",
    async (writing: WritingCase) => {
      isMasterAdmin = false;
      currentPermissions = [Permission.ProjectMember];

      const composer: HTMLElement = await openPageAndNote(writing);
      writeNote(composer, "From a member.");
      await postNote(composer);

      expect(createMock).toHaveBeenCalledTimes(1);
      expect(postedModelType(createMock)).toBe(writing.note.modelType);
    },
  );

  test("someone who may write only public notes has one line for them, and Private is locked saying why", async () => {
    isMasterAdmin = false;
    currentPermissions = [
      Permission.Viewer,
      Permission.CreateIncidentPublicNote,
    ];

    await renderAndSettle(pageOf(INCIDENT));

    expect(noteLine()).not.toHaveTextContent("Write a private note");
    expect(screen.queryByTestId("feed-add-public-note")).toBeNull();

    fireEvent.click(noteLine());
    await flush();

    const composer: HTMLElement = openComposer();
    expect(within(composer).getByTestId("note-submit")).toHaveTextContent(
      "Post update",
    );
    expect(audienceButton("private")).toHaveAttribute("aria-disabled", "true");

    writeNote(composer, "We are looking into it.");
    fireEvent.click(audienceButton("private"));
    await flush();

    expect(audienceButton("public")).toHaveAttribute("aria-pressed", "true");
    expect(noteEditor(openComposer())).toHaveValue("We are looking into it.");
  });
});

/*
 * A private incident or episode takes no public notes
 * (Common/Types/StatusPage/PrivateRecordPublicNotes): it is on no status page
 * and told to no subscriber. "Public" is locked in the composer with why -
 * the server's own words - for everyone, whatever they may do.
 */
describe("a private incident or episode offers no public note", () => {
  interface PrivateFeedCase {
    name: string;
    feed: FeedCase;
    refusal: string;
    privateNoteModel: ModelClass;
  }

  const PRIVATE_FEEDS: Array<PrivateFeedCase> = [
    {
      name: "an incident",
      feed: INCIDENT,
      refusal: PrivateRecordPublicNotes.getRefusalMessage(
        PrivateRecordKind.Incident,
      ),
      privateNoteModel: IncidentInternalNote,
    },
    {
      name: "an episode",
      feed: INCIDENT_EPISODE,
      refusal: PrivateRecordPublicNotes.getRefusalMessage(
        PrivateRecordKind.IncidentEpisode,
      ),
      privateNoteModel: IncidentEpisodeInternalNote,
    },
  ];

  test.each(PRIVATE_FEEDS)(
    "$name: Public is locked, saying why in the server's words, and the words stay private",
    async (privateFeed: PrivateFeedCase) => {
      await renderAndSettle(pageOf(privateFeed.feed, { isPrivate: true }));

      expect(screen.queryByTestId("feed-add-public-note")).toBeNull();

      writeNote(await openPrivateNote(), "Rolled back the deploy.");

      const locked: HTMLElement = audienceButton("public");
      expect(locked).toHaveAttribute("aria-disabled", "true");
      expect(locked).toHaveAccessibleDescription(privateFeed.refusal);

      fireEvent.click(locked);
      await flush();

      const composer: HTMLElement = openComposer();
      expect(audienceButton("private")).toHaveAttribute("aria-pressed", "true");
      expect(noteEditor(composer)).toHaveValue("Rolled back the deploy.");

      await postNote(composer);
      expect(postedModelType(createMock)).toBe(privateFeed.privateNoteModel);
    },
  );

  test.each(PRIVATE_FEEDS)(
    "$name: the header's button writes a private note there",
    async (privateFeed: PrivateFeedCase) => {
      await renderAndSettle(pageOf(privateFeed.feed, { isPrivate: true }));

      fireEvent.click(screen.getByTestId(HEADER_ACTION_ID));
      await flush();

      expect(audienceButton("private")).toHaveAttribute("aria-pressed", "true");
    },
  );

  test.each(PRIVATE_FEEDS)(
    "$name that is not private takes both",
    async (privateFeed: PrivateFeedCase) => {
      for (const isPrivate of [false, undefined]) {
        cleanup();
        await renderAndSettle(pageOf(privateFeed.feed, { isPrivate }));
        await openPublicNote();

        expect(audienceButton("public")).toHaveAttribute(
          "aria-pressed",
          "true",
        );
      }
    },
  );
});
