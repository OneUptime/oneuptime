/*
 * Offline fixture for the postmortems of every incident: Incidents ->
 * Postmortems (Pages/Incidents/Postmortems), an incident's Postmortem page
 * (Pages/Incidents/View/Postmortem), Incidents -> Action Items
 * (Pages/Incidents/ActionItems) and Incidents -> Settings -> Postmortem
 * Statuses (Pages/Incidents/Settings/IncidentPostmortemStatuses), each in the
 * Dashboard's own frame beside its real side menu. The pages, their tiles,
 * chips, pills, menus and dialogs are the production ones from this branch;
 * only the ModelAPI / API data boundary and the signed-in user's permissions
 * are replaced.
 *
 * Steered by the query string:
 *   - page=list        Incidents -> Postmortems (the default)
 *   - page=tab         an incident's Postmortem page, with incident=1 (a
 *                      written draft, the default), 2 (nothing written yet)
 *                      or 3 (published on the status page)
 *   - page=items       Incidents -> Action Items
 *   - page=settings    Incidents -> Settings -> Postmortem Statuses
 *   - items=1          the first two incidents track action items: with and
 *                      without a priority, an owner, a due date and a link
 *                      to their ticket, one with a very long address
 *                      (always so with page=items)
 *   - custom=1         the project added In Review and archived a status of
 *                      its own (Legacy Done), with incidents in each
 *   - empty=1          the project has no incidents yet
 *   - templates=<n>    how many postmortem templates the project has (2 by
 *                      default)
 *   - ai=off           the project has AI switched off
 *   - role=viewer      may read only (Viewer); the default is a project owner
 *   - fail=move        the next status move is refused, as a server would
 *   - owners=none      nobody owns any incident yet
 *   - fail=owner-add   every owner the postmortem's Add owners list adds is
 *                      refused, as the server refuses a second row for an
 *                      owner
 *   - lang=de          the Dashboard's German words; lang=fa its Persian
 *                      ones, the page right to left
 *   - note=rich        the postmortem written with every kind of block it
 *                      holds - a table, tasks, code, a quote, a link, a
 *                      picture - so its printout shows them all (#13585)
 *   - note=long        a postmortem of some 22 pages, as a large team signs
 *                      one off, with threads=<n> open threads on its words
 *                      (200 by default) and two on the whole of it, and
 *                      Bob Jones to answer them as the page is read:
 *                      window.__fixture.bob (#16271)
 *   - theme=dark       dark mode (set before the bundle by server.js)
 *   - collaborator=bob Bob Jones writes the postmortem too: his cursor
 *                      shows, and he types a sentence into it (#12070)
 *   - live=readonly    the live postmortem lets the page read it, not
 *                      change it; live=refused refuses the page outright
 *   - frame=app        the page inside the app's own frame, as src/App.tsx
 *                      draws it: the real master page
 *                      (Common/UI/Components/MasterPage), its stand-in
 *                      header and product bar sticky over the page as it
 *                      scrolls, their height published as
 *                      --app-header-height (#13602)
 *
 * The postmortem is the live document a page edits together with everyone
 * else on it (LiveDocument.js, in place of Realtime.openPostmortemDocument):
 * every edit the page sends is counted on window.__fixture.documentUpdates,
 * and window.__fixture.markdown() reads it as Markdown.
 *
 * What the pages send is recorded on window.__fixture: `updates` (each
 * updateById: model, id, data as JSON) and `saves` (each createOrUpdate), so
 * the spec checks what was sent, not only what was drawn. The tables answer
 * from in-memory records, which a move changes: the counts, the rows and the
 * pills read the new status, as they would from the server.
 */
