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
  render,
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  describeNestedControls,
  findNestedControls,
} from "../../Helpers/NestedControls";
import { JSONObject } from "../../../Types/JSON";

/*
 * The notes feed every incident, alert, scheduled maintenance and episode
 * note page is built on (Components/EventNotes/EventNotes). Rendered with the
 * real note models, the real permission gates and the real menus; only the
 * data layer is an in-memory store, and the rich text editor, the file
 * picker, the AI dialog and the confirm dialog are stand-ins that expose the
 * same props.
 *
 * What is pinned: the feed asks for exactly this event's notes; a new note is
 * saved with what the composer showed (the notify flag always sent, never
 * left to the server's default); templates and AI drafts land in the
 * composer without losing what was typed; edits, deletes and notification
 * retries hit the right record and refresh the feed; and nobody is offered an
 * action their permissions will refuse.
 */

// Short timings so the debounce and the background refresh can be observed.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNotesUtil",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNotesUtil",
    ) as Record<string, unknown>;
    return {
      ...actual,
      NOTES_SEARCH_DEBOUNCE_MS: 20,
      NOTIFICATION_POLL_INTERVAL_MS: 80,
    };
  },
);

type Row = Record<string, unknown>;

const store: Map<string, Array<Row>> = new Map();

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const updateMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const deleteMock: MockFunction = getJestMockFunction();

let currentPermissions: Array<string> = [];
let isMasterAdmin: boolean = true;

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
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return updateMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      deleteItem: (...args: Array<unknown>): unknown => {
        return deleteMock(...args);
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

/*
 * The selected project, as the dashboard keeps it: not loaded (read as AI
 * on) unless a test switches AI off.
 */
let mockCurrentProject: { enableAi?: boolean } | null = null;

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
      getCurrentProject: (): { enableAi?: boolean } | null => {
        return mockCurrentProject;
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
        return new ObjectIDClass.default(
          "80000000-0000-4000-8000-000000000001",
        );
      },
      getName: (): string => {
        return "Maya Chen";
      },
      getEmail: (): null => {
        return null;
      },
      getProfilePictureRoute: (id: { toString: () => string }): unknown => {
        return {
          toString: (): string => {
            return `/api/user/profile-picture/${id.toString()}`;
          },
        };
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

jest.mock("../../../UI/Utils/Clipboard", () => {
  return {
    __esModule: true,
    default: {
      copyToClipboard: async (): Promise<boolean> => {
        return true;
      },
    },
  };
});

/*
 * The rich text editor as a textarea: same props, same callback, and it
 * takes `initialValue` once per mount the way the real one does.
 */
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

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): ReactElement => {
      return <div data-testid="markdown">{props.text}</div>;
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
          <span>
            {(props.initialValue || []).length} files already attached
          </span>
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

type CapturedAIProps = {
  title: string;
  description?: string;
  templates: Array<unknown>;
  onGenerate: (data: unknown) => Promise<string>;
  onSuccess: (text: string) => void;
  onClose: () => void;
};

let capturedAIProps: CapturedAIProps | null = null;

jest.mock("../../../UI/Components/AI/GenerateFromAIModal", () => {
  return {
    __esModule: true,
    default: (props: CapturedAIProps): ReactElement => {
      capturedAIProps = props;
      return (
        <div data-testid="ai-modal">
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

jest.mock("../../../UI/Components/Modal/ConfirmModal", () => {
  return {
    __esModule: true,
    default: (props: {
      title: string;
      description: string | ReactElement;
      submitButtonText?: string;
      closeButtonText?: string;
      error?: string;
      onSubmit: () => void;
      onClose?: () => void;
    }): ReactElement => {
      return (
        <div role="dialog" aria-label={props.title}>
          <h2>{props.title}</h2>
          <div>{props.description}</div>
          {props.error && <p role="alert">{props.error}</p>}
          {props.onClose && (
            <button type="button" onClick={props.onClose}>
              {props.closeButtonText || "Cancel"}
            </button>
          )}
          <button type="button" onClick={props.onSubmit}>
            {props.submitButtonText || "OK"}
          </button>
        </div>
      );
    },
  };
});

import { resetEventNoteDraftsForTests } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteDraftStorage";
import EventNotes, {
  ComponentProps as EventNotesProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNotes";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import FileModel from "../../../Models/DatabaseModels/File";
import IncidentInternalNote from "../../../Models/DatabaseModels/IncidentInternalNote";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import IncidentPublicNote from "../../../Models/DatabaseModels/IncidentPublicNote";
import IncidentEpisodePublicNote from "../../../Models/DatabaseModels/IncidentEpisodePublicNote";
import ScheduledMaintenancePublicNote from "../../../Models/DatabaseModels/ScheduledMaintenancePublicNote";
import SubscriberNotificationResendCopy from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationResendCopy";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import Search from "../../../Types/BaseDatabase/Search";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import MimeType from "../../../Types/File/MimeType";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import HeldPermissionsUtil from "../../../Types/HeldPermissions";
import {
  PrivateRecordScope,
  PrivateRecordScopeContext,
} from "../../../UI/Utils/PrivateRecordScope";
import StatusPageSubscriberNotificationStatus from "../../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import SubscriberNotificationResend from "../../../Types/StatusPage/SubscriberNotificationResend";
import SubscriberUpdateNotification from "../../../Types/StatusPage/SubscriberUpdateNotification";
import PrivateRecordPublicNotes, {
  PrivateRecordKind,
} from "../../../Types/StatusPage/PrivateRecordPublicNotes";
import { FormType } from "../../../UI/Components/Forms/ModelForm";
import {
  answerPublicNoteReach,
  NOTE_NOTIFIES,
  PublicNoteReachAnswer,
  PublicNoteReachAsk,
} from "./PublicNoteReachAnswers";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { PublicNoteNothingSentReason } from "../../../Types/StatusPage/PublicNoteReach";
import {
  getPublicNoteReachCopy,
  PublicNoteReachEventCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/PublicNoteReachCopy";

const NOW: Date = new Date("2026-09-14T18:20:00.000Z");
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const INCIDENT_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000001042",
);
const OTHER_INCIDENT_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000001029",
);
const QUIET_DESCRIPTION: string =
  "Unticked by default because status page subscribers were not notified when this incident was declared.";
const SETTINGS_ROUTE: string = "/dashboard/p/incidents/settings/note-templates";
const SIBLING_ROUTE: string = "/dashboard/p/incidents/i/internal-notes";

function ago(ms: number): Date {
  return new Date(NOW.getTime() - ms);
}

function noteId(n: number): string {
  return `70000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
}

function person(n: number, name: string): User {
  const user: User = new User();
  user._id = `80000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
  user.name = new Name(name);
  user.email = new Email(`${name.split(" ")[0]!.toLowerCase()}@example.com`);
  return user;
}

const MAYA: User = person(1, "Maya Chen");
const SAM: User = person(2, "Sam Rivera");

function tableOf(modelType: { new (): BaseModel }): Array<Row> {
  const name: string = new modelType().tableName || "";
  if (!store.has(name)) {
    store.set(name, []);
  }
  return store.get(name)!;
}

function seedPublicNotes(): void {
  const rows: Array<Row> = tableOf(IncidentPublicNote);
  rows.push(
    {
      _id: noteId(1),
      incidentId: INCIDENT_ID,
      note: "Monitoring. A fix is live.",
      createdAt: ago(12 * MINUTE),
      postedAt: ago(12 * MINUTE),
      createdByUser: MAYA,
      subscriberNotificationStatusOnNoteCreated:
        StatusPageSubscriberNotificationStatus.Success,
    },
    {
      _id: noteId(2),
      incidentId: INCIDENT_ID,
      note: "Identified. An expired certificate.",
      createdAt: ago(48 * MINUTE),
      postedAt: ago(48 * MINUTE),
      createdByUser: SAM,
      attachments: [
        Object.assign(new FileModel(), {
          _id: "72000000-0000-4000-8000-000000000001",
          name: "lb-errors.png",
          fileType: MimeType.png,
        }),
      ],
      subscriberNotificationStatusOnNoteCreated:
        StatusPageSubscriberNotificationStatus.Failed,
      subscriberNotificationStatusMessage: "The SMTP relay refused.",
    },
    {
      _id: noteId(3),
      incidentId: INCIDENT_ID,
      note: "Investigating reports of failed payments.",
      createdAt: ago(DAY + 2 * HOUR),
      postedAt: ago(DAY + 2 * HOUR),
      postedFromSlackMessageId: "C1:1.2",
      subscriberNotificationStatusOnNoteCreated:
        StatusPageSubscriberNotificationStatus.Success,
      subscriberNotificationStatusOnNoteUpdated:
        StatusPageSubscriberNotificationStatus.Failed,
      subscriberNotificationStatusMessageOnNoteUpdated: "Update bounced.",
    },
    {
      _id: noteId(4),
      incidentId: OTHER_INCIDENT_ID,
      note: "A note on another incident.",
      createdAt: ago(5 * MINUTE),
      postedAt: ago(5 * MINUTE),
      createdByUser: MAYA,
    },
  );
}

function seedPrivateNotes(): void {
  tableOf(IncidentInternalNote).push(
    {
      _id: noteId(11),
      incidentId: INCIDENT_ID,
      note: "Rotated the cert on lb-eu-west-1b.",
      createdAt: ago(9 * MINUTE),
      postedAt: ago(9 * MINUTE),
      createdByUser: SAM,
    },
    {
      _id: noteId(12),
      incidentId: INCIDENT_ID,
      note: "Paged the edge on-call.",
      createdAt: ago(3 * DAY),
      postedAt: ago(3 * DAY),
      createdByUser: MAYA,
    },
  );
}

function seedTemplates(count: number): void {
  const rows: Array<Row> = tableOf(IncidentNoteTemplate);
  const names: Array<string> = ["Identified", "Investigating", "Resolved"];
  for (let i: number = 0; i < count; i++) {
    rows.push({
      _id: `71000000-0000-4000-8000-${String(i + 1).padStart(12, "0")}`,
      templateName: names[i] || `Template ${i + 1}`,
      note: `## ${names[i] || `Template ${i + 1}`}\nTemplate body ${i + 1}.`,
    });
  }
}

type ListRequest = {
  modelType: { new (): BaseModel };
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, SortOrder>;
  limit: number;
  skip: number;
};

function matches(row: Row, query: Record<string, unknown>): boolean {
  for (const [key, condition] of Object.entries(query)) {
    if (key === "projectId") {
      continue;
    }
    if (condition instanceof Search) {
      if (
        !String(row[key] ?? "")
          .toLowerCase()
          .includes(condition.value.toLowerCase())
      ) {
        return false;
      }
      continue;
    }
    if (String(row[key]) !== String(condition)) {
      return false;
    }
  }
  return true;
}

function serveStore(): void {
  getListMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: ListRequest = args[0] as ListRequest;
    const [sortKey, sortOrder] = (Object.entries(request.sort || {})[0] || [
      "createdAt",
      SortOrder.Descending,
    ]) as [string, SortOrder];
    const rows: Array<Row> = tableOf(request.modelType)
      .filter((row: Row) => {
        return matches(row, request.query);
      })
      .sort((a: Row, b: Row) => {
        if (sortKey === "templateName") {
          return String(a[sortKey]).localeCompare(String(b[sortKey]));
        }
        const aTime: number = a[sortKey]
          ? new Date(a[sortKey] as Date).getTime()
          : 0;
        const bTime: number = b[sortKey]
          ? new Date(b[sortKey] as Date).getTime()
          : 0;
        return sortOrder === SortOrder.Descending
          ? bTime - aTime
          : aTime - bTime;
      });
    return {
      data: rows
        .slice(request.skip, request.skip + request.limit)
        .map((row: Row) => {
          return Object.assign(new request.modelType(), row);
        }),
      count: rows.length,
      skip: request.skip,
      limit: request.limit,
    };
  });

  let created: number = 100;

  createMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: { model: BaseModel; modelType: { new (): BaseModel } } =
      args[0] as { model: BaseModel; modelType: { new (): BaseModel } };
    created++;
    tableOf(request.modelType).push({
      ...(request.model as unknown as Row),
      _id: noteId(created),
      createdAt: NOW,
      createdByUser: MAYA,
    });
    return { data: request.model };
  });

  updateMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: { model: BaseModel; modelType: { new (): BaseModel } } =
      args[0] as { model: BaseModel; modelType: { new (): BaseModel } };
    const row: Row | undefined = tableOf(request.modelType).find((r: Row) => {
      return r["_id"] === request.model._id;
    });
    for (const [key, value] of Object.entries(
      request.model as unknown as Row,
    )) {
      if (value !== undefined && row) {
        row[key] = value;
      }
    }
    return { data: request.model };
  });

  updateByIdMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: {
      modelType: { new (): BaseModel };
      id: ObjectID;
      data: Row;
    } = args[0] as {
      modelType: { new (): BaseModel };
      id: ObjectID;
      data: Row;
    };
    const row: Row | undefined = tableOf(request.modelType).find((r: Row) => {
      return r["_id"] === request.id.toString();
    });
    if (row) {
      Object.assign(row, request.data);
    }
    return {};
  });

  deleteMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: { modelType: { new (): BaseModel }; id: ObjectID } =
      args[0] as { modelType: { new (): BaseModel }; id: ObjectID };
    const rows: Array<Row> = tableOf(request.modelType);
    const index: number = rows.findIndex((r: Row) => {
      return r["_id"] === request.id.toString();
    });
    rows.splice(index, 1);
  });
}

function buildProject(): Project {
  const project: Project = new Project();
  project._id = PROJECT_ID;
  return project;
}

const generateMock: MockFunction = getJestMockFunction();

function publicProps(
  overrides: Partial<EventNotesProps<IncidentPublicNote>> = {},
): EventNotesProps<IncidentPublicNote> {
  return {
    modelType: IncidentPublicNote,
    visibility: "public",
    eventNoun: "incident",
    parentIdField: "incidentId",
    parentId: INCIDENT_ID,
    currentProject: buildProject(),
    attachmentApiPath: "/incident-public-note/attachment",
    subscriberNotifications: {
      isNotifyingByDefault: true,
      quietDescription: QUIET_DESCRIPTION,
    },
    templates: {
      modelType: IncidentNoteTemplate,
      settingsRoute: new Route(SETTINGS_ROUTE),
    },
    ai: {
      title: "Generate Public Note with AI",
      description: "AI will draft a customer-facing note.",
      templates: [],
      generate: (...args: Array<unknown>): Promise<string> => {
        return generateMock(...args) as Promise<string>;
      },
    },
    siblingRoute: new Route(SIBLING_ROUTE),
    // Where the composer asks whether a status page shows the incident.
    statusPageReach: { apiPath: "/incident" },
    ...overrides,
  };
}

function privateProps(
  overrides: Partial<EventNotesProps<IncidentInternalNote>> = {},
): EventNotesProps<IncidentInternalNote> {
  return {
    modelType: IncidentInternalNote,
    visibility: "private",
    eventNoun: "incident",
    parentIdField: "incidentId",
    parentId: INCIDENT_ID,
    currentProject: buildProject(),
    attachmentApiPath: "/incident-internal-note/attachment",
    templates: { modelType: IncidentNoteTemplate },
    ...overrides,
  };
}

async function renderPublic(
  overrides: Partial<EventNotesProps<IncidentPublicNote>> = {},
): Promise<RenderResult> {
  const view: RenderResult = render(
    <EventNotes<IncidentPublicNote> {...publicProps(overrides)} />,
  );
  await waitFor(() => {
    expect(screen.queryByTestId("notes-loading")).toBeNull();
  });
  return view;
}

async function renderPrivate(
  overrides: Partial<EventNotesProps<IncidentInternalNote>> = {},
): Promise<RenderResult> {
  const view: RenderResult = render(
    <EventNotes<IncidentInternalNote> {...privateProps(overrides)} />,
  );
  await waitFor(() => {
    expect(screen.queryByTestId("notes-loading")).toBeNull();
  });
  return view;
}

function noteRequests(): Array<ListRequest> {
  return getListMock.mock.calls
    .map((args: Array<unknown>) => {
      return args[0] as ListRequest;
    })
    .filter((request: ListRequest) => {
      return request.modelType !== IncidentNoteTemplate;
    });
}

