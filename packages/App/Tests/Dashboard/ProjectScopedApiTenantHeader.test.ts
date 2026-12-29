import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * ModelAPI.getCommonHeaders() is the only producer of a `tenantid` header in
 * the codebase, and ModelAPI attaches it to every request it makes itself. A
 * custom route reached with a raw API.post/API.get from
 * Common/UI/Utils/API/API gets no such header — BaseAPI.getHeaders() adds only
 * the default and permission-hash headers.
 *
 * When a project-scoped route is called without it,
 * ProjectMiddleware.getProjectId returns null, getUserMiddleware never
 * populates userTenantAccessPermission, and the eventual tenant-scoped read
 * fails with "You do not have permissions to read <model>. You need one of
 * these permissions: ..." naming permissions the caller actually holds.
 *
 * These pages are React components with no extractable logic — the header is a
 * property of an object literal — and the App suite runs in a plain Node
 * environment with no renderer. So this reads the sources and asserts the
 * exact expression, the same way NetworkSitePageInvariants.test.ts pins the
 * defects that live in a prop or a hook dependency.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const TENANT_HEADER: string = "headers: ModelAPI.getCommonHeaders(),";

/*
 * Routes that thread CommonAPI.getDatabaseCommonInteractionProps(req) into a
 * tenant-scoped read or write. Every raw API call reaching one of these has to
 * send the tenant header. Each is also guarded server-side by
 * CommonAPI.assertTenantScoped, so a regression here reports the real cause
 * rather than a misleading permissions list.
 */
const PROJECT_SCOPED_ROUTES: Array<string> = [
  /*
   * A template's own routes are reached through the template change module
   * since #11411 and #16490, and checked there (below). Its /link-monitor/ and
   * /sync-to-linked-monitors are reached by nothing in the Dashboard: a link
   * and a sync are changes the server runs (#11574, #16490).
   */
  "/incident/generate-postmortem-from-ai/",
  "/incident-episode/generate-postmortem-from-ai/",
  "/incident/subscriber-audience",
  "/status-page/listing-monitors",
  // How many records hold each value of a custom field (#4564).
  "/option-usage",
  // Several alerts or incidents added to an episode in one request.
  "/alert-episode-member/add-alerts",
  "/incident-episode-member/add-incidents",
  // An incident call's transcript and what OneUptime AI read in it (#4875).
  "/incident-video-call/",
  /*
   * Which owner rules would run for an incident, alert or episode being
   * created, and who they would add: the review step of the create forms.
   */
  "/owner-rule-preview",
  /*
   * Whether a public note posted now on an incident, an episode or a
   * maintenance event is on a status page, and notifies anyone: what the
   * note composer says (#9735).
   */
  "/public-note-reach",
  /*
   * Whether an announcement on the status pages picked on its form shows
   * and notifies anyone: what Create Announcement's line says (#9775).
   */
  "/status-page-announcement/reach",
  /*
   * The same of a maintenance event's and a maintenance template's pages:
   * what their Subscriber Notifications line says (#9920).
   */
  "/scheduled-maintenance/reach",
  "/scheduled-maintenance-template/reach",
  /*
   * What the reader may do on an incident, an alert, an episode or a
   * maintenance event, which its pages ask once as they open (#10272).
   */
  "/record-access",
];

/*
 * The pages known to reach one of those routes. These name FILES rather than
 * counting calls: a page that grows another button is the normal way it
 * changes, and the new call is then checked for the header like the rest.
 * What the list is here to catch is the opposite — a page dropping out of the
 * sweep entirely, which is the shape a broken scanner takes and which would
 * otherwise let every assertion below pass over an empty set.
 *
 * `routePrefix` belongs to the per-page describe at the bottom of this file and
 * to nothing else. It is the prefix that covers every raw call the page makes,
 * which is what lets that describe demand a resolved route for all of them
 * rather than only for the ones the scanner happened to recognise. It need not
 * be a member of PROJECT_SCOPED_ROUTES: "/scheduled-maintenance" stands for a
 * whole family of routes, so a new /scheduled-maintenance... call is covered
 * the day it lands. The sweep matches PROJECT_SCOPED_ROUTES itself and never
 * reads this field.
 */
interface GuardedPage {
  page: Array<string>;
  routePrefix: string;
}