import "Common/UI/Styles/Theme.css";
import React from "react";
import { createRoot } from "react-dom/client";
import {
  BrowserRouter,
  Route as PageRoute,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import i18next from "i18next";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { setPageLanguage } from "Common/UI/Utils/PageLanguage";
import { initReactI18next } from "react-i18next";
import PostmortemsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Postmortems";
import IncidentPostmortemPage from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Postmortem";
import ActionItemsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/ActionItems";
import PostmortemStatusesPage from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentPostmortemStatuses";
import IncidentsSideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/SideMenu";
import IncidentViewSideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/SideMenu";
import Page from "Common/UI/Components/Page/Page";
import MasterPage from "Common/UI/Components/MasterPage/MasterPage";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import IncidentPostmortemActionItem from "Common/Models/DatabaseModels/IncidentPostmortemActionItem";
import IncidentPostmortemStatus from "Common/Models/DatabaseModels/IncidentPostmortemStatus";
import IncidentPostmortemTemplate from "Common/Models/DatabaseModels/IncidentPostmortemTemplate";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Label from "Common/Models/DatabaseModels/Label";
import Project from "Common/Models/DatabaseModels/Project";
import Team from "Common/Models/DatabaseModels/Team";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import User from "Common/Models/DatabaseModels/User";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import Includes from "Common/Types/BaseDatabase/Includes";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import Color from "Common/Types/Color";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Realtime from "Common/UI/Utils/Realtime";
import API from "Common/UI/Utils/API/API";
import Name from "Common/Types/Name";
import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import IncidentPostmortemVersion from "Common/Models/DatabaseModels/IncidentPostmortemVersion";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import IncidentInternalNote from "Common/Models/DatabaseModels/IncidentInternalNote";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import PostmortemVersionKind from "Common/Types/Incident/PostmortemVersionKind";
import { createLiveDocument } from "./LiveDocument";
import { writeLongPostmortem } from "./LongPostmortem";
import { countByGroupOf } from "../../SuiteHelpers/CountByGroupAnswers";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import PermissionUtil from "Common/UI/Utils/Permission";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";

const PROJECT_ID = "10000000-0000-4000-8000-0000000000a1";
const USER_ID = "30000000-0000-4000-8000-0000000000c1";

const params = new URLSearchParams(window.location.search);
const pageName = ["list", "tab", "items", "settings"].includes(
  params.get("page"),
)
  ? params.get("page")
  : "list";
const role = params.get("role") === "viewer" ? "viewer" : "owner";
const isEmpty = params.get("empty") === "1";
const withCustom = params.get("custom") === "1";
const withActionItems = params.get("items") === "1" || pageName === "items";
const templateCount = Math.min(
  2,
  Math.max(0, Number(params.get("templates") ?? 2)),
);
const language = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
let failNextMove = params.get("fail") === "move";
const failOwnerAdds = params.get("fail") === "owner-add";
const isOwnedByNobody = params.get("owners") === "none";
const isInAppFrame = params.get("frame") === "app";

window.__fixture = {
  updates: [],
  saves: [],
  documentUpdates: 0,
  collaboratorDone: false,
};

// ---- who is signed in -------------------------------------------------------

const HELD = {
  owner: [Permission.ProjectOwner],
  viewer: [Permission.Viewer, Permission.ProjectUser],
}[role];

UserUtil.isMasterAdmin = () => false;
UserUtil.getUserId = () => new ObjectID(USER_ID);
UserUtil.getName = () => new Name("Alice Smith");
UserUtil.getEmail = () => null;
PermissionUtil.getAllPermissions = () => HELD;
PermissionUtil.getProjectPermissions = () => ({
  _type: "UserTenantAccessPermission",
  projectId: new ObjectID(PROJECT_ID),
  permissions: HELD.map((permission) => ({
    _type: "UserPermission",
    permission,
    labelIds: [],
    isBlockPermission: false,
  })),
});
PermissionUtil.getGlobalPermissions = () => ({
  _type: "UserGlobalAccessPermission",
  globalPermissions: [
    Permission.Public,
    Permission.User,
    Permission.CurrentUser,
  ],
  projectIds: [new ObjectID(PROJECT_ID)],
});
ProjectUtil.getCurrentProjectId = () => new ObjectID(PROJECT_ID);
ProjectUtil.getCurrentPlan = () => PlanType.Growth;
// The project the dashboard has selected, which Enable AI is read off (ai=off).
ProjectUtil.getCurrentProject = () => ({
  _id: PROJECT_ID,
  name: "Acme Production",
  enableAi: params.get("ai") !== "off",
});
ModelAPI.getCommonHeaders = () => ({ tenantid: PROJECT_ID });

// ---- what the server holds ---------------------------------------------------

function record(ModelType, fields) {
  const item = new ModelType();
  item._id = fields._id;
  item.id = new ObjectID(fields._id);
  item.createdAt = new Date("2026-10-10T09:00:00Z");
  item.updatedAt = new Date("2026-10-12T09:00:00Z");
  for (const [key, value] of Object.entries(fields)) {
    if (value !== undefined) {
      item[key] = value;
    }
  }
  return item;
}

const project = record(Project, {
  _id: PROJECT_ID,
  name: "Acme Production",
  enableAi: params.get("ai") !== "off",
});

function status(number, name, color, order, flags, description) {
  return record(IncidentPostmortemStatus, {
    _id: `a0000000-0000-4000-8000-00000000000${number}`,
    projectId: new ObjectID(PROJECT_ID),
    name: name,
    color: new Color(color),
    order: order,
    description: description,
    isNotStartedStatus: false,
    isDraftStatus: false,
    isCompletedStatus: false,
    isArchived: false,
    ...flags,
  });
}

// The four a project starts with; custom=1 adds In Review and an archived one.
const STATUSES = [
  status(
    1,
    "Not Started",
    "#6b7280",
    1,
    { isNotStartedStatus: true },
    "Nobody has written this postmortem yet.",
  ),
  status(
    2,
    "Draft",
    "#ffbf53",
    2,
    { isDraftStatus: true },
    "The postmortem is being written.",
  ),
  ...(withCustom
    ? [
        status(
          5,
          "In Review",
          "#3b82f6",
          3,
          {},
          "The postmortem is written and waiting for the team's review.",
        ),
      ]
    : []),
  status(
    3,
    "Completed",
    "#2ab57d",
    withCustom ? 4 : 3,
    { isCompletedStatus: true },
    "The postmortem is written and done.",
  ),
  status(
    4,
    "Not Needed",
    "#c2c2c2",
    withCustom ? 5 : 4,
    {},
    "This incident does not need a postmortem.",
  ),
  ...(withCustom
    ? [
        status(
          6,
          "Legacy Done",
          "#8b5cf6",
          6,
          { isArchived: true },
          "From the old process.",
        ),
      ]
    : []),
];

function statusNumbered(number) {
  return STATUSES.find((candidate) => candidate._id.endsWith(`0${number}`));
}

const SEVERITIES = [
  record(IncidentSeverity, {
    _id: "50000000-0000-4000-8000-0000000000e1",
    name: "Critical",
    color: new Color("#dc2626"),
    order: 1,
    isArchived: false,
  }),
  record(IncidentSeverity, {
    _id: "50000000-0000-4000-8000-0000000000e2",
    name: "Major",
    color: new Color("#ea580c"),
    order: 2,
    isArchived: false,
  }),
  record(IncidentSeverity, {
    _id: "50000000-0000-4000-8000-0000000000e3",
    name: "Minor",
    color: new Color("#ca8a04"),
    order: 3,
    isArchived: false,
  }),
];

const STATES = [
  record(IncidentState, {
    _id: "51000000-0000-4000-8000-0000000000e1",
    name: "Identified",
    color: new Color("#dc2626"),
    order: 1,
    isCreatedState: true,
    isArchived: false,
  }),
  record(IncidentState, {
    _id: "51000000-0000-4000-8000-0000000000e2",
    name: "Acknowledged",
    color: new Color("#ffbf53"),
    order: 2,
    isAcknowledgedState: true,
    isArchived: false,
  }),
  record(IncidentState, {
    _id: "51000000-0000-4000-8000-0000000000e3",
    name: "Resolved",
    color: new Color("#2ab57d"),
    order: 3,
    isResolvedState: true,
    isArchived: false,
  }),
];

const LABELS = [
  record(Label, {
    _id: "60000000-0000-4000-8000-0000000000f1",
    name: "production",
    color: new Color("#4f46e5"),
    isArchived: false,
  }),
  record(Label, {
    _id: "60000000-0000-4000-8000-0000000000f2",
    name: "database",
    color: new Color("#0d9488"),
    isArchived: false,
  }),
];

const USERS = [
  record(User, {
    _id: USER_ID,
    name: "Alice Smith",
    email: "alice@acme.test",
  }),
  record(User, {
    _id: "30000000-0000-4000-8000-0000000000c2",
    name: "Bob Jones",
    email: "bob@acme.test",
  }),
];

const TEAMS = [
  record(Team, {
    _id: "31000000-0000-4000-8000-0000000000c1",
    name: "SRE",
  }),
  record(Team, {
    _id: "31000000-0000-4000-8000-0000000000c2",
    name: "Database Team",
  }),
];

const PLAIN_NOTE = `## Summary

The primary Postgres node ran out of disk space at 09:12 UTC. Writes failed for 23 minutes, and the checkout API returned errors to about 4% of customers.

## Action items

1. Alert at 80% disk usage instead of 95%.
2. Automate WAL archiving to object storage.`;

const RICH_NOTE = `## Summary

The primary Postgres node ran out of disk space at 09:12 UTC. Writes failed for 23 minutes, and the checkout API returned errors to about **4% of customers**. The [runbook](https://runbooks.acme.test/postgres-disk) has the steps that brought it back.

## Timeline

| Time (UTC) | What happened |
| --- | --- |
| 09:12 | The primary's disk filled up, and writes failed. |
| 09:16 | Alice Smith acknowledged the page. |
| 09:35 | Old WAL files were removed, and writes recovered. |

## Root cause

WAL archiving had failed since the bucket's credentials were rotated, so WAL files piled up on the primary:

![Disk usage on the primary, 08:00 to 10:00 UTC](/pictures/disk-usage.svg)

\`\`\`
LOG:  archive command failed with exit code 1
DETAIL:  The failed archive command was: wal-g wal-push /var/lib/postgresql/16/main/pg_wal/000000010000000A000000F3 --config /etc/wal-g/config.json
\`\`\`

> The 95% disk alert went to a channel nobody watches at night.

## Action items

- [x] Alert at 80% disk usage instead of 95%.
- [ ] Automate WAL archiving to object storage.
- [ ] Page the on-call engineer, not a channel, for disk alerts.`;

// note=long: the postmortem, and the threads on its words (LongPostmortem.js).
const LONG_POSTMORTEM =
  params.get("note") === "long"
    ? writeLongPostmortem(Math.max(0, Number(params.get("threads") ?? 200)))
    : null;

const NOTE = LONG_POSTMORTEM
  ? LONG_POSTMORTEM.markdown
  : params.get("note") === "rich"
    ? RICH_NOTE
    : PLAIN_NOTE;

function incident(number, fields) {
  const postmortemStatus = statusNumbered(fields.statusNumber);
  delete fields.statusNumber;

  return record(Incident, {
    _id: `b0000000-0000-4000-8000-00000000010${number}`,
    projectId: new ObjectID(PROJECT_ID),
    incidentNumber: 100 + number,
    incidentNumberWithPrefix: `INC-${100 + number}`,
    declaredAt: new Date(Date.UTC(2026, 9, 21 - number, 9, 12)),
    createdAt: new Date(Date.UTC(2026, 9, 21 - number, 9, 12)),
    showPostmortemOnStatusPage: false,
    notifySubscribersOnPostmortemPublished: true,
    isVisibleOnStatusPage: true,
    isPrivate: false,
    postmortemAttachments: [],
    labels: [],
    postmortemStatus: postmortemStatus,
    postmortemStatusId: new ObjectID(postmortemStatus._id),
    ...fields,
  });
}

/*
 * Six incidents: three not started, a draft, a completed one published on
 * the status page and one that needs no postmortem; custom=1 adds one in
 * review and one in the archived status.
 */
const INCIDENTS = isEmpty
  ? []
  : [
      incident(1, {
        title: "Checkout API errors after Postgres disk filled up",
        incidentSeverity: SEVERITIES[0],
        currentIncidentState: STATES[2],
        postmortemNote: NOTE,
        labels: [LABELS[0], LABELS[1]],
        statusNumber: 2,
      }),
      incident(2, {
        title: "Payments webhook delays",
        incidentSeverity: SEVERITIES[1],
        currentIncidentState: STATES[2],
        statusNumber: 1,
      }),
      incident(3, {
        title: "Login page down in EU region",
        incidentSeverity: SEVERITIES[0],
        currentIncidentState: STATES[2],
        postmortemNote: NOTE,
        showPostmortemOnStatusPage: true,
        postmortemPostedAt: new Date("2026-10-19T15:00:00Z"),
        labels: [LABELS[0]],
        statusNumber: 3,
      }),
      incident(4, {
        title: "Slow search results",
        incidentSeverity: SEVERITIES[2],
        currentIncidentState: STATES[2],
        statusNumber: 4,
      }),
      incident(5, {
        title:
          "Elevated 5xx on the public API gateway after the 14.0.80 deploy",
        incidentSeverity: SEVERITIES[1],
        currentIncidentState: STATES[1],
        labels: [LABELS[0]],
        statusNumber: 1,
      }),
      incident(6, {
        title: "Background jobs backlog",
        incidentSeverity: SEVERITIES[2],
        currentIncidentState: STATES[0],
        statusNumber: 1,
      }),
      ...(withCustom
        ? [
            incident(7, {
              title: "Certificate expired on status.acme.test",
              incidentSeverity: SEVERITIES[0],
              currentIncidentState: STATES[2],
              postmortemNote: NOTE,
              statusNumber: 5,
            }),
            incident(8, {
              title: "Old outage from before the new process",
              incidentSeverity: SEVERITIES[2],
              currentIncidentState: STATES[2],
              statusNumber: 6,
            }),
          ]
        : []),
    ];

// Alice owns the first and third; the Database Team the first; SRE the fifth.
const OWNER_USERS =
  isEmpty || isOwnedByNobody
    ? []
    : [
        record(IncidentOwnerUser, {
          _id: "c0000000-0000-4000-8000-000000000001",
          incidentId: new ObjectID(INCIDENTS[0]._id),
          userId: new ObjectID(USERS[0]._id),
          user: USERS[0],
        }),
        record(IncidentOwnerUser, {
          _id: "c0000000-0000-4000-8000-000000000002",
          incidentId: new ObjectID(INCIDENTS[1]._id),
          userId: new ObjectID(USERS[1]._id),
          user: USERS[1],
        }),
        record(IncidentOwnerUser, {
          _id: "c0000000-0000-4000-8000-000000000003",
          incidentId: new ObjectID(INCIDENTS[2]._id),
          userId: new ObjectID(USERS[0]._id),
          user: USERS[0],
        }),
      ];

const OWNER_TEAMS =
  isEmpty || isOwnedByNobody
    ? []
    : [
        record(IncidentOwnerTeam, {
          _id: "c1000000-0000-4000-8000-000000000001",
          incidentId: new ObjectID(INCIDENTS[0]._id),
          teamId: new ObjectID(TEAMS[1]._id),
          team: TEAMS[1],
        }),
        record(IncidentOwnerTeam, {
          _id: "c1000000-0000-4000-8000-000000000002",
          incidentId: new ObjectID(INCIDENTS[4]._id),
          teamId: new ObjectID(TEAMS[0]._id),
          team: TEAMS[0],
        }),
      ];

// ---- the first incident's postmortem, written together --------------------

const at = (minutes) => {
  return new Date(Date.UTC(2026, 9, 20, 9, 12 + minutes));
};

// Identified 09:12, acknowledged 09:16, resolved 09:35.
const STATE_TIMELINES = INCIDENTS.length
  ? [
      [STATES[0], 0],
      [STATES[1], 4],
      [STATES[2], 23],
    ].map(([state, minutes], index) => {
      return record(IncidentStateTimeline, {
        _id: `d0000000-0000-4000-8000-00000000000${index + 1}`,
        incidentId: new ObjectID(INCIDENTS[0]._id),
        incidentStateId: new ObjectID(state._id),
        incidentState: state,
        startsAt: at(minutes),
      });
    })
  : [];

const INTERNAL_NOTES = INCIDENTS.length
  ? [
      record(IncidentInternalNote, {
        _id: "d1000000-0000-4000-8000-000000000001",
        incidentId: new ObjectID(INCIDENTS[0]._id),
        note: "Paged the database on-call; disk at 100% on pg-primary-1.",
        createdAt: at(2),
      }),
    ]
  : [];

const PUBLIC_NOTES = INCIDENTS.length
  ? [
      record(IncidentPublicNote, {
        _id: "d2000000-0000-4000-8000-000000000001",
        incidentId: new ObjectID(INCIDENTS[0]._id),
        note: "Some customers cannot check out. We are on it.",
        createdAt: at(6),
        postedAt: at(6),
      }),
    ]
  : [];

const THREAD_ON_WORDS = "e0000000-0000-4000-8000-000000000001";
const THREAD_ON_ALL = "e0000000-0000-4000-8000-000000000002";
const THREAD_RESOLVED = "e0000000-0000-4000-8000-000000000003";

function comment(fields) {
  const by = fields.by;
  delete fields.by;
  return record(IncidentPostmortemComment, {
    incidentId: INCIDENTS.length ? new ObjectID(INCIDENTS[0]._id) : undefined,
    projectId: new ObjectID(PROJECT_ID),
    createdByUserId: new ObjectID(by._id),
    createdByUser: by,
    isResolved: false,
    mentionedUserIds: [],
    ...fields,
  });
}

// The id of the thread numbered `number` of a long postmortem, and of its replies.
const longThreadId = (number, reply = 0) => {
  return `e2000000-0000-4000-8${String(reply).padStart(3, "0")}-${String(number).padStart(12, "0")}`;
};

/*
 * A long postmortem's discussion: a thread on each of its words, some with
 * replies, written by one and answered by the other - then two on the whole
 * postmortem, and one resolved.
 */
const longDiscussion = () => {
  const at = (minutes) => {
    return new Date(Date.UTC(2026, 9, 21, 8, minutes));
  };

  return [
    ...LONG_POSTMORTEM.threads.flatMap((thread, index) => {
      const number = index + 1;

      return [
        comment({
          _id: longThreadId(number),
          by: USERS[index % 2],
          note: thread.note,
          quotedText: thread.words || undefined,
          createdAt: at(number),
        }),
        ...thread.replies.map((reply, replyIndex) => {
          return comment({
            _id: longThreadId(number, replyIndex + 1),
            by: USERS[(index + replyIndex + 1) % 2],
            threadId: new ObjectID(longThreadId(number)),
            note: reply,
            createdAt: at(number + replyIndex + 1),
          });
        }),
      ];
    }),
    comment({
      _id: THREAD_ON_ALL,
      by: USERS[1],
      note: "Can we add the disk usage graph from the hour before?",
      createdAt: at(400),
    }),
    comment({
      _id: "e0000000-0000-4000-8000-000000000004",
      by: USERS[0],
      note: "Ready for sign-off once the open threads are answered.",
      createdAt: at(410),
    }),
    comment({
      _id: THREAD_RESOLVED,
      by: USERS[1],
      note: "Typo in the summary: Postgres, not Postgress.",
      isResolved: true,
      resolvedAt: at(60),
      resolvedByUser: USERS[0],
      createdAt: at(30),
    }),
  ];
};

const COMMENTS = LONG_POSTMORTEM
  ? longDiscussion()
  : INCIDENTS.length
    ? [
        comment({
          _id: THREAD_ON_WORDS,
          by: USERS[1],
          note: "Do we know why the 95% disk alert did not page anyone?",
          quotedText: "ran out of disk space",
          createdAt: new Date("2026-10-21T10:02:00Z"),
        }),
        comment({
          _id: "e0000000-0000-4000-8000-000000000011",
          by: USERS[0],
          threadId: new ObjectID(THREAD_ON_WORDS),
          note: "@Bob Jones it went to the old #db-alerts channel. I added an action item to move it.",
          mentionedUserIds: [USERS[1]._id],
          createdAt: new Date("2026-10-21T10:09:00Z"),
        }),
        comment({
          _id: THREAD_ON_ALL,
          by: USERS[1],
          note: "Can we add the disk usage graph from the hour before?",
          createdAt: new Date("2026-10-21T10:15:00Z"),
        }),
        comment({
          _id: THREAD_RESOLVED,
          by: USERS[1],
          note: "Typo in the summary: Postgres, not Postgress.",
          isResolved: true,
          resolvedAt: new Date("2026-10-21T09:40:00Z"),
          resolvedByUser: USERS[0],
          createdAt: new Date("2026-10-21T09:30:00Z"),
        }),
      ]
    : [];

function version(number, fields) {
  return record(IncidentPostmortemVersion, {
    _id: `f0000000-0000-4000-8000-00000000000${number}`,
    incidentId: INCIDENTS.length ? new ObjectID(INCIDENTS[0]._id) : undefined,
    projectId: new ObjectID(PROJECT_ID),
    ...fields,
  });
}

const VERSIONS = INCIDENTS.length
  ? [
      version(3, {
        name: "Shared with the customer",
        kind: PostmortemVersionKind.Saved,
        markdown: NOTE.replace("23 minutes", "about 25 minutes"),
        createdAt: new Date("2026-10-21T08:30:00Z"),
        createdByUser: USERS[0],
      }),
      version(2, {
        kind: PostmortemVersionKind.EditingSession,
        markdown: NOTE.split("\n\n## Action items")[0],
        createdAt: new Date("2026-10-20T16:05:00Z"),
        createdByUser: USERS[1],
      }),
      version(1, {
        kind: PostmortemVersionKind.EditingSession,
        markdown:
          "## Summary\n\nThe primary Postgres node ran out of disk space.",
        createdAt: new Date("2026-10-20T11:40:00Z"),
        createdByUser: USERS[0],
      }),
    ]
  : [];

/*
 * What two of the postmortems said would be done (items=1). The days are
 * counted from today, so one is always overdue and the others are not.
 */
const dayFromToday = (days) => {
  const day = new Date();
  day.setHours(0, 0, 0, 0);
  day.setDate(day.getDate() + days);
  return day;
};

function actionItem(number, fields) {
  const { incident: about, owner, closedBy, link, ...rest } = fields;

  return record(IncidentPostmortemActionItem, {
    _id: `f1000000-0000-4000-8000-00000000000${number}`,
    projectId: new ObjectID(PROJECT_ID),
    incidentId: new ObjectID(about._id),
    incident: about,
    status: "Open",
    createdAt: new Date(Date.UTC(2026, 9, 21, 10, number)),
    ...(owner
      ? { ownerUserId: new ObjectID(owner._id), ownerUser: owner }
      : {}),
    ...(closedBy
      ? {
          closedAt: dayFromToday(-1),
          closedByUserId: new ObjectID(closedBy._id),
          closedByUser: closedBy,
        }
      : {}),
    ...(link ? { link: URL.fromString(link) } : {}),
    ...rest,
  });
}

const ACTION_ITEMS =
  withActionItems && INCIDENTS.length
    ? [
        actionItem(1, {
          incident: INCIDENTS[0],
          title: "Alert at 80% disk usage instead of 95%",
          status: "Done",
          closedBy: USERS[0],
          owner: USERS[0],
          priority: "Medium",
        }),
        actionItem(2, {
          incident: INCIDENTS[0],
          title: "Automate WAL archiving to object storage",
          owner: USERS[1],
          priority: "High",
          dueDate: dayFromToday(12),
          link: "https://acme.atlassian.net/browse/OPS-1234",
        }),
        actionItem(3, {
          incident: INCIDENTS[0],
          title:
            "Page the on-call engineer of the team that owns the database, and not a channel nobody watches at night, when a primary's disk fills up",
          priority: "Low",
          dueDate: dayFromToday(-3),
          link: "https://acme.service-now.com/now/nav/ui/classic/params/target/problem_task.do%3Fsys_id%3D9d385017c611228701d22104cc95c371%26sysparm_view%3Dincident_follow_up",
        }),
        actionItem(4, {
          incident: INCIDENTS[0],
          title: "Write down how to grow a primary's disk",
        }),
        actionItem(5, {
          incident: INCIDENTS[1],
          title: "Retry webhooks from a queue of their own",
          owner: USERS[0],
          priority: "High",
          link: "https://github.com/acme/payments/issues/482",
        }),
      ]
    : [];

const TEMPLATES = [
  record(IncidentPostmortemTemplate, {
    _id: "80000000-0000-4000-8000-000000000b01",
    templateName: "Customer-facing outage",
    postmortemNote: "## Summary\n\n## Impact\n\n## Action items",
  }),
  record(IncidentPostmortemTemplate, {
    _id: "80000000-0000-4000-8000-000000000b02",
    templateName: "Database outage",
    postmortemNote: "## Summary\n\n## Timeline\n\n## Action items",
  }),
].slice(0, templateCount);

/*
 * The project's people, as the owners' Add owners list reads them: through
 * their team memberships (User itself is not project-listable).
 */
const TEAM_MEMBERS = USERS.map((user, index) => {
  return record(TeamMember, {
    _id: `c2000000-0000-4000-8000-00000000000${index + 1}`,
    teamId: new ObjectID(TEAMS[0]._id),
    team: TEAMS[0],
    userId: new ObjectID(user._id),
    user: user,
    hasAcceptedInvitation: true,
  });
});

const TABLES = {
  Project: [project],
  TeamMember: TEAM_MEMBERS,
  IncidentPostmortemStatus: STATUSES,
  IncidentSeverity: SEVERITIES,
  IncidentState: STATES,
  Label: LABELS,
  Incident: INCIDENTS,
  IncidentOwnerUser: OWNER_USERS,
  IncidentOwnerTeam: OWNER_TEAMS,
  IncidentPostmortemActionItem: ACTION_ITEMS,
  IncidentPostmortemTemplate: TEMPLATES,
  IncidentStateTimeline: STATE_TIMELINES,
  IncidentInternalNote: INTERNAL_NOTES,
  IncidentPublicNote: PUBLIC_NOTES,
  IncidentPostmortemComment: COMMENTS,
  IncidentPostmortemVersion: VERSIONS,
  User: USERS,
  Team: TEAMS,
};

// ---- the API -----------------------------------------------------------------

function tableName(modelType) {
  try {
    return String(new modelType().tableName);
  } catch {
    return "unknown";
  }
}

function idOf(value) {
  if (!value) {
    return "";
  }

  if (typeof value === "object" && value._id) {
    return value._id.toString().toLowerCase();
  }

  return value.toString().toLowerCase();
}

function sorted(items, sort) {
  const [column, direction] = Object.entries(sort || {})[0] || [];

  if (!column) {
    // The server's default: newest first.
    return [...items].sort((first, second) => {
      return (
        new Date(second.createdAt).getTime() -
        new Date(first.createdAt).getTime()
      );
    });
  }

  const sign = direction === SortOrder.Descending ? -1 : 1;

  return [...items].sort((first, second) => {
    const a = first[column];
    const b = second[column];

    // A priority by how much it matters, not by its letters.
    if (column === "priority") {
      const words = [undefined, "Low", "Medium", "High"];
      return (words.indexOf(a) - words.indexOf(b)) * sign;
    }

    // A date nobody set: last, going up.
    if (column === "dueDate" && Boolean(a) !== Boolean(b)) {
      return (a ? -1 : 1) * sign;
    }

    if (typeof a === "number" && typeof b === "number") {
      return (a - b) * sign;
    }

    if (a instanceof Date && b instanceof Date) {
      return (a.getTime() - b.getTime()) * sign;
    }

    return String(a ?? "").localeCompare(String(b ?? "")) * sign;
  });
}

// The ids a row holds under a key: a relation, a list of them, or an id column.
function heldIds(item, key) {
  const value = item[key] ?? item[`${key}Id`];

  if (Array.isArray(value)) {
    return value.map(idOf);
  }

  return [idOf(value)];
}

function matchesQuery(item, query) {
  for (const [key, value] of Object.entries(query || {})) {
    if (key === "projectId" || value === undefined || value === null) {
      continue;
    }

    if (typeof value === "boolean") {
      if (Boolean(item[key]) !== value) {
        return false;
      }
      continue;
    }

    if (value instanceof Search) {
      const text = String(item[key] ?? "").toLowerCase();
      if (!text.includes(String(value.toString()).toLowerCase())) {
        return false;
      }
      continue;
    }

    if (value instanceof Includes || value instanceof IncludesNone) {
      const wanted = (value.values || []).map(idOf);
      const held = heldIds(item, key);
      const anyHeld = held.some((id) => {
        return wanted.includes(id);
      });

      if (value instanceof Includes ? !anyHeld : anyHeld) {
        return false;
      }
      continue;
    }

    if (value instanceof ObjectID || typeof value === "string") {
      if (!heldIds(item, key).includes(idOf(value))) {
        return false;
      }
    }
  }

  return true;
}

ModelAPI.getList = async (options) => {
  const name = tableName(options.modelType);
  const items = sorted(
    (TABLES[name] || []).filter((item) => matchesQuery(item, options.query)),
    options.sort,
  );
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);

  return {
    data: items.slice(skip, skip + limit),
    count: items.length,
    skip,
    limit,
  };
};

