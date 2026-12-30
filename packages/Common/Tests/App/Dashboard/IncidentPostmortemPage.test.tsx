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
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import type { SpyInstance } from "jest-mock";
import { format } from "util";
import * as awarenessProtocol from "y-protocols/awareness";
import * as Y from "yjs";
import getJestMockFunction, { MockFunction } from "../../MockType";
import FakePostmortemDocumentServer from "../../Helpers/FakePostmortemDocumentServer";

/*
 * An incident's Postmortem page, rendered for real: the postmortem written
 * together - its live document in the real editor, its comments, versions,
 * facts and ⋯ - its Publishing card and that card's Edit dialog, Apply
 * Template's picker. The network is stubbed: the API, and the postmortem's
 * live document, which an in-memory server keeps as the real one does
 * (FakePostmortemDocumentServer). The AI dialog has its own tests: here it
 * hands the page a draft.
 *
 * What each part pins:
 *
 *   - The postmortem is written on the page, together (#12070): the live
 *     document shows what it says and what anyone else writes, as they
 *     write it; someone who may only read it reads it; a page the server
 *     refuses shows it as last saved.
 *   - An empty postmortem offers its standard sections, a template, an AI
 *     draft and the incident's timeline to start from; a written one asks
 *     before a template, a draft or a restored version replaces it, and
 *     keeps what it said as a version first.
 *   - The incident's timeline goes in as a table; the postmortem comes out
 *     as Markdown, to copy or download; its versions are listed, compared,
 *     restored and saved by name.
 *   - Apply Template is offered only when the project has a template.
 *   - The Publishing card: the Status Page asks Publish on Status Page
 *     first; Notify Subscribers and Published At follow, only while it is
 *     on, Published At starting at now.
 *   - Where the postmortem stands - its status, which moves from a pill -
 *     and who owns it (the incident's owners).
 */

const INCIDENT_ID: string = "22222222-2222-4222-8222-222222222222";
const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const ME_ID: string = "12121212-1212-4212-8212-121212121212";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const deleteItemMock: MockFunction = getJestMockFunction();
const openDocumentMock: MockFunction = getJestMockFunction();
const downloadFileMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
      // An owner, a comment or a version, as the page creates them.
      create: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      deleteItem: (...args: Array<unknown>): unknown => {
        return deleteItemMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

// The live document, through the in-memory server; no other realtime events.
jest.mock("../../../UI/Utils/Realtime", () => {
  return {
    __esModule: true,
    default: {
      isStarted: (): boolean => {
        return false;
      },
      listenToModelEvent: (): (() => void) => {
        return (): void => {};
      },
      openPostmortemDocument: (...args: Array<unknown>): unknown => {
        return openDocumentMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/DownloadFile", () => {
  return {
    __esModule: true,
    default: (...args: Array<unknown>): unknown => {
      return downloadFileMock(...args);
    },
    getExportFilename: (): string => {
      return "export";
    },
  };
});

let permissionsForTest: Array<string> = [];

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return permissionsForTest;
      },
      getProjectPermissions: (): {
        permissions: Array<Record<string, unknown>>;
      } => {
        return {
          permissions: permissionsForTest.map(
            (permission: string): Record<string, unknown> => {
              return {
                permission,
                labelIds: [],
                _type: "UserPermission",
              };
            },
          ),
        };
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: permissionsForTest };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "12121212-1212-4212-8212-121212121212";
          },
        };
      },
      getName: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "Morgan Lee";
          },
        };
      },
      getEmail: (): null => {
        return null;
      },
    },
  };
});

/*
 * The action items under the postmortem have their own suite
 * (PostmortemActionItems.test): here, that the page draws them with the
 * incident and the postmortem as it is written.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/ActionItems/PostmortemActionItems",
  () => {
    return {
      __esModule: true,
      default: (props: {
        incidentId: { toString: () => string };
        postmortemNote?: string | null | undefined;
      }): ReactElement => {
        return (
          <div
            data-testid="postmortem-action-items-stub"
            data-incident={props.incidentId.toString()}
            data-note={props.postmortemNote || ""}
          />
        );
      },
    };
  },
);

// The AI dialog has its own tests; here it hands the page what AI wrote.
jest.mock("../../../UI/Components/AI/GenerateFromAIModal", () => {
  return {
    __esModule: true,
    default: (props: {
      templates: Array<{ id: string; name: string }>;
      onSuccess: (content: string) => void;
      onClose: () => void;
    }): ReactElement => {
      return (
        <div data-testid="ai-modal">
          <ul>
            {props.templates.map((template: { id: string; name: string }) => {
              return (
                <li key={template.id} data-testid="ai-template">
                  {template.name}
                </li>
              );
            })}
          </ul>
          <button
            type="button"
            onClick={() => {
              props.onSuccess("## What AI wrote");
            }}
          >
            Use the AI draft
          </button>
        </div>
      );
    },
  };
});

import IncidentPostmortem from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Postmortem";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentInternalNote from "../../../Models/DatabaseModels/IncidentInternalNote";
import IncidentPostmortemComment from "../../../Models/DatabaseModels/IncidentPostmortemComment";
import IncidentPostmortemTemplate from "../../../Models/DatabaseModels/IncidentPostmortemTemplate";
import IncidentPostmortemStatus from "../../../Models/DatabaseModels/IncidentPostmortemStatus";
import IncidentPostmortemVersion from "../../../Models/DatabaseModels/IncidentPostmortemVersion";
import IncidentPublicNote from "../../../Models/DatabaseModels/IncidentPublicNote";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../../Models/DatabaseModels/IncidentOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Color from "../../../Types/Color";
import File from "../../../Models/DatabaseModels/File";
import Route from "../../../Types/API/Route";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import PostmortemVersionKind from "../../../Types/Incident/PostmortemVersionKind";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { PostmortemDocumentRefusal } from "../../../Types/Realtime/PostmortemDocumentMessages";
import StatusPageSubscriberNotificationStatus from "../../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import IncidentPostmortemPublication from "../../../Types/StatusPage/IncidentPostmortemPublication";
import ToastRegion from "../../../UI/Components/Toast/ToastRegion";
import Clipboard from "../../../UI/Utils/Clipboard";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";

const WAIT: { timeout: number } = { timeout: 20000 };

// The ids the owner rows below name their first person and team with.
const ALICE_USER_ID: string = "66666666-6666-4666-8666-666666666660";
const DATABASE_TEAM_ID: string = "88888888-8888-4888-8888-888888888880";
// Who else the Add owners list offers.
const BOB_USER_ID: string = "99999999-9999-4999-8999-999999999991";
const SRE_TEAM_ID: string = "99999999-9999-4999-8999-999999999992";

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route("/dashboard"),
  currentProject: null,
  hasPaymentMethod: false,
};

const OWNER: Array<string> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.ProjectOwner,
];

const VIEWER: Array<string> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.Viewer,
];

const POSTED_AT: Date = new Date("2026-09-01T10:00:00.000Z");

// The project's postmortem statuses, as a project starts with them.
const NOT_STARTED_ID: string = "44444444-4444-4444-8444-444444444441";
const DRAFT_ID: string = "44444444-4444-4444-8444-444444444442";
const COMPLETED_ID: string = "44444444-4444-4444-8444-444444444443";
const NOT_NEEDED_ID: string = "44444444-4444-4444-8444-444444444444";
const ARCHIVED_ID: string = "44444444-4444-4444-8444-444444444445";

function postmortemStatus(
  id: string,
  name: string,
  order: number,
  flags: Record<string, boolean> = {},
): IncidentPostmortemStatus {
  const status: IncidentPostmortemStatus = new IncidentPostmortemStatus();
  status._id = id;
  status.name = name;
  status.order = order;
  status.color = new Color("#6b7280");
  status.isNotStartedStatus = Boolean(flags["isNotStartedStatus"]);
  status.isDraftStatus = Boolean(flags["isDraftStatus"]);
  status.isCompletedStatus = Boolean(flags["isCompletedStatus"]);
  status.isArchived = Boolean(flags["isArchived"]);
  return status;
}

const STATUSES: Array<IncidentPostmortemStatus> = [
  postmortemStatus(NOT_STARTED_ID, "Not Started", 1, {
    isNotStartedStatus: true,
  }),
  postmortemStatus(DRAFT_ID, "Draft", 2, { isDraftStatus: true }),
  postmortemStatus(COMPLETED_ID, "Completed", 3, { isCompletedStatus: true }),
  postmortemStatus(NOT_NEEDED_ID, "Not Needed", 4),
  postmortemStatus(ARCHIVED_ID, "Old Process", 5, { isArchived: true }),
];

// The project's incident states: declared, acknowledged, resolved.
const IDENTIFIED_STATE_ID: string = "45454545-4545-4545-8545-454545454541";
const ACKNOWLEDGED_STATE_ID: string = "45454545-4545-4545-8545-454545454542";
const RESOLVED_STATE_ID: string = "45454545-4545-4545-8545-454545454543";

function incidentState(
  id: string,
  name: string,
  order: number,
  flags: Record<string, boolean> = {},
): IncidentState {
  const state: IncidentState = new IncidentState();
  state._id = id;
  state.name = name;
  state.order = order;
  state.color = new Color("#6b7280");
  state.isCreatedState = Boolean(flags["isCreatedState"]);
  state.isAcknowledgedState = Boolean(flags["isAcknowledgedState"]);
  state.isResolvedState = Boolean(flags["isResolvedState"]);
  return state;
}

const INCIDENT_STATES: Array<IncidentState> = [
  incidentState(IDENTIFIED_STATE_ID, "Identified", 1, {
    isCreatedState: true,
  }),
  incidentState(ACKNOWLEDGED_STATE_ID, "Acknowledged", 2, {
    isAcknowledgedState: true,
  }),
  incidentState(RESOLVED_STATE_ID, "Resolved", 3, { isResolvedState: true }),
];

const DECLARED_AT: Date = new Date("2026-11-30T09:00:00.000Z");

function stateTimeline(
  stateId: string,
  name: string,
  startsAt: Date,
): IncidentStateTimeline {
  const timeline: IncidentStateTimeline = new IncidentStateTimeline();
  timeline._id = `46464646-4646-4646-8646-${stateId.slice(-12)}`;
  timeline.incidentStateId = new ObjectID(stateId);
  const state: IncidentState = new IncidentState();
  state._id = stateId;
  state.name = name;
  timeline.incidentState = state;
  timeline.startsAt = startsAt;
  return timeline;
}

// Declared at 09:00, acknowledged at 09:05, resolved at 10:30.
const RESOLVED_TIMELINE: Array<IncidentStateTimeline> = [
  stateTimeline(IDENTIFIED_STATE_ID, "Identified", DECLARED_AT),
  stateTimeline(
    ACKNOWLEDGED_STATE_ID,
    "Acknowledged",
    new Date("2026-11-30T09:05:00.000Z"),
  ),
  stateTimeline(
    RESOLVED_STATE_ID,
    "Resolved",
    new Date("2026-11-30T10:30:00.000Z"),
  ),
];

interface StoredOwners {
  users: Array<string>;
  teams: Array<string>;
}

let owners: StoredOwners = { users: [], teams: [] };

interface StoredPostmortem {
  // The status the postmortem is in: Draft, unless said.
  statusId?: string | null;
  note: string;
  isPublished: boolean;
  notifySubscribers: boolean;
  postedAt: Date | null;
  attachments: Array<{ id: string; name: string }>;
  // Where the subscriber notification stands, and why: sent, unless said.
  notificationStatus?: StatusPageSubscriberNotificationStatus;
  notificationMessage?: string;
  // The incident's Visible on Status Page: visible, unless said.
  isIncidentVisible?: boolean;
  // Whether the incident is private: not, unless said.
  isIncidentPrivate?: boolean;
  // The incident's title: none, unless said.
  incidentTitle?: string;
}

const UNPUBLISHED: StoredPostmortem = {
  note: "## Stored note",
  isPublished: false,
  notifySubscribers: true,
  postedAt: null,
  attachments: [],
};

const PUBLISHED: StoredPostmortem = {
  note: "## Stored note",
  isPublished: true,
  notifySubscribers: true,
  postedAt: POSTED_AT,
  attachments: [
    { id: "33333333-3333-4333-8333-333333333333", name: "timeline.png" },
  ],
};

const EMPTY: StoredPostmortem = {
  ...UNPUBLISHED,
  note: "",
  statusId: NOT_STARTED_ID,
};

interface StoredVersion {
  id: string;
  name?: string;
  kind: PostmortemVersionKind;
  markdown: string;
  createdAt: Date;
  by: string;
}

interface StoredComment {
  id: string;
  note: string;
  threadId?: string;
  quotedText?: string;
  isResolved?: boolean;
  byUserId: string;
  byName: string;
  createdAt: Date;
}

interface StoredNote {
  note: string;
  at: Date;
}

let stored: StoredPostmortem = UNPUBLISHED;
let templates: Array<{ id: string; name: string; note: string }> = [];
let templatesFail: boolean = false;
let versions: Array<StoredVersion> = [];
let comments: Array<StoredComment> = [];
let timelines: Array<IncidentStateTimeline> = [];
let privateNotes: Array<StoredNote> = [];
let publicNotes: Array<StoredNote> = [];
let documentServer: FakePostmortemDocumentServer =
  new FakePostmortemDocumentServer("");

function storedIncident(): Incident {
  const incident: Incident = new Incident();
  incident._id = INCIDENT_ID;
  incident.incidentNumber = 42;
  incident.postmortemNote = stored.note;

  if (stored.incidentTitle) {
    incident.title = stored.incidentTitle;
  }
  incident.declaredAt = DECLARED_AT;
  incident.createdAt = DECLARED_AT;

  const severity: IncidentSeverity = new IncidentSeverity();
  severity._id = "47474747-4747-4747-8747-474747474747";
  severity.name = "SEV-1";
  severity.color = new Color("#dc2626");
  incident.incidentSeverity = severity;

  const statusId: string | null =
    stored.statusId === undefined ? DRAFT_ID : stored.statusId;

  if (statusId) {
    incident.postmortemStatusId = new ObjectID(statusId);
  }

  incident.showPostmortemOnStatusPage = stored.isPublished;
  incident.notifySubscribersOnPostmortemPublished = stored.notifySubscribers;
  incident.postmortemPostedAt = stored.postedAt as Date;
  incident.subscriberNotificationStatusOnPostmortemPublished =
    stored.notificationStatus || StatusPageSubscriberNotificationStatus.Success;

  if (stored.notificationMessage) {
    incident.subscriberNotificationStatusMessageOnPostmortemPublished =
      stored.notificationMessage;
  }

  incident.isVisibleOnStatusPage = stored.isIncidentVisible ?? true;
  incident.isPrivate = stored.isIncidentPrivate ?? false;
  incident.postmortemAttachments = stored.attachments.map(
    (attachment: { id: string; name: string }): File => {
      const file: File = new File();
      file._id = attachment.id;
      file.name = attachment.name;
      return file;
    },
  );
  return incident;
}

function listOf<T>(rows: Array<T>): {
  data: Array<T>;
  count: number;
  skip: number;
  limit: number;
} {
  return { data: rows, count: rows.length, skip: 0, limit: 100 };
}

function userNamed(id: string, name: string): User {
  const user: User = new User();
  user._id = id;
  user.name = name as never;
  return user;
}

beforeAll(() => {
  /*
   * What ProseMirror measures, which jsdom does not draw: an empty box. A
   * focused editor scrolls its caret into view with these.
   */
  const emptyRects: () => DOMRectList = (): DOMRectList => {
    return {
      length: 0,
      item: (): null => {
        return null;
      },
      [Symbol.iterator]: function* (): Generator<DOMRect> {},
    } as unknown as DOMRectList;
  };
  const emptyRect: () => DOMRect = (): DOMRect => {
    return {
      x: 0,
      y: 0,
      width: 0,
      height: 0,
      top: 0,
      left: 0,
      right: 0,
      bottom: 0,
      toJSON: (): Record<string, never> => {
        return {};
      },
    } as DOMRect;
  };

  Range.prototype.getClientRects = emptyRects;
  Range.prototype.getBoundingClientRect = emptyRect;
  document.elementFromPoint = (): null => {
    return null;
  };
});