function templateRequests(): Array<ListRequest> {
  return getListMock.mock.calls
    .map((args: Array<unknown>) => {
      return args[0] as ListRequest;
    })
    .filter((request: ListRequest) => {
      return request.modelType === IncidentNoteTemplate;
    });
}

function cards(): Array<HTMLElement> {
  return screen.queryAllByTestId("note-card");
}

function card(text: string): HTMLElement {
  const match: HTMLElement | undefined = cards().find(
    (element: HTMLElement) => {
      return element.textContent?.includes(text);
    },
  );
  if (!match) {
    throw new Error(`No note card contains "${text}"`);
  }
  return match;
}

async function openComposer(): Promise<void> {
  fireEvent.click(
    within(screen.getByTestId("note-composer-prompt")).getAllByRole(
      "button",
    )[0]!,
  );
  await screen.findByTestId("note-composer");
}

function editor(): HTMLTextAreaElement {
  return within(screen.getByTestId("note-composer")).getByLabelText(
    "Note text",
  ) as HTMLTextAreaElement;
}

function type(textarea: HTMLTextAreaElement, text: string): void {
  fireEvent.change(textarea, { target: { value: text } });
}

async function submitComposer(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId("note-submit"));
  });
}

function createdPayload(index: number = 0): Record<string, unknown> {
  const request: { model: BaseModel; modelType: { new (): BaseModel } } =
    createMock.mock.calls[index]![0] as {
      model: BaseModel;
      modelType: { new (): BaseModel };
    };
  // What ModelAPI would put on the wire.
  return JSON.parse(
    JSON.stringify(BaseModel.toJSON(request.model, request.modelType)),
  ) as Record<string, unknown>;
}

async function openActions(noteCard: HTMLElement): Promise<HTMLElement> {
  const trigger: HTMLElement = within(noteCard).getByRole("button", {
    name: "Note actions",
  });
  fireEvent.click(trigger);
  const menu: HTMLElement = await screen.findByRole("menu");
  expect(menu).toHaveAttribute("aria-labelledby", trigger.id);
  expect(trigger).toHaveAttribute("aria-controls", menu.id);
  await within(menu).findByRole("menuitem", { name: "Edit note" });
  return menu;
}

/*
 * What the server says of a public note posted now (#9735): by default a
 * status page shows the incident and notifies its subscribers. A test sets
 * another answer before it draws the page; every ask is kept.
 */
let reachAnswer: PublicNoteReachAnswer = NOTE_NOTIFIES;
let reachAsks: Array<PublicNoteReachAsk> = [];

beforeEach(() => {
  // No note started by the test before this one.
  window.localStorage.clear();
  resetEventNoteDraftsForTests();
  store.clear();
  currentPermissions = [Permission.ProjectOwner];
  isMasterAdmin = true;
  capturedAIProps = null;
  serveStore();
  reachAnswer = NOTE_NOTIFIES;
  reachAsks = answerPublicNoteReach((): PublicNoteReachAnswer => {
    return reachAnswer;
  });
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(NOW.getTime());
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  createMock.mockReset();
  updateMock.mockReset();
  updateByIdMock.mockReset();
  deleteMock.mockReset();
  generateMock.mockReset();
  jest.restoreAllMocks();
});

describe("event notes: reading the feed", () => {
  test("asks once for this incident's public notes, newest posting time first, a page at a time", async () => {
    seedPublicNotes();
    await renderPublic();

    const requests: Array<ListRequest> = noteRequests();
    expect(requests).toHaveLength(1);
    expect(requests[0]!.modelType).toBe(IncidentPublicNote);
    expect(String(requests[0]!.query["incidentId"])).toBe(
      INCIDENT_ID.toString(),
    );
    expect(String(requests[0]!.query["projectId"])).toBe(PROJECT_ID);
    expect(requests[0]!.sort).toEqual({ postedAt: SortOrder.Descending });
    expect(requests[0]!.limit).toBe(25);
    expect(requests[0]!.skip).toBe(0);
    expect(requests[0]!.select).toMatchObject({
      note: true,
      postedAt: true,
      subscriberNotificationStatusOnNoteCreated: true,
      subscriberNotificationStatusMessage: true,
      attachments: { _id: true, name: true, fileType: true },
    });
  });

  test("a private feed sorts by when notes were posted, and asks for no subscriber columns", async () => {
    seedPrivateNotes();
    await renderPrivate();

    const request: ListRequest = noteRequests()[0]!;
    expect(request.modelType).toBe(IncidentInternalNote);
    // A chat message saved as a note is filed when it was written there.
    expect(request.sort).toEqual({ postedAt: SortOrder.Descending });
    expect(request.select["postedAt"]).toBe(true);
    expect(request.select["savedFromChatMessage"]).toBe(true);
    expect(
      request.select["subscriberNotificationStatusOnNoteCreated"],
    ).toBeUndefined();
  });

  test("a Slack message saved as a note is its author's, filed when they wrote it, and says who saved it", async () => {
    seedPrivateNotes();
    tableOf(IncidentInternalNote).push({
      _id: noteId(13),
      incidentId: INCIDENT_ID,
      note: "Not sure what's happening here, is this triggered by **something**?",
      // Saved by Sam a minute ago; Aidil wrote it two hours ago.
      createdAt: ago(MINUTE),
      postedAt: ago(2 * HOUR),
      createdByUser: SAM,
      postedFromSlackMessageId: "C0INC8:1791454620.000200",
      savedFromChatMessage: {
        workspaceType: "Slack",
        authorName: "Aidil Rahman",
        postedAt: ago(2 * HOUR).toISOString(),
      },
    });
    await renderPrivate();

    const saved: HTMLElement = card("Not sure what's happening here");

    expect(within(saved).getByTestId("note-author")).toHaveTextContent(
      "Aidil Rahman",
    );
    expect(within(saved).getByTestId("note-source")).toHaveTextContent(
      "via Slack",
    );
    expect(within(saved).getByTestId("note-saved-by")).toHaveTextContent(
      "Note added by Sam Rivera",
    );
    expect(within(saved).getByTestId("note-time")).toHaveTextContent(
      "2 hours ago",
    );
    // The message's words, as its Markdown.
    expect(within(saved).getByTestId("note-body")).toHaveTextContent(
      "is this triggered by",
    );
    // Between the note written 9 minutes ago and the one 3 days ago.
    expect(
      cards().map((element: HTMLElement): string => {
        return element.getAttribute("data-note-id") || "";
      }),
    ).toEqual([noteId(11), noteId(13), noteId(12)]);
  });

  test("a Microsoft Teams message's author with a OneUptime account is named by it; their own note says nobody else added it", async () => {
    tableOf(IncidentInternalNote).push(
      {
        _id: noteId(14),
        incidentId: INCIDENT_ID,
        note: "Rolled back.",
        createdAt: ago(MINUTE),
        postedAt: ago(5 * MINUTE),
        createdByUser: MAYA,
        postedFromSlackMessageId: "19:inc-8@thread.tacv2:1700000000200",
        savedFromChatMessage: {
          workspaceType: "MicrosoftTeams",
          authorName: "Sam Rivera",
          authorUserId: SAM._id,
        },
      },
      {
        _id: noteId(15),
        incidentId: INCIDENT_ID,
        note: "Failover done.",
        createdAt: ago(MINUTE),
        postedAt: ago(30 * MINUTE),
        createdByUser: MAYA,
        postedFromSlackMessageId: "19:inc-8@thread.tacv2:1700000000300",
        savedFromChatMessage: {
          workspaceType: "MicrosoftTeams",
          authorName: "Maya Chen",
          authorUserId: MAYA._id,
        },
      },
    );
    await renderPrivate();

    const bySam: HTMLElement = card("Rolled back.");
    expect(within(bySam).getByTestId("note-author")).toHaveTextContent(
      "Sam Rivera",
    );
    expect(within(bySam).getByTestId("note-source")).toHaveTextContent(
      "via Microsoft Teams",
    );
    expect(within(bySam).getByTestId("note-saved-by")).toHaveTextContent(
      "Note added by Maya Chen",
    );

    const byMaya: HTMLElement = card("Failover done.");
    expect(within(byMaya).queryByTestId("note-saved-by")).toBeNull();
  });

  test("a message whose author the chat did not name is 'Someone', drawn as a person, not as initials", async () => {
    tableOf(IncidentInternalNote).push({
      _id: noteId(17),
      incidentId: INCIDENT_ID,
      note: "Paged the database team.",
      createdAt: ago(MINUTE),
      postedAt: ago(20 * MINUTE),
      createdByUser: MAYA,
      postedFromSlackMessageId: "19:inc-8@thread.tacv2:1700000000500",
      savedFromChatMessage: {
        workspaceType: "MicrosoftTeams",
        postedAt: ago(20 * MINUTE).toISOString(),
      },
    });
    await renderPrivate();

    const nameless: HTMLElement = card("Paged the database team.");
    expect(within(nameless).getByTestId("note-author")).toHaveTextContent(
      "Someone",
    );
    // A plain person: "SO" would read as somebody's initials.
    expect(
      within(nameless).getByTestId("note-avatar-nameless"),
    ).toBeInTheDocument();
    expect(within(nameless).queryByText("SO")).toBeNull();
    expect(within(nameless).getByTestId("note-saved-by")).toHaveTextContent(
      "Note added by Maya Chen",
    );
  });

  test("a named author who is not connected keeps their initials", async () => {
    tableOf(IncidentInternalNote).push({
      _id: noteId(18),
      incidentId: INCIDENT_ID,
      note: "Named.",
      createdAt: ago(MINUTE),
      postedAt: ago(25 * MINUTE),
      createdByUser: MAYA,
      postedFromSlackMessageId: "C0INC8:1791454620.000900",
      savedFromChatMessage: {
        workspaceType: "Slack",
        authorName: "Aidil Rahman",
      },
    });
    await renderPrivate();

    const named: HTMLElement = card("Named.");
    expect(within(named).getByText("AR")).toBeInTheDocument();
    expect(within(named).queryByTestId("note-avatar-nameless")).toBeNull();
  });

  test("a long name from a chat, and who saved it, are shown whole: they wrap, never cut", async () => {
    tableOf(IncidentInternalNote).push({
      _id: noteId(19),
      incidentId: INCIDENT_ID,
      note: "Is this triggered by something?",
      createdAt: ago(MINUTE),
      postedAt: ago(15 * MINUTE),
      createdByUser: person(
        3,
        "Bartholomew Featherstonehaugh-Montgomery (Platform, EMEA)",
      ),
      postedFromSlackMessageId: "C0INC8:1791454620.000950",
      savedFromChatMessage: {
        workspaceType: "Slack",
        authorName: "Priya Raghunathan-Venkataraman (Site Reliability, APAC)",
        postedAt: ago(15 * MINUTE).toISOString(),
      },
    });
    await renderPrivate();

    const long: HTMLElement = card("Is this triggered by something?");
    const author: HTMLElement = within(long).getByTestId("note-author");
    const savedBy: HTMLElement = within(long).getByTestId("note-saved-by");

    expect(author).toHaveTextContent(
      "Priya Raghunathan-Venkataraman (Site Reliability, APAC)",
    );
    expect(savedBy).toHaveTextContent(
      "Note added by Bartholomew Featherstonehaugh-Montgomery (Platform, EMEA)",
    );

    for (const element of [author, savedBy]) {
      expect(element.className).not.toContain("truncate");
      expect(element.className).toContain("break-words");
    }
  });

  test("a note saved from Microsoft Teams before its author was recorded says Microsoft Teams, not Slack", async () => {
    tableOf(IncidentInternalNote).push({
      _id: noteId(16),
      incidentId: INCIDENT_ID,
      note: "An older Teams note.",
      createdAt: ago(MINUTE),
      postedAt: ago(MINUTE),
      createdByUser: MAYA,
      postedFromSlackMessageId: "19:inc-8@thread.tacv2:1700000000400",
    });
    await renderPrivate();

    const older: HTMLElement = card("An older Teams note.");
    expect(within(older).getByTestId("note-author")).toHaveTextContent(
      "Maya Chen",
    );
    expect(within(older).getByTestId("note-source")).toHaveTextContent(
      "via Microsoft Teams",
    );
    expect(within(older).queryByTestId("note-saved-by")).toBeNull();
  });

  test("shows a skeleton until the notes arrive", async () => {
    let release: () => void = (): void => {};
    getListMock.mockImplementation(() => {
      return new Promise((resolve: (value: unknown) => void) => {
        release = () => {
          resolve({ data: [], count: 0, skip: 0, limit: 25 });
        };
      });
    });

    render(<EventNotes<IncidentPublicNote> {...publicProps()} />);

    expect(screen.getByTestId("notes-loading")).toBeInTheDocument();
    expect(screen.queryByTestId("notes-empty")).toBeNull();

    await act(async () => {
      release();
    });

    expect(screen.queryByTestId("notes-loading")).toBeNull();
    expect(screen.getByTestId("notes-empty")).toBeInTheDocument();
  });

  test("groups this incident's notes by day with their authors and times", async () => {
    seedPublicNotes();
    await renderPublic();

    const days: Array<HTMLElement> = screen.getAllByTestId("notes-day");
    expect(days).toHaveLength(2);
    expect(within(days[0]!).getByText("Today")).toBeInTheDocument();
    expect(within(days[0]!).getByText("2 notes")).toBeInTheDocument();
    expect(within(days[1]!).getByText("Yesterday")).toBeInTheDocument();

    expect(
      cards().map((element: HTMLElement) => {
        return within(element).getByTestId("note-author").textContent;
      }),
    ).toEqual(["Maya Chen", "Sam Rivera", "OneUptime"]);
    expect(within(cards()[0]!).getByTestId("note-time")).toHaveTextContent(
      "12 minutes ago",
    );
    expect(screen.queryByText("A note on another incident.")).toBeNull();
    expect(screen.getByTestId("notes-count")).toHaveTextContent("3");
    expect(screen.getByTestId("notes-summary")).toHaveTextContent("3 notes");
  });

  test("marks notes that came from Slack", async () => {
    seedPublicNotes();
    await renderPublic();

    expect(
      within(card("Investigating reports")).getByText("via Slack"),
    ).toBeInTheDocument();
    expect(within(card("Monitoring.")).queryByText("via Slack")).toBeNull();
  });

  test("links each attachment to the note model's download route", async () => {
    seedPublicNotes();
    await renderPublic();

    const link: HTMLElement = within(card("Identified.")).getByTestId(
      "note-attachment",
    );
    expect(link).toHaveTextContent("lb-errors.png");
    expect(link.getAttribute("href")).toMatch(
      new RegExp(
        `/incident-public-note/attachment/${PROJECT_ID}/${noteId(2)}/72000000-0000-4000-8000-000000000001$`,
      ),
    );
  });

  test("shows no attachments, and asks for none, where the note type cannot serve them", async () => {
    seedPublicNotes();
    await renderPublic({ attachmentApiPath: undefined });

    expect(screen.queryByTestId("note-attachment")).toBeNull();
    expect(noteRequests()[0]!.select["attachments"]).toBeUndefined();
  });

  test("an empty public feed invites the first update", async () => {
    await renderPublic();

    const empty: HTMLElement = screen.getByTestId("notes-empty");
    expect(
      within(empty).getByText("No public updates yet"),
    ).toBeInTheDocument();
    expect(
      within(empty).getByText(/shown on the status page for this incident/),
    ).toBeInTheDocument();

    fireEvent.click(within(empty).getByText("Post the first update"));
    expect(await screen.findByTestId("note-composer")).toBeInTheDocument();
    // The call to action goes away once the composer is open.
    expect(screen.queryByTestId("notes-empty-cta")).toBeNull();
  });

  test("an empty private feed explains who can read it", async () => {
    await renderPrivate();

    const empty: HTMLElement = screen.getByTestId("notes-empty");
    expect(within(empty).getByText("No private notes yet")).toBeInTheDocument();
    expect(within(empty).getByText("Write the first note")).toBeInTheDocument();
    /*
     * A private note is read through its incident, so the empty feed names
     * the same readers as the composer's badge (#7595); it once said
     * "people in your project", which a role limited to some incidents is
     * not, and "your team", which read as one of OneUptime's Teams.
     */
    expect(
      within(empty).getByText(
        "Capture what you learn while working on this incident. Only people who can see it can read these notes.",
      ),
    ).toBeInTheDocument();
    expect(empty).not.toHaveTextContent(/in your project|team/i);
  });

  test("a failed load says so and tries again on request", async () => {
    getListMock.mockRejectedValueOnce(new Error("The notes service is down."));
    await renderPublic();

    const error: HTMLElement = screen.getByTestId("notes-error");
    expect(within(error).getByText("The notes service is down.")).toBeVisible();

    seedPublicNotes();
    await act(async () => {
      fireEvent.click(within(error).getByText("Try again"));
    });

    await waitFor(() => {
      expect(cards()).toHaveLength(3);
    });
    expect(screen.queryByTestId("notes-error")).toBeNull();
  });

  test("the refresh button reads the feed again", async () => {
    seedPublicNotes();
    await renderPublic();

    tableOf(IncidentPublicNote).push({
      _id: noteId(50),
      incidentId: INCIDENT_ID,
      note: "Posted from somewhere else.",
      createdAt: ago(MINUTE),
      postedAt: ago(MINUTE),
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("notes-refresh"));
    });

    expect(
      await screen.findByText("Posted from somewhere else."),
    ).toBeInTheDocument();
  });
});