ModelAPI.count = async (options) => {
  return (TABLES[tableName(options.modelType)] || []).filter((item) =>
    matchesQuery(item, options.query),
  ).length;
};
ModelAPI.getCount = ModelAPI.count;

/*
 * The status tiles' numbers, in one grouped count (#12442), from the records
 * a count reads (SuiteHelpers/CountByGroupAnswers.js).
 */
ModelAPI.countByGroup = async (options) => {
  return countByGroupOf({
    records: (TABLES[tableName(options.modelType)] || []).filter((item) => {
      return matchesQuery(item, options.query);
    }),
    groupBy: options.groupBy,
  });
};

ModelAPI.getItem = async (options) => {
  const table = TABLES[tableName(options.modelType)] || [];
  return table.find((item) => idOf(item._id) === idOf(options.id)) || null;
};

// A move of a postmortem: kept, so the counts, the rows and the pills follow it.
ModelAPI.updateById = async (options) => {
  const name = tableName(options.modelType);
  const data = JSON.parse(JSON.stringify(options.data || {}));

  window.__fixture.updates.push({ model: name, id: idOf(options.id), data });

  if (failNextMove && data.postmortemStatusId !== undefined) {
    failNextMove = false;
    throw new HTTPErrorResponse(
      400,
      { message: "This postmortem status is archived. Pick another one." },
      {},
    );
  }

  const item = (TABLES[name] || []).find(
    (candidate) => idOf(candidate._id) === idOf(options.id),
  );

  // A comment resolved, reopened or changed: kept, as the server keeps it.
  if (item && name === "IncidentPostmortemComment") {
    if (options.data.isResolved !== undefined) {
      item.isResolved = Boolean(options.data.isResolved);
      item.resolvedAt = item.isResolved ? new Date() : undefined;
      item.resolvedByUser = item.isResolved ? USERS[0] : undefined;
    }

    if (options.data.note !== undefined) {
      item.note = options.data.note;
      item.editedAt = new Date();
    }
  }

  // An action item changed: kept, an emptied field as none.
  if (item && name === "IncidentPostmortemActionItem") {
    for (const [key, value] of Object.entries(options.data)) {
      item[key] = value ?? undefined;
    }
  }

  if (item && options.data && options.data.postmortemStatusId) {
    const target = STATUSES.find(
      (candidate) =>
        idOf(candidate._id) === idOf(options.data.postmortemStatusId),
    );
    item.postmortemStatusId = new ObjectID(target._id);
    item.postmortemStatus = target;
  }

  return new HTTPResponse(200, {}, {});
};