/*
 * Everything written to the console as an error since the first test. That
 * drawing one part of the page changed another is said once only, for the
 * first postmortem opened, whichever test opens it.
 */
const errorsWritten: Array<Array<Array<unknown>>> = [];

beforeEach(() => {
  errorsWritten.push(jest.spyOn(console, "error").mock.calls);
});

// How a test waits (act) is about the test, not about the page.
const ABOUT_THE_TEST: RegExp = /\bact\b/;

function reactWarnings(): Array<string> {
  return errorsWritten
    .flat()
    .map((args: Array<unknown>): string => {
      return format(...args);
    })
    .filter((message: string): boolean => {
      return message.startsWith("Warning: ") && !ABOUT_THE_TEST.test(message);
    });
}

beforeEach(() => {
  permissionsForTest = OWNER;
  stored = UNPUBLISHED;
  templates = [];
  templatesFail = false;
  versions = [];
  comments = [];
  timelines = RESOLVED_TIMELINE;
  privateNotes = [];
  publicNotes = [];
  owners = { users: [], teams: [] };
  PermissionGate.clearPermissionPropsCache();

  getListMock.mockReset();
  getListMock.mockImplementation(
    async (...args: Array<unknown>): Promise<unknown> => {
      const modelType: unknown = (args[0] as { modelType: unknown }).modelType;

      // The project's postmortem statuses, archived ones too.
      if (modelType === IncidentPostmortemStatus) {
        return listOf(STATUSES);
      }

      if (modelType === IncidentState) {
        return listOf(INCIDENT_STATES);
      }

      if (modelType === IncidentStateTimeline) {
        return listOf(timelines);
      }

      if (modelType === IncidentInternalNote) {
        return listOf(
          privateNotes.map((stored: StoredNote): IncidentInternalNote => {
            const note: IncidentInternalNote = new IncidentInternalNote();
            note.note = stored.note;
            note.createdAt = stored.at;
            return note;
          }),
        );
      }

      if (modelType === IncidentPublicNote) {
        return listOf(
          publicNotes.map((stored: StoredNote): IncidentPublicNote => {
            const note: IncidentPublicNote = new IncidentPublicNote();
            note.note = stored.note;
            note.createdAt = stored.at;
            note.postedAt = stored.at;
            return note;
          }),
        );
      }

      if (modelType === IncidentPostmortemVersion) {
        return listOf(
          versions.map((stored: StoredVersion): IncidentPostmortemVersion => {
            const version: IncidentPostmortemVersion =
              new IncidentPostmortemVersion();
            version._id = stored.id;
            version.kind = stored.kind;
            version.markdown = stored.markdown;
            version.createdAt = stored.createdAt;
            version.createdByUser = userNamed(ALICE_USER_ID, stored.by);

            if (stored.name) {
              version.name = stored.name;
            }

            return version;
          }),
        );
      }

      if (modelType === IncidentPostmortemComment) {
        return listOf(
          comments.map((stored: StoredComment): IncidentPostmortemComment => {
            const comment: IncidentPostmortemComment =
              new IncidentPostmortemComment();
            comment._id = stored.id;
            comment.note = stored.note;
            comment.createdAt = stored.createdAt;
            comment.createdByUserId = new ObjectID(stored.byUserId);
            comment.createdByUser = userNamed(stored.byUserId, stored.byName);
            comment.isResolved = Boolean(stored.isResolved);

            if (stored.threadId) {
              comment.threadId = new ObjectID(stored.threadId);
            }

            if (stored.quotedText) {
              comment.quotedText = stored.quotedText;
            }

            return comment;
          }),
        );
      }

      // The incident's owners: people, then teams.
      if (modelType === IncidentOwnerUser) {
        const rows: Array<IncidentOwnerUser> = owners.users.map(
          (name: string, index: number): IncidentOwnerUser => {
            const row: IncidentOwnerUser = new IncidentOwnerUser();
            row._id = `55555555-5555-4555-8555-55555555555${index}`;
            row.user = userNamed(
              `66666666-6666-4666-8666-66666666666${index}`,
              name,
            );
            return row;
          },
        );
        return listOf(rows);
      }

      if (modelType === IncidentOwnerTeam) {
        const rows: Array<IncidentOwnerTeam> = owners.teams.map(
          (name: string, index: number): IncidentOwnerTeam => {
            const row: IncidentOwnerTeam = new IncidentOwnerTeam();
            row._id = `77777777-7777-4777-8777-77777777777${index}`;
            const team: Team = new Team();
            team._id = `88888888-8888-4888-8888-88888888888${index}`;
            team.name = name;
            row.team = team;
            return row;
          },
        );
        return listOf(rows);
      }

      /*
       * What the Add owners list offers: the project's people (through
       * their team memberships) and its teams - Alice Smith and the
       * Database Team are the ids the owners above are read with.
       */
      if (modelType === TeamMember) {
        const members: Array<TeamMember> = [
          { id: ALICE_USER_ID, name: "Alice Smith" },
          { id: BOB_USER_ID, name: "Bob Jones" },
        ].map((person: { id: string; name: string }): TeamMember => {
          const member: TeamMember = new TeamMember();
          member.user = userNamed(person.id, person.name);
          return member;
        });
        return { data: members, count: members.length, skip: 0, limit: 25 };
      }

      if (modelType === Team) {
        const teams: Array<Team> = [
          { id: DATABASE_TEAM_ID, name: "Database Team" },
          { id: SRE_TEAM_ID, name: "SRE" },
        ].map((entry: { id: string; name: string }): Team => {
          const team: Team = new Team();
          team._id = entry.id;
          team.name = entry.name;
          return team;
        });
        return { data: teams, count: teams.length, skip: 0, limit: 25 };
      }

      if (modelType === IncidentPostmortemTemplate) {
        if (templatesFail) {
          throw new Error("You do not have permission to read templates.");
        }

        return listOf(
          templates.map(
            (template: {
              id: string;
              name: string;
              note: string;
            }): IncidentPostmortemTemplate => {
              const model: IncidentPostmortemTemplate =
                new IncidentPostmortemTemplate();
              model._id = template.id;
              model.templateName = template.name;
              model.postmortemNote = template.note;
              return model;
            },
          ),
        );
      }

      return listOf([]);
    },
  );

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<Incident> => {
    return storedIncident();
  });

  createOrUpdateMock.mockReset();
  createOrUpdateMock.mockResolvedValue({ data: {} });
  updateByIdMock.mockReset();
  updateByIdMock.mockResolvedValue({});
  deleteItemMock.mockReset();
  deleteItemMock.mockResolvedValue({});
  downloadFileMock.mockReset();

  openDocumentMock.mockReset();
  openDocumentMock.mockImplementation((...args: Array<unknown>): unknown => {
    return documentServer.open(
      (
        args[0] as {
          handlers: Parameters<FakePostmortemDocumentServer["open"]>[0];
        }
      ).handlers,
    );
  });

  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(INCIDENT_ID));
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
});