const GUARDED_PAGES: Array<GuardedPage> = [
  {
    // The incident's postmortem, written together: its workspace asks AI for a draft.
    page: ["Components", "Postmortem", "Document", "PostmortemWorkspace.tsx"],
    routePrefix: "/incident/generate-postmortem-from-ai/",
  },
  {
    page: ["Pages", "Incidents", "EpisodeView", "Postmortem.tsx"],
    routePrefix: "/incident-episode/generate-postmortem-from-ai/",
  },
  /*
   * The "Will notify" audience summary and the picker's warnings all ask
   * through this one hook.
   */
  {
    page: ["Components", "Incident", "useSubscriberAudience.ts"],
    routePrefix: "/incident/subscriber-audience",
  },
  /*
   * The status pages that show a maintenance event's or an announcement's
   * monitors, suggested under its status page picker, are all asked for
   * through this one hook.
   */
  {
    page: ["Components", "StatusPage", "useStatusPagesListingMonitors.ts"],
    routePrefix: "/status-page/listing-monitors",
  },
  /*
   * The option editor of every custom field settings page asks how many
   * records hold each value through this one helper.
   */
  {
    page: ["Components", "CustomFields", "CustomFieldOptionUsage.ts"],
    routePrefix: "/option-usage",
  },
  /*
   * An episode's Add Alerts / Add Incidents and the lists' Add to Existing
   * Episode all add through this one helper.
   */
  {
    page: ["Components", "EpisodeMembers", "EpisodeMembersApi.ts"],
    routePrefix: "-episode-member/add-",
  },
  /*
   * The Video Call card and the AI Investigation card reach an incident
   * call's transcript routes - add, get from the provider, remove, read
   * again, decide on the suggested root cause - through this one module.
   */
  {
    page: ["Components", "VideoCall", "CallTranscriptApi.ts"],
    routePrefix: "/incident-video-call/",
  },
  /*
   * The Owners row on the review step of Declare Incident, Create Alert and
   * both Create Episode forms asks which owner rules would run - each
   * event's route in a call of its own - through this one module.
   */
  {
    page: ["Components", "OwnersOnCreate", "OwnerRulePreviewApi.ts"],
    routePrefix: "/owner-rule-preview",
  },
  /*
   * The note composer, a note being edited and the delete dialog ask where
   * a public note is shown - each event through its own API - through this
   * one hook.
   */
  {
    page: ["Components", "EventNotes", "usePublicNoteReach.ts"],
    routePrefix: "/public-note-reach",
  },
  /*
   * The announcement forms' Schedule line and their notify boxes ask what
   * the status pages picked do through this one hook.
   */
  {
    page: ["Components", "Announcement", "useAnnouncementReach.ts"],
    routePrefix: "/status-page-announcement/reach",
  },
  /*
   * The maintenance forms' Subscriber Notifications line and the notes
   * under their boxes ask what the status pages picked do - an event's and
   * a template's each through its own API - through this one hook.
   */
  {
    page: [
      "Components",
      "ScheduledMaintenance",
      "useScheduledMaintenanceReach.ts",
    ],
    routePrefix: "/scheduled-maintenance",
  },
  /*
   * Each record's view layout asks what the reader may do on it - an
   * incident's, an alert's, an episode's and a maintenance event's each
   * through its own API - through this one module.
   */
  {
    page: ["Components", "RecordAccess", "RecordAccessApi.ts"],
    routePrefix: "/record-access",
  },
];

/*
 * "Draft with AI" on the notes of alerts, incidents and scheduled maintenance
 * events - on their Notes pages and in their feeds' "Add ... Note" dialogs -
 * reaches its route through one shared helper,
 * Components/EventNotes/GenerateNoteWithAI.ts: each event's note kinds
 * (Components/EventNotes/NoteKinds) hand getNoteGenerator its route as
 * `apiPath`, and the helper makes the one raw call, to `<apiPath>/<eventId>`.
 * The routes are written without the trailing slash the helper adds, so the
 * raw-call sweep above never sees them in a kind; they are checked through
 * the helper instead, in the describe after it.
 */
const NOTE_GENERATOR_FILE: Array<string> = [
  "Components",
  "EventNotes",
  "GenerateNoteWithAI.ts",
];

const NOTE_GENERATION_ROUTES: Array<string> = [
  "/alert/generate-note-from-ai",
  "/incident/generate-note-from-ai",
  "/scheduled-maintenance/generate-note-from-ai",
];

const NOTE_GENERATOR_PAGES: Array<Array<string>> = [
  ["Components", "EventNotes", "NoteKinds", "AlertNoteKinds.ts"],
  ["Components", "EventNotes", "NoteKinds", "IncidentNoteKinds.tsx"],
  ["Components", "EventNotes", "NoteKinds", "ScheduledMaintenanceNoteKinds.ts"],
];