ModelAPI.createOrUpdate = async (options) => {
  const name = tableName(options.modelType);
  const json = BaseModel.toJSON(options.model, options.modelType);

  window.__fixture.saves.push({ model: name, data: json });

  /*
   * An owner added from the postmortem: a row the incident's owners are
   * read from again, naming the person or the team as the server's join does.
   */
  if (name === "IncidentOwnerUser" || name === "IncidentOwnerTeam") {
    const isUser = name === "IncidentOwnerUser";

    if (failOwnerAdds) {
      throw new HTTPErrorResponse(
        400,
        {
          message: isUser
            ? "This user is already an owner of this incident."
            : "This team is already an owner of this incident.",
        },
        {},
      );
    }

    const pickedId = idOf(isUser ? options.model.userId : options.model.teamId);
    const rowNumber = OWNER_USERS.length + OWNER_TEAMS.length + 1;
    const row = record(isUser ? IncidentOwnerUser : IncidentOwnerTeam, {
      _id: `c3000000-0000-4000-8000-${String(rowNumber).padStart(12, "0")}`,
      incidentId: new ObjectID(idOf(options.model.incidentId)),
      ...(isUser
        ? {
            userId: new ObjectID(pickedId),
            user: USERS.find((user) => idOf(user._id) === pickedId),
          }
        : {
            teamId: new ObjectID(pickedId),
            team: TEAMS.find((team) => idOf(team._id) === pickedId),
          }),
    });
    (isUser ? OWNER_USERS : OWNER_TEAMS).push(row);
  }

  // A comment, or a version kept: a row the page reads again, as the server writes it.
  if (name === "IncidentPostmortemComment") {
    const id = `e1000000-0000-4000-8000-${String(COMMENTS.length + 1).padStart(12, "0")}`;
    COMMENTS.push(
      comment({
        _id: id,
        by: USERS[0],
        note: options.model.note,
        quotedText: options.model.quotedText,
        threadId: options.model.threadId
          ? new ObjectID(idOf(options.model.threadId))
          : undefined,
        mentionedUserIds: options.model.mentionedUserIds || [],
        createdAt: new Date(),
      }),
    );
    return new HTTPResponse(200, { ...json, _id: id }, {});
  }

  if (name === "IncidentPostmortemVersion") {
    VERSIONS.unshift(
      version(VERSIONS.length + 1, {
        name: options.model.name,
        kind: options.model.kind,
        markdown: live ? live.getMarkdown() : "",
        createdAt: new Date(),
        createdByUser: USERS[0],
      }),
    );
  }

  return new HTTPResponse(200, json, {});
};
ModelAPI.create = ModelAPI.createOrUpdate;
ModelAPI.deleteItem = async (options) => {
  const name = tableName(options.modelType);
  const table = TABLES[name] || [];
  const index = table.findIndex((item) => idOf(item._id) === idOf(options.id));

  if (index >= 0) {
    table.splice(index, 1);
  }

  return undefined;
};