describe("event notes: paging, sorting and searching", () => {
  function seedMany(count: number): void {
    for (let i: number = 0; i < count; i++) {
      tableOf(IncidentInternalNote).push({
        _id: noteId(200 + i),
        incidentId: INCIDENT_ID,
        note: `Note number ${i}`,
        createdAt: ago((i + 1) * MINUTE),
        createdByUser: MAYA,
      });
    }
  }

  test("offers older notes when there are more than one page, and appends them", async () => {
    seedMany(30);
    await renderPrivate();

    expect(cards()).toHaveLength(25);
    const loadMore: HTMLElement = screen.getByTestId("notes-load-more");
    expect(loadMore).toHaveTextContent("Show older notes");
    expect(loadMore).toHaveTextContent("(5 more)");

    await act(async () => {
      fireEvent.click(loadMore);
    });

    await waitFor(() => {
      expect(cards()).toHaveLength(30);
    });
    expect(noteRequests()[1]!.skip).toBe(25);
    expect(screen.queryByTestId("notes-load-more")).toBeNull();
  });

  test("a refresh keeps every page already on screen", async () => {
    seedMany(30);
    await renderPrivate();
    await act(async () => {
      fireEvent.click(screen.getByTestId("notes-load-more"));
    });
    await waitFor(() => {
      expect(cards()).toHaveLength(30);
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("notes-refresh"));
    });

    const refresh: ListRequest = noteRequests()[2]!;
    expect(refresh.skip).toBe(0);
    expect(refresh.limit).toBe(30);
    expect(cards()).toHaveLength(30);
  });

  test("switches to oldest first", async () => {
    seedPrivateNotes();
    await renderPrivate();

    expect(cards()[0]).toHaveTextContent("Rotated the cert");

    await act(async () => {
      fireEvent.click(screen.getByTestId("notes-sort"));
    });

    await waitFor(() => {
      expect(cards()[0]).toHaveTextContent("Paged the edge on-call.");
    });
    expect(noteRequests()[1]!.sort).toEqual({
      postedAt: SortOrder.Ascending,
    });
    expect(screen.getByTestId("notes-sort")).toHaveTextContent("Oldest first");
  });

  test("searches the note text on the server once typing stops", async () => {
    seedPrivateNotes();
    await renderPrivate();

    const search: HTMLElement = screen.getByTestId("notes-search");
    fireEvent.change(search, { target: { value: "c" } });
    fireEvent.change(search, { target: { value: "ce" } });
    fireEvent.change(search, { target: { value: "  cert " } });

    await waitFor(() => {
      expect(cards()).toHaveLength(1);
    });

    const searches: Array<ListRequest> = noteRequests().slice(1);
    expect(searches).toHaveLength(1);
    expect(searches[0]!.query["note"]).toBeInstanceOf(Search);
    expect((searches[0]!.query["note"] as Search<string>).value).toBe("cert");
    expect(screen.getByTestId("notes-summary")).toHaveTextContent("1 match");
    // The box stays put (and keeps its text) while results change.
    expect(screen.getByTestId("notes-search")).toHaveValue("  cert ");
  });

  test("a search with no results says so and can be cleared", async () => {
    seedPrivateNotes();
    await renderPrivate();

    fireEvent.change(screen.getByTestId("notes-search"), {
      target: { value: "nothing like this" },
    });

    const empty: HTMLElement = await screen.findByTestId("notes-search-empty");
    expect(within(empty).getByText("No notes match your search")).toBeVisible();

    await act(async () => {
      fireEvent.click(within(empty).getByText("Clear search"));
    });

    await waitFor(() => {
      expect(cards()).toHaveLength(2);
    });
    expect(screen.getByTestId("notes-search")).toHaveValue("");
  });

  test("a slow answer for an old search never replaces a newer one", async () => {
    seedPrivateNotes();
    await renderPrivate();

    let releaseSlow: () => void = (): void => {};
    const serve: MockFunction = getListMock.getMockImplementation() as never;
    getListMock.mockImplementationOnce(() => {
      return new Promise((resolve: (value: unknown) => void) => {
        releaseSlow = () => {
          resolve({
            data: [
              Object.assign(new IncidentInternalNote(), {
                _id: noteId(99),
                note: "STALE RESULT",
                createdAt: NOW,
              }),
            ],
            count: 1,
            skip: 0,
            limit: 25,
          });
        };
      });
    });

    fireEvent.change(screen.getByTestId("notes-search"), {
      target: { value: "rotated" },
    });
    await waitFor(() => {
      expect(noteRequests()).toHaveLength(2);
    });

    getListMock.mockImplementation(serve as never);
    fireEvent.change(screen.getByTestId("notes-search"), {
      target: { value: "paged" },
    });
    await waitFor(() => {
      expect(cards()).toHaveLength(1);
    });
    expect(cards()[0]).toHaveTextContent("Paged the edge on-call.");

    await act(async () => {
      releaseSlow();
    });

    expect(screen.queryByText("STALE RESULT")).toBeNull();
    expect(cards()[0]).toHaveTextContent("Paged the edge on-call.");
  });
});

describe("event notes: the composer", () => {
  /*
   * "Add Private Note" on a private incident's public notes leads to its
   * private notes with ?compose=1: the page opens with the composer open,
   * so the button does what it says in one click.
   */
  describe("a page opened to write a note (?compose=1)", () => {
    beforeEach(() => {
      window.history.pushState({}, "", "/notes?compose=1");
    });

    afterEach(() => {
      window.history.pushState({}, "", "/");
    });

    test("starts with its composer open, the cursor in the note", async () => {
      await renderPrivate();

      expect(screen.queryByTestId("note-composer-prompt")).toBeNull();
      expect(screen.getByTestId("note-composer")).toBeVisible();
      await waitFor(() => {
        expect(editor()).toHaveFocus();
      });
    });

    test("a public notes page opens its composer the same way", async () => {
      await renderPublic();

      expect(screen.getByTestId("note-composer")).toBeVisible();
    });

    test("a private incident's public notes still take none", async () => {
      await renderPublic({ isPrivateEvent: true });

      expect(screen.queryByTestId("note-composer")).toBeNull();
      expect(
        screen.getByTestId("note-composer-private-event"),
      ).toBeInTheDocument();
    });
  });

  test("starts folded to its prompt when nobody asked to write", async () => {
    window.history.pushState({}, "", "/notes?compose=0");

    try {
      await renderPrivate();

      expect(screen.getByTestId("note-composer-prompt")).toBeInTheDocument();
      expect(screen.queryByTestId("note-composer")).toBeNull();
    } finally {
      window.history.pushState({}, "", "/");
    }
  });

  test("opens from the prompt and says who will read the note", async () => {
    await renderPublic();

    expect(screen.queryByTestId("note-composer")).toBeNull();
    await openComposer();

    const composer: HTMLElement = screen.getByTestId("note-composer");
    expect(within(composer).getByTestId("note-audience")).toHaveTextContent(
      "Public·Visible on your status page",
    );
    expect(editor()).toHaveAttribute(
      "placeholder",
      expect.stringContaining("Tell your customers"),
    );
  });

  test("cannot post an empty or whitespace-only note", async () => {
    await renderPublic();
    await openComposer();

    expect(screen.getByTestId("note-submit")).toBeDisabled();
    type(editor(), "   \n  ");
    expect(screen.getByTestId("note-submit")).toBeDisabled();
    type(editor(), "Fix deployed");
    expect(screen.getByTestId("note-submit")).toBeEnabled();
  });

  /*
   * The empty composer's Post looks locked the way every locked button does
   * - its own fill, faded, no hover - not a paler fill of its own, which was
   * a bright block in the dark theme.
   */
  test("an empty note's Post looks locked like every other locked button, and wakes once there is a note", async () => {
    await renderPublic();
    await openComposer();

    const submit: () => HTMLElement = (): HTMLElement => {
      return screen.getByTestId("note-submit");
    };

    expect(submit()).toHaveClass("bg-indigo-600", "opacity-50");
    expect(submit()).toHaveClass("cursor-not-allowed");
    expect(submit()).not.toHaveClass("hover:bg-indigo-700");
    expect(submit().className).not.toContain("bg-indigo-300");

    type(editor(), "Fix deployed");

    expect(submit()).toHaveClass("bg-indigo-600", "hover:bg-indigo-700");
    expect(submit()).not.toHaveClass("opacity-50");
    expect(submit()).not.toHaveClass("cursor-not-allowed");
  });

  test("posts the note on this incident and project, notifying subscribers explicitly", async () => {
    await renderPublic();
    await openComposer();

    type(editor(), "We are rolling out a fix.");
    expect(screen.getByTestId("note-notify-checkbox")).toBeChecked();
    await submitComposer();

    expect(createMock).toHaveBeenCalledTimes(1);
    const payload: Record<string, unknown> = createdPayload();
    expect(payload["note"]).toBe("We are rolling out a fix.");
    expect(payload["incidentId"]).toMatchObject({
      value: INCIDENT_ID.toString(),
    });
    expect(payload["projectId"]).toMatchObject({ value: PROJECT_ID });
    expect(payload["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"]).toBe(
      true,
    );
    expect(payload["postedAt"]).toMatchObject({ value: NOW.toISOString() });
    expect(payload["attachments"]).toBeUndefined();
  });

  test("after posting, the note appears and the composer is empty and ready for the next one", async () => {
    await renderPublic();
    await openComposer();
    type(editor(), "First update.");
    await submitComposer();

    expect(await screen.findByText("First update.")).toBeInTheDocument();
    expect(screen.getByTestId("note-composer")).toBeInTheDocument();
    expect(editor()).toHaveValue("");
    expect(screen.getByTestId("note-submit")).toBeDisabled();
    expect(noteRequests().length).toBeGreaterThanOrEqual(2);
  });

  test("an incident declared quietly starts unticked, says why, and posts false - not nothing", async () => {
    await renderPublic({
      subscriberNotifications: {
        isNotifyingByDefault: false,
        quietDescription: QUIET_DESCRIPTION,
      },
    });
    await openComposer();

    expect(screen.getByTestId("note-notify-checkbox")).not.toBeChecked();
    expect(screen.getByTestId("note-notify-description")).toHaveTextContent(
      QUIET_DESCRIPTION,
    );

    type(editor(), "Quiet update.");
    await submitComposer();

    const payload: Record<string, unknown> = createdPayload();
    expect(
      Object.prototype.hasOwnProperty.call(
        payload,
        "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
      ),
    ).toBe(true);
    expect(payload["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"]).toBe(
      false,
    );
  });

  test("ticking the box on a quiet incident notifies after all", async () => {
    await renderPublic({
      subscriberNotifications: {
        isNotifyingByDefault: false,
        quietDescription: QUIET_DESCRIPTION,
      },
    });
    await openComposer();

    fireEvent.click(screen.getByTestId("note-notify-checkbox"));
    expect(screen.getByTestId("note-notify-description")).toHaveTextContent(
      "Subscribers will be notified about this update as soon as you post it.",
    );

    type(editor(), "Loud update.");
    await submitComposer();

    expect(
      createdPayload()["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"],
    ).toBe(true);
  });

  /*
   * Who the note will reach ("Will notify: Site 03 (up to 41 email)"), for
   * the incident pages that pass one (SubscriberAudienceSummary): under the
   * notify box, and only while it is ticked - an unticked note reaches nobody.
   */
  test("shows who the note will reach while notifying is ticked", async () => {
    await renderPublic({
      subscriberNotifications: {
        isNotifyingByDefault: true,
        quietDescription: QUIET_DESCRIPTION,
        audienceSummary: (
          <div data-testid="stub-audience">Will notify: Site 03</div>
        ),
      },
    });
    await openComposer();

    expect(
      within(screen.getByTestId("note-notify-audience")).getByTestId(
        "stub-audience",
      ),
    ).toHaveTextContent("Will notify: Site 03");

    fireEvent.click(screen.getByTestId("note-notify-checkbox"));

    expect(screen.queryByTestId("note-notify-audience")).toBeNull();
    expect(screen.queryByTestId("stub-audience")).toBeNull();

    fireEvent.click(screen.getByTestId("note-notify-checkbox"));

    expect(screen.getByTestId("stub-audience")).toBeInTheDocument();
  });

  test("a quiet incident shows the audience only once notifying is ticked", async () => {
    await renderPublic({
      subscriberNotifications: {
        isNotifyingByDefault: false,
        quietDescription: QUIET_DESCRIPTION,
        audienceSummary: <div data-testid="stub-audience">Will notify</div>,
      },
    });
    await openComposer();

    expect(screen.queryByTestId("stub-audience")).toBeNull();

    fireEvent.click(screen.getByTestId("note-notify-checkbox"));

    expect(screen.getByTestId("stub-audience")).toBeInTheDocument();
  });

  /*
   * 'Preview' for the incident pages that pass one: rendered from the note
   * as it is being written, beside the notify box's label on its line, and
   * only while it is ticked.
   */
  test("the preview sits beside the notify box's label, and who it reaches under them", async () => {
    await renderPublic({
      subscriberNotifications: {
        isNotifyingByDefault: true,
        quietDescription: QUIET_DESCRIPTION,
        audienceSummary: <div data-testid="stub-audience">Will notify</div>,
        renderPreview: (): ReactElement => {
          return (
            <button type="button" data-testid="stub-preview">
              Preview
            </button>
          );
        },
      },
    });
    await openComposer();

    const line: HTMLElement = screen.getByTestId("note-notify-line");
    const label: HTMLElement = within(line).getByText(
      "Notify status page subscribers",
    );

    expect(label.tagName).toBe("LABEL");
    expect(
      within(screen.getByTestId("note-notify-preview")).getByTestId(
        "stub-preview",
      ),
    ).toBeInTheDocument();
    expect(line).toContainElement(screen.getByTestId("note-notify-preview"));
    // Beside the label, never inside it: pressing it must not tick the box.
    expect(label).not.toContainElement(screen.getByTestId("stub-preview"));

    const description: HTMLElement = screen.getByTestId(
      "note-notify-description",
    );
    const audience: HTMLElement = screen.getByTestId("note-notify-audience");

    expect(line).not.toContainElement(description);
    expect(line).not.toContainElement(audience);
    expect(
      line.compareDocumentPosition(description) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      description.compareDocumentPosition(audience) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("offers a preview of the notification, from the note being written, while notifying is ticked", async () => {
    const drafts: Array<{ note: string; postedAt: Date | null }> = [];

    await renderPublic({
      subscriberNotifications: {
        isNotifyingByDefault: true,
        quietDescription: QUIET_DESCRIPTION,
        renderPreview: (draft: {
          note: string;
          postedAt: Date | null;
        }): ReactElement => {
          drafts.push(draft);
          return <div data-testid="stub-preview">{draft.note}</div>;
        },
      },
    });
    await openComposer();

    type(editor(), "Rolling back the release.");

    expect(
      within(screen.getByTestId("note-notify-preview")).getByTestId(
        "stub-preview",
      ),
    ).toHaveTextContent("Rolling back the release.");
    expect(drafts[drafts.length - 1]).toEqual({
      note: "Rolling back the release.",
      postedAt: null,
    });

    fireEvent.click(screen.getByTestId("note-notify-checkbox"));

    expect(screen.queryByTestId("note-notify-preview")).toBeNull();
  });

  test("without an audience to show, the notify box stands alone", async () => {
    await renderPublic();
    await openComposer();

    expect(screen.getByTestId("note-notify-checkbox")).toBeChecked();
    expect(screen.queryByTestId("note-notify-audience")).toBeNull();
  });

  test("unticking on a notifying incident explains the note still goes on the status page", async () => {
    await renderPublic();
    await openComposer();

    fireEvent.click(screen.getByTestId("note-notify-checkbox"));

    expect(screen.getByTestId("note-notify-description")).toHaveTextContent(
      "The update will appear on your status page without notifying subscribers.",
    );
  });

  test("a private note carries no notify flag and no posting time", async () => {
    await renderPrivate();
    await openComposer();

    expect(screen.queryByTestId("note-notify-checkbox")).toBeNull();
    expect(screen.queryByTestId("note-posted-at-button")).toBeNull();
    expect(screen.getByTestId("note-audience")).toHaveTextContent(
      "Private·Only people who can see this incident can read this",
    );

    type(editor(), "Internal finding.");
    await submitComposer();

    const payload: Record<string, unknown> = createdPayload();
    expect(payload["note"]).toBe("Internal finding.");
    expect(
      payload["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"],
    ).toBeUndefined();
    expect(payload["postedAt"]).toBeUndefined();
  });

  /*
   * The closed composer's row holds the prompt, Templates and Draft with AI
   * beside the kind of note. The whole badge there cut the prompt down to
   * its first word on a 1280 px screen (#7595): the row says "Private" in a
   * chip, who can read the note is the chip's tooltip and is read out with
   * it, and the open composer's badge says it in full.
   */
  test("the prompt row says Private in a chip, and who can read it on hover", async () => {
    await renderPrivate();

    const sentence: string =
      "Only people who can see this incident can read this";
    const prompt: HTMLElement = screen.getByTestId("note-composer-prompt");
    const chip: HTMLElement = within(prompt).getByTestId("note-audience-chip");

    expect(within(prompt).getByText("Write a private note…")).toBeVisible();
    expect(within(prompt).queryByTestId("note-audience")).toBeNull();
    expect(chip.textContent).toBe(`Private${sentence}`);
    expect(chip.querySelector(".sr-only")).toHaveTextContent(sentence);
    expect(prompt).not.toHaveTextContent(/team/i);

    fireEvent.mouseEnter(chip);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(sentence);

    await openComposer();
    expect(screen.getByTestId("note-audience")).toHaveTextContent(
      `Private·${sentence}`,
    );
    expect(screen.queryByTestId("note-audience-chip")).toBeNull();
    expect(
      within(screen.getByTestId("note-composer")).getByLabelText("Note text"),
    ).toHaveAttribute(
      "placeholder",
      "Share findings, decisions and next steps.",
    );
  });

  test("a public note's chip says Public, and where the note is shown on hover", async () => {
    await renderPublic();

    const chip: HTMLElement = within(
      screen.getByTestId("note-composer-prompt"),
    ).getByTestId("note-audience-chip");

    expect(chip.textContent).toBe("PublicVisible on your status page");

    fireEvent.mouseEnter(chip);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      "Visible on your status page",
    );
  });

  test("backdates a public note to the time chosen, and can go back to now", async () => {
    await renderPublic();
    await openComposer();

    expect(screen.getByTestId("note-posted-at-button")).toHaveTextContent(
      "Posted now",
    );
    fireEvent.click(screen.getByTestId("note-posted-at-button"));

    fireEvent.change(screen.getByTestId("note-posted-at-input"), {
      target: { value: "2026-09-14T17:05" },
    });
    expect(screen.getByTestId("note-posted-at-button")).toHaveTextContent(
      "Posted Sep 14",
    );

    type(editor(), "Backdated update.");
    await submitComposer();

    expect(createdPayload()["postedAt"]).toMatchObject({
      value: "2026-09-14T17:05:00.000Z",
    });
  });

  test("'Use the current time' drops the chosen time", async () => {
    await renderPublic();
    await openComposer();

    fireEvent.click(screen.getByTestId("note-posted-at-button"));
    fireEvent.change(screen.getByTestId("note-posted-at-input"), {
      target: { value: "2026-09-14T17:05" },
    });
    fireEvent.click(screen.getByText("Use the current time"));
    expect(screen.getByTestId("note-posted-at-button")).toHaveTextContent(
      "Posted now",
    );

    type(editor(), "Now update.");
    await submitComposer();

    expect(createdPayload()["postedAt"]).toMatchObject({
      value: NOW.toISOString(),
    });
  });

  test("attaches files picked in the composer", async () => {
    await renderPublic();
    await openComposer();

    expect(screen.queryByTestId("file-picker")).toBeNull();
    fireEvent.click(screen.getByTestId("note-attach-button"));
    fireEvent.click(screen.getByText("Add fake file"));
    expect(screen.getByTestId("note-attach-button")).toHaveTextContent(
      "Attach1",
    );

    type(editor(), "With a log.");
    await submitComposer();

    expect(createdPayload()["attachments"]).toEqual([
      expect.objectContaining({
        _id: "72000000-0000-4000-8000-000000000009",
      }),
    ]);
  });

  test("offers no attachments where the note type cannot serve them back", async () => {
    await renderPrivate({ attachmentApiPath: undefined });
    await openComposer();

    expect(screen.queryByTestId("note-attach-button")).toBeNull();
  });

  test("Ctrl+Enter posts, and does nothing while the note is empty", async () => {
    await renderPrivate();
    await openComposer();

    fireEvent.keyDown(editor(), { key: "Enter", ctrlKey: true });
    expect(createMock).not.toHaveBeenCalled();

    type(editor(), "Posted from the keyboard.");
    await act(async () => {
      fireEvent.keyDown(editor(), { key: "Enter", metaKey: true });
    });

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(createdPayload()["note"]).toBe("Posted from the keyboard.");
  });

  test("Escape closes an empty composer", async () => {
    await renderPrivate();
    await openComposer();

    fireEvent.keyDown(editor(), { key: "Escape" });

    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(screen.getByTestId("note-composer-prompt")).toBeInTheDocument();
  });

  test("closing asks nothing: the note is a draft, there again after the page was left", async () => {
    const view: RenderResult = await renderPrivate();
    await openComposer();
    type(editor(), "Half a thought");
    expect(screen.getByTestId("note-draft-saved")).toHaveTextContent(
      "Draft saved",
    );

    fireEvent.click(
      within(screen.getByTestId("note-composer")).getByText("Close"),
    );

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(screen.getByTestId("note-composer-prompt")).toHaveTextContent(
      "Half a thought",
    );

    view.unmount();
    resetEventNoteDraftsForTests();
    await renderPrivate();
    await openComposer();
    expect(editor()).toHaveValue("Half a thought");
  });

  test("a private note's draft is not on the public notes' page", async () => {
    const view: RenderResult = await renderPrivate();
    await openComposer();
    type(editor(), "The new hire broke it.");
    view.unmount();

    await renderPublic();

    expect(screen.queryByTestId("note-draft-pill")).toBeNull();
    await openComposer();
    expect(editor()).toHaveValue("");
  });

  test("discarding asks first, and keeping it keeps every word", async () => {
    await renderPrivate();
    await openComposer();
    type(editor(), "Half a thought");

    fireEvent.click(screen.getByTestId("note-draft-discard-button"));
    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Discard this draft?",
    });

    fireEvent.click(within(dialog).getByText("Keep writing"));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(editor()).toHaveValue("Half a thought");
  });

  test("discarding a draft empties and closes the composer", async () => {
    await renderPrivate();
    await openComposer();
    type(editor(), "Half a thought");

    fireEvent.click(screen.getByTestId("note-draft-discard-button"));
    fireEvent.click(
      within(screen.getByRole("dialog")).getByText("Discard draft"),
    );

    expect(screen.queryByTestId("note-composer")).toBeNull();
    await openComposer();
    expect(editor()).toHaveValue("");
  });

  test("a refused post shows why inside the composer and keeps the draft", async () => {
    await renderPublic();
    await openComposer();
    createMock.mockRejectedValueOnce(
      new Error("Notes cannot be posted while the incident is being merged."),
    );

    type(editor(), "Keep me.");
    await submitComposer();

    expect(screen.getByTestId("note-composer-error")).toHaveTextContent(
      "Notes cannot be posted while the incident is being merged.",
    );
    expect(editor()).toHaveValue("Keep me.");
    expect(noteRequests()).toHaveLength(1);
  });

  test("posts nothing without a current project", async () => {
    await renderPublic({ currentProject: null });
    await openComposer();

    type(editor(), "Orphan.");
    await submitComposer();

    expect(createMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("note-composer-error")).toHaveTextContent(
      "Project ID cannot be null",
    );
  });
});