/*
 * Changing monitors' template (#11411) reaches its routes through one
 * module, Components/Monitor/TemplateChange/MonitorTemplateChangeApi.ts: a
 * template's page, a monitor's and the monitor lists' dialogs call its
 * functions, each hands getJson or postJson one of its table's routes
 * (MONITOR_TEMPLATE_CHANGE_ROUTES), and those two make the module's only raw
 * calls, to the route they are handed. Link Existing Monitors, Move to
 * Another Template and a sync of every linked monitor start one change the
 * server runs (/monitor-template-change/...); Unlink from Template and Sync
 * from Template post a template's own route for one monitor, and its
 * /differences says which monitors a sync would change (#16490). The table
 * builds each route, so the raw-call sweep above never sees one in a call;
 * they are checked through the module instead, as the note generator's are.
 * What each call sends and how its answer is read is tested in
 * MonitorTemplateChangeApi.test.ts.
 */
const MONITOR_TEMPLATE_CHANGE_FILE: Array<string> = [
  "Components",
  "Monitor",
  "TemplateChange",
  "MonitorTemplateChangeApi.ts",
];

// The routes only the module may name, three of them a template's own.
const MONITOR_TEMPLATE_CHANGE_MODULE_ROUTES: Array<string> = [
  "/monitor-template-change/",
  "/unlink-monitor/",
  "/sync-to-monitor/",
  "/differences",
];

/*
 * A template's routes that nothing in the Dashboard reaches, since a change
 * the server runs does what they do. /link-monitor/: Link Existing Monitors
 * and Move to Another Template link each monitor there (#11574); before
 * #11411 the browser linked monitors one request at a time.
 * /sync-to-linked-monitors: it answers once every monitor is synced, which a
 * template with thousands of them does not do before a proxy gives up on the
 * request (#16490).
 */
const ROUTES_A_CHANGE_STANDS_FOR: Array<string> = [
  "/link-monitor/",
  "/sync-to-linked-monitors",
];

// How the module asks for the routes it is the way to.
const MONITOR_TEMPLATE_CHANGE_CALLS: Array<string> = [
  "await postJson(MONITOR_TEMPLATE_CHANGE_ROUTES.start, {",
  "await postJson( MONITOR_TEMPLATE_CHANGE_ROUTES.unlinkOne( data.monitorTemplateId, data.monitorId, ),",
  "await postJson( MONITOR_TEMPLATE_CHANGE_ROUTES.syncOne( data.monitorTemplateId, data.monitorId, ),",
  "await getJson( MONITOR_TEMPLATE_CHANGE_ROUTES.differences(monitorTemplateId), );",
  "await getJson( MONITOR_TEMPLATE_CHANGE_ROUTES.differencesOfOne( data.monitorTemplateId, data.monitorId, ), );",
];

interface RawApiCall {
  file: string;
  verb: string;
  body: string;

  /*
   * False when the paren walk below ran off the end of the file without
   * closing the argument list. Such a call still gets pushed — dropping it
   * would take it out of the sweep silently — but its `body` is then the whole
   * rest of the file, which will contain some other call's `headers:` line and
   * would turn the header assertions into a false pass. So it is reported
   * instead, by the scanner-health test.
   */
  balanced: boolean;
}

const SOURCE_FILE: RegExp = /\.tsx?$/;
const WHITESPACE: RegExp = /\s/;
const RAW_API_CALL_SITE: string =
  "(^|[^A-Za-z0-9_])API\\.(post|get|put|delete|patch)\\s*[<(]";

function squash(text: string): string {
  return text.replace(/\s+/g, " ");
}

function listSourceFiles(dir: string): Array<string> {
  const found: Array<string> = [];

  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full: string = path.join(dir, entry.name);

    if (entry.isDirectory()) {
      found.push(...listSourceFiles(full));
    } else if (SOURCE_FILE.test(entry.name)) {
      found.push(full);
    }
  }

  return found;
}

/*
 * Pull out every raw `API.<verb>(...)` call — the ones that go through
 * Common/UI/Utils/API/API rather than ModelAPI. The leading character class
 * keeps `ModelAPI.post` and `BaseAPI.get` out of the results.
 *
 * The argument object is matched by balancing parentheses rather than by
 * regex so that nested calls inside `url:`/`data:` cannot end the match early.
 * The walk counts parentheses without understanding string literals, so an
 * unmatched "(" inside a string would read as an argument list that never
 * closes. Nothing in the Dashboard sources does that today, and if something
 * ever does it is reported by the scanner-health test rather than quietly
 * changing what the header assertions see.
 */