afterEach(() => {
  cleanup();
  Toast.dismissAll();
  jest.restoreAllMocks();
});

interface DocumentOptions {
  // What the live document says: what the incident stores, unless said.
  markdown?: string | undefined;
  canEdit?: boolean | undefined;
  refusal?: PostmortemDocumentRefusal | undefined;
}

async function renderPage(options: DocumentOptions = {}): Promise<void> {
  documentServer = new FakePostmortemDocumentServer(
    options.markdown ?? stored.note,
  );
  documentServer.canEdit = options.canEdit ?? true;
  documentServer.joinRefusal = options.refusal || null;

  await act(async () => {
    render(
      <>
        <IncidentPostmortem {...PAGE_PROPS} />
        <ToastRegion />
      </>,
    );
  });

  // The Publishing card has read the incident, and the templates have answered.
  await screen.findByText("Postmortem visible on Status Page?", {}, WAIT);

  await waitFor(() => {
    expect(
      getListMock.mock.calls.some((call: Array<unknown>): boolean => {
        return (
          (call[0] as { modelType: unknown }).modelType ===
          IncidentPostmortemTemplate
        );
      }),
    ).toBe(true);
  }, WAIT);

  // The live postmortem has loaded into the editor - unless it is refused.
  if (!options.refusal) {
    await screen.findByTestId("collaborative-editor-content", {}, WAIT);
  }

  await act(async () => {
    await Promise.resolve();
  });
}

// The postmortem's ⋯, then Version History in it.
async function openVersionHistory(): Promise<void> {
  await openMoreMenu();
  fireEvent.click(menuItem("Version History")!);
}

function editorContent(): HTMLElement {
  return screen.getByTestId("collaborative-editor-content");
}

function cardButton(name: string): HTMLElement | null {
  return screen.queryByRole("button", { name: name });
}

// The postmortem's ⋯, opened: the items it holds, by name.
async function openMoreMenu(): Promise<void> {
  fireEvent.click(
    await screen.findByRole(
      "button",
      { name: "More postmortem options" },
      WAIT,
    ),
  );

  await screen.findByRole("menu", {}, WAIT);
}

function menuItem(name: string): HTMLElement | null {
  return screen.queryByRole("menuitem", { name: name });
}

function dialog(): HTMLElement {
  return screen.getByTestId("modal");
}

// The creates of a kind the page sent, each as the model it sent.
function createdOf<T>(modelType: { new (): T }): Array<T> {
  return createOrUpdateMock.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return (call[0] as { modelType: unknown }).modelType === modelType;
    })
    .map((call: Array<unknown>): T => {
      return (call[0] as { model: T }).model;
    });
}

// The request the Publishing dialog saved: the incident as it was sent.
async function savedIncident(): Promise<Record<string, unknown>> {
  await waitFor(() => {
    expect(createdOf(Incident).length).toBeGreaterThan(0);
  }, WAIT);

  return createdOf(Incident)[0] as unknown as Record<string, unknown>;
}

function publishSwitch(): HTMLElement {
  return within(dialog()).getByRole("switch", {
    name: "Publish on Status Page",
  });
}

function publishedAtInput(): HTMLInputElement | null {
  return dialog().querySelector<HTMLInputElement>(
    'input[type="datetime-local"]',
  );
}

// Waits until the live postmortem, as the server keeps it, reads as wanted.
async function serverMarkdownIs(
  check: (markdown: string) => boolean,
): Promise<void> {
  await waitFor(() => {
    expect(check(documentServer.getMarkdown())).toBe(true);
  }, WAIT);
}

describe("the postmortem, written together", () => {
  test("opens the incident's live postmortem in the editor, saved, as the person signed in", async () => {
    await renderPage();

    await within(editorContent()).findByText("Stored note", {}, WAIT);
    await waitFor(() => {
      expect(screen.getByTestId("document-save-status")).toHaveTextContent(
        "Saved",
      );
    }, WAIT);

    const opened: {
      tenantId: ObjectID;
      incidentId: ObjectID;
    } = openDocumentMock.mock.calls[0]![0] as {
      tenantId: ObjectID;
      incidentId: ObjectID;
    };

    expect(opened.tenantId.toString()).toBe(PROJECT_ID);
    expect(opened.incidentId.toString()).toBe(INCIDENT_ID);
    expect(documentServer.getOpenChannelCount()).toBe(1);
    // Ready to write, with no toolbar over it: the formatting comes with selected words.
    expect(editorContent()).toHaveAttribute("contenteditable", "true");
    expect(screen.queryByTestId("collaborative-editor-toolbar")).toBeNull();
    expect(screen.queryByRole("button", { name: "Heading 2" })).toBeNull();
  });

  test("opens without a warning from React", async () => {
    await renderPage();
    await within(editorContent()).findByText("Stored note", {}, WAIT);

    expect(reactWarnings()).toEqual([]);
  });

  test("shows who else has it open: not the reader, who has it open in a second tab too", async () => {
    await renderPage();
    await within(editorContent()).findByText("Stored note", {}, WAIT);

    // Each page's cursor, with its person as the server writes them in.
    const pages: Array<awarenessProtocol.Awareness> = [
      { id: ME_ID, name: "Morgan Lee", color: "#4f46e5" },
      { id: BOB_USER_ID, name: "Bob Jones", color: "#0ea5e9" },
    ].map(
      (person: {
        id: string;
        name: string;
        color: string;
      }): awarenessProtocol.Awareness => {
        const page: awarenessProtocol.Awareness =
          new awarenessProtocol.Awareness(new Y.Doc());
        page.setLocalStateField("user", person);
        return page;
      },
    );

    await act(async () => {
      for (const page of pages) {
        documentServer.sendAwarenessAsSomeoneElse(
          awarenessProtocol.encodeAwarenessUpdate(page, [page.clientID]),
        );
      }
    });

    expect(
      screen
        .getAllByTestId("document-person")
        .map((shown: HTMLElement): string | null => {
          return shown.querySelector(".sr-only")!.textContent;
        }),
    ).toEqual(["Bob Jones"]);

    for (const page of pages) {
      page.destroy();
    }
  });

  test("what someone else writes shows as they write it", async () => {
    await renderPage();

    await act(async () => {
      documentServer.writeAsSomeoneElse(
        "## Stored note\n\nThe disk filled up at 09:12.",
      );
    });

    expect(
      await within(editorContent()).findByText(
        "The disk filled up at 09:12.",
        {},
        WAIT,
      ),
    ).toBeInTheDocument();
  });

  test("leaving the page leaves the postmortem: its channel is closed", async () => {
    await renderPage();

    expect(documentServer.getOpenChannelCount()).toBe(1);

    cleanup();

    expect(documentServer.getOpenChannelCount()).toBe(0);
  });

  test("the action items read the postmortem as it is written", async () => {
    await renderPage();

    const stub: HTMLElement = screen.getByTestId(
      "postmortem-action-items-stub",
    );

    expect(stub).toHaveAttribute("data-incident", INCIDENT_ID);

    await act(async () => {
      documentServer.writeAsSomeoneElse(
        "## Action Items\n\n- [ ] Alert on pool usage",
      );
    });

    await waitFor(() => {
      expect(stub).toHaveAttribute(
        "data-note",
        "## Action Items\n\n- [ ] Alert on pool usage",
      );
    }, WAIT);
  });

  test("the facts it is written from are above it, read off the incident", async () => {
    await renderPage();

    const facts: HTMLElement = await screen.findByTestId(
      "postmortem-key-facts",
      {},
      WAIT,
    );

    await waitFor(() => {
      expect(
        within(facts).getByTestId("postmortem-fact-severity"),
      ).toHaveTextContent("SEV-1");
    }, WAIT);
    // Acknowledged five minutes in, resolved an hour and a half in.
    expect(
      within(facts).getByTestId("postmortem-fact-time-to-acknowledge"),
    ).toHaveTextContent("5 minutes");
    expect(
      within(facts).getByTestId("postmortem-fact-time-to-resolve"),
    ).toHaveTextContent("1 hour, 30 minutes");
    // Resolved once, it lasted its time to resolve: said once, not twice.
    expect(within(facts).queryByTestId("postmortem-fact-duration")).toBeNull();
  });

  test("an incident still open says how long it has lasted so far", async () => {
    timelines = RESOLVED_TIMELINE.slice(0, 2);

    await renderPage();

    const facts: HTMLElement = await screen.findByTestId(
      "postmortem-key-facts",
      {},
      WAIT,
    );

    await waitFor(() => {
      expect(
        within(facts).getByTestId("postmortem-fact-duration"),
      ).toHaveTextContent("so far");
    }, WAIT);
    expect(
      within(facts).getByTestId("postmortem-fact-time-to-resolve"),
    ).toHaveTextContent("Not yet");
  });

  test("the card says nothing over the postmortem but its name: no instructions to read first", async () => {
    await renderPage();

    const card: HTMLElement = screen
      .getByTestId("postmortem-workspace")
      .closest("[id='incident-postmortem']") as HTMLElement;

    expect(card).not.toHaveTextContent("Write it together");
  });

  test("someone who may only read it reads it: View only, no toolbar, nothing to start from", async () => {
    await renderPage({ markdown: "", canEdit: false });

    await waitFor(() => {
      expect(screen.getByTestId("document-save-status")).toHaveTextContent(
        "View only",
      );
    }, WAIT);
    expect(screen.queryByRole("button", { name: "Heading 2" })).toBeNull();
    expect(screen.queryByTestId("postmortem-quick-start")).toBeNull();
    expect(editorContent()).toHaveAttribute("contenteditable", "false");
  });

  test("refused, it shows the postmortem as it was last saved, and why", async () => {
    await renderPage({ refusal: PostmortemDocumentRefusal.NotAuthorized });

    const lastSaved: HTMLElement = await screen.findByTestId(
      "postmortem-last-saved",
      {},
      WAIT,
    );

    expect(
      within(lastSaved).getByText(
        "You no longer have access to this postmortem.",
      ),
    ).toBeInTheDocument();
    expect(
      await within(lastSaved).findByText(/Stored note/, {}, WAIT),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("collaborative-editor-content")).toBeNull();
  });
});