describe("event notes: permissions", () => {
  test("someone who may read but not write sees why, and no composer", async () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.Viewer];
    seedPublicNotes();
    await renderPublic();

    expect(screen.getByTestId("note-composer-locked")).toHaveTextContent(
      "You do not have permission to create",
    );
    expect(screen.queryByTestId("note-composer-prompt")).toBeNull();
    expect(screen.queryByTestId("notes-empty-cta")).toBeNull();

    // Edit and delete stay in the menu, locked, next to the id copier.
    const menu: HTMLElement = await openActions(card("Monitoring."));
    expect(
      within(menu).getByRole("menuitem", { name: "Edit note" }),
    ).toHaveAttribute("aria-disabled", "true");
    expect(
      within(menu).getByRole("menuitem", {
        name: "Delete note",
      }),
    ).toHaveAttribute("aria-disabled", "true");
    expect(
      within(menu).getByRole("menuitem", {
        name: "Copy note ID",
      }),
    ).toBeEnabled();
  });

  test("a failed notification cannot be retried by someone who may not edit", async () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.Viewer];
    seedPublicNotes();
    await renderPublic();

    fireEvent.click(
      within(card("Identified.")).getByTestId("note-notification-status"),
    );

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Subscriber notification",
    });
    expect(within(dialog).getByText("The SMTP relay refused.")).toBeVisible();
    expect(within(dialog).queryByText("Retry notification")).toBeNull();
  });

  test("while permissions are still loading nothing is offered, and nobody is accused", async () => {
    isMasterAdmin = false;
    currentPermissions = [];
    await renderPublic();

    expect(screen.queryByTestId("note-composer-prompt")).toBeNull();
    expect(screen.queryByTestId("note-composer-locked")).toBeNull();
  });

  test("a project member writes notes through the real permission checks", async () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.ProjectMember];
    await renderPublic();
    await openComposer();

    expect(screen.getByTestId("note-notify-checkbox")).toBeInTheDocument();
    expect(screen.getByTestId("note-posted-at-button")).toBeInTheDocument();
    expect(screen.getByTestId("note-attach-button")).toBeInTheDocument();
  });
});

describe("event notes: templates", () => {
  test("loads templates only when the menu first opens", async () => {
    seedTemplates(3);
    await renderPublic();

    expect(templateRequests()).toHaveLength(0);

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");
    await within(menu).findAllByText("Identified");

    const request: ListRequest = templateRequests()[0]!;
    expect(String(request.query["projectId"])).toBe(PROJECT_ID);
    expect(request.select).toEqual({
      _id: true,
      templateName: true,
      note: true,
    });
    expect(request.sort).toEqual({ templateName: SortOrder.Ascending });
    // The preview is the first line, without its markdown.
    expect(within(menu).getAllByText("Identified")).toHaveLength(2);

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    await screen.findByTestId("note-template-menu");
    expect(templateRequests()).toHaveLength(1);
  });

  test("picking a template opens the composer with it", async () => {
    seedTemplates(3);
    await renderPublic();

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    fireEvent.click(
      (await screen.findAllByText("Investigating"))[0]!.closest("button")!,
    );

    expect(await screen.findByTestId("note-composer")).toBeInTheDocument();
    expect(editor()).toHaveValue("## Investigating\nTemplate body 2.");
    expect(screen.queryByTestId("note-template-menu")).toBeNull();
    // Notify still follows the incident, not the template.
    expect(screen.getByTestId("note-notify-checkbox")).toBeChecked();
  });

  test("a template never replaces what was already typed", async () => {
    seedTemplates(3);
    await renderPublic();
    await openComposer();
    type(editor(), "Our own words.");

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    fireEvent.click(
      (await screen.findAllByText("Resolved"))[0]!.closest("button")!,
    );

    await waitFor(() => {
      expect(editor()).toHaveValue(
        "Our own words.\n\n## Resolved\nTemplate body 3.",
      );
    });
  });

  test("with no templates, says so and links to where they are made", async () => {
    await renderPublic();

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const empty: HTMLElement = await screen.findByTestId(
      "note-templates-empty",
    );

    expect(within(empty).getByText("No note templates yet")).toBeVisible();
    expect(
      within(empty).getByText("Create a template").closest("a"),
    ).toHaveAttribute("href", SETTINGS_ROUTE);
  });

  test("a failed template load can be retried from the menu", async () => {
    seedTemplates(1);
    await renderPublic();
    getListMock.mockRejectedValueOnce(new Error("No access to templates."));

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    expect(await screen.findByText("No access to templates.")).toBeVisible();

    fireEvent.click(screen.getByText("Try again"));
    expect(await screen.findAllByText("Identified")).not.toHaveLength(0);
  });

  /*
   * The menu used to call itself a listbox of options, each option holding
   * the template's button: a screen reader read one control holding another
   * and lost the button inside it, and the listbox promised arrow keys it
   * never answered. It is a plain list of buttons, reached with Tab.
   */
  test("lists templates as plain buttons, none inside another control", async () => {
    seedTemplates(3);
    await renderPublic();

    const trigger: HTMLElement = screen.getByTestId(
      "note-template-menu-button",
    );
    expect(trigger).not.toHaveAttribute("aria-haspopup");
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");

    const menu: HTMLElement = screen.getByTestId("note-template-menu");
    await within(menu).findAllByText("Investigating");

    expect(within(menu).queryByRole("listbox")).toBeNull();
    expect(within(menu).queryByRole("option")).toBeNull();
    expect(within(menu).getAllByRole("listitem")).toHaveLength(3);
    for (const item of within(menu).getAllByRole("listitem")) {
      expect(within(item).getAllByRole("button")).toHaveLength(1);
    }
    expect(describeNestedControls(findNestedControls(menu))).toEqual([]);
  });

  test("a long list of templates can be filtered", async () => {
    seedTemplates(8);
    await renderPublic();

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const filter: HTMLElement =
      await screen.findByLabelText("Filter templates");

    fireEvent.change(filter, { target: { value: "template 7" } });

    const menu: HTMLElement = screen.getByTestId("note-template-menu");
    expect(within(menu).getAllByRole("listitem")).toHaveLength(1);
    expect(within(menu).getAllByText("Template 7")).not.toHaveLength(0);

    fireEvent.change(filter, { target: { value: "zzz" } });
    expect(
      within(menu).getByText("No templates match your filter."),
    ).toBeVisible();
  });

  test("a feed with no templates configured offers no menu", async () => {
    await renderPublic({ templates: undefined });

    expect(screen.queryByTestId("note-template-menu-button")).toBeNull();
  });
});