function readRawApiCalls(file: string): Array<RawApiCall> {
  const source: string = fs.readFileSync(file, "utf8");
  const calls: Array<RawApiCall> = [];
  const callSite: RegExp = new RegExp(RAW_API_CALL_SITE, "g");

  let match: RegExpExecArray | null = callSite.exec(source);

  while (match !== null) {
    let index: number = match.index + match[0].length - 1;

    // Step over an explicit generic argument, e.g. API.post<JSONObject>(...).
    if (source[index] === "<") {
      let angleDepth: number = 0;

      while (index < source.length) {
        if (source[index] === "<") {
          angleDepth++;
        } else if (source[index] === ">") {
          angleDepth--;

          if (angleDepth === 0) {
            index++;
            break;
          }
        }

        index++;
      }

      while (WHITESPACE.test(source[index] || "")) {
        index++;
      }
    }

    if (source[index] === "(") {
      let parenDepth: number = 0;
      let end: number = index;
      let balanced: boolean = false;

      for (; end < source.length; end++) {
        if (source[end] === "(") {
          parenDepth++;
        } else if (source[end] === ")") {
          parenDepth--;

          if (parenDepth === 0) {
            end++;
            balanced = true;
            break;
          }
        }
      }

      calls.push({
        file: path.relative(DASHBOARD_SRC, file),
        verb: match[2]!,
        body: squash(source.slice(index, end)),
        balanced,
      });
    }

    match = callSite.exec(source);
  }

  return calls;
}

/*
 * How many raw call sites the matcher can see, before any of the parsing above
 * runs. readRawApiCalls emits a call only once it has stepped over any generic
 * argument and landed on the opening paren, so a call whose generic argument
 * the stepper cannot walk is dropped from the results with nothing else to
 * show for it. Comparing this count against the emitted calls is how that
 * shows up; the `balanced` flag covers the other half, a call site that is
 * reached but whose argument list is never closed.
 */
function countRawApiCallSites(text: string): number {
  return (text.match(new RegExp(RAW_API_CALL_SITE, "g")) || []).length;
}

/*
 * A page may build the URL into a local before passing it as `url:`, so the
 * route string is looked for anywhere in the enclosing file's call body plus
 * the file text. Matching on the call body alone would miss
 * Postmortem.tsx, where `url: apiUrl` hides the route.
 */
function callsRoute(
  call: RawApiCall,
  route: string,
  fileText: string,
): boolean {
  if (call.body.includes(route)) {
    return true;
  }

  const urlVariable: RegExpMatchArray | null = call.body.match(
    /url: ([A-Za-z_$][\w$]*)[,}]/,
  );

  if (!urlVariable) {
    return false;
  }

  const declaration: RegExpMatchArray | null = squash(fileText).match(
    new RegExp(`(?:const|let|var) ${urlVariable[1]}[^=]*= ([\\s\\S]{0,300})`),
  );

  return Boolean(declaration && declaration[1]!.includes(route));
}

interface GuardedCall {
  call: RawApiCall;
  routes: Array<string>;
}