describe("an empty postmortem", () => {
  test("offers its sections, a template, an AI draft and the incident's timeline to start from", async () => {
    stored = EMPTY;
    templates = [{ id: "t-1", name: "Standard review", note: "## Impact" }];

    await renderPage();

    const start: HTMLElement = await screen.findByTestId(
      "postmortem-quick-start",
      {},
      WAIT,
    );

    for (const name of [
      "Postmortem Sections",
      "Apply Template",
      "Generate with AI",
      "Insert Incident Timeline",
    ]) {
      const button: HTMLElement = within(start).getByRole("button", {
        name: name,
      });

      expect(button).toBeEnabled();
      // A bordered white button, never bare words beside the editor.
      expect(button.className).toContain("border-gray-300");
    }
  });

  test("with no template, Apply Template is left out", async () => {
    stored = EMPTY;

    await renderPage();

    const start: HTMLElement = await screen.findByTestId(
      "postmortem-quick-start",
      {},
      WAIT,
    );

    expect(
      within(start).queryByRole("button", { name: "Apply Template" }),
    ).toBeNull();
  });

  test("Postmortem Sections fills in the sections to write, for everyone", async () => {
    stored = EMPTY;

    await renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: "Postmortem Sections" }, WAIT),
    );

    await serverMarkdownIs((markdown: string): boolean => {
      return (
        markdown.includes("## Summary") &&
        markdown.includes("## Root Cause") &&
        markdown.includes("## Action Items")
      );
    });

    // Written now: nothing left to start from.
    await waitFor(() => {
      expect(screen.queryByTestId("postmortem-quick-start")).toBeNull();
    }, WAIT);
  });

  test("a template goes in at once, with no version kept of nothing", async () => {
    stored = EMPTY;
    templates = [
      { id: "t-1", name: "Standard review", note: "## From the template" },
    ];

    await renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: "Apply Template" }, WAIT),
    );

    const picker: HTMLElement = await screen.findByTestId("modal", {}, WAIT);

    expect(within(picker).getByText("Standard review")).toBeInTheDocument();

    fireEvent.click(within(picker).getByTestId("modal-footer-submit-button"));

    await serverMarkdownIs((markdown: string): boolean => {
      return markdown === "## From the template";
    });
    expect(screen.queryByText("Replace the Postmortem?")).toBeNull();
    expect(createdOf(IncidentPostmortemVersion)).toHaveLength(0);
  });

  test("an AI draft goes in at once", async () => {
    stored = EMPTY;

    await renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: "Generate with AI" }, WAIT),
    );
    fireEvent.click(await screen.findByText("Use the AI draft", {}, WAIT));

    await serverMarkdownIs((markdown: string): boolean => {
      return markdown === "## What AI wrote";
    });
  });
});

describe("replacing a written postmortem", () => {
  test("a template asks first, keeps what it said as a version, then replaces it for everyone", async () => {
    templates = [
      { id: "t-1", name: "Standard review", note: "## From the template" },
    ];

    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Apply Template")!);
    fireEvent.click(
      within(await screen.findByTestId("modal", {}, WAIT)).getByTestId(
        "modal-footer-submit-button",
      ),
    );

    const confirm: HTMLElement = (
      await screen.findByText("Replace the Postmortem?", {}, WAIT)
    ).closest("[data-testid='modal']") as HTMLElement;

    expect(
      within(confirm).getByText(
        "Everyone writing it sees the postmortem replaced at once. What it says now is kept in its version history, so it can be restored.",
      ),
    ).toBeInTheDocument();
    // Nothing is replaced until they say so.
    expect(documentServer.getMarkdown()).toBe("## Stored note");

    fireEvent.click(within(confirm).getByRole("button", { name: "Replace" }));

    await serverMarkdownIs((markdown: string): boolean => {
      return markdown === "## From the template";
    });

    const kept: Array<IncidentPostmortemVersion> = createdOf(
      IncidentPostmortemVersion,
    );

    expect(kept).toHaveLength(1);
    expect(kept[0]!.kind).toBe(PostmortemVersionKind.BeforeReplace);
    expect(kept[0]!.incidentId?.toString()).toBe(INCIDENT_ID);
    expect(kept[0]!.projectId?.toString()).toBe(PROJECT_ID);
  });

  test("kept as it is: closing the question replaces nothing and keeps no version", async () => {
    templates = [
      { id: "t-1", name: "Standard review", note: "## From the template" },
    ];

    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Apply Template")!);
    fireEvent.click(
      within(await screen.findByTestId("modal", {}, WAIT)).getByTestId(
        "modal-footer-submit-button",
      ),
    );

    const confirm: HTMLElement = (
      await screen.findByText("Replace the Postmortem?", {}, WAIT)
    ).closest("[data-testid='modal']") as HTMLElement;

    fireEvent.click(within(confirm).getByTestId("modal-footer-close-button"));

    await waitFor(() => {
      expect(screen.queryByText("Replace the Postmortem?")).toBeNull();
    }, WAIT);
    expect(documentServer.getMarkdown()).toBe("## Stored note");
    expect(createdOf(IncidentPostmortemVersion)).toHaveLength(0);
  });

  test("a version the server refuses to keep replaces nothing, and says why", async () => {
    templates = [
      { id: "t-1", name: "Standard review", note: "## From the template" },
    ];
    createOrUpdateMock.mockRejectedValue(new Error("The disk is full."));

    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Apply Template")!);
    fireEvent.click(
      within(await screen.findByTestId("modal", {}, WAIT)).getByTestId(
        "modal-footer-submit-button",
      ),
    );
    fireEvent.click(
      await screen.findByRole("button", { name: "Replace" }, WAIT),
    );

    expect(
      await screen.findByText("The disk is full.", {}, WAIT),
    ).toBeVisible();
    expect(documentServer.getMarkdown()).toBe("## Stored note");
  });

  test("an AI draft asks first, too", async () => {
    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Generate with AI")!);
    fireEvent.click(await screen.findByText("Use the AI draft", {}, WAIT));
    fireEvent.click(
      await screen.findByRole("button", { name: "Replace" }, WAIT),
    );

    await serverMarkdownIs((markdown: string): boolean => {
      return markdown === "## What AI wrote";
    });
    expect(createdOf(IncidentPostmortemVersion)[0]!.kind).toBe(
      PostmortemVersionKind.BeforeReplace,
    );
  });
});