// ---- the live postmortem -----------------------------------------------------

const liveMode = params.get("live");
const live = INCIDENTS.length
  ? createLiveDocument({
      markdown:
        Math.max(1, Number(params.get("incident") || 1)) === 1
          ? NOTE
          : Number(params.get("incident")) === 3
            ? NOTE
            : "",
      threads:
        Math.max(1, Number(params.get("incident") || 1)) !== 1
          ? []
          : LONG_POSTMORTEM
            ? LONG_POSTMORTEM.threads
                .map((thread, index) => {
                  return {
                    words: thread.words,
                    threadId: longThreadId(index + 1),
                  };
                })
                .filter((thread) => {
                  return Boolean(thread.words);
                })
            : [{ words: "ran out of disk space", threadId: THREAD_ON_WORDS }],
      canEdit: liveMode !== "readonly" && role !== "viewer",
      refusal: liveMode === "refused" ? "NotAuthorized" : null,
    })
  : null;

/*
 * Nothing arrives live but the postmortem itself - and, on a long one, what
 * Bob Jones does in its discussion meanwhile: the page is told of it as the
 * server's realtime event tells it, and reads the comments again.
 */
const commentListeners = new Set();

const tellOfComments = () => {
  for (const listener of [...commentListeners]) {
    listener();
  }
};