describe("every raw API call to a project-scoped route sends the tenant header", () => {
  const allCalls: Array<GuardedCall> = [];

  for (const file of listSourceFiles(DASHBOARD_SRC)) {
    const fileText: string = fs.readFileSync(file, "utf8");

    for (const call of readRawApiCalls(file)) {
      const routes: Array<string> = PROJECT_SCOPED_ROUTES.filter(
        (route: string) => {
          return callsRoute(call, route, fileText);
        },
      );

      if (routes.length > 0) {
        allCalls.push({ call, routes });
      }
    }
  }

  /*
   * The header assertions below are shaped as "every call the sweep found",
   * which is what keeps a sync button added next month covered without anyone
   * editing this file. The price is that they say nothing about a call the
   * sweep never found — a call whose route callsRoute cannot resolve, say
   * because the URL is built by a helper, drops out of the sweep and out of
   * the header check together. An exact total used to catch that by arithmetic
   * and no longer does, so it is caught by construction instead: this test
   * pins the floors, the test after it pins the set of files that may reach a
   * guarded route at all, and the per-page describe at the bottom requires a
   * resolved route for every raw call in each of those files. Between them
   * there is nowhere for an unresolvable call to a guarded route to hide.
   *
   * The floors themselves are the coarsest of the three: every guarded route,
   * and every page named above, has to still be represented. Neither goes up
   * when a call site is added, so neither needs hand-editing.
   */
  test("the sweep still finds the call sites it is meant to guard", () => {
    const coveredRoutes: Array<string> = [];
    const coveredFiles: Array<string> = [];

    for (const entry of allCalls) {
      for (const route of entry.routes) {
        if (!coveredRoutes.includes(route)) {
          coveredRoutes.push(route);
        }
      }

      if (!coveredFiles.includes(entry.call.file)) {
        coveredFiles.push(entry.call.file);
      }
    }

    for (const route of PROJECT_SCOPED_ROUTES) {
      expect(coveredRoutes).toContain(route);
    }

    for (const { page } of GUARDED_PAGES) {
      expect(coveredFiles).toContain(path.join(...page));
    }
  });

  /*
   * The per-page describe at the bottom can only require a resolved route for
   * every raw call in a guarded file if GUARDED_PAGES actually lists every
   * file that reaches a guarded route. That is what this pins, by deriving the
   * list back out of the sources: a page that starts calling one of these
   * routes fails here, naming itself, rather than sitting outside the sweep
   * with no header on it.
   *
   * This is the one assertion in the file that a new call site can turn red,
   * and only when the call site is on a page not listed above. That is the
   * trade being made deliberately: adding a file to a list of files is the
   * edit the comment on GUARDED_PAGES already asks for, and it is what buys
   * the per-page describe the right to be exhaustive.
   */
  test("only the guarded pages reach a project-scoped route", () => {
    const pagesReachingGuardedRoutes: Array<string> = [];

    for (const file of listSourceFiles(DASHBOARD_SRC)) {
      const fileText: string = fs.readFileSync(file, "utf8");

      const mentionsGuardedRoute: boolean = PROJECT_SCOPED_ROUTES.some(
        (route: string) => {
          return fileText.includes(route);
        },
      );

      if (mentionsGuardedRoute) {
        pagesReachingGuardedRoutes.push(path.relative(DASHBOARD_SRC, file));
      }
    }

    expect(pagesReachingGuardedRoutes.sort()).toEqual(
      GUARDED_PAGES.map(({ page }: GuardedPage) => {
        return path.join(...page);
      }).sort(),
    );
  });

  /*
   * The other way the sweep can go quiet is one call at a time, inside the
   * scanner. A call site whose generic argument the stepper cannot walk never
   * reaches an argument list and is dropped from the results entirely; a call
   * whose argument list never closes is kept, but with the rest of the file as
   * its body, so it matches TENANT_HEADER off some later call and passes the
   * header assertions without ever having been read. Both are checked here,
   * over every file that mentions a guarded route — which is a superset of the
   * files the sweep draws calls from, since callsRoute can only resolve a
   * route that appears in the file's own text.
   *
   * This does not catch a scanner that matches nothing at all: with no calls
   * found there is nothing to disagree about and it passes. The route and page
   * floors above are what fail in that case, which is why both tests exist.
   */
  test("the scanner reads every raw API call in the files it guards", () => {
    const unread: Array<string> = [];

    for (const file of listSourceFiles(DASHBOARD_SRC)) {
      const fileText: string = fs.readFileSync(file, "utf8");

      const mentionsGuardedRoute: boolean = PROJECT_SCOPED_ROUTES.some(
        (route: string) => {
          return fileText.includes(route);
        },
      );

      if (!mentionsGuardedRoute) {
        continue;
      }

      const name: string = path.relative(DASHBOARD_SRC, file);
      const parsed: Array<RawApiCall> = readRawApiCalls(file);
      const found: number = countRawApiCallSites(fileText);

      if (parsed.length !== found) {
        unread.push(
          `${name}: reached the arguments of ${parsed.length} of ${found}`,
        );
      }

      for (const call of parsed) {
        if (!call.balanced) {
          unread.push(`${name}: [${call.verb}] argument list never closes`);
        }
      }
    }

    expect(unread).toEqual([]);
  });

  test.each(PROJECT_SCOPED_ROUTES)(
    "%s is only ever called with ModelAPI.getCommonHeaders()",
    (route: string) => {
      const callsForRoute: Array<RawApiCall> = allCalls
        .filter((entry: GuardedCall) => {
          return entry.routes.includes(route);
        })
        .map((entry: GuardedCall) => {
          return entry.call;
        });

      expect(callsForRoute.length).toBeGreaterThan(0);

      for (const call of callsForRoute) {
        expect(`${call.file} [${call.verb}] ${call.body}`).toContain(
          TENANT_HEADER,
        );
      }
    },
  );
});