describe("Apply Template", () => {
  test("is not offered when the project has no postmortem templates", async () => {
    templates = [];

    await renderPage();
    await openMoreMenu();

    expect(menuItem("Generate with AI")).toBeInTheDocument();
    expect(menuItem("Apply Template")).toBeNull();

    // Nothing to open, and no dialog pointing at a settings page.
    expect(screen.queryByText("No Postmortem Templates")).toBeNull();
    expect(screen.queryByText(/Project Settings/)).toBeNull();
  });

  test("is offered once the project has a postmortem template", async () => {
    templates = [{ id: "t-1", name: "Standard review", note: "## Impact" }];

    await renderPage();
    await openMoreMenu();

    expect(menuItem("Apply Template")).toBeInTheDocument();
    // Folded away: no button of its own in the header.
    expect(cardButton("Apply Template")).toBeNull();
  });

  test("templates that cannot be read leave the item out, with no error over the page", async () => {
    templatesFail = true;

    await renderPage();
    await openMoreMenu();

    expect(menuItem("Apply Template")).toBeNull();
    expect(screen.queryByText("Error")).toBeNull();
    expect(
      screen.queryByText("You do not have permission to read templates."),
    ).toBeNull();
  });

  test("the templates are read once, when the page opens, by name", async () => {
    templates = [{ id: "t-1", name: "Standard review", note: "## Impact" }];

    await renderPage();

    const templateRequests: Array<Array<unknown>> =
      getListMock.mock.calls.filter((call: Array<unknown>): boolean => {
        return (
          (call[0] as { modelType: unknown }).modelType ===
          IncidentPostmortemTemplate
        );
      });

    expect(templateRequests).toHaveLength(1);
    expect(
      (templateRequests[0]![0] as { sort: Record<string, unknown> }).sort,
    ).toEqual({ templateName: SortOrder.Ascending });
  });

  test("with several templates the reader picks one", async () => {
    templates = [
      { id: "t-1", name: "Customer-facing", note: "## For customers" },
      { id: "t-2", name: "Internal review", note: "## For the team" },
    ];

    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Apply Template")!);

    const picker: HTMLElement = await screen.findByTestId("modal", {}, WAIT);

    // Nothing is picked for them: Apply Template asks for a pick first.
    fireEvent.click(within(picker).getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(
        within(picker).getByText("Select Template is required."),
      ).toBeInTheDocument();
    }, WAIT);

    expect(documentServer.getMarkdown()).toBe("## Stored note");
  });

  test("Generate with AI offers the project's templates after the built-in outlines", async () => {
    templates = [{ id: "t-1", name: "Standard review", note: "## Impact" }];

    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Generate with AI")!);

    const names: Array<string> = (
      await screen.findAllByTestId("ai-template", {}, WAIT)
    ).map((item: HTMLElement): string => {
      return item.textContent || "";
    });

    expect(names[names.length - 1]).toBe("Standard review");
    expect(names.length).toBeGreaterThan(1);
  });
});

describe("the incident's timeline", () => {
  test("goes in as a table: the state changes and the notes, oldest first", async () => {
    privateNotes = [
      {
        note: "Paged the database on-call.",
        at: new Date("2026-11-30T09:02:00.000Z"),
      },
    ];
    publicNotes = [
      {
        note: "We are looking into slow checkouts.",
        at: new Date("2026-11-30T09:10:00.000Z"),
      },
    ];

    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Insert Incident Timeline")!);

    await serverMarkdownIs((markdown: string): boolean => {
      return markdown.includes("| Time | Event |");
    });

    const markdown: string = documentServer.getMarkdown();
    const order: Array<number> = [
      "Moved to Identified",
      "Private note: Paged the database on-call.",
      "Moved to Acknowledged",
      "Public note: We are looking into slow checkouts.",
      "Moved to Resolved",
    ].map((event: string): number => {
      return markdown.indexOf(event);
    });

    expect(
      order.every((at: number): boolean => {
        return at >= 0;
      }),
    ).toBe(true);
    expect(
      [...order].sort((a: number, b: number): number => {
        return a - b;
      }),
    ).toEqual(order);
    // What was there stays.
    expect(markdown).toContain("## Stored note");
  });

  test("is not offered while the incident has no timeline", async () => {
    timelines = [];

    await renderPage();
    await openMoreMenu();

    expect(menuItem("Insert Incident Timeline")).toBeNull();
  });
});