Realtime.isStarted = () => {
  return Boolean(LONG_POSTMORTEM);
};
Realtime.listenToModelEvent = (options, listener) => {
  if (options.modelType !== IncidentPostmortemComment) {
    return () => {};
  }

  commentListeners.add(listener);

  return () => {
    commentListeners.delete(listener);
  };
};

if (LONG_POSTMORTEM) {
  window.__fixture.bob = {
    // Threads by their number, as they come in the postmortem.
    replies: (number, note) => {
      COMMENTS.push(
        comment({
          _id: longThreadId(number, 900),
          by: USERS[1],
          threadId: new ObjectID(longThreadId(number)),
          note: note,
          createdAt: new Date(),
        }),
      );
      tellOfComments();
    },
    resolves: (number) => {
      const root = COMMENTS.find((item) => {
        return idOf(item._id) === longThreadId(number);
      });
      root.isResolved = true;
      root.resolvedAt = new Date();
      root.resolvedByUser = USERS[1];
      tellOfComments();
    },
    // Paragraphs of his, all at once at the top of the postmortem.
    pastes: (paragraphs) => {
      live.pasteAtTop(paragraphs);
    },
  };
}

Realtime.openPostmortemDocument = (options) => {
  return live.open(options.handlers);
};
window.__fixture.markdown = () => {
  return live ? live.getMarkdown() : "";
};

