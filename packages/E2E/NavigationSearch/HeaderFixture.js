import React, { useState } from "react";
import Project from "Common/Models/DatabaseModels/Project";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import { ProductEventName } from "Common/Types/Analytics/ProductEvent";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { BELL_KINDS } from "Common/Types/Dashboard/DashboardHeaderCounts";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import ProductKey from "Common/Types/Product/ProductKey";
import { ProductUsage } from "Common/Types/Product/ProductUsage";
import {
  getEmptyProjectProductsAnswer,
  toProjectProductsAnswerJSON,
} from "Common/Types/Product/ProjectProductsAnswer";
import TopSection from "Common/UI/Components/TopSection/TopSection";
import API from "Common/UI/Utils/API/API";
import GlobalConfigUtil from "Common/UI/Utils/GlobalConfig";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "Common/UI/Utils/Permission";
import ProductEvents from "Common/UI/Utils/ProductEvents";
import ProjectUtil from "Common/UI/Utils/Project";
import Realtime from "Common/UI/Utils/Realtime";
import UserUtil from "Common/UI/Utils/User";
import DashboardCommandPalette from "../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPalette";
import DashboardHeader from "../../App/FeatureSet/Dashboard/src/Components/Header/Header";
import HowOneUptimeWorksDialog from "../../App/FeatureSet/Dashboard/src/Components/Home/HowOneUptimeWorksDialog";
import DashboardNavbar from "../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar";
import EventName from "../../App/FeatureSet/Dashboard/src/Utils/EventName";
import {
  ActiveIncidentsFixture,
  answerActiveIncidentsCount,
  answerActiveIncidentsList,
  installActiveIncidentsFixture,
  isActiveIncidentsPath,
} from "./ActiveIncidentsFixture";

/*
 * ?header=true: the top of every Dashboard page - the production header
 * (Components/Header/Header) and nav bar (Components/NavBar/NavBar), stacked
 * in Common's TopSection as the Dashboard's MasterPage stacks them - in a
 * project named "Acme Commerce Production" with 2 incidents and 3 alerts
 * nobody has acknowledged. The page's reading language is ?lang= (en, de, fr, ar or fa:
 * the Arabic and Persian pages read right to left) and ?theme=dark draws it
 * dark, with the
 * Dashboard's own fonts, tailwind.config and Theme.css (server.js).
 * ?projects=many lists six more projects in the picker (MORE_PROJECTS).
 * ?bell= says whose the work nobody has acknowledged is, for the bell
 * (BELL_STATES, HeaderBell.spec.ts); without it the server counts it all and
 * does not say whose it is, as one with no way to tell answers. With it, the
 * address a line about incidents opens draws the list
 * (ActiveIncidentsFixture.js).
 * ?duty=on has the person on duty for two on-call policies, one of them by
 * name and by a schedule (ON_DUTY, OnDutyPill.spec.ts); without it nobody is
 * on call.
 * ?palette=true mounts the Dashboard's Search (Cmd/Ctrl+K) beside them, as
 * App.tsx does, so the header's Search, the phone menu's and the keys open
 * it (PaletteOnPhonesAndDesktops.spec.ts): its Glossary, its docs search
 * and the project's people are answered here, Ask AI's and a new tab's
 * openings are counted, as are the searches it reports found nothing, and
 * ?as=admin (a Project Admin, the default) or ?as=reader (who reads
 * services and nothing else) is who is searching. ?docs=held holds every
 * docs search's answer until the spec gives it
 * (window.__answerHeldDocsSearches), and ?members=held holds every teammate
 * search's answer until the spec gives it
 * (window.__answerHeldMemberSearches), as a slow server would, so what
 * Search does while it still searches is looked at for as long as needed.
 *
 * ?records=true draws a record's own page under the header, to scroll past
 * its title (RecordPageFixture.js, RecordNameInTopBar.spec.ts).
 *
 * The header's reads are answered here, with nothing sent: the counts, the
 * current on-call lookup, whether the signed-in person (Morgan Lee) has
 * notifications to finish setting up, the global config and the live
 * updates; server.js draws their picture. What its
 * buttons open is counted on window.__headerFixture (Search, Ask AI and the
 * keyboard shortcuts open dialogs this page does not mount); Help's How
 * OneUptime works opens the production dialog, as App.tsx mounts it.
 */