describe("its versions", () => {
  const VERSIONS: Array<StoredVersion> = [
    {
      id: "48484848-4848-4848-8848-484848484842",
      name: "Sent to the customer",
      kind: PostmortemVersionKind.Saved,
      markdown: "## Stored note\n\nWhat we told the customer.",
      createdAt: new Date("2026-12-01T10:00:00.000Z"),
      by: "Alice Smith",
    },
    {
      id: "48484848-4848-4848-8848-484848484841",
      kind: PostmortemVersionKind.EditingSession,
      markdown: "## First draft",
      createdAt: new Date("2026-11-30T12:00:00.000Z"),
      by: "Alice Smith",
    },
  ];

  test("Version History lists them, newest first, and shows what changed since the one picked", async () => {
    versions = VERSIONS;

    await renderPage();

    await openVersionHistory();

    const history: HTMLElement = await screen.findByTestId(
      "postmortem-history",
      {},
      WAIT,
    );
    const listed: Array<HTMLElement> = await within(history).findAllByTestId(
      "postmortem-version",
      {},
      WAIT,
    );

    expect(listed).toHaveLength(2);
    expect(listed[0]).toHaveTextContent("Sent to the customer");
    expect(listed[1]).toHaveTextContent("Edited by Alice Smith");
    // Read newest first.
    const request: { sort: Record<string, unknown> } =
      getListMock.mock.calls.find((call: Array<unknown>): boolean => {
        return (
          (call[0] as { modelType: unknown }).modelType ===
          IncidentPostmortemVersion
        );
      })![0] as { sort: Record<string, unknown> };

    expect(request.sort).toEqual({ createdAt: SortOrder.Descending });

    // The newest is picked: one line removed since then - blank lines aside.
    const changes: HTMLElement = await within(history).findByTestId(
      "postmortem-version-changes",
      {},
      WAIT,
    );

    const removed: Array<HTMLElement> = within(changes)
      .getAllByTestId("postmortem-version-line")
      .filter((line: HTMLElement): boolean => {
        return line.getAttribute("data-kind") === "Removed";
      });

    expect(
      removed.map((line: HTMLElement): string => {
        return line.textContent || "";
      }),
    ).toContain("RemovedWhat we told the customer.");
    expect(
      within(changes).getByTestId("postmortem-version-counts"),
    ).toHaveTextContent("0 lines added1 line removed");

    fireEvent.click(within(history).getByText("As it read"));

    expect(
      await within(history).findByText(/What we told the customer\./, {}, WAIT),
    ).toBeInTheDocument();
  });

  test("Restore keeps the postmortem as a version first, then makes it read as the version did", async () => {
    versions = VERSIONS;

    await renderPage();

    await openVersionHistory();

    const listed: Array<HTMLElement> = await screen.findAllByTestId(
      "postmortem-version",
      {},
      WAIT,
    );

    fireEvent.click(listed[1]!);
    fireEvent.click(
      await screen.findByRole("button", { name: "Restore This Version" }, WAIT),
    );

    await serverMarkdownIs((markdown: string): boolean => {
      return markdown === "## First draft";
    });
    expect(createdOf(IncidentPostmortemVersion)[0]!.kind).toBe(
      PostmortemVersionKind.BeforeReplace,
    );
    await waitFor(() => {
      expect(screen.queryByTestId("postmortem-history")).toBeNull();
    }, WAIT);
  });

  test("Save Version keeps the postmortem by a name", async () => {
    await renderPage();

    await openVersionHistory();

    expect(await screen.findByText("No versions yet", {}, WAIT)).toBeVisible();

    fireEvent.change(
      await screen.findByTestId("postmortem-version-name", {}, WAIT),
      { target: { value: "Reviewed by the team" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Save Version" }));

    await waitFor(() => {
      expect(createdOf(IncidentPostmortemVersion)).toHaveLength(1);
    }, WAIT);

    const saved: IncidentPostmortemVersion = createdOf(
      IncidentPostmortemVersion,
    )[0]!;

    expect(saved.name).toBe("Reviewed by the team");
    expect(saved.kind).toBe(PostmortemVersionKind.Saved);
    expect(saved.incidentId?.toString()).toBe(INCIDENT_ID);
    // What it says is read by the server, never sent by the page.
    expect(saved.markdown).toBeUndefined();
  });

  test("someone who may only read the postmortem reads its versions, and restores none", async () => {
    versions = VERSIONS;

    await renderPage({ canEdit: false });

    await openVersionHistory();

    await screen.findAllByTestId("postmortem-version", {}, WAIT);

    expect(
      screen.queryByRole("button", { name: "Restore This Version" }),
    ).toBeNull();
  });
});

describe("the postmortem as Markdown", () => {
  test("Copy as Markdown copies what it says now", async () => {
    const copy: SpyInstance<typeof Clipboard.copyToClipboard> = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValue(true);

    await renderPage();

    await act(async () => {
      documentServer.writeAsSomeoneElse("## Stored note\n\nOne more line.");
    });
    await within(editorContent()).findByText("One more line.", {}, WAIT);

    await openMoreMenu();
    fireEvent.click(menuItem("Copy as Markdown")!);

    await waitFor(() => {
      expect(copy).toHaveBeenCalledWith("## Stored note\n\nOne more line.");
    }, WAIT);
  });

  test("Download Markdown names the file after the incident", async () => {
    await renderPage();
    await openMoreMenu();

    fireEvent.click(menuItem("Download Markdown")!);

    expect(downloadFileMock).toHaveBeenCalledWith({
      content: "## Stored note",
      filename: "incident-42-postmortem.md",
      mimeType: "text/markdown;charset=utf-8;",
    });
  });

  test("someone who may only read it can still copy and download it", async () => {
    await renderPage({ canEdit: false });
    await openMoreMenu();

    expect(menuItem("Copy as Markdown")).toBeInTheDocument();
    expect(menuItem("Download Markdown")).toBeInTheDocument();
  });
});

describe("the postmortem printed, or saved as a PDF", () => {
  interface Printed {
    printout: HTMLElement | null;
    // The page's name while it printed: the PDF's.
    title: string;
    isPageOffPaper: boolean;
  }

  /*
   * The browser's print dialog, as the page meets it: told before it prints
   * and after (beforeprint, afterprint), what is in the page between the two
   * is what it prints.
   */
  function printDialog(): Array<Printed> {
    const printed: Array<Printed> = [];

    jest.spyOn(window, "print").mockImplementation((): void => {
      window.dispatchEvent(new Event("beforeprint"));

      const printout: HTMLElement | null = document.querySelector<HTMLElement>(
        "[data-testid='postmortem-printout']",
      );

      printed.push({
        printout: printout ? (printout.cloneNode(true) as HTMLElement) : null,
        title: document.title,
        isPageOffPaper: document.documentElement.classList.contains(
          "postmortem-printing",
        ),
      });

      window.dispatchEvent(new Event("afterprint"));
    });

    return printed;
  }

  function factsOf(printout: HTMLElement): Array<Array<string>> {
    return Array.from(printout.querySelectorAll("[data-fact]")).map(
      (fact: Element): Array<string> => {
        return [
          fact.querySelector("dt")!.textContent || "",
          fact.querySelector("dd")!.textContent || "",
        ];
      },
    );
  }

  test("Print or Save as PDF prints the postmortem as it reads now, under the incident's name and its facts", async () => {
    stored = { ...UNPUBLISHED, incidentTitle: "Checkout returned errors" };
    document.title = "Postmortem - OneUptime";
    const printed: Array<Printed> = printDialog();

    await renderPage();
    await act(async () => {
      documentServer.writeAsSomeoneElse("## Stored note\n\nOne more line.");
    });
    await within(editorContent()).findByText("One more line.", {}, WAIT);
    await waitFor(() => {
      expect(screen.getByTestId("postmortem-fact-severity")).toHaveTextContent(
        "SEV-1",
      );
    }, WAIT);

    await openMoreMenu();
    fireEvent.click(menuItem("Print or Save as PDF")!);

    expect(printed).toHaveLength(1);
    const printout: HTMLElement = printed[0]!.printout!;
    expect(printed[0]!.isPageOffPaper).toBe(true);
    expect(printed[0]!.title).toBe(
      "Postmortem · #42 · Checkout returned errors",
    );
    expect(
      printout.querySelector(".postmortem-printout-eyebrow"),
    ).toHaveTextContent("Postmortem · #42");
    expect(printout.querySelector("header h1")).toHaveTextContent(
      "Checkout returned errors",
    );
    /*
     * The facts on its card, as its card has them: resolved once, so no
     * Lasted; each number kept on its line with its unit.
     */
    expect(factsOf(printout)).toEqual([
      ["Severity", "SEV-1"],
      ["Started", expect.any(String)],
      ["Time to acknowledge", "5 minutes"],
      ["Time to resolve", "1 hour, 30 minutes"],
    ]);
    expect(
      printout.querySelector<HTMLElement>(".postmortem-printout-dot")!.style
        .backgroundColor,
    ).toBe("rgb(220, 38, 38)");
    // What it says now, from the postmortem written together.
    const body: HTMLElement = printout.querySelector(
      ".postmortem-printout-body",
    )!;
    expect(body.querySelector("h2")).toHaveTextContent("Stored note");
    expect(body.querySelector("p")).toHaveTextContent("One more line.");
    // Nothing of the page: its editor, its comments, its buttons.
    expect(
      printout.querySelector(
        "[data-testid='collaborative-editor-content'], [data-testid='postmortem-comment-thread'], button",
      ),
    ).toBeNull();

    // Once the dialog is closed the page is as it was.
    expect(screen.queryByTestId("postmortem-printout")).toBeNull();
    expect(document.documentElement).not.toHaveClass("postmortem-printing");
    expect(document.title).toBe("Postmortem - OneUptime");
  });

  test("the browser's own Print prints the postmortem alone too", async () => {
    await renderPage();

    act(() => {
      window.dispatchEvent(new Event("beforeprint"));
    });

    const printout: HTMLElement = screen.getByTestId("postmortem-printout");
    expect(printout.parentElement).toBe(document.body);
    expect(printout.querySelector("h2")).toHaveTextContent("Stored note");
    // With no title, the incident is named by its number.
    expect(printout.querySelector("header h1")).toHaveTextContent("#42");

    act(() => {
      window.dispatchEvent(new Event("afterprint"));
    });

    expect(screen.queryByTestId("postmortem-printout")).toBeNull();
  });

  test("an empty postmortem prints saying so", async () => {
    stored = EMPTY;
    const printed: Array<Printed> = printDialog();

    await renderPage();
    await openMoreMenu();
    fireEvent.click(menuItem("Print or Save as PDF")!);

    expect(
      printed[0]!.printout!.querySelector(".postmortem-printout-body"),
    ).toHaveTextContent("No postmortem yet");
  });

  test("refused, it prints the postmortem as it was last saved", async () => {
    const printed: Array<Printed> = printDialog();

    await renderPage({ refusal: PostmortemDocumentRefusal.NotAuthorized });
    await screen.findByTestId("postmortem-last-saved", {}, WAIT);
    await openMoreMenu();
    fireEvent.click(menuItem("Print or Save as PDF")!);

    expect(
      printed[0]!.printout!.querySelector(".postmortem-printout-body h2"),
    ).toHaveTextContent("Stored note");
  });

  test("someone who may only read it prints it too, from an item named by its words alone", async () => {
    const printed: Array<Printed> = printDialog();

    await renderPage({ canEdit: false });
    await openMoreMenu();

    const print: HTMLElement = menuItem("Print or Save as PDF")!;

    expect(print).toHaveAccessibleName("Print or Save as PDF");
    expect(print).toHaveTextContent(/^Print or Save as PDF$/);
    expect(print).toBeEnabled();

    fireEvent.click(print);

    expect(printed).toHaveLength(1);
    expect(
      printed[0]!.printout!.querySelector(".postmortem-printout-body h2"),
    ).toHaveTextContent("Stored note");
  });

  test("off the page, the browser's Print prints the page again", async () => {
    await renderPage();

    cleanup();

    act(() => {
      window.dispatchEvent(new Event("beforeprint"));
    });

    expect(
      document.querySelector("[data-testid='postmortem-printout']"),
    ).toBeNull();
    expect(document.documentElement).not.toHaveClass("postmortem-printing");

    act(() => {
      window.dispatchEvent(new Event("afterprint"));
    });
  });
});

describe("its comments", () => {
  test("are read for the incident, open threads beside the postmortem", async () => {
    comments = [
      {
        id: "49494949-4949-4949-8949-494949494941",
        note: "Was this the only node affected?",
        quotedText: "Stored note",
        byUserId: ALICE_USER_ID,
        byName: "Alice Smith",
        createdAt: new Date("2026-12-01T10:00:00.000Z"),
      },
      {
        id: "49494949-4949-4949-8949-494949494942",
        note: "Yes, only the primary.",
        threadId: "49494949-4949-4949-8949-494949494941",
        byUserId: ME_ID,
        byName: "Morgan Lee",
        createdAt: new Date("2026-12-01T10:05:00.000Z"),
      },
    ];

    await renderPage();

    const panel: HTMLElement = await screen.findByTestId(
      "postmortem-comments",
      {},
      WAIT,
    );

    expect(
      await within(panel).findByText(
        "Was this the only node affected?",
        {},
        WAIT,
      ),
    ).toBeInTheDocument();
    expect(
      within(panel).getByText("Yes, only the primary."),
    ).toBeInTheDocument();
    expect(within(panel).getByText("1 open thread")).toBeInTheDocument();

    const request: { query: Record<string, unknown> } =
      getListMock.mock.calls.find((call: Array<unknown>): boolean => {
        return (
          (call[0] as { modelType: unknown }).modelType ===
          IncidentPostmortemComment
        );
      })![0] as { query: Record<string, unknown> };

    expect((request.query["incidentId"] as ObjectID).toString()).toBe(
      INCIDENT_ID,
    );
  });

  test("with no discussion yet it stays out of the way: Comments shows it, with the box for the first comment, and hides it again", async () => {
    await renderPage();

    const toggle: HTMLElement = screen.getByTestId(
      "postmortem-comments-toggle",
    );

    expect(screen.queryByTestId("postmortem-comments")).toBeNull();
    expect(toggle).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(toggle);

    expect(
      await screen.findByTestId("postmortem-comments", {}, WAIT),
    ).toBeVisible();
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByPlaceholderText(
        "Write a comment. Type @ to mention someone.",
      ),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("postmortem-comments-close"));

    await waitFor(() => {
      expect(screen.queryByTestId("postmortem-comments")).toBeNull();
    }, WAIT);
  });

  test("a comment on the whole postmortem is saved with the incident and the project", async () => {
    await renderPage();

    fireEvent.click(screen.getByTestId("postmortem-comments-toggle"));

    fireEvent.change(
      await screen.findByPlaceholderText(
        "Write a comment. Type @ to mention someone.",
        {},
        WAIT,
      ),
      { target: { value: "Can we add the graph?" } },
    );
    fireEvent.click(screen.getByTestId("postmortem-comment-page-submit"));

    await waitFor(() => {
      expect(createdOf(IncidentPostmortemComment)).toHaveLength(1);
    }, WAIT);

    const saved: IncidentPostmortemComment = createdOf(
      IncidentPostmortemComment,
    )[0]!;

    expect(saved.note).toBe("Can we add the graph?");
    expect(saved.incidentId?.toString()).toBe(INCIDENT_ID);
    expect(saved.projectId?.toString()).toBe(PROJECT_ID);
    expect(saved.threadId).toBeUndefined();
    expect(saved.mentionedUserIds).toEqual([]);
  });
});

describe("for someone who may not edit the incident", () => {
  test("Generate with AI, Apply Template and the timeline are locked, like Edit Publishing", async () => {
    permissionsForTest = VIEWER;
    templates = [{ id: "t-1", name: "Standard review", note: "## Impact" }];

    await renderPage({ canEdit: false });

    expect(cardButton("Edit Publishing")).toBeDisabled();

    await openMoreMenu();

    expect(menuItem("Insert Incident Timeline")).toHaveAttribute(
      "aria-disabled",
      "true",
    );

    const applyTemplate: HTMLElement = menuItem("Apply Template")!;
    const generate: HTMLElement = menuItem("Generate with AI")!;

    expect(applyTemplate).toHaveAttribute("aria-disabled", "true");
    expect(generate).toHaveAttribute("aria-disabled", "true");

    fireEvent.click(generate);
    fireEvent.click(applyTemplate);

    expect(screen.queryByTestId("ai-modal")).toBeNull();
    expect(screen.queryByTestId("modal")).toBeNull();
  });

  test("the status is drawn without its menu: they can read where it stands", async () => {
    permissionsForTest = VIEWER;

    await renderPage({ canEdit: false });

    const pill: HTMLElement = await screen.findByTestId(
      "postmortem-status-pill",
      {},
      WAIT,
    );

    await waitFor(() => {
      expect(pill).toHaveTextContent("Draft");
    }, WAIT);
    expect(
      screen.queryByRole("button", { name: /Postmortem status: Draft/ }),
    ).toBeNull();
  });
});

describe("Edit Publishing", () => {
  async function openEditor(): Promise<void> {
    await renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: "Edit Publishing" }, WAIT),
    );

    await screen.findByText("Edit Publishing", { selector: "h3" }, WAIT);
    await within(dialog()).findByRole(
      "switch",
      { name: "Publish on Status Page" },
      WAIT,
    );
  }

  test("asks for the attachments and the status page, on one page: never for what the postmortem says", async () => {
    await openEditor();

    expect(
      within(dialog()).getByText("Postmortem Attachments"),
    ).toBeInTheDocument();
    expect(within(dialog()).queryByText("Postmortem Note")).toBeNull();
    // One page: nothing to go Next to.
    expect(
      within(dialog()).queryByTestId("modal-footer-next-button"),
    ).toBeNull();
  });

  test("asks Publish on Status Page first, and nothing else while it is off", async () => {
    await openEditor();

    expect(publishSwitch()).toHaveAttribute("aria-checked", "false");
    expect(
      within(dialog()).queryByRole("checkbox", { name: /Notify Subscribers/ }),
    ).toBeNull();
    expect(publishedAtInput()).toBeNull();
  });

  test("switched on, it asks Notify Subscribers, then Published At, set to now", async () => {
    await openEditor();

    const before: number = Date.now();

    fireEvent.click(publishSwitch());

    const notify: HTMLElement = await within(dialog()).findByRole(
      "checkbox",
      { name: /Notify Subscribers/ },
      WAIT,
    );

    expect(notify).toBeChecked();

    const publishedAt: HTMLInputElement | null = publishedAtInput();

    expect(publishedAt).not.toBeNull();
    expect(publishedAt!.value).not.toBe("");

    // In the order asked: the switch, Notify Subscribers, Published At.
    expect(
      publishSwitch().compareDocumentPosition(notify) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      notify.compareDocumentPosition(publishedAt!) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    fireEvent.click(within(dialog()).getByTestId("modal-footer-submit-button"));

    const saved: Record<string, unknown> = await savedIncident();

    expect(saved["showPostmortemOnStatusPage"]).toBe(true);
    expect(saved["notifySubscribersOnPostmortemPublished"]).toBe(true);

    const postedAt: number = new Date(
      saved["postmortemPostedAt"] as Date,
    ).getTime();

    // The minute it was switched on (the field holds minutes).
    expect(postedAt).toBeGreaterThan(before - 2 * 60 * 1000);
    expect(postedAt).toBeLessThanOrEqual(Date.now() + 60 * 1000);
  });

  test("switched on and off again, nothing about publishing is saved", async () => {
    await openEditor();

    fireEvent.click(publishSwitch());
    await within(dialog()).findByRole(
      "checkbox",
      { name: /Notify Subscribers/ },
      WAIT,
    );

    fireEvent.click(publishSwitch());

    await waitFor(() => {
      expect(publishedAtInput()).toBeNull();
    }, WAIT);

    fireEvent.click(within(dialog()).getByTestId("modal-footer-submit-button"));

    const saved: Record<string, unknown> = await savedIncident();

    expect(saved["showPostmortemOnStatusPage"]).toBe(false);
    // Not the time it was switched on for a moment.
    expect(saved["postmortemPostedAt"] ?? null).toBeNull();
  });

  test("a published postmortem shows its own time, and switching it off keeps that time stored", async () => {
    stored = PUBLISHED;

    await openEditor();

    expect(publishSwitch()).toHaveAttribute("aria-checked", "true");
    expect(publishedAtInput()!.value).not.toBe("");

    fireEvent.click(publishSwitch());

    await waitFor(() => {
      expect(publishedAtInput()).toBeNull();
    }, WAIT);

    fireEvent.click(within(dialog()).getByTestId("modal-footer-submit-button"));

    const saved: Record<string, unknown> = await savedIncident();

    expect(saved["showPostmortemOnStatusPage"]).toBe(false);
    expect(new Date(saved["postmortemPostedAt"] as Date).toISOString()).toBe(
      POSTED_AT.toISOString(),
    );
  });
});