if (live && params.get("collaborator") === "bob") {
  live.startCollaborator({
    id: USERS[1]._id,
    name: "Bob Jones",
    color: "#0d9488",
    typesAfter: "returned errors to about 4% of customers.",
    types: " The 95% disk alert went to a channel nobody watches any more.",
  });
}

// Generate with AI's draft, and anything else the pages read beside ModelAPI.
API.post = async () => {
  return new HTTPResponse(200, { postmortemNote: "## Drafted by AI" }, {});
};
API.get = async () => {
  return new HTTPResponse(200, {}, {});
};

/*
 * The Dashboard looks every string up by its English text, so the
 * separators i18next reads in a key (the "." and ":" of a sentence) are
 * turned off, as the Dashboard's own setup does.
 */
/*
 * English, the fallback, is in the bundle; German and Persian are chunks
 * of their own, loaded only by a page drawn in that language, as the
 * Dashboard loads a locale (src/Utils/I18nLocaleLoader.ts), and built as
 * the Dashboard ships them (server.js, SuiteHelpers/FixtureLocalesBuild.js).
 * Imported whole, they were parsed on every page load of every test (#8366).
 */
const LOCALE_LOADERS = {
  de: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
  },
  fa: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
  },
};

await i18next.use(initReactI18next).init({
  lng: language,
  fallbackLng: "en",
  resources: await localeResources({
    language: language,
    english: EN,
    loaders: LOCALE_LOADERS,
  }),
  interpolation: { escapeValue: false },
  keySeparator: false,
  nsSeparator: false,
});
// Dates in the reader's language ("vor 2 Stunden"), as Utils/i18n.ts sets them.
followLanguageForDates(i18next);
// <html lang>, and Persian right to left, as production's followLanguageForPage sets them.
setPageLanguage(language);