describe("event notes: template placeholders", () => {
  const PLACEHOLDER_TEMPLATE: string =
    "**Incident**: {{incident.title}}\n**Impact**: {{incident.customFields.impact}}\n**Owner**: {{incident.owner}}";

  function seedPlaceholderTemplate(): void {
    tableOf(IncidentNoteTemplate).push({
      _id: "71000000-0000-4000-8000-000000000099",
      templateName: "Status update",
      note: PLACEHOLDER_TEMPLATE,
    });
  }

  async function pickTemplate(): Promise<void> {
    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    fireEvent.click(
      (await screen.findAllByText("Status update"))[0]!.closest("button")!,
    );
  }

  function variablesLoader(): MockFunction {
    const loader: MockFunction = getJestMockFunction();
    loader.mockResolvedValue({
      "incident.title": "Payments are failing",
      "incident.customFields.impact": "High",
    } as never);
    return loader;
  }

  test("a picked template's placeholders are filled with the event's values; unknown ones stay", async () => {
    seedPlaceholderTemplate();
    const loader: MockFunction = variablesLoader();
    await renderPublic({ templateVariables: loader as never });

    await pickTemplate();

    await waitFor(() => {
      expect(editor()).toHaveValue(
        "**Incident**: Payments are failing\n**Impact**: High\n**Owner**: {{incident.owner}}",
      );
    });
    expect(loader).toHaveBeenCalledTimes(1);
  });

  test("the values are asked for each time a template is picked, not once per page", async () => {
    seedPlaceholderTemplate();
    const loader: MockFunction = variablesLoader();
    await renderPublic({ templateVariables: loader as never });

    // Nothing is read until a template is picked.
    expect(loader).not.toHaveBeenCalled();

    await pickTemplate();
    await waitFor(() => {
      expect(editor().value).toContain("**Incident**: Payments are failing");
    });
    expect(loader).toHaveBeenCalledTimes(1);

    loader.mockResolvedValue({
      "incident.title": "Payments are recovering",
    } as never);

    await pickTemplate();

    await waitFor(() => {
      expect(editor().value).toContain("**Incident**: Payments are recovering");
    });
    expect(loader).toHaveBeenCalledTimes(2);
  });

  test("when the values cannot be read, the template still goes in, as written", async () => {
    seedPlaceholderTemplate();
    const loader: MockFunction = getJestMockFunction();
    loader.mockRejectedValue(new Error("No access to the incident.") as never);
    await renderPublic({ templateVariables: loader as never });

    await pickTemplate();

    await waitFor(() => {
      expect(editor()).toHaveValue(PLACEHOLDER_TEMPLATE);
    });
  });

  test("only the template is filled: braces already typed are left alone", async () => {
    seedPlaceholderTemplate();
    const loader: MockFunction = variablesLoader();
    await renderPublic({ templateVariables: loader as never });
    await openComposer();
    type(editor(), "We saw {{incident.title}} in the logs.");

    await pickTemplate();

    await waitFor(() => {
      expect(editor()).toHaveValue(
        "We saw {{incident.title}} in the logs.\n\n**Incident**: Payments are failing\n**Impact**: High\n**Owner**: {{incident.owner}}",
      );
    });
  });

  test("the private notes feed fills them too", async () => {
    seedPlaceholderTemplate();
    const loader: MockFunction = variablesLoader();
    await renderPrivate({ templateVariables: loader as never });

    await pickTemplate();

    await waitFor(() => {
      expect(editor().value).toContain("**Incident**: Payments are failing");
    });
  });

  test("a feed given no values puts the template in as written", async () => {
    seedPlaceholderTemplate();
    await renderPublic();

    await pickTemplate();

    await waitFor(() => {
      expect(editor()).toHaveValue(PLACEHOLDER_TEMPLATE);
    });
  });

  test("an AI draft is not a template: nothing is read for it", async () => {
    const loader: MockFunction = variablesLoader();
    await renderPublic({ templateVariables: loader as never });

    fireEvent.click(screen.getByTestId("note-ai-button"));
    fireEvent.click(screen.getByText("Use AI draft"));

    expect(await screen.findByTestId("note-composer")).toBeInTheDocument();
    expect(editor()).toHaveValue("Drafted by AI.");
    expect(loader).not.toHaveBeenCalled();
  });
});

describe("event notes: drafting with AI", () => {
  test("hands the dialog this page's generator and puts the draft in the composer", async () => {
    await renderPublic();

    fireEvent.click(screen.getByTestId("note-ai-button"));
    expect(screen.getByTestId("ai-modal")).toBeInTheDocument();
    expect(capturedAIProps!.title).toBe("Generate Public Note with AI");

    generateMock.mockResolvedValueOnce("generated");
    await expect(capturedAIProps!.onGenerate({ template: "t" })).resolves.toBe(
      "generated",
    );
    expect(generateMock).toHaveBeenCalledWith({ template: "t" });

    fireEvent.click(screen.getByText("Use AI draft"));

    expect(screen.queryByTestId("ai-modal")).toBeNull();
    expect(await screen.findByTestId("note-composer")).toBeInTheDocument();
    expect(editor()).toHaveValue("Drafted by AI.");
    // Drafting is not posting.
    expect(createMock).not.toHaveBeenCalled();
  });

  test("a feed without AI offers no AI button", async () => {
    await renderPrivate();

    expect(screen.queryByTestId("note-ai-button")).toBeNull();
  });

  test("a project with AI switched off offers no AI button, whatever the feed supports", async () => {
    mockCurrentProject = { enableAi: false };

    try {
      await renderPublic();

      // The page is drawn as usual, only without the AI action.
      expect(screen.getByTestId("notes-header")).toBeInTheDocument();
      expect(screen.queryByTestId("note-ai-button")).toBeNull();
      expect(screen.queryByText("Draft with AI")).toBeNull();
    } finally {
      mockCurrentProject = null;
    }
  });

  test("a project with AI on, read from the selected project, offers it", async () => {
    mockCurrentProject = { enableAi: true };

    try {
      await renderPublic();

      expect(screen.getByTestId("note-ai-button")).toHaveTextContent(
        "Draft with AI",
      );
    } finally {
      mockCurrentProject = null;
    }
  });
});

describe("event notes: editing", () => {
  async function startEditing(text: string): Promise<HTMLElement> {
    const noteCard: HTMLElement = card(text);
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Edit note" }));
    return within(noteCard).findByTestId("note-edit-composer");
  }

  test("edits a note in place with its current text", async () => {
    seedPublicNotes();
    await renderPublic();

    const composer: HTMLElement = await startEditing("Monitoring.");

    expect(within(composer).getByLabelText("Note text")).toHaveValue(
      "Monitoring. A fix is live.",
    );
    expect(within(composer).getByText("Editing")).toBeVisible();
    expect(
      within(composer).getByTestId("note-notify-checkbox"),
    ).not.toBeChecked();
    expect(
      within(composer).getByText("Notify subscribers about this update"),
    ).toBeVisible();
  });

  test("saves the edit to the same note without notifying anyone", async () => {
    seedPublicNotes();
    await renderPublic();

    const composer: HTMLElement = await startEditing("Monitoring.");
    type(
      within(composer).getByLabelText("Note text") as HTMLTextAreaElement,
      "Monitoring. A fix is live everywhere.",
    );
    await act(async () => {
      fireEvent.click(within(composer).getByTestId("note-submit"));
    });

    expect(updateMock).toHaveBeenCalledTimes(1);
    const request: {
      model: IncidentPublicNote;
      formType: FormType;
      miscDataProps: Record<string, unknown>;
    } = updateMock.mock.calls[0]![0] as {
      model: IncidentPublicNote;
      formType: FormType;
      miscDataProps: Record<string, unknown>;
    };
    expect(request.formType).toBe(FormType.Update);
    expect(request.model._id).toBe(noteId(1));
    expect(request.model.note).toBe("Monitoring. A fix is live everywhere.");
    expect(request.miscDataProps).toEqual({});
    // The posting time was not touched, so it is not sent.
    expect(request.model.postedAt).toBeUndefined();

    expect(
      await screen.findByText("Monitoring. A fix is live everywhere."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("note-edit-composer")).toBeNull();
  });

  test("ticking 'notify subscribers about this update' asks the server to send one", async () => {
    seedPublicNotes();
    await renderPublic();

    const composer: HTMLElement = await startEditing("Monitoring.");
    fireEvent.click(within(composer).getByTestId("note-notify-checkbox"));
    await act(async () => {
      fireEvent.click(within(composer).getByTestId("note-submit"));
    });

    expect(
      (updateMock.mock.calls[0]![0] as { miscDataProps: unknown })
        .miscDataProps,
    ).toEqual(SubscriberUpdateNotification.getMiscDataProps());
  });

  test("keeps the note's files when it is edited", async () => {
    seedPublicNotes();
    await renderPublic();

    const composer: HTMLElement = await startEditing("Identified.");

    expect(
      within(composer).getByTestId("note-attachment-summary"),
    ).toHaveTextContent("lb-errors.png");
    await act(async () => {
      fireEvent.click(within(composer).getByTestId("note-submit"));
    });

    const model: IncidentPublicNote = (
      updateMock.mock.calls[0]![0] as { model: IncidentPublicNote }
    ).model;
    expect(
      (model.attachments || []).map((file: FileModel) => {
        return file._id;
      }),
    ).toEqual(["72000000-0000-4000-8000-000000000001"]);
  });

  test("a refused edit shows why and stays open", async () => {
    seedPublicNotes();
    await renderPublic();
    updateMock.mockRejectedValueOnce(new Error("Changed by someone else."));

    const composer: HTMLElement = await startEditing("Monitoring.");
    await act(async () => {
      fireEvent.click(within(composer).getByTestId("note-submit"));
    });

    expect(
      within(composer).getByTestId("note-composer-error"),
    ).toHaveTextContent("Changed by someone else.");
    expect(screen.getByTestId("note-edit-composer")).toBeInTheDocument();
  });

  test("cancelling an edit puts the note back as it was", async () => {
    seedPublicNotes();
    await renderPublic();

    const composer: HTMLElement = await startEditing("Monitoring.");
    type(
      within(composer).getByLabelText("Note text") as HTMLTextAreaElement,
      "Something else",
    );
    fireEvent.click(within(composer).getByText("Cancel"));

    expect(screen.queryByTestId("note-edit-composer")).toBeNull();
    expect(screen.getByText("Monitoring. A fix is live.")).toBeInTheDocument();
    expect(updateMock).not.toHaveBeenCalled();
  });

  test("private notes have no update notification to ask for", async () => {
    seedPrivateNotes();
    await renderPrivate();

    const composer: HTMLElement = await startEditing("Rotated the cert");

    expect(within(composer).queryByTestId("note-notify-checkbox")).toBeNull();
    expect(within(composer).getByText("Save changes")).toBeVisible();
  });
});

describe("event notes: deleting", () => {
  test("asks first, says the note leaves the status page, then deletes that note", async () => {
    seedPublicNotes();
    await renderPublic();

    const noteCard: HTMLElement = card("Monitoring.");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Delete note" }),
    );

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Delete this public note?",
    });
    expect(
      within(dialog).getByText(/removed from your status page/),
    ).toBeVisible();

    await act(async () => {
      fireEvent.click(within(dialog).getByText("Delete note"));
    });

    expect(deleteMock).toHaveBeenCalledTimes(1);
    const request: { modelType: unknown; id: ObjectID } = deleteMock.mock
      .calls[0]![0] as { modelType: unknown; id: ObjectID };
    expect(request.modelType).toBe(IncidentPublicNote);
    expect(request.id.toString()).toBe(noteId(1));

    await waitFor(() => {
      expect(screen.queryByText("Monitoring. A fix is live.")).toBeNull();
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("'Keep note' deletes nothing", async () => {
    seedPrivateNotes();
    await renderPrivate();

    const noteCard: HTMLElement = card("Rotated the cert");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Delete note" }),
    );
    fireEvent.click(screen.getByText("Keep note"));

    expect(deleteMock).not.toHaveBeenCalled();
    expect(
      screen.getByText("Rotated the cert on lb-eu-west-1b."),
    ).toBeVisible();
  });

  test("a refused delete shows why and keeps the note", async () => {
    seedPrivateNotes();
    await renderPrivate();
    deleteMock.mockRejectedValueOnce(
      new Error("You can only delete your own."),
    );

    const noteCard: HTMLElement = card("Rotated the cert");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Delete note" }),
    );
    await act(async () => {
      fireEvent.click(
        within(screen.getByRole("dialog")).getByText("Delete note"),
      );
    });

    expect(
      within(screen.getByRole("dialog")).getByRole("alert"),
    ).toHaveTextContent("You can only delete your own.");
    expect(
      screen.getByText("Rotated the cert on lb-eu-west-1b."),
    ).toBeVisible();
  });
});

describe("event notes: subscriber notifications", () => {
  test("each public note says what happened to its notification", async () => {
    seedPublicNotes();
    await renderPublic();

    expect(
      within(card("Monitoring.")).getByTestId("note-notification-status"),
    ).toHaveTextContent("Subscribers notified");
    expect(
      within(card("Identified.")).getByTestId("note-notification-status"),
    ).toHaveTextContent("Notification failed");
    expect(
      within(card("Investigating reports")).getByTestId(
        "note-update-notification-status",
      ),
    ).toHaveTextContent("Update failed");
    expect(
      within(card("Monitoring.")).queryByTestId(
        "note-update-notification-status",
      ),
    ).toBeNull();
  });

  test("private notes show no notification state at all", async () => {
    seedPrivateNotes();
    await renderPrivate();

    expect(screen.queryByTestId("note-notification-status")).toBeNull();
  });

  test("retrying a failed notification queues it again and refreshes the note", async () => {
    seedPublicNotes();
    await renderPublic();

    fireEvent.click(
      within(card("Identified.")).getByTestId("note-notification-status"),
    );
    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Subscriber notification",
    });
    expect(within(dialog).getByText("The SMTP relay refused.")).toBeVisible();

    await act(async () => {
      fireEvent.click(within(dialog).getByText("Retry notification"));
    });

    expect(updateByIdMock).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: IncidentPublicNote,
        data: {
          subscriberNotificationStatusOnNoteCreated:
            StatusPageSubscriberNotificationStatus.Pending,
          subscriberNotificationStatusMessage: null,
        },
      }),
    );
    expect(
      (updateByIdMock.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
    ).toBe(noteId(2));

    await waitFor(() => {
      expect(
        within(card("Identified.")).getByTestId("note-notification-status"),
      ).toHaveTextContent("Notifying subscribers soon");
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("retrying a failed update notification queues the update again", async () => {
    seedPublicNotes();
    await renderPublic();

    fireEvent.click(
      within(card("Investigating reports")).getByTestId(
        "note-update-notification-status",
      ),
    );
    await act(async () => {
      fireEvent.click(
        within(
          screen.getByRole("dialog", { name: "Update notification" }),
        ).getByText("Retry notification"),
      );
    });

    expect(
      (updateByIdMock.mock.calls[0]![0] as { data: unknown }).data,
    ).toEqual({
      subscriberNotificationStatusOnNoteUpdated:
        StatusPageSubscriberNotificationStatus.Pending,
      subscriberNotificationStatusMessageOnNoteUpdated:
        SubscriberUpdateNotification.resendQueuedMessage,
    });
  });

  test.each([false, true])(
    "an update notification whose Retry goes on can be sent to everybody again: %s",
    async (isToEverybody: boolean) => {
      seedPublicNotes();
      tableOf(IncidentPublicNote).find((note: Row) => {
        return note["_id"] === noteId(3);
      })!["subscriberNotificationStatusMessageOnNoteUpdated"] =
        `Update bounced. ${SubscriberNotificationResend.retryGoesOnMessage}`;
      await renderPublic();

      fireEvent.click(
        within(card("Investigating reports")).getByTestId(
          "note-update-notification-status",
        ),
      );
      const dialog: HTMLElement = screen.getByRole("dialog", {
        name: "Update notification",
      });
      const box: HTMLElement = within(dialog).getByTestId(
        "note-notification-retry-to-everybody",
      );
      expect(box).not.toBeChecked();

      if (isToEverybody) {
        fireEvent.click(box);
      }

      await act(async () => {
        fireEvent.click(within(dialog).getByText("Retry notification"));
      });

      expect(
        (updateByIdMock.mock.calls[0]![0] as { miscDataProps?: JSONObject })
          .miscDataProps,
      ).toEqual(
        isToEverybody
          ? { sendNotificationToAllSubscribersAgain: true }
          : undefined,
      );
    },
  );

  test("a refused retry keeps the dialog open with the reason", async () => {
    seedPublicNotes();
    await renderPublic();
    updateByIdMock.mockRejectedValueOnce(new Error("SMTP relay still down."));

    fireEvent.click(
      within(card("Identified.")).getByTestId("note-notification-status"),
    );
    await act(async () => {
      fireEvent.click(screen.getByText("Retry notification"));
    });

    expect(
      within(screen.getByRole("dialog")).getByRole("alert"),
    ).toHaveTextContent("SMTP relay still down.");
  });

  test("while a notification is on its way the feed re-reads itself until it settles", async () => {
    tableOf(IncidentPublicNote).push({
      _id: noteId(30),
      incidentId: INCIDENT_ID,
      note: "Just posted.",
      createdAt: ago(MINUTE),
      postedAt: ago(MINUTE),
      createdByUser: MAYA,
      subscriberNotificationStatusOnNoteCreated:
        StatusPageSubscriberNotificationStatus.Pending,
    });
    await renderPublic();

    expect(
      within(card("Just posted.")).getByTestId("note-notification-status"),
    ).toHaveTextContent("Notifying subscribers soon");

    tableOf(IncidentPublicNote)[0]![
      "subscriberNotificationStatusOnNoteCreated"
    ] = StatusPageSubscriberNotificationStatus.Success;

    await waitFor(() => {
      expect(
        within(card("Just posted.")).getByTestId("note-notification-status"),
      ).toHaveTextContent("Subscribers notified");
    });

    const settledAt: number = noteRequests().length;
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 300);
    });
    expect(noteRequests().length).toBe(settledAt);
  });

  test("a settled feed never polls", async () => {
    seedPublicNotes();
    await renderPublic();

    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 300);
    });

    expect(noteRequests()).toHaveLength(1);
  });
});