describe("the Publishing card", () => {
  test("an unpublished postmortem shows no publishing details", async () => {
    stored = UNPUBLISHED;

    await renderPage();

    expect(
      screen.getByText("Postmortem visible on Status Page?"),
    ).toBeVisible();
    expect(screen.queryByText("Postmortem Published At")).toBeNull();
    expect(screen.queryByText("Notify Subscribers")).toBeNull();
    expect(screen.queryByText("Subscriber Notification Status")).toBeNull();
  });

  test("a published postmortem shows whether subscribers heard of it, then its time", async () => {
    stored = PUBLISHED;

    await renderPage();

    const visible: HTMLElement = screen.getByText(
      "Postmortem visible on Status Page?",
    );
    const notify: HTMLElement = await screen.findByText(
      "Notify Subscribers",
      {},
      WAIT,
    );
    const status: HTMLElement = screen.getByText(
      "Subscriber Notification Status",
    );
    const postedAt: HTMLElement = screen.getByText("Postmortem Published At");

    expect(
      visible.compareDocumentPosition(notify) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      notify.compareDocumentPosition(status) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      status.compareDocumentPosition(postedAt) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("published without notifying subscribers, it shows no notification status", async () => {
    stored = { ...PUBLISHED, notifySubscribers: false };

    await renderPage();

    await screen.findByText("Postmortem Published At", {}, WAIT);

    expect(screen.queryByText("Subscriber Notification Status")).toBeNull();
  });

  /*
   * A postmortem published while its incident is hidden is not skipped for
   * good: it is sent when the incident is made visible on status pages
   * (IncidentPostmortemPublication.isShownByUpdate). Its status says so,
   * rather than "Notifications skipped.", and its details say why.
   */
  describe("published while the incident is hidden", () => {
    const WAITING: StoredPostmortem = {
      ...PUBLISHED,
      isIncidentVisible: false,
      notificationStatus: StatusPageSubscriberNotificationStatus.Skipped,
      notificationMessage: IncidentPostmortemPublication.hiddenIncidentMessage,
    };

    test("reads as not sent yet, waiting for the incident, and its details say it is sent when the incident is made visible", async () => {
      stored = WAITING;

      await renderPage();

      expect(
        await screen.findByText(
          IncidentPostmortemPublication.hiddenIncidentLabel,
          {},
          WAIT,
        ),
      ).toBeVisible();
      expect(screen.queryByText("Notifications skipped.")).toBeNull();

      fireEvent.click(screen.getByRole("button", { name: "more details" }));

      expect(
        await screen.findByText(
          IncidentPostmortemPublication.hiddenIncidentMessage,
          {},
          WAIT,
        ),
      ).toBeVisible();
    });

    test("a private incident is hidden whatever its switch says: switched on, its postmortem still reads as not sent yet", async () => {
      stored = { ...WAITING, isIncidentVisible: true, isIncidentPrivate: true };

      await renderPage();

      expect(
        await screen.findByText(
          IncidentPostmortemPublication.hiddenIncidentLabel,
          {},
          WAIT,
        ),
      ).toBeVisible();
      expect(screen.queryByText("Notifications skipped.")).toBeNull();
    });

    /*
     * The words an earlier release skipped it with. The upgrade
     * (MarkPostmortemsWaitingForHiddenIncidents) gave every one whose
     * incident was still hidden the words of a postmortem that waits; the
     * ones it left were on incidents shown since without anyone being told,
     * and they stay skipped.
     */
    test("the words an earlier release skipped it with read as skipped", async () => {
      stored = {
        ...WAITING,
        notificationMessage:
          "Incident is not visible on status page. Skipping notifications to subscribers.",
      };

      await renderPage();

      expect(
        await screen.findByText("Notifications skipped.", {}, WAIT),
      ).toBeVisible();
      expect(
        screen.queryByText(IncidentPostmortemPublication.hiddenIncidentLabel),
      ).toBeNull();
    });

    test("once the incident is visible - and not private - it reads as skipped: making it visible is what would have sent it", async () => {
      stored = { ...WAITING, isIncidentVisible: true };

      await renderPage();

      expect(
        await screen.findByText("Notifications skipped.", {}, WAIT),
      ).toBeVisible();
      expect(
        screen.queryByText(IncidentPostmortemPublication.hiddenIncidentLabel),
      ).toBeNull();
    });

    test("a skip for another reason reads as skipped", async () => {
      stored = {
        ...WAITING,
        notificationMessage: IncidentPostmortemPublication.notShownMessage,
      };

      await renderPage();

      expect(
        await screen.findByText("Notifications skipped.", {}, WAIT),
      ).toBeVisible();
      expect(
        screen.queryByText(IncidentPostmortemPublication.hiddenIncidentLabel),
      ).toBeNull();
    });

    test("one queued once the incident was shown reads as sending soon", async () => {
      stored = {
        ...WAITING,
        isIncidentVisible: true,
        notificationStatus: StatusPageSubscriberNotificationStatus.Pending,
        notificationMessage: IncidentPostmortemPublication.shownQueuedMessage,
      };

      await renderPage();

      expect(await screen.findByText("Sending Soon", {}, WAIT)).toBeVisible();
    });

    test("the card reads the incident's visibility and whether it is private along with the notification", async () => {
      stored = WAITING;

      await renderPage();

      const select: Record<string, unknown> = (
        getItemMock.mock.calls.find((call: Array<unknown>): boolean => {
          return Boolean(
            (call[0] as { select: Record<string, unknown> }).select[
              "isVisibleOnStatusPage"
            ],
          );
        })![0] as { select: Record<string, unknown> }
      ).select;

      expect(select["isVisibleOnStatusPage"]).toBe(true);
      expect(select["isPrivate"]).toBe(true);
      expect(
        select["subscriberNotificationStatusMessageOnPostmortemPublished"],
      ).toBe(true);
    });
  });

  test("the attachments come first, then the status page", async () => {
    stored = UNPUBLISHED;

    await renderPage();

    const attachments: HTMLElement = screen.getByText(
      "No postmortem attachments uploaded for this incident.",
    );
    const visible: HTMLElement = screen.getByText(
      "Postmortem visible on Status Page?",
    );

    expect(
      attachments.compareDocumentPosition(visible) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });
});

describe("where the postmortem stands, and who owns it", () => {
  test("its status is a pill above the postmortem, read from the incident", async () => {
    stored = { ...UNPUBLISHED, statusId: DRAFT_ID };

    await renderPage();

    const summary: HTMLElement = await screen.findByTestId(
      "postmortem-summary",
      {},
      WAIT,
    );

    expect(within(summary).getByText("Status")).toBeInTheDocument();
    await waitFor(() => {
      expect(
        within(summary).getByTestId("postmortem-status-pill"),
      ).toHaveTextContent("Draft");
    }, WAIT);

    // The incident is read with its status.
    expect(
      getItemMock.mock.calls.some((call: Array<unknown>): boolean => {
        return Boolean(
          (call[0] as { select: Record<string, unknown> }).select[
            "postmortemStatusId"
          ],
        );
      }),
    ).toBe(true);
  });

  test("an incident with no status yet reads as not started", async () => {
    stored = { ...UNPUBLISHED, statusId: null };

    await renderPage();

    await waitFor(() => {
      expect(screen.getByTestId("postmortem-status-pill")).toHaveTextContent(
        "Not Started",
      );
    }, WAIT);
  });

  test("its menu offers every status not archived, the current one ticked, and moves it at once", async () => {
    await renderPage();

    fireEvent.click(
      await screen.findByRole(
        "button",
        { name: /Postmortem status: Draft/ },
        WAIT,
      ),
    );

    const options: Array<HTMLElement> = await screen.findAllByTestId(
      "postmortem-status-option",
      {},
      WAIT,
    );

    expect(
      options.map((option: HTMLElement): string => {
        return option.textContent || "";
      }),
    ).toEqual(["Not Started", "Draft", "Completed", "Not Needed"]);
    expect(
      screen.getByRole("menuitemradio", { name: "Draft" }),
    ).toHaveAttribute("aria-checked", "true");

    fireEvent.click(screen.getByRole("menuitemradio", { name: "Completed" }));

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalled();
    }, WAIT);

    const update: {
      id: ObjectID;
      data: Record<string, unknown>;
      modelType: unknown;
    } = updateByIdMock.mock.calls[0]![0] as {
      id: ObjectID;
      data: Record<string, unknown>;
      modelType: unknown;
    };

    expect(update.modelType).toBe(Incident);
    expect(update.id.toString()).toBe(INCIDENT_ID);
    expect((update.data["postmortemStatusId"] as ObjectID).toString()).toBe(
      COMPLETED_ID,
    );
    // Nothing else is written: not the note, not the status page switch.
    expect(Object.keys(update.data)).toEqual(["postmortemStatusId"]);

    await waitFor(() => {
      expect(screen.getByTestId("postmortem-status-pill")).toHaveTextContent(
        "Completed",
      );
    }, WAIT);
  });

  test("a move the server refuses is put back, with the reason", async () => {
    updateByIdMock.mockRejectedValue(new Error("Not allowed to move it."));

    await renderPage();

    fireEvent.click(
      await screen.findByRole(
        "button",
        { name: /Postmortem status: Draft/ },
        WAIT,
      ),
    );
    fireEvent.click(
      await screen.findByRole("menuitemradio", { name: "Not Needed" }, WAIT),
    );

    expect(
      await screen.findByTestId("postmortem-status-error", {}, WAIT),
    ).toHaveTextContent("Could not change the postmortem's status.");
    expect(screen.getByTestId("postmortem-status-pill")).toHaveTextContent(
      "Draft",
    );
  });

  test("its owners are the incident's, by name, with Add owners right there - no link away to the Owners page", async () => {
    owners = { users: ["Alice Smith"], teams: ["Database Team"] };

    await renderPage();

    const ownersElement: HTMLElement = await screen.findByTestId(
      "postmortem-owners",
      {},
      WAIT,
    );

    await waitFor(() => {
      expect(ownersElement).toHaveTextContent("Alice Smith, Database Team");
    }, WAIT);

    const summary: HTMLElement = screen.getByTestId("postmortem-summary");

    expect(within(summary).queryByRole("link")).toBeNull();
    expect(within(summary).queryByText("Change owners")).toBeNull();
    expect(
      within(summary).getByRole("button", { name: "Add owners" }),
    ).toHaveAttribute("data-testid", "postmortem-add-more-owners");

    // Read for this incident, in this project.
    const ownerRequest: Array<unknown> | undefined =
      getListMock.mock.calls.find((call: Array<unknown>): boolean => {
        return (
          (call[0] as { modelType: unknown }).modelType === IncidentOwnerUser
        );
      });

    expect(
      (
        (ownerRequest![0] as { query: Record<string, unknown> }).query[
          "incidentId"
        ] as ObjectID
      ).toString(),
    ).toBe(INCIDENT_ID);
  });

  test("someone who may not change the incident's owners sees them, with nothing to add or change them", async () => {
    owners = { users: ["Alice Smith"], teams: [] };
    permissionsForTest = VIEWER;

    await renderPage();

    await waitFor(() => {
      expect(screen.getByTestId("postmortem-owners")).toHaveTextContent(
        "Alice Smith",
      );
    }, WAIT);

    const summary: HTMLElement = screen.getByTestId("postmortem-summary");

    expect(within(summary).queryByRole("link")).toBeNull();
    expect(
      within(summary).queryByRole("button", { name: "Add owners" }),
    ).toBeNull();
  });

  test("with no owners it says so, and offers to add them right there", async () => {
    owners = { users: [], teams: [] };

    await renderPage();

    expect(
      await screen.findByText("No owners yet.", {}, WAIT),
    ).toBeInTheDocument();

    const summary: HTMLElement = screen.getByTestId("postmortem-summary");

    expect(
      within(summary).getByRole("button", { name: "Add owners" }),
    ).toHaveAttribute("data-testid", "postmortem-add-owners");
    expect(within(summary).queryByRole("link")).toBeNull();
  });

  test("Add owners opens the Add owners list right there, and a pick makes them an owner of the incident", async () => {
    owners = { users: ["Alice Smith"], teams: ["Database Team"] };
    createOrUpdateMock.mockImplementation(
      async (...args: Array<unknown>): Promise<unknown> => {
        const request: { modelType: unknown } = args[0] as {
          modelType: unknown;
        };

        // The server adds the row; the page's next read names the team.
        if (request.modelType === IncidentOwnerTeam) {
          owners = { users: owners.users, teams: [...owners.teams, "SRE"] };
        }

        return { data: {} };
      },
    );

    await renderPage();

    await waitFor(() => {
      expect(screen.getByTestId("postmortem-owners")).toHaveTextContent(
        "Alice Smith, Database Team",
      );
    }, WAIT);

    fireEvent.click(
      within(screen.getByTestId("postmortem-summary")).getByRole("button", {
        name: "Add owners",
      }),
    );

    const list: HTMLElement = await screen.findByRole(
      "dialog",
      { name: "Add owners" },
      WAIT,
    );

    // Alice Smith and the Database Team own it already: left out.
    await waitFor(() => {
      expect(
        within(list)
          .getAllByRole("option")
          .map((option: HTMLElement): string | null => {
            return option.getAttribute("data-id");
          }),
      ).toEqual([BOB_USER_ID, SRE_TEAM_ID]);
    }, WAIT);

    fireEvent.click(within(list).getByText("SRE"));

    await within(list).findByText("Added SRE.", {}, WAIT);

    const added: Array<unknown> | undefined =
      createOrUpdateMock.mock.calls.find((call: Array<unknown>): boolean => {
        return (
          (call[0] as { modelType: unknown }).modelType === IncidentOwnerTeam
        );
      });
    const row: IncidentOwnerTeam = (added![0] as { model: IncidentOwnerTeam })
      .model;

    expect(row.incidentId?.toString()).toBe(INCIDENT_ID);
    expect(row.projectId?.toString()).toBe(PROJECT_ID);
    expect(row.teamId?.toString()).toBe(SRE_TEAM_ID);
    // Nobody is told by the page: the server tells the new owner.
    expect(row.isOwnerNotified).toBeUndefined();

    // The page reads the incident's owners again, and names the team.
    await waitFor(() => {
      expect(screen.getByTestId("postmortem-owners")).toHaveTextContent(
        "Alice Smith, Database Team, SRE",
      );
    }, WAIT);
    // The list stays open for the next pick.
    expect(screen.getByRole("dialog", { name: "Add owners" })).toBe(list);
  });

  test("more than three owners are named three, and how many more", async () => {
    owners = {
      users: ["Alice Smith", "Bob Jones", "Carol White", "Dan Brown"],
      teams: ["SRE"],
    };

    await renderPage();

    await waitFor(() => {
      expect(screen.getByTestId("postmortem-owners")).toHaveTextContent(
        "Alice Smith, Bob Jones, Carol White and 2 more owners",
      );
    }, WAIT);
  });
});