// ---- the pages ---------------------------------------------------------------

function Shell(props) {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  const { id } = useParams();
  const route = Navigation.getCurrentRoute();
  const ListedPage = {
    list: PostmortemsPage,
    items: ActionItemsPage,
    settings: PostmortemStatusesPage,
  }[props.kind];

  if (props.kind === "tab") {
    return (
      <Page
        title="Incident"
        sideMenu={<IncidentViewSideMenu modelId={new ObjectID(id)} />}
        breadcrumbLinks={[]}
      >
        <IncidentPostmortemPage
          pageRoute={route}
          currentProject={project}
          hasPaymentMethod={true}
        />
      </Page>
    );
  }

  return (
    <Page
      title="Incidents"
      sideMenu={<IncidentsSideMenu project={project} />}
      breadcrumbLinks={[]}
    >
      <ListedPage
        pageRoute={route}
        currentProject={project}
        hasPaymentMethod={true}
      />
    </Page>
  );
}

const tabIncident =
  {
    1: INCIDENTS[0],
    2: INCIDENTS[1],
    3: INCIDENTS[2],
  }[Math.max(1, Number(params.get("incident") || 1))] || INCIDENTS[0];

const target = {
  list: `/dashboard/${PROJECT_ID}/incidents/postmortems`,
  items: `/dashboard/${PROJECT_ID}/incidents/action-items`,
  settings: `/dashboard/${PROJECT_ID}/incidents/settings/postmortem-statuses`,
  tab: `/dashboard/${PROJECT_ID}/incidents/${
    tabIncident ? tabIncident._id : "b0000000-0000-4000-8000-000000000101"
  }/postmortem`,
}[pageName];

if (window.location.pathname !== target) {
  window.history.replaceState(null, "", target + window.location.search);
}

const routes = (
  <Routes>
    <PageRoute
      path="/dashboard/:projectId/incidents/postmortems"
      element={<Shell kind="list" />}
    />
    <PageRoute
      path="/dashboard/:projectId/incidents/action-items"
      element={<Shell kind="items" />}
    />
    <PageRoute
      path="/dashboard/:projectId/incidents/settings/postmortem-statuses"
      element={<Shell kind="settings" />}
    />
    <PageRoute
      path="/dashboard/:projectId/incidents/:id/postmortem"
      element={<Shell kind="tab" />}
    />
  </Routes>
);

/*
 * frame=app: the app's frame around the page, as src/App.tsx draws it - the
 * real master page, sticky over what scrolls under it, with a stand-in
 * header (the Dashboard's is 64px high, as this one) and product bar.
 */
function AppFrame(props) {
  return (
    <MasterPage
      isLoading={false}
      error=""
      className="flex flex-col min-h-screen"
      header={
        <header
          className="flex h-16 items-center gap-3 bg-white px-6 text-sm font-semibold text-gray-800 shadow-sm"
          data-testid="fixture-app-header"
        >
          <a href={`/dashboard/${PROJECT_ID}/incidents/postmortems`}>
            OneUptime
          </a>
        </header>
      }
      navBar={
        <nav
          aria-label="Products"
          className="flex h-12 items-center gap-6 border-b border-gray-200 bg-white px-6 text-sm text-gray-600"
          data-testid="fixture-app-nav"
        >
          <a href={`/dashboard/${PROJECT_ID}/incidents/postmortems`}>
            Incidents
          </a>
        </nav>
      }
    >
      {props.children}
    </MasterPage>
  );
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    {isInAppFrame ? <AppFrame>{routes}</AppFrame> : routes}
  </BrowserRouter>,
);