export const PROJECT_ID = "00000000-0000-4000-8000-000000000001";
export const PROJECT_NAME = "Acme Commerce Production";

// The person signed in to the page: Morgan Lee, a member of the project.
export const SIGNED_IN_USER_ID = "00000000-0000-4000-8000-0000000000f1";

const query = new URLSearchParams(window.location.search);

export const isHeaderMode = query.get("header") === "true";

// The languages the header is drawn in here: two long, two right to left.
const HEADER_LANGUAGES = ["en", "de", "fr", "ar", "fa"];

export const headerLanguage =
  isHeaderMode && HEADER_LANGUAGES.includes(query.get("lang"))
    ? query.get("lang")
    : "en";

/*
 * ?projects=many: the list of someone with several projects, for the
 * project list's search (ProjectPickerSearch.spec.ts) - the names of a real
 * list, two of them the same - after the project the page is in.
 */
export const MORE_PROJECTS = [
  { id: "00000000-0000-4000-8000-000000000011", name: "OneUptime Kubernetes" },
  { id: "00000000-0000-4000-8000-000000000012", name: "Project test" },
  { id: "00000000-0000-4000-8000-000000000013", name: "Free demo" },
  { id: "00000000-0000-4000-8000-000000000014", name: "Sample: Acme Shop" },
  { id: "00000000-0000-4000-8000-000000000015", name: "Test Project\\" },
  { id: "00000000-0000-4000-8000-000000000016", name: "Test Project\\" },
];

const listsMoreProjects = isHeaderMode && query.get("projects") === "many";

/*
 * ?bell=: what POST /dashboard/header-counts answers about the work nobody
 * has acknowledged. For each kind, how many in all, how many of them wait
 * for others alone and how many have no owner; and what else the project
 * counts.
 */
const BELL_STATES = {
  // Some of it the reader's own, or nobody's; some of it others'.
  yours: {
    incidents: [5, 2, 1],
    alerts: [4, 3, 0],
    alertEpisodes: [1, 1, 0],
    unresolvedExceptionsCount: 7,
  },
  // Every bit of it others'.
  others: { incidents: [2, 2, 0], alerts: [3, 3, 0] },
  // Everything acknowledged.
  quiet: {},
  // An alert storm: more than the bell has room to write.
  storm: { alerts: [1240, 0, 1240] },
};

const bellState = isHeaderMode ? BELL_STATES[query.get("bell")] : undefined;

/*
 * ?duty=on: the on-call lookup's answer for someone two policies would page
 * now. One of them pages them twice over, by name and by a schedule.
 */
const isOnDuty = isHeaderMode && query.get("duty") === "on";

const NOBODY_ON_DUTY = {
  escalationRulesByUser: [],
  escalationRulesByTeam: [],
  escalationRulesBySchedule: [],
};

function escalationRule(id, policy) {
  return {
    _id: `00000000-0000-4000-8000-0000000000${id}`,
    projectId: PROJECT_ID,
    onCallDutyPolicy: policy,
  };
}

const PAYMENTS_POLICY = {
  _id: "00000000-0000-4000-8000-0000000000a1",
  name: "Payments primary",
};

const WEB_POLICY = {
  _id: "00000000-0000-4000-8000-0000000000a2",
  name: "Web and API",
};

const ON_DUTY = {
  escalationRulesByUser: [escalationRule("b1", PAYMENTS_POLICY)],
  escalationRulesByTeam: [escalationRule("b2", WEB_POLICY)],
  escalationRulesBySchedule: [escalationRule("b3", PAYMENTS_POLICY)],
};

// The header's counts, as the server words them.
function headerCounts() {
  const nothing = {
    incidentsCount: 0,
    alertsCount: 0,
    alertEpisodesCount: 0,
    incidentEpisodesCount: 0,
    invitationsCount: 0,
    securityCasesCount: 0,
    securityApprovalsCount: 0,
    dataSecurityIssuesCount: 0,
    dataObservabilityIssuesCount: 0,
    unresolvedExceptionsCount: 0,
    aiInsightsCount: 0,
  };

  if (!bellState) {
    return { ...nothing, incidentsCount: 2, alertsCount: 3 };
  }

  const answer = { ...nothing };

  for (const kind of BELL_KINDS) {
    const [all, forOthers, withoutOwner] = bellState[kind] || [0, 0, 0];
    answer[`${kind}Count`] = all;
    answer[`${kind}ForOthersCount`] = forOthers;
    answer[`${kind}WithoutOwnerCount`] = withoutOwner;
  }

  return {
    ...answer,
    unresolvedExceptionsCount: bellState.unresolvedExceptionsCount || 0,
  };
}