describe("event notes: the page header", () => {
  test("links to the other kind of note on the same event", async () => {
    await renderPublic();

    const switcher: HTMLElement = screen.getByTestId("notes-visibility-switch");
    expect(switcher.querySelector('[aria-current="page"]')).toHaveTextContent(
      "Public",
    );
    expect(within(switcher).getByText("Private").closest("a")).toHaveAttribute(
      "href",
      SIBLING_ROUTE,
    );
  });

  test("an event with only private notes shows no switch", async () => {
    await renderPrivate({ siblingRoute: undefined });

    expect(screen.queryByTestId("notes-visibility-switch")).toBeNull();
  });

  test("names the kind of note and who reads it", async () => {
    await renderPrivate({ eventNoun: "alert" });

    const header: HTMLElement = screen.getByTestId("notes-header");
    expect(within(header).getByText("Private notes")).toBeVisible();
    expect(
      within(header).getByText(/about this alert\. They are never shown/),
    ).toBeVisible();
  });

  test("a kind of note with words of its own says what its notes are for in place of the visibility's sentence", async () => {
    // A security case's: it has no status page or subscribers to promise anything about.
    await renderPrivate({
      eventNoun: "case",
      description:
        "Notes for the team working this case: what you found, what you decided and what comes next.",
    });

    const description: HTMLElement = screen.getByTestId("notes-description");

    expect(description).toHaveTextContent(
      "Notes for the team working this case: what you found, what you decided and what comes next.",
    );
    expect(description.textContent).not.toContain("status page");
    expect(description.textContent).not.toContain("subscribers");
    // Still the private notes, named and read as any are.
    expect(
      within(screen.getByTestId("notes-header")).getByText("Private notes"),
    ).toBeVisible();
  });
});

/*
 * Sending a note's 'posted' notification again. The incident's public notes
 * pass a `resend` setting: a note whose notification went out offers Resend,
 * a failed one Retry, and both ask first, naming who the note would reach
 * now. The episode and scheduled maintenance notes pass none and keep Retry
 * only, straight from the details dialog. A note posted without notifying
 * subscribers offers neither: it would sit in Pending forever.
 */
/*
 * A PRIVATE INCIDENT OR EPISODE TAKES NO PUBLIC NOTES.
 *
 * A public note is shown on the status pages its event is shown on and can
 * be sent to their subscribers; a private incident or episode is on no
 * status page and is told to no subscriber
 * (Common/Types/StatusPage/PrivateRecordPublicNotes). Its Public Notes page
 * used to offer the composer - "Post an update to your status page" - and
 * the note reached nobody it was written for. Now the page says why there
 * are no new public notes where the composer was, with the way to the
 * private notes, and keeps the public notes the event already had: read,
 * edited and deleted as before, but with nothing offered that tells
 * subscribers.
 */
describe("event notes: a private incident or episode", () => {
  const INCIDENT_REFUSAL: string =
    "This incident is private, so public notes cannot be added to it. Use a private note.";
  const INCIDENT_DESCRIPTION: string =
    "Customer-facing updates about this incident. While it is private, no status page shows them.";
  const EPISODE_REFUSAL: string =
    "This episode is private, so public notes cannot be added to it. Use a private note.";
  const EPISODE_DESCRIPTION: string =
    "Customer-facing updates about this episode. While it is private, no status page shows them.";

  test("says why, where the composer was, in the server's own words", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true });

    const message: HTMLElement = screen.getByTestId(
      "note-composer-private-event",
    );

    expect(message).toHaveTextContent(INCIDENT_REFUSAL);
    expect(INCIDENT_REFUSAL).toBe(
      PrivateRecordPublicNotes.getRefusalMessage(PrivateRecordKind.Incident),
    );
    // No composer, folded or open, and no way to open one.
    expect(screen.queryByTestId("note-composer-prompt")).toBeNull();
    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(screen.queryByTestId("note-composer-locked")).toBeNull();
    expect(screen.queryByTestId("note-ai-button")).toBeNull();
  });

  test("offers the private notes instead, one click away, their composer open", async () => {
    await renderPublic({ isPrivateEvent: true });

    const link: HTMLElement = within(
      screen.getByTestId("note-composer-private-event"),
    ).getByRole("link", { name: "Add Private Note" });

    // The private notes page, opened to write one (?compose=1).
    expect(link).toHaveAttribute("href", `${SIBLING_ROUTE}?compose=1`);
  });

  /*
   * Only for a reader who may write a private note: on a private incident's
   * page, a member whose owning team may only view it (block 33) used to be
   * told "Use a private note." and sent to a private notes page whose
   * composer is locked. The page's private record scope decides.
   */
  describe("for a reader whose team that owns it may not write a private note either", () => {
    const REFUSAL_ALONE: string =
      "This incident is private, so public notes cannot be added to it.";

    function scopeHolding(permissions: Array<Permission>): PrivateRecordScope {
      return {
        tableName: "Incident",
        held: HeldPermissionsUtil.fromRows({
          rows: permissions.map((permission: Permission): UserPermission => {
            return {
              _type: "UserPermission",
              permission: permission,
              labelIds: [],
              isBlockPermission: false,
            };
          }),
          globalPermissions: [],
        }),
        reason:
          "This incident is private, so it is changed only with the permissions of the teams that own it, and Checkout SRE, your team that owns it, may not do this.",
      };
    }

    async function renderPublicIn(scope: PrivateRecordScope): Promise<void> {
      render(
        <PrivateRecordScopeContext.Provider value={scope}>
          <EventNotes<IncidentPublicNote>
            {...publicProps({
              isPrivateEvent: true,
              siblingModelType: IncidentInternalNote,
            })}
          />
        </PrivateRecordScopeContext.Provider>,
      );
      await waitFor(() => {
        expect(screen.queryByTestId("notes-loading")).toBeNull();
      });
    }

    beforeEach(() => {
      isMasterAdmin = false;
      // Another team of theirs may change every incident.
      currentPermissions = [Permission.ProjectMember];
    });

    test("says why, and points to no private note", async () => {
      await renderPublicIn(scopeHolding([Permission.Viewer]));

      const message: HTMLElement = screen.getByTestId(
        "note-composer-private-event",
      );

      expect(message).toHaveTextContent(REFUSAL_ALONE);
      expect(message.textContent).not.toContain("Use a private note");
      expect(within(message).queryByRole("link")).toBeNull();
    });

    test("once that team may write notes, points to them again", async () => {
      await renderPublicIn(scopeHolding([Permission.IncidentMember]));

      const message: HTMLElement = screen.getByTestId(
        "note-composer-private-event",
      );

      expect(message).toHaveTextContent(
        "This incident is private, so public notes cannot be added to it. Use a private note.",
      );
      expect(
        within(message).getByRole("link", { name: "Add Private Note" }),
      ).toHaveAttribute("href", `${SIBLING_ROUTE}?compose=1`);
    });
  });

  test("the header says what its notes are, and that no status page shows them while it is private", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true });

    const description: HTMLElement = screen.getByTestId("notes-description");

    expect(description).toHaveTextContent(INCIDENT_DESCRIPTION);
    expect(description.textContent).not.toContain("appear on your status page");
    // Said once on the page, by the lock, not again by the header.
    expect(description.textContent).not.toContain("This incident is private");
    // Still the Public notes page, with the switch to the private ones.
    expect(screen.getByRole("heading", { name: /Public notes/ })).toBeVisible();
    expect(screen.getByTestId("notes-visibility-switch")).toBeInTheDocument();
  });

  test("an episode says so in its own words", async () => {
    await renderPublic({
      isPrivateEvent: true,
      eventNoun: "episode",
    });

    expect(screen.getByTestId("note-composer-private-event")).toHaveTextContent(
      EPISODE_REFUSAL,
    );
    expect(screen.getByTestId("notes-description")).toHaveTextContent(
      EPISODE_DESCRIPTION,
    );
    expect(EPISODE_REFUSAL).toBe(
      PrivateRecordPublicNotes.getRefusalMessage(
        PrivateRecordKind.IncidentEpisode,
      ),
    );
  });

  test("keeps the public notes it already had, read as always", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true });

    // The same request as any public feed: this incident's public notes.
    const request: ListRequest = noteRequests()[0]!;
    expect(request.modelType).toBe(IncidentPublicNote);
    expect(String(request.query["incidentId"])).toBe(INCIDENT_ID.toString());

    expect(cards()).toHaveLength(3);
    expect(card("Monitoring.")).toBeVisible();
    expect(card("Identified.")).toBeVisible();
    expect(screen.getByTestId("notes-feed")).toBeInTheDocument();
  });

  test("with no public notes, draws no empty feed and no 'Post the first update'", async () => {
    await renderPublic({ isPrivateEvent: true });

    expect(noteRequests()).toHaveLength(1);
    expect(screen.queryByTestId("notes-feed")).toBeNull();
    expect(screen.queryByTestId("notes-empty")).toBeNull();
    expect(screen.queryByTestId("notes-empty-cta")).toBeNull();
    expect(screen.queryByText("Post the first update")).toBeNull();
    expect(screen.getByTestId("note-composer-private-event")).toBeVisible();
  });

  test("never posts a public note", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true });

    // Nothing on the page opens a composer to post with.
    fireEvent.click(screen.getByTestId("note-composer-private-event"));

    expect(screen.queryByTestId("note-composer")).toBeNull();
    expect(screen.queryByTestId("note-submit")).toBeNull();
    expect(createMock).not.toHaveBeenCalled();
  });

  test("its notes are edited without asking to notify subscribers, whom it never reaches", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true });

    const noteCard: HTMLElement = card("Monitoring.");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Edit note" }));
    const composer: HTMLElement =
      await within(noteCard).findByTestId("note-edit-composer");

    expect(within(composer).queryByTestId("note-notify-checkbox")).toBeNull();
    expect(
      within(composer).queryByText("Notify subscribers about this update"),
    ).toBeNull();

    type(
      within(composer).getByLabelText("Note text") as HTMLTextAreaElement,
      "Monitoring. Fixed for good.",
    );
    await act(async () => {
      fireEvent.click(within(composer).getByTestId("note-submit"));
    });

    expect(updateMock).toHaveBeenCalledTimes(1);
    const request: { miscDataProps: Record<string, unknown> } = updateMock.mock
      .calls[0]![0] as { miscDataProps: Record<string, unknown> };
    // No update notification is asked for.
    expect(request.miscDataProps).toEqual({});
  });

  test("a note being edited says no status page shows it, not 'Visible on your status page'", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true });

    const noteCard: HTMLElement = card("Monitoring.");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Edit note" }));
    const composer: HTMLElement =
      await within(noteCard).findByTestId("note-edit-composer");
    const audience: HTMLElement = within(composer).getByTestId("note-audience");

    // Still a public note - it shows again once the incident is public.
    expect(audience).toHaveTextContent(
      "Public·Not shown while this incident is private",
    );
    expect(audience.textContent).not.toContain("status page");
  });

  test("an episode's note being edited names the episode", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true, eventNoun: "episode" });

    const noteCard: HTMLElement = card("Monitoring.");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Edit note" }));
    const composer: HTMLElement =
      await within(noteCard).findByTestId("note-edit-composer");

    expect(within(composer).getByTestId("note-audience")).toHaveTextContent(
      "Public·Not shown while this episode is private",
    );
  });

  test("its notes can still be deleted, and deleting one does not claim to take it off a status page", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: true });

    const noteCard: HTMLElement = card("Monitoring.");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Delete note" }),
    );

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Delete this public note?",
    });
    expect(
      within(dialog).getByText(
        "The note will be permanently deleted. This cannot be undone.",
      ),
    ).toBeVisible();
    expect(dialog.textContent).not.toContain("status page");

    await act(async () => {
      fireEvent.click(within(dialog).getByText("Delete note"));
    });

    expect(deleteMock).toHaveBeenCalledTimes(1);
    const request: { modelType: unknown; id: ObjectID } = deleteMock.mock
      .calls[0]![0] as { modelType: unknown; id: ObjectID };
    expect(request.modelType).toBe(IncidentPublicNote);
    expect(request.id.toString()).toBe(noteId(1));
  });

  test("a failed notification is not offered again: nothing it sends would reach anyone", async () => {
    seedPublicNotes();
    await renderPublic({
      isPrivateEvent: true,
      subscriberNotifications: {
        isNotifyingByDefault: true,
        quietDescription: QUIET_DESCRIPTION,
        resend: {},
      },
    });

    fireEvent.click(
      within(card("Identified.")).getByTestId("note-notification-status"),
    );
    const details: HTMLElement = screen.getByRole("dialog", {
      name: "Subscriber notification",
    });

    expect(
      within(details).queryByText(
        SubscriberNotificationResendCopy.retryNoteNotificationButton,
      ),
    ).toBeNull();
    expect(
      within(details).queryByText(
        SubscriberNotificationResendCopy.resendNoteNotificationButton,
      ),
    ).toBeNull();
  });

  test("an incident that is not private keeps its composer and its status page wording", async () => {
    await renderPublic({ isPrivateEvent: false });

    expect(screen.getByTestId("note-composer-prompt")).toBeInTheDocument();
    expect(screen.queryByTestId("note-composer-private-event")).toBeNull();
    expect(screen.getByTestId("notes-description")).toHaveTextContent(
      "They appear on your status page",
    );
    expect(screen.getByTestId("notes-empty-cta")).toHaveTextContent(
      "Post the first update",
    );
  });

  test("an incident that is not private keeps 'Visible on your status page' while a note is edited, and 'removed from your status page' on delete", async () => {
    seedPublicNotes();
    await renderPublic({ isPrivateEvent: false });

    const noteCard: HTMLElement = card("Monitoring.");
    const menu: HTMLElement = await openActions(noteCard);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Edit note" }));
    const composer: HTMLElement =
      await within(noteCard).findByTestId("note-edit-composer");

    expect(within(composer).getByTestId("note-audience")).toHaveTextContent(
      "Public·Visible on your status page",
    );

    fireEvent.click(within(composer).getByText("Cancel"));
    const deleteMenu: HTMLElement = await openActions(card("Identified."));
    fireEvent.click(
      within(deleteMenu).getByRole("menuitem", {
        name: "Delete note",
      }),
    );

    expect(
      within(
        screen.getByRole("dialog", { name: "Delete this public note?" }),
      ).getByText(/removed from your status page/),
    ).toBeVisible();
  });

  test("a private event's private notes are written as always", async () => {
    await renderPrivate({ isPrivateEvent: true });

    // The flag is a public note kind's: a private feed ignores it.
    expect(screen.getByTestId("note-composer-prompt")).toBeInTheDocument();
    expect(screen.queryByTestId("note-composer-private-event")).toBeNull();
  });
});