describe("project-scoped routes reached through the shared note generator", () => {
  const generatorFile: string = path.join(
    DASHBOARD_SRC,
    ...NOTE_GENERATOR_FILE,
  );
  const generatorText: string = fs.readFileSync(generatorFile, "utf8");

  test("the generator sends the tenant header on its only raw call", () => {
    const calls: Array<RawApiCall> = readRawApiCalls(generatorFile);

    expect(countRawApiCallSites(generatorText)).toBe(1);
    expect(calls).toHaveLength(1);
    expect(calls[0]!.balanced).toBe(true);
    expect(calls[0]!.body).toContain(TENANT_HEADER);
  });

  test("the generator builds its URL from the route it is handed, so the header covers every route", () => {
    const calls: Array<RawApiCall> = readRawApiCalls(generatorFile);

    expect(calls[0]!.body).toContain(
      "addRoute( `${data.apiPath}/${data.eventId.toString()}`, )",
    );
  });

  test("only the note kinds name a note generation route, and only as the generator's apiPath", () => {
    const pagesNamingRoutes: Array<string> = [];

    for (const file of listSourceFiles(DASHBOARD_SRC)) {
      const fileText: string = squash(fs.readFileSync(file, "utf8"));

      for (const route of NOTE_GENERATION_ROUTES) {
        const mentions: number = fileText.split(route).length - 1;

        if (mentions === 0) {
          continue;
        }

        const name: string = path.relative(DASHBOARD_SRC, file);

        if (!pagesNamingRoutes.includes(name)) {
          pagesNamingRoutes.push(name);
        }

        const throughGenerator: number =
          fileText.split(`getNoteGenerator({ apiPath: "${route}",`).length - 1;

        expect(`${name}: ${throughGenerator} of ${mentions}`).toBe(
          `${name}: ${mentions} of ${mentions}`,
        );
      }
    }

    expect(pagesNamingRoutes.sort()).toEqual(
      NOTE_GENERATOR_PAGES.map((page: Array<string>) => {
        return path.join(...page);
      }).sort(),
    );
  });

  test("every note generation route still has a note kind drafting through it", () => {
    const pageText: string = NOTE_GENERATOR_PAGES.map(
      (page: Array<string>): string => {
        return squash(
          fs.readFileSync(path.join(DASHBOARD_SRC, ...page), "utf8"),
        );
      },
    ).join(" ");

    for (const route of NOTE_GENERATION_ROUTES) {
      expect(pageText).toContain(`getNoteGenerator({ apiPath: "${route}",`);
    }
  });

  test.each(NOTE_GENERATOR_PAGES)(
    "%s makes no raw API call of its own that could skip the header",
    (...page: Array<string>) => {
      const file: string = path.join(DASHBOARD_SRC, ...page);

      expect(countRawApiCallSites(fs.readFileSync(file, "utf8"))).toBe(0);
      expect(readRawApiCalls(file)).toEqual([]);
    },
  );
});