// ?palette=true: the Dashboard's Search, mounted beside the header.
export const mountsPalette = isHeaderMode && query.get("palette") === "true";

// Who is searching: a Project Admin, or someone who reads services alone.
const searchesAsReader = mountsPalette && query.get("as") === "reader";

// ?docs=held: the docs search answers only when the spec says so.
const holdsDocsSearches = mountsPalette && query.get("docs") === "held";

// ?members=held: the teammate search answers only when the spec says so.
const holdsMemberSearches = mountsPalette && query.get("members") === "held";

/*
 * The project's people, as POST /team-member/search-members answers a
 * reader who may see them (Types/Team/ProjectMemberSearch): by name or
 * email, a few at most.
 */
export const PROJECT_PEOPLE = [
  {
    userId: "00000000-0000-4000-8000-0000000000a1",
    name: "Ada Lovelace",
    email: "ada@acme.test",
  },
  {
    userId: "00000000-0000-4000-8000-0000000000b1",
    name: "Bob Builder",
    email: "bob@acme.test",
  },
  {
    userId: "00000000-0000-4000-8000-0000000000e1",
    name: "",
    email: "eve.invited@acme.test",
  },
];

/*
 * The Glossary the docs serve (/docs/glossary/<lang>.json), a few of its
 * real terms in each language the page is drawn in: Probe and Escalation
 * Rule, as introduction/glossary.md names them.
 */
const GLOSSARY = {
  en: [
    ["probe", "Probe", ["Monitoring location"]],
    ["escalation-rule", "Escalation Rule", []],
  ],
  de: [
    ["probe", "Sonde", []],
    ["escalation-rule", "Eskalationsregel", []],
  ],
  ar: [
    ["probe", "المسبار", []],
    ["escalation-rule", "قاعدة التصعيد", []],
  ],
  fa: [
    ["probe", "پراب", []],
    ["escalation-rule", "قاعده تشدید", []],
  ],
};