describe("event notes: sending a note's notification again", () => {
  const RESEND_AUDIENCE: ReactElement = (
    <div data-testid="resend-audience">
      Will notify: Site 03 (up to 41 email), Site 07 (up to 18 email)
    </div>
  );

  function withResend(): Partial<EventNotesProps<IncidentPublicNote>> {
    return {
      subscriberNotifications: {
        isNotifyingByDefault: true,
        quietDescription: QUIET_DESCRIPTION,
        resend: { audience: RESEND_AUDIENCE },
      },
    };
  }

  function openPostedStatus(text: string): HTMLElement {
    fireEvent.click(within(card(text)).getByTestId("note-notification-status"));

    return screen.getByRole("dialog", { name: "Subscriber notification" });
  }

  function seedQuietNote(): void {
    tableOf(IncidentPublicNote).push({
      _id: noteId(40),
      incidentId: INCIDENT_ID,
      note: "Posted quietly.",
      createdAt: ago(2 * MINUTE),
      postedAt: ago(2 * MINUTE),
      createdByUser: MAYA,
      shouldStatusPageSubscribersBeNotifiedOnNoteCreated: false,
      subscriberNotificationStatusOnNoteCreated:
        StatusPageSubscriberNotificationStatus.Skipped,
      subscriberNotificationStatusMessage:
        "Notifications skipped as subscribers are not to be notified for this incident note.",
    });
  }

  test("a note whose notification went out offers Resend, which asks first and names who it reaches", async () => {
    seedPublicNotes();
    await renderPublic(withResend());

    const details: HTMLElement = openPostedStatus("Monitoring.");

    fireEvent.click(
      within(details).getByText(
        SubscriberNotificationResendCopy.resendNoteNotificationButton,
      ),
    );

    // Nothing is sent from the details: the confirmation asks first.
    expect(updateByIdMock).not.toHaveBeenCalled();

    const confirm: HTMLElement = screen.getByRole("dialog", {
      name: SubscriberNotificationResendCopy.resendConfirmTitle,
    });

    expect(
      within(confirm).getByTestId("note-notification-resend-description"),
    ).toHaveTextContent(SubscriberNotificationResendCopy.noteResendDescription);
    expect(within(confirm).getByTestId("resend-audience")).toHaveTextContent(
      "Will notify: Site 03 (up to 41 email), Site 07 (up to 18 email)",
    );

    await act(async () => {
      fireEvent.click(
        within(confirm).getByText(
          SubscriberNotificationResendCopy.resendButton,
        ),
      );
    });

    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    expect(updateByIdMock).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: IncidentPublicNote,
        data: {
          subscriberNotificationStatusOnNoteCreated:
            StatusPageSubscriberNotificationStatus.Pending,
          subscriberNotificationStatusMessage: null,
        },
      }),
    );
    expect(
      (updateByIdMock.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
    ).toBe(noteId(1));

    await waitFor(() => {
      expect(
        within(card("Monitoring.")).getByTestId("note-notification-status"),
      ).toHaveTextContent("Notifying subscribers soon");
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("a failed note whose message doesn't say whom Retry reaches goes to every page again", async () => {
    seedPublicNotes();
    await renderPublic(withResend());

    const details: HTMLElement = openPostedStatus("Identified.");

    expect(within(details).getByText("The SMTP relay refused.")).toBeVisible();
    expect(
      within(details).queryByText(
        SubscriberNotificationResendCopy.resendNoteNotificationButton,
      ),
    ).toBeNull();

    fireEvent.click(
      within(details).getByText(
        SubscriberNotificationResendCopy.retryNoteNotificationButton,
      ),
    );

    const confirm: HTMLElement = screen.getByRole("dialog", {
      name: SubscriberNotificationResendCopy.retryConfirmTitle,
    });

    expect(
      within(confirm).getByTestId("note-notification-resend-description"),
    ).toHaveTextContent(SubscriberNotificationResendCopy.noteResendDescription);
    expect(
      within(confirm).queryByTestId("note-notification-retry-to-everybody"),
    ).toBeNull();
    expect(within(confirm).getByTestId("resend-audience")).toBeVisible();

    await act(async () => {
      fireEvent.click(
        within(confirm).getByText(SubscriberNotificationResendCopy.retryButton),
      );
    });

    expect(
      (updateByIdMock.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
    ).toBe(noteId(2));
  });

  test.each([false, true])(
    "Retry goes on with those who were not sent the note, or to everybody again: %s",
    async (isToEverybody: boolean) => {
      seedPublicNotes();
      tableOf(IncidentPublicNote).find((note: Row) => {
        return note["_id"] === noteId(2);
      })!["subscriberNotificationStatusMessage"] =
        `The SMTP relay refused. ${SubscriberNotificationResend.retryGoesOnMessage}`;
      await renderPublic(withResend());

      const details: HTMLElement = openPostedStatus("Identified.");
      // It is asked where the choice is confirmed.
      expect(
        within(details).queryByTestId("note-notification-retry-to-everybody"),
      ).toBeNull();

      fireEvent.click(
        within(details).getByText(
          SubscriberNotificationResendCopy.retryNoteNotificationButton,
        ),
      );

      const confirm: HTMLElement = screen.getByRole("dialog", {
        name: SubscriberNotificationResendCopy.retryConfirmTitle,
      });
      const description: HTMLElement = within(confirm).getByTestId(
        "note-notification-resend-description",
      );
      expect(description).toHaveTextContent(
        SubscriberNotificationResendCopy.noteRetryDescription,
      );

      if (isToEverybody) {
        fireEvent.click(
          within(confirm).getByTestId("note-notification-retry-to-everybody"),
        );
        expect(description).toHaveTextContent(
          SubscriberNotificationResendCopy.noteResendDescription,
        );
      }

      await act(async () => {
        fireEvent.click(
          within(confirm).getByText(
            SubscriberNotificationResendCopy.retryButton,
          ),
        );
      });

      expect(
        (updateByIdMock.mock.calls[0]![0] as { miscDataProps?: JSONObject })
          .miscDataProps,
      ).toEqual(
        isToEverybody
          ? { sendNotificationToAllSubscribersAgain: true }
          : undefined,
      );
    },
  );

  test("Cancel sends nothing", async () => {
    seedPublicNotes();
    await renderPublic(withResend());

    fireEvent.click(
      within(openPostedStatus("Monitoring.")).getByText(
        SubscriberNotificationResendCopy.resendNoteNotificationButton,
      ),
    );
    fireEvent.click(
      within(
        screen.getByRole("dialog", {
          name: SubscriberNotificationResendCopy.resendConfirmTitle,
        }),
      ).getByText(SubscriberNotificationResendCopy.cancelButton),
    );

    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("a refused resend keeps the confirmation open with the server's reason", async () => {
    seedPublicNotes();
    await renderPublic(withResend());
    updateByIdMock.mockRejectedValueOnce(
      new Error(
        "This notification is being sent right now. Wait until it has finished, then send it again.",
      ),
    );

    fireEvent.click(
      within(openPostedStatus("Monitoring.")).getByText(
        SubscriberNotificationResendCopy.resendNoteNotificationButton,
      ),
    );

    const confirm: HTMLElement = screen.getByRole("dialog", {
      name: SubscriberNotificationResendCopy.resendConfirmTitle,
    });

    await act(async () => {
      fireEvent.click(
        within(confirm).getByText(
          SubscriberNotificationResendCopy.resendButton,
        ),
      );
    });

    expect(within(confirm).getByRole("alert")).toHaveTextContent(
      "This notification is being sent right now.",
    );
  });

  test("a note posted without notifying subscribers offers neither", async () => {
    seedQuietNote();
    await renderPublic(withResend());

    const details: HTMLElement = openPostedStatus("Posted quietly.");

    expect(
      within(details).getByText(/not to be notified for this incident note/),
    ).toBeVisible();
    expect(
      within(details).queryByText(
        SubscriberNotificationResendCopy.resendNoteNotificationButton,
      ),
    ).toBeNull();
    expect(
      within(details).queryByText(
        SubscriberNotificationResendCopy.retryNoteNotificationButton,
      ),
    ).toBeNull();
  });

  test.each([
    StatusPageSubscriberNotificationStatus.Pending,
    StatusPageSubscriberNotificationStatus.InProgress,
  ])(
    "a note whose notification is %s offers neither",
    async (status: StatusPageSubscriberNotificationStatus) => {
      tableOf(IncidentPublicNote).push({
        _id: noteId(41),
        incidentId: INCIDENT_ID,
        note: "On its way.",
        createdAt: ago(MINUTE),
        postedAt: ago(MINUTE),
        createdByUser: MAYA,
        subscriberNotificationStatusOnNoteCreated: status,
      });
      await renderPublic(withResend());

      // No detail and nothing to offer: a plain pill, not a button.
      expect(
        within(card("On its way.")).getByTestId("note-notification-status")
          .tagName,
      ).toBe("SPAN");
    },
  );

  test("an update notification that went out is not offered again", async () => {
    tableOf(IncidentPublicNote).push({
      _id: noteId(42),
      incidentId: INCIDENT_ID,
      note: "Edited and announced.",
      createdAt: ago(MINUTE),
      postedAt: ago(MINUTE),
      createdByUser: MAYA,
      subscriberNotificationStatusOnNoteCreated:
        StatusPageSubscriberNotificationStatus.Success,
      subscriberNotificationStatusOnNoteUpdated:
        StatusPageSubscriberNotificationStatus.Success,
      subscriberNotificationStatusMessageOnNoteUpdated:
        "Update notifications sent successfully to all subscribers.",
    });
    await renderPublic(withResend());

    fireEvent.click(
      within(card("Edited and announced.")).getByTestId(
        "note-update-notification-status",
      ),
    );

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Update notification",
    });

    expect(
      within(dialog).queryByText(
        SubscriberNotificationResendCopy.resendNoteNotificationButton,
      ),
    ).toBeNull();
  });

  describe("without the resend setting (the episode and scheduled maintenance notes)", () => {
    test("a note whose notification went out offers nothing", async () => {
      seedPublicNotes();
      await renderPublic();

      expect(
        within(card("Monitoring.")).getByTestId("note-notification-status")
          .tagName,
      ).toBe("SPAN");
    });

    test("a failed one retries straight from the details, with no confirmation", async () => {
      seedPublicNotes();
      await renderPublic();

      const details: HTMLElement = openPostedStatus("Identified.");

      await act(async () => {
        fireEvent.click(
          within(details).getByText(
            SubscriberNotificationResendCopy.retryNoteNotificationButton,
          ),
        );
      });

      expect(updateByIdMock).toHaveBeenCalledTimes(1);
      expect(
        screen.queryByRole("dialog", {
          name: SubscriberNotificationResendCopy.retryConfirmTitle,
        }),
      ).toBeNull();
    });

    test("a scheduled maintenance note keeps Retry only, for its own roles", async () => {
      isMasterAdmin = false;
      currentPermissions = [Permission.ScheduledMaintenanceMember];

      const EVENT_ID: ObjectID = new ObjectID(
        "30000000-0000-4000-8000-000000000001",
      );

      tableOf(ScheduledMaintenancePublicNote).push(
        {
          _id: noteId(50),
          scheduledMaintenanceId: EVENT_ID,
          note: "Maintenance started.",
          createdAt: ago(10 * MINUTE),
          postedAt: ago(10 * MINUTE),
          createdByUser: MAYA,
          subscriberNotificationStatusOnNoteCreated:
            StatusPageSubscriberNotificationStatus.Success,
        },
        {
          _id: noteId(51),
          scheduledMaintenanceId: EVENT_ID,
          note: "Maintenance extended.",
          createdAt: ago(5 * MINUTE),
          postedAt: ago(5 * MINUTE),
          createdByUser: MAYA,
          subscriberNotificationStatusOnNoteCreated:
            StatusPageSubscriberNotificationStatus.Failed,
          subscriberNotificationStatusMessage: "Relay refused.",
        },
      );

      render(
        <EventNotes<ScheduledMaintenancePublicNote>
          modelType={ScheduledMaintenancePublicNote}
          visibility="public"
          eventNoun="maintenance event"
          parentIdField="scheduledMaintenanceId"
          parentId={EVENT_ID}
          currentProject={buildProject()}
          subscriberNotifications={{
            isNotifyingByDefault: true,
            quietDescription: QUIET_DESCRIPTION,
          }}
        />,
      );
      await waitFor(() => {
        expect(screen.queryByTestId("notes-loading")).toBeNull();
      });

      expect(
        within(card("Maintenance started.")).getByTestId(
          "note-notification-status",
        ).tagName,
      ).toBe("SPAN");

      const details: HTMLElement = openPostedStatus("Maintenance extended.");

      await act(async () => {
        fireEvent.click(
          within(details).getByText(
            SubscriberNotificationResendCopy.retryNoteNotificationButton,
          ),
        );
      });

      expect(updateByIdMock).toHaveBeenCalledWith(
        expect.objectContaining({
          modelType: ScheduledMaintenancePublicNote,
          data: {
            subscriberNotificationStatusOnNoteCreated:
              StatusPageSubscriberNotificationStatus.Pending,
            subscriberNotificationStatusMessage: null,
          },
        }),
      );
    });
  });

  describe("who is offered it", () => {
    test("a project member is offered Resend", async () => {
      isMasterAdmin = false;
      currentPermissions = [Permission.ProjectMember];
      seedPublicNotes();
      await renderPublic(withResend());

      expect(
        within(openPostedStatus("Monitoring.")).getByText(
          SubscriberNotificationResendCopy.resendNoteNotificationButton,
        ),
      ).toBeInTheDocument();
    });

    test("a viewer is offered neither Resend nor Retry", async () => {
      isMasterAdmin = false;
      currentPermissions = [Permission.Viewer];
      seedPublicNotes();
      await renderPublic(withResend());

      expect(
        within(card("Monitoring.")).getByTestId("note-notification-status")
          .tagName,
      ).toBe("SPAN");
      expect(
        within(openPostedStatus("Identified.")).queryByText(
          SubscriberNotificationResendCopy.retryNoteNotificationButton,
        ),
      ).toBeNull();
    });

    /*
     * Telling subscribers about an edit tells them what the note says now,
     * and an editor can change the text first: it takes the permission to
     * post a notifying note, like sending the posted notification again.
     */
    test("an editor who could not post a note is offered neither the posted notification nor an edit's", async () => {
      isMasterAdmin = false;
      currentPermissions = [
        Permission.EditIncidentPublicNote,
        Permission.ReadIncidentPublicNote,
      ];
      seedPublicNotes();
      await renderPublic(withResend());

      expect(
        within(card("Monitoring.")).getByTestId("note-notification-status")
          .tagName,
      ).toBe("SPAN");
      expect(
        within(openPostedStatus("Identified.")).queryByText(
          SubscriberNotificationResendCopy.retryNoteNotificationButton,
        ),
      ).toBeNull();

      fireEvent.click(within(screen.getByRole("dialog")).getByText("Close"));

      fireEvent.click(
        within(card("Investigating reports")).getByTestId(
          "note-update-notification-status",
        ),
      );

      expect(
        within(
          screen.getByRole("dialog", { name: "Update notification" }),
        ).queryByText(
          SubscriberNotificationResendCopy.retryNoteNotificationButton,
        ),
      ).toBeNull();
    });

    test("that editor may still edit a note, without the checkbox to notify subscribers", async () => {
      isMasterAdmin = false;
      currentPermissions = [
        Permission.EditIncidentPublicNote,
        Permission.ReadIncidentPublicNote,
      ];
      seedPublicNotes();
      await renderPublic(withResend());

      const noteCard: HTMLElement = card("Monitoring.");
      const menu: HTMLElement = await openActions(noteCard);
      fireEvent.click(
        within(menu).getByRole("menuitem", { name: "Edit note" }),
      );
      const composer: HTMLElement =
        await within(noteCard).findByTestId("note-edit-composer");

      expect(within(composer).queryByTestId("note-notify-checkbox")).toBeNull();
      expect(
        within(composer).queryByText("Notify subscribers about this update"),
      ).toBeNull();

      type(
        within(composer).getByLabelText("Note text") as HTMLTextAreaElement,
        "Monitoring. A fix is live everywhere.",
      );
      await act(async () => {
        fireEvent.click(within(composer).getByTestId("note-submit"));
      });

      expect(updateMock).toHaveBeenCalledTimes(1);
      expect(
        (updateMock.mock.calls[0]![0] as { miscDataProps?: JSONObject })
          .miscDataProps,
      ).toEqual({});
    });

    test("a role that may post and edit notes may retry an edit's notification", async () => {
      isMasterAdmin = false;
      currentPermissions = [
        Permission.CreateIncidentPublicNote,
        Permission.EditIncidentPublicNote,
        Permission.ReadIncidentPublicNote,
      ];
      seedPublicNotes();
      await renderPublic(withResend());

      fireEvent.click(
        within(card("Investigating reports")).getByTestId(
          "note-update-notification-status",
        ),
      );

      expect(
        within(
          screen.getByRole("dialog", { name: "Update notification" }),
        ).getByText(
          SubscriberNotificationResendCopy.retryNoteNotificationButton,
        ),
      ).toBeInTheDocument();
    });

    test("a role that may post and edit notes is offered it", async () => {
      isMasterAdmin = false;
      currentPermissions = [
        Permission.CreateIncidentPublicNote,
        Permission.EditIncidentPublicNote,
        Permission.ReadIncidentPublicNote,
      ];
      seedPublicNotes();
      await renderPublic(withResend());

      expect(
        within(openPostedStatus("Monitoring.")).getByText(
          SubscriberNotificationResendCopy.resendNoteNotificationButton,
        ),
      ).toBeInTheDocument();
    });
  });
});

/*
 * WHAT THE COMPOSER PROMISES OF A STATUS PAGE (#9735).
 *
 * It said "Visible on your status page" beside "Public", and "Subscribers
 * will be notified about this update as soon as you post it." under the
 * ticked box, of every incident, episode and maintenance event - also of
 * one no status page shows, and of one whose pages send their subscribers
 * nothing. It now asks the server (POST /<event>/public-note-reach, once
 * for the page) and says what is true: that a page shows the note, or why
 * not and where it shows later; that subscribers are told, or why not - and
 * while it does not know, it promises nothing.
 */
describe("event notes: what the composer promises of a status page", () => {
  interface EventCase {
    noun: string;
    modelType: { new (): BaseModel };
    parentIdField: string;
    apiPath: string;
  }

  const EVENTS: Array<EventCase> = [
    {
      noun: "incident",
      modelType: IncidentPublicNote,
      parentIdField: "incidentId",
      apiPath: "/incident",
    },
    {
      noun: "episode",
      modelType: IncidentEpisodePublicNote,
      parentIdField: "incidentEpisodeId",
      apiPath: "/incident-episode",
    },
    {
      noun: "maintenance event",
      modelType: ScheduledMaintenancePublicNote,
      parentIdField: "scheduledMaintenanceId",
      apiPath: "/scheduled-maintenance",
    },
  ];

  // The reasons each event's note job can find, and none.
  const CASES: Array<[string, PublicNoteNothingSentReason | null]> = [
    ["shown and notifies", null],
    [
      "shown, every page switched off",
      PublicNoteNothingSentReason.NotificationsOff,
    ],
    ["not shown: no status page", PublicNoteNothingSentReason.NoStatusPages],
    ["no monitors", PublicNoteNothingSentReason.NoMonitors],
    ["hidden", PublicNoteNothingSentReason.HiddenFromStatusPages],
    ["not published yet", PublicNoteNothingSentReason.NotPublishedYet],
  ];

  const NOTIFIES_SENTENCE: string =
    "Subscribers will be notified about this update as soon as you post it.";
  const SHOWN_WITHOUT_NOTIFYING: string =
    "The update will appear on your status page without notifying subscribers.";

  async function renderEvent(
    event: EventCase,
    overrides: Partial<EventNotesProps<IncidentPublicNote>> = {},
  ): Promise<RenderResult> {
    return renderPublic({
      modelType: event.modelType as unknown as { new (): IncidentPublicNote },
      eventNoun: event.noun,
      parentIdField: event.parentIdField,
      statusPageReach: { apiPath: event.apiPath },
      ...overrides,
    });
  }

  function audienceText(): string {
    return screen.getByTestId("note-audience").textContent || "";
  }

  // The sentences under the notify box, a line each; none when there is no line.
  function notifyLines(): Array<string> {
    const description: HTMLElement | null = screen.queryByTestId(
      "note-notify-description",
    );

    if (!description) {
      return [];
    }

    return Array.from(description.querySelectorAll("p")).map(
      (line: HTMLParagraphElement): string => {
        return line.textContent || "";
      },
    );
  }

  function untick(): void {
    fireEvent.click(screen.getByTestId("note-notify-checkbox"));
  }

  describe.each(EVENTS)("on a $noun's public notes", (event: EventCase) => {
    const copy: PublicNoteReachEventCopy = getPublicNoteReachCopy(event.noun);

    test("asks once, for this event, through its own API, with the project", async () => {
      await renderEvent(event);
      await openComposer();

      await waitFor(() => {
        expect(audienceText()).toBe("Public·Visible on your status page");
      });

      expect(reachAsks).toHaveLength(1);
      expect(reachAsks[0]!.route).toBe(`${event.apiPath}/public-note-reach`);
      expect(reachAsks[0]!.eventId).toBe(INCIDENT_ID.toString());
    });

    test.each(CASES)(
      "%s: the badge and the box say what is true",
      async (_name: string, reason: PublicNoteNothingSentReason | null) => {
        reachAnswer = { nothingSentReason: reason };
        await renderEvent(event);
        await openComposer();

        const isShown: boolean =
          reason === null ||
          reason === PublicNoteNothingSentReason.NotificationsOff;
        const notShown: Array<string> = reason
          ? [copy.nothingSent[reason], copy.shownLater]
          : [];

        await waitFor(() => {
          expect(audienceText()).toBe(
            isShown
              ? "Public·Visible on your status page"
              : `Public·${copy.notShownHint}`,
          );
        });

        // Ticked, as a note starts on an event that notified when it began.
        expect(screen.getByTestId("note-notify-checkbox")).toBeChecked();
        expect(notifyLines()).toEqual(
          reason === null
            ? [NOTIFIES_SENTENCE]
            : isShown
              ? [copy.nothingSent[reason]]
              : notShown,
        );

        untick();

        expect(notifyLines()).toEqual(
          isShown ? [SHOWN_WITHOUT_NOTIFYING] : notShown,
        );

        // Never a status page or a subscriber the note will not reach.
        if (!isShown) {
          expect(screen.getByTestId("note-composer")).not.toHaveTextContent(
            "Visible on your status page",
          );
          expect(screen.getByTestId("note-composer")).not.toHaveTextContent(
            "appear on your status page",
          );
        }

        if (reason !== null) {
          fireEvent.click(screen.getByTestId("note-notify-checkbox"));
          expect(screen.getByTestId("note-composer")).not.toHaveTextContent(
            "Subscribers will be notified",
          );
        }
      },
    );

    test("the closed composer's chip says it on hover, once it is known", async () => {
      reachAnswer = {
        nothingSentReason: PublicNoteNothingSentReason.NoStatusPages,
      };
      await renderEvent(event);

      const chip: HTMLElement = within(
        screen.getByTestId("note-composer-prompt"),
      ).getByTestId("note-audience-chip");

      await waitFor(() => {
        expect(chip.textContent).toBe(`Public${copy.notShownHint}`);
      });

      fireEvent.mouseEnter(chip);
      expect(await screen.findByRole("tooltip")).toHaveTextContent(
        copy.notShownHint,
      );
    });
  });

  describe("while the answer is not known", () => {
    test("'Public' stands alone, and the ticked box promises nothing", async () => {
      reachAnswer = "never";
      await renderPublic();
      await openComposer();

      expect(audienceText()).toBe("Public");
      expect(
        within(screen.getByTestId("note-audience")).queryByTestId(
          "note-audience-hint",
        ),
      ).toBeNull();
      expect(screen.getByTestId("note-notify-checkbox")).toBeChecked();
      expect(screen.queryByTestId("note-notify-description")).toBeNull();

      untick();

      expect(screen.queryByTestId("note-notify-description")).toBeNull();
      expect(screen.getByTestId("note-composer")).not.toHaveTextContent(
        /on your status page|No status page shows|Subscribers will be notified/,
      );
    });

    test("the closed composer's chip says 'Public' with no tooltip to promise a page", async () => {
      reachAnswer = "never";
      await renderPublic();

      const chip: HTMLElement = within(
        screen.getByTestId("note-composer-prompt"),
      ).getByTestId("note-audience-chip");

      expect(chip.textContent).toBe("Public");
      expect(chip.querySelector(".sr-only")).toBeNull();

      fireEvent.mouseEnter(chip);
      expect(screen.queryByRole("tooltip")).toBeNull();
    });

    test("why a box starts unticked is still said: that holds wherever the note shows", async () => {
      reachAnswer = "never";
      await renderPublic({
        subscriberNotifications: {
          isNotifyingByDefault: false,
          quietDescription: QUIET_DESCRIPTION,
        },
      });
      await openComposer();

      expect(screen.getByTestId("note-notify-checkbox")).not.toBeChecked();
      expect(notifyLines()).toEqual([QUIET_DESCRIPTION]);
    });

    test("an answer that failed says nothing either, and the note still posts", async () => {
      reachAnswer = new HTTPErrorResponse(500, { message: "Down." }, {});
      await renderPublic();
      await openComposer();

      await waitFor(() => {
        expect(reachAsks).toHaveLength(1);
      });

      expect(audienceText()).toBe("Public");
      expect(screen.queryByTestId("note-notify-description")).toBeNull();

      type(editor(), "Posted all the same.");
      await submitComposer();

      expect(createMock).toHaveBeenCalledTimes(1);
      expect(
        createdPayload()["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"],
      ).toBe(true);
    });

    test("a kind that does not say where to ask asks nothing, and promises nothing", async () => {
      await renderPublic({ statusPageReach: undefined });
      await openComposer();

      expect(reachAsks).toEqual([]);
      expect(audienceText()).toBe("Public");
      expect(screen.queryByTestId("note-notify-description")).toBeNull();
    });
  });

  describe("on an event no status page shows yet, quietly started", () => {
    test("says why not, ticked or not, in place of why the box starts unticked", async () => {
      reachAnswer = {
        nothingSentReason: PublicNoteNothingSentReason.NoStatusPages,
      };
      await renderPublic({
        subscriberNotifications: {
          isNotifyingByDefault: false,
          quietDescription: QUIET_DESCRIPTION,
        },
      });
      await openComposer();

      const expected: Array<string> = [
        "No status page shows this incident yet.",
        "Any status page that starts showing this incident shows this note too, without notifying its subscribers.",
      ];

      await waitFor(() => {
        expect(notifyLines()).toEqual(expected);
      });

      fireEvent.click(screen.getByTestId("note-notify-checkbox"));

      expect(notifyLines()).toEqual(expected);
    });
  });

  describe("who is asked", () => {
    test("the page asks once, whatever the composer does: opened, closed, a note posted", async () => {
      await renderPublic();
      await openComposer();
      type(editor(), "One update.");
      await submitComposer();
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await openComposer();

      expect(reachAsks).toHaveLength(1);
    });

    test("a private incident takes no public notes: nothing is asked", async () => {
      seedPublicNotes();
      await renderPublic({ isPrivateEvent: true });

      expect(reachAsks).toEqual([]);
    });

    test("a private note says nothing of status pages, and asks nothing", async () => {
      await renderPrivate({
        statusPageReach: { apiPath: "/incident" },
      } as never);
      await openComposer();

      expect(reachAsks).toEqual([]);
      expect(audienceText()).toBe(
        "Private·Only people who can see this incident can read this",
      );
    });

    test("a reader who may neither post nor edit a public note is asked nothing for", async () => {
      isMasterAdmin = false;
      currentPermissions = [Permission.ReadIncidentPublicNote];
      seedPublicNotes();
      await renderPublic();

      expect(reachAsks).toEqual([]);
    });

    test("a reader who may only edit a note is still told, for the note they edit", async () => {
      isMasterAdmin = false;
      currentPermissions = [
        Permission.ReadIncidentPublicNote,
        Permission.EditIncidentPublicNote,
      ];
      seedPublicNotes();
      await renderPublic();

      await waitFor(() => {
        expect(reachAsks).toHaveLength(1);
      });
    });
  });

  describe("a note being edited, and one being deleted", () => {
    async function startEditing(text: string): Promise<HTMLElement> {
      const noteCard: HTMLElement = card(text);
      const menu: HTMLElement = await openActions(noteCard);
      fireEvent.click(
        within(menu).getByRole("menuitem", { name: "Edit note" }),
      );
      return within(noteCard).findByTestId("note-edit-composer");
    }

    test("no page shows the incident: the edit says so, and who gets the edited note - nobody - and why", async () => {
      reachAnswer = {
        nothingSentReason: PublicNoteNothingSentReason.NoStatusPages,
      };
      seedPublicNotes();
      await renderPublic();

      const composer: HTMLElement = await startEditing("Monitoring.");

      await waitFor(() => {
        expect(within(composer).getByTestId("note-audience").textContent).toBe(
          "Public·No status page shows this incident yet",
        );
      });

      expect(
        within(composer).getByTestId("note-notify-description"),
      ).toHaveTextContent("Leave this unticked for small fixes such as typos.");

      fireEvent.click(within(composer).getByTestId("note-notify-checkbox"));

      expect(
        Array.from(
          within(composer)
            .getByTestId("note-notify-description")
            .querySelectorAll("p"),
        ).map((line: HTMLParagraphElement): string => {
          return line.textContent || "";
        }),
      ).toEqual([
        "No status page shows this incident yet.",
        "Any status page that starts showing this incident shows this note too, without notifying its subscribers.",
      ]);
      expect(composer).not.toHaveTextContent(
        "Subscribers will receive the edited note",
      );
    });

    test("every page that shows it is switched off: ticked, the edit says nobody gets it", async () => {
      reachAnswer = {
        nothingSentReason: PublicNoteNothingSentReason.NotificationsOff,
      };
      seedPublicNotes();
      await renderPublic();

      const composer: HTMLElement = await startEditing("Monitoring.");

      await waitFor(() => {
        expect(within(composer).getByTestId("note-audience").textContent).toBe(
          "Public·Visible on your status page",
        );
      });

      fireEvent.click(within(composer).getByTestId("note-notify-checkbox"));

      expect(
        within(composer).getByTestId("note-notify-description"),
      ).toHaveTextContent(
        "The status pages that show this incident do not send notifications to their subscribers.",
      );
    });

    test("a page shows it and notifies: the edit says the edited note goes out", async () => {
      seedPublicNotes();
      await renderPublic();

      const composer: HTMLElement = await startEditing("Monitoring.");
      fireEvent.click(within(composer).getByTestId("note-notify-checkbox"));

      await waitFor(() => {
        expect(
          within(composer).getByTestId("note-notify-description"),
        ).toHaveTextContent(
          "Subscribers will receive the edited note, marked as an update.",
        );
      });
    });

    test("no page shows it: deleting a note says it is deleted, not that it leaves a status page", async () => {
      reachAnswer = {
        nothingSentReason: PublicNoteNothingSentReason.HiddenFromStatusPages,
      };
      seedPublicNotes();
      await renderPublic();

      await waitFor(() => {
        expect(reachAsks).toHaveLength(1);
      });

      const noteCard: HTMLElement = card("Monitoring.");
      const menu: HTMLElement = await openActions(noteCard);
      fireEvent.click(
        within(menu).getByRole("menuitem", { name: "Delete note" }),
      );

      const dialog: HTMLElement = screen.getByRole("dialog", {
        name: "Delete this public note?",
      });

      expect(dialog).toHaveTextContent(
        "The note will be permanently deleted. This cannot be undone.",
      );
      expect(dialog).not.toHaveTextContent(/removed from your status page/);
    });
  });
});