describe("project-scoped routes reached through the template change module", () => {
  const moduleFile: string = path.join(
    DASHBOARD_SRC,
    ...MONITOR_TEMPLATE_CHANGE_FILE,
  );
  const moduleText: string = squash(fs.readFileSync(moduleFile, "utf8"));

  test("the module sends the tenant header on each of its two raw calls", () => {
    const calls: Array<RawApiCall> = readRawApiCalls(moduleFile);

    expect(countRawApiCallSites(fs.readFileSync(moduleFile, "utf8"))).toBe(2);
    expect(
      calls.map((call: RawApiCall): string => {
        return call.verb;
      }),
    ).toEqual(["get", "post"]);

    for (const call of calls) {
      expect(call.balanced).toBe(true);
      expect(call.body).toContain(TENANT_HEADER);
      // To the route it is handed, and nowhere else.
      expect(call.body).toContain("url: apiUrl(route),");
    }

    expect(moduleText).toContain(
      "function apiUrl(route: string): URL { return URL.fromString(APP_API_URL.toString()).addRoute(route); }",
    );
  });

  test("every route the module asks for is one of its table's", () => {
    // Each getJson( or postJson( but the helpers' own declarations.
    const handed: Array<string> = [
      ...moduleText.matchAll(/(?<!function )\b(?:getJson|postJson)\( ?/g),
    ].map((match: RegExpMatchArray): string => {
      return moduleText.slice(match.index! + match[0].length).slice(0, 34);
    });

    expect(handed.length).toBeGreaterThanOrEqual(
      MONITOR_TEMPLATE_CHANGE_CALLS.length,
    );

    for (const argument of handed) {
      expect(argument).toMatch(/^`?(\$\{)?MONITOR_TEMPLATE_CHANGE_ROUTES\./);
    }

    for (const call of MONITOR_TEMPLATE_CHANGE_CALLS) {
      expect(moduleText).toContain(call);
    }
  });

  test("only the module names its routes", () => {
    const pagesNamingRoutes: Array<string> = [];

    for (const file of listSourceFiles(DASHBOARD_SRC)) {
      const fileText: string = fs.readFileSync(file, "utf8");

      if (
        MONITOR_TEMPLATE_CHANGE_MODULE_ROUTES.some((route: string) => {
          return fileText.includes(route);
        })
      ) {
        pagesNamingRoutes.push(path.relative(DASHBOARD_SRC, file));
      }
    }

    expect(pagesNamingRoutes).toEqual([
      path.join(...MONITOR_TEMPLATE_CHANGE_FILE),
    ]);
  });

  test.each(ROUTES_A_CHANGE_STANDS_FOR)(
    "no file names a template's %s: it is a change the server runs",
    (route: string) => {
      const filesNamingIt: Array<string> = [];

      for (const file of listSourceFiles(DASHBOARD_SRC)) {
        if (fs.readFileSync(file, "utf8").includes(route)) {
          filesNamingIt.push(path.relative(DASHBOARD_SRC, file));
        }
      }

      expect(filesNamingIt).toEqual([]);
    },
  );
});

/*
 * Per-page pins. The sweep above catches a header dropped from any call site;
 * these name the pages so a failure points straight at the file that
 * regressed, and they are the part of the file that is exhaustive rather than
 * a floor.
 */
describe("the pages that call project-scoped custom routes", () => {
  test.each(GUARDED_PAGES)(
    "$page sends the tenant header on every raw call",
    ({ page, routePrefix }: GuardedPage) => {
      const file: string = path.join(DASHBOARD_SRC, ...page);
      const fileText: string = fs.readFileSync(file, "utf8");
      const parsed: Array<RawApiCall> = readRawApiCalls(file);
      const matching: Array<RawApiCall> = parsed.filter((call: RawApiCall) => {
        return callsRoute(call, routePrefix, fileText);
      });

      /*
       * routePrefix covers the whole page, so every raw call in the file has
       * to resolve to it. Asserting that — rather than only that some call
       * did — is what stops a call from leaving the header check by becoming
       * invisible to callsRoute: hoisting a URL into a helper the 300-character
       * lookback cannot follow used to drop the call out of both the sweep and
       * this test at once, and now fails here with the call body in the
       * message. Nothing about it needs hand-editing when a sync or link
       * button is added; a call to some other route from one of these pages
       * does need the prefix widened or the page split, which is the point.
       */
      expect(parsed.length).toBeGreaterThan(0);
      expect(
        parsed
          .filter((call: RawApiCall) => {
            return !matching.includes(call);
          })
          .map((call: RawApiCall) => {
            return `[${call.verb}] ${call.body}`;
          }),
      ).toEqual([]);

      for (const call of matching) {
        expect(`[${call.verb}] ${call.body}`).toContain(TENANT_HEADER);
      }
    },
  );
});

/*
 * The notification-method and two-factor endpoints look like the same shape
 * but are user scoped: each one loads its row with `props: { isRoot: true }`
 * and authorizes by comparing the row's userId to the caller's, so no tenant
 * is needed. Where they do need a project they put `projectId` in the request
 * body, which ProjectMiddleware.getProjectId reads as its last fallback.
 *
 * That body field is load-bearing — dropping it silently un-scopes the
 * request the same way a missing header does — so it is pinned here rather
 * than left as a comment.
 */
describe("user-scoped notification endpoints carry projectId in the body", () => {
  /*
   * Requests about the signed-in user's browser rather than one project, so
   * they carry no projectId: a browser's renewed push subscription moves every
   * device the user registered with the old one - one per project they are a
   * member of - and the route takes the user from the session
   * (UserPushAPI's subscription-change). DashboardRequestsNameTheirProject
   * excuses the same route, and only it.
   */
  const USER_LEVEL_ROUTES: Array<string> = ["/user-push/subscription-change"];

  const USER_SCOPED: Array<{ page: Array<string>; route: string }> = [
    {
      page: ["Components", "NotificationMethods", "Push.tsx"],
      route: "/user-push/",
    },
    {
      page: ["Components", "NotificationMethods", "Telegram.tsx"],
      route: "/user-telegram/",
    },
    {
      page: ["Components", "NotificationMethods", "Webhook.tsx"],
      route: "/user-webhook/",
    },
    /*
     * The email, SMS, call, WhatsApp and incoming call number lists verify
     * through one dialog, which posts to the channel's route (verify,
     * resend, verification-status) - see the test below.
     */
    {
      page: ["Components", "NotificationMethods", "VerificationCodeModal.tsx"],
      route: "definition.apiRoute",
    },
  ];

  test.each(USER_SCOPED)(
    "$page posts projectId instead of a tenant header",
    ({ page, route }: { page: Array<string>; route: string }) => {
      const file: string = path.join(DASHBOARD_SRC, ...page);
      const matching: Array<RawApiCall> = readRawApiCalls(file).filter(
        (call: RawApiCall) => {
          return (
            call.body.includes(route) &&
            !USER_LEVEL_ROUTES.some((userLevelRoute: string): boolean => {
              return call.body.includes(userLevelRoute);
            })
          );
        },
      );

      expect(matching.length).toBeGreaterThan(0);

      for (const call of matching) {
        expect(call.body).toContain(
          "projectId: ProjectUtil.getCurrentProjectId()!",
        );
      }
    },
  );

  /*
   * The user-level routes are left out above because they are still asked
   * for: a route that went away, or started naming a project, would leave a
   * stale exception behind. A browser is registered, and its subscription
   * renewed, in one module (RegisterThisBrowser), for Push.tsx's Register
   * Device and the on-call setup's "Use this browser" (#7149).
   */
  const REGISTER_THIS_BROWSER: string = path.join(
    DASHBOARD_SRC,
    "Components",
    "NotificationMethods",
    "RegisterThisBrowser.ts",
  );

  test.each(USER_LEVEL_ROUTES)(
    "RegisterThisBrowser.ts still requests %s, and names no project in it",
    (userLevelRoute: string) => {
      const calls: Array<RawApiCall> = readRawApiCalls(
        REGISTER_THIS_BROWSER,
      ).filter((call: RawApiCall): boolean => {
        return call.body.includes(userLevelRoute);
      });

      expect(calls.length).toBeGreaterThan(0);

      for (const call of calls) {
        expect(call.body).not.toContain("projectId");
      }
    },
  );

  test("RegisterThisBrowser.ts registers a browser in the project it is handed, and each caller hands it the current one", () => {
    const registers: Array<RawApiCall> = readRawApiCalls(
      REGISTER_THIS_BROWSER,
    ).filter((call: RawApiCall): boolean => {
      return call.body.includes("/user-push/register");
    });

    expect(registers).toHaveLength(1);
    expect(registers[0]!.body).toContain("projectId: data.projectId");

    // Each caller, and how it names the current project.
    for (const [caller, project] of [
      [
        "Components/NotificationMethods/Push.tsx",
        "projectId: ProjectUtil.getCurrentProjectId()!.toString()",
      ],
      [
        "Components/GuidedSetup/OnCall/OnCallSetupApi.ts",
        "projectId: currentProjectId().toString()",
      ],
    ] as Array<[string, string]>) {
      const source: string = fs.readFileSync(
        path.join(DASHBOARD_SRC, ...caller.split("/")),
        "utf8",
      );
      const start: number = source.indexOf(
        "await registerThisBrowserForPush({",
      );

      expect({ caller, registers: start !== -1 }).toEqual({
        caller,
        registers: true,
      });

      const call: string = source.slice(start, source.indexOf("})", start));

      expect({ caller, namesTheProject: call.includes(project) }).toEqual({
        caller,
        namesTheProject: true,
      });
    }

    // The setup's current project is the one the Dashboard has open.
    expect(
      fs.readFileSync(
        path.join(
          DASHBOARD_SRC,
          "Components",
          "GuidedSetup",
          "OnCall",
          "OnCallSetupApi.ts",
        ),
        "utf8",
      ),
    ).toContain(
      "const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();",
    );
  });

  test.each([
    ["Email.tsx", "Email", "/user-email"],
    ["SMS.tsx", "SMS", "/user-sms"],
    ["Call.tsx", "Call", "/user-call"],
    ["WhatsApp.tsx", "WhatsApp", "/user-whatsapp"],
    [
      "IncomingCallNumber.tsx",
      "IncomingCallNumber",
      "/user-incoming-call-number",
    ],
  ])(
    "%s verifies through the dialog, on its own channel's route",
    (file: string, channel: string, route: string) => {
      const listSource: string = squash(
        fs.readFileSync(
          path.join(DASHBOARD_SRC, "Components", "NotificationMethods", file),
          "utf8",
        ),
      );

      // No raw call of its own left to carry projectId, or to forget it.
      expect(
        readRawApiCalls(
          path.join(DASHBOARD_SRC, "Components", "NotificationMethods", file),
        ),
      ).toEqual([]);
      expect(listSource).toContain(
        `<VerificationCodeModal channel={VerificationCodeChannel.${channel}}`,
      );

      const channels: string = squash(
        fs.readFileSync(
          path.join(
            DASHBOARD_SRC,
            "Components",
            "NotificationMethods",
            "VerificationCodeChannels.ts",
          ),
          "utf8",
        ),
      );

      expect(channels).toContain(
        `channel: VerificationCodeChannel.${channel}, apiRoute: "${route}",`,
      );
    },
  );
});