function json(data) {
  return new Response(JSON.stringify(data), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

// The reads Search makes of its own, answered in the page with nothing sent.
function installPaletteFixture(counted) {
  counted.opened = [];
  counted.askAiRequests = [];
  counted.memberSearches = [];
  counted.searchesFoundNothing = [];
  // ?docs=held: the docs searches asked and not answered yet, by address.
  counted.heldDocsSearches = [];
  const heldDocsAnswers = [];

  window.__answerHeldDocsSearches = () => {
    counted.heldDocsSearches = [];
    heldDocsAnswers.splice(0).forEach((answer) => {
      answer();
    });
  };

  // ?members=held: the teammate searches asked and not answered yet, by text.
  counted.heldMemberSearches = [];
  const heldMemberAnswers = [];

  window.__answerHeldMemberSearches = () => {
    counted.heldMemberSearches = [];
    heldMemberAnswers.splice(0).forEach((answer) => {
      answer();
    });
  };

  GlobalEvents.addEventListener(EventName.AI_CHAT_TOGGLE, (event) => {
    if (event && event.detail) {
      counted.askAiRequests.push(event.detail);
    }
  });

  /*
   * A search Search reports as one that found nothing: once its pages,
   * records and docs have all been searched and its list has stayed empty
   * (CommandPalette's SEARCH_FOUND_NOTHING_SETTLE_MS), or when Ask AI is
   * taken in place of a match. Off Cloud, as here, the report holds how
   * long the words were, never the words.
   */
  ProductEvents.subscribe((name, properties) => {
    if (name === ProductEventName.SearchFoundNothing) {
      counted.searchesFoundNothing.push(properties);
    }
  });

  // A page Search opens in a new tab: a term on the Glossary page, the docs.
  window.open = (url) => {
    counted.opened.push(String(url));
    return null;
  };

  window.fetch = async (input) => {
    const url = String(input && input.url ? input.url : input);
    counted.requests.push(`fetch ${url}`);
    const glossaryLanguage = /\/glossary\/([a-zA-Z-]+)\.json/.exec(url);

    if (glossaryLanguage) {
      const language = GLOSSARY[glossaryLanguage[1]]
        ? glossaryLanguage[1]
        : "en";
      return json({
        lang: language,
        entries: GLOSSARY[language].map(([id, term, alsoCalled]) => {
          return {
            id: id,
            term: term,
            definition: `${term}: what the Glossary says it is.`,
            alsoCalled: alsoCalled,
          };
        }),
      });
    }

    // The docs search: nothing, so a question is offered to Ask AI.
    if (url.includes("/search/")) {
      if (!holdsDocsSearches) {
        return json({ results: [] });
      }

      counted.heldDocsSearches.push(url);

      return new Promise((resolve) => {
        heldDocsAnswers.push(() => {
          resolve(json({ results: [] }));
        });
      });
    }

    return new Response("{}", { status: 404 });
  };

  /*
   * Who is searching, as the permission snapshot says: a Project Admin may
   * create everything Search offers and see the project's people; a reader
   * of services may do neither.
   */
  PermissionUtil.getAllPermissions = () => {
    return searchesAsReader
      ? [Permission.ReadService]
      : [Permission.ProjectAdmin];
  };
  PermissionUtil.getProjectPermissions = () => {
    return null;
  };

  return { heldMemberAnswers };
}

export function makeProject(id = PROJECT_ID, name = PROJECT_NAME) {
  const project = new Project();
  project.id = new ObjectID(id);
  project.name = name;
  return project;
}

// Replaces the header's reads with answers made here. Header mode only.
export function installHeaderFixture() {
  const counted = {
    paletteToggles: 0,
    askAiToggles: 0,
    keyboardShortcutsToggles: 0,
    requests: [],
  };
  window.__headerFixture = counted;

  let heldMemberAnswers = [];

  if (mountsPalette) {
    ({ heldMemberAnswers } = installPaletteFixture(counted));
  }

  GlobalEvents.addEventListener(EventName.COMMAND_PALETTE_TOGGLE, () => {
    counted.paletteToggles += 1;
  });
  GlobalEvents.addEventListener(EventName.AI_CHAT_TOGGLE, () => {
    counted.askAiToggles += 1;
  });
  GlobalEvents.addEventListener(EventName.KEYBOARD_SHORTCUTS_TOGGLE, () => {
    counted.keyboardShortcutsToggles += 1;
  });

  const project = makeProject();

  ProjectUtil.getCurrentProjectId = () => {
    return new ObjectID(PROJECT_ID);
  };
  ProjectUtil.getCurrentProject = () => {
    return project;
  };
  UserUtil.isMasterAdmin = () => {
    return false;
  };
  /*
   * Somebody is signed in, as on every Dashboard page: the profile button
   * draws their picture (server.js answers /api/user/profile-picture/), and
   * the bell asks whether they have notifications to finish setting up
   * (#7040), which the API below answers.
   */
  UserUtil.getUserId = () => {
    return new ObjectID(SIGNED_IN_USER_ID);
  };
  ModelAPI.getCommonHeaders = () => {
    return { tenantid: PROJECT_ID };
  };
  if (bellState) {
    installActiveIncidentsFixture();
  }

  ModelAPI.count = async (options) => {
    counted.requests.push(`count ${options.modelType.name}`);

    const activeIncidents = answerActiveIncidentsCount(options);

    if (activeIncidents !== null) {
      return activeIncidents;
    }

    if (options.modelType === Incident) {
      return 2;
    }

    if (options.modelType === Alert) {
      return 3;
    }

    return 0;
  };
  // The incident and alert states the counts are read by: none needed here.
  ModelAPI.getList = async (options) => {
    counted.requests.push(`list ${options.modelType.name}`);
    return (
      answerActiveIncidentsList(options) || {
        data: [],
        count: 0,
        skip: 0,
        limit: 0,
      }
    );
  };
  API.post = async (options) => {
    const url = options.url.toString();
    counted.requests.push(`POST ${url}`);

    if (url.endsWith("/dashboard/header-counts")) {
      return new HTTPResponse(200, headerCounts(), {});
    }

    if (mountsPalette && url.endsWith("/team-member/search-members")) {
      const text = String((options.data && options.data.text) || "")
        .trim()
        .toLowerCase();
      counted.memberSearches.push(text);

      const response = new HTTPResponse(
        200,
        {
          members: PROJECT_PEOPLE.filter((person) => {
            return (
              person.name.toLowerCase().includes(text) ||
              person.email.toLowerCase().includes(text)
            );
          }),
        },
        {},
      );

      if (!holdsMemberSearches) {
        return response;
      }

      counted.heldMemberSearches.push(text);

      return new Promise((resolve) => {
        heldMemberAnswers.push(() => {
          resolve(response);
        });
      });
    }

    // Product events and anything else: taken, with nothing to say.
    return new HTTPResponse(200, {}, {});
  };
  API.get = async (options) => {
    counted.requests.push(`GET ${options.url.toString()}`);

    // ?bell=: the project uses the products whose open work the bell counts.
    if (bellState && options.url.toString().endsWith("/project-products")) {
      const usage = bellState.unresolvedExceptionsCount
        ? { [ProductKey.Exceptions]: ProductUsage.InUse }
        : {};
      return new HTTPResponse(
        200,
        toProjectProductsAnswerJSON({
          ...getEmptyProjectProductsAnswer(),
          usage: usage,
        }),
        {},
      );
    }

    /*
     * Whether the person can be reached when they are paged (GET
     * /on-call-readiness/user/:userId), which the bell reads: they are on
     * no on-call policy, so it asks nothing of them.
     */
    if (
      options.url
        .toString()
        .includes(`/on-call-readiness/user/${SIGNED_IN_USER_ID}`)
    ) {
      return new HTTPResponse(
        200,
        {
          userId: SIGNED_IN_USER_ID,
          userName: "Morgan Lee",
          userEmail: "morgan@acme.test",
          status: "Ready",
          methods: [],
          coverage: [],
          reasons: [],
          reachedVia: [],
          teams: [],
        },
        {},
      );
    }

    // The current on-call lookup.
    return new HTTPResponse(200, isOnDuty ? ON_DUTY : NOBODY_ON_DUTY, {});
  };
  GlobalConfigUtil.fetchVars = async () => {
    return { disableUserProjectCreation: false };
  };
  Realtime.listenToModelEvent = () => {
    return () => {
      // Nothing to stop listening to.
    };
  };
}

export function HeaderFixture(props) {
  const [project, setProject] = useState(() => {
    return makeProject();
  });

  /*
   * ?projects=many: the page's project and the others, one list for as
   * long as the page is open, as App.tsx keeps the list it read.
   */
  const [moreProjects] = useState(() => {
    return listsMoreProjects
      ? [
          project,
          ...MORE_PROJECTS.map((more) => {
            return makeProject(more.id, more.name);
          }),
        ]
      : null;
  });

  return (
    <div className="flex min-h-screen flex-col">
      <div data-testid="dashboard-top-section" className="sticky top-0 z-10">
        <TopSection
          header={
            <DashboardHeader
              projects={moreProjects || [project]}
              onProjectSelected={setProject}
              showProjectModal={false}
              onProjectModalClose={() => {}}
              selectedProject={project}
            />
          }
          navbar={<DashboardNavbar show={true} />}
        />
      </div>
      <HowOneUptimeWorksDialog />
      {mountsPalette ? (
        <DashboardCommandPalette
          projects={moreProjects || [project]}
          onProjectSelected={setProject}
        />
      ) : (
        <></>
      )}
      <main className="grow px-4 py-6 sm:px-8">
        <p data-testid="current-route" className="text-sm text-gray-500">
          {props.pathname}
        </p>
        {/* The query wraps anywhere: a phone's line is narrower than it. */}
        <p
          data-testid="current-search"
          className="break-all text-sm text-gray-500"
        >
          {props.search || ""}
        </p>
        {bellState && isActiveIncidentsPath(props.pathname) ? (
          <ActiveIncidentsFixture />
        ) : (
          <></>
        )}
      </main>
    </div>
  );
}
