import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Home must never become a request waterfall.
 *
 * It used to be one: nothing rendered until the unresolved-incident-states
 * list arrived, then GettingStarted fired four count requests (even when the
 * checklist had been dismissed long ago), and the tiles ran a two-stage
 * fetch in which counts that need no state list still waited behind two
 * state lists. The overview that replaced the tiles reads everything its
 * headline, strip and attention list show in ONE parallel batch
 * (HomeOverviewData.fetchHomeOverview), and every other card reads beside
 * it, never behind it.
 *
 * The shape is structural, not behavioural - the page renders the same
 * pixels either way, just later - so these tests pin the INTENT against the
 * sources (the App suite runs in a plain Node environment): tolerant
 * patterns and structural extraction, never exact byte strings. The batch's
 * behaviour (seven reads in flight before any answers) is checked rendered
 * in Common/Tests/App/Dashboard/HomeOverviewStatsFirstRun.test.tsx.
 */

const APP_ROOT: string = path.join(__dirname, "..", "..");

const DASHBOARD_SRC: string = path.join(
  APP_ROOT,
  "FeatureSet",
  "Dashboard",
  "src",
);

/*
 * Comments are stripped before anything is matched: the files under test
 * explain the old waterfall in prose, and an assertion about the code has to
 * read the code rather than the commentary describing what it replaced.
 */
function stripComments(raw: string): string {
  return raw.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " ");
}

function readDashboardCode(...relativeParts: Array<string>): string {
  return stripComments(
    fs.readFileSync(path.join(DASHBOARD_SRC, ...relativeParts), "utf8"),
  );
}

/*
 * Returns the balanced `open...close` block starting at openIndex. The
 * sources under test keep braces/parens/brackets balanced even inside
 * template literals, so a simple depth counter is sufficient and avoids
 * pinning any exact formatting.
 */
function balancedBlock(
  source: string,
  openIndex: number,
  open: string,
  close: string,
): string {
  let depth: number = 0;

  for (let i: number = openIndex; i < source.length; i++) {
    const character: string = source.charAt(i);

    if (character === open) {
      depth++;
    } else if (character === close) {
      depth--;

      if (depth === 0) {
        return source.slice(openIndex, i + 1);
      }
    }
  }

  throw new Error(
    `Unbalanced ${open}${close} block at index ${openIndex} — the source under test changed shape; update HomeWaterfall.test.ts to match.`,
  );
}

/*
 * Every JSX expression container that gates its children on a page's
 * isLoading/error state — `{isLoading && ...}`, `{!isLoading && ... && (...)}`
 * and friends.
 */
function loadingGateBlocks(source: string): Array<string> {
  const blocks: Array<string> = [];
  const gatePattern: RegExp = /\{\s*!?(?:isLoading|error)\b/g;

  let match: RegExpExecArray | null = gatePattern.exec(source);

  while (match !== null) {
    blocks.push(balancedBlock(source, match.index, "{", "}"));
    match = gatePattern.exec(source);
  }

  return blocks;
}

/*
 * The body of the arrow function assigned at the first occurrence of
 * `marker` — tolerant of signature/type changes, it only relies on
 * `marker ... => {`.
 */
function arrowFunctionBody(source: string, marker: string): string {
  const markerIndex: number = source.indexOf(marker);

  expect(markerIndex).toBeGreaterThanOrEqual(0);

  const arrowIndex: number = source.indexOf("=>", markerIndex);

  expect(arrowIndex).toBeGreaterThan(markerIndex);

  /*
   * The arrow of the function's type annotation comes first; the body is
   * the block after the arrow that follows `= async (` / `= (`.
   */
  const assignmentIndex: number = source.indexOf("= ", arrowIndex);
  const bodyArrowIndex: number = source.indexOf("=>", assignmentIndex);
  const braceIndex: number = source.indexOf("{", bodyArrowIndex);

  expect(braceIndex).toBeGreaterThan(bodyArrowIndex);

  return balancedBlock(source, braceIndex, "{", "}");
}

/*
 * The full `useEffect(...)` call whose text contains `needle` — deps array
 * included, so ordering assertions can span the whole effect.
 */
function useEffectContaining(source: string, needle: string): string {
  let searchFrom: number = 0;

  for (;;) {
    const effectIndex: number = source.indexOf("useEffect(", searchFrom);

    if (effectIndex < 0) {
      throw new Error(
        `No useEffect containing "${needle}" found — if the effect was refactored, update HomeWaterfall.test.ts to match.`,
      );
    }

    const block: string = balancedBlock(
      source,
      source.indexOf("(", effectIndex),
      "(",
      ")",
    );

    if (block.includes(needle)) {
      return block;
    }

    searchFrom = effectIndex + 1;
  }
}

/*
 * Top-level entries of the first `Promise.all([...])` array inside `source`,
 * split at depth-zero commas so each entry is one member of the parallel
 * batch regardless of how it is formatted.
 */
function promiseAllEntries(source: string): Array<string> {
  const callIndex: number = source.indexOf("Promise.all");

  expect(callIndex).toBeGreaterThanOrEqual(0);

  const arrayBlock: string = balancedBlock(
    source,
    source.indexOf("[", callIndex),
    "[",
    "]",
  );

  const inner: string = arrayBlock.slice(1, -1);
  const entries: Array<string> = [];

  let depth: number = 0;
  let entryStart: number = 0;

  for (let i: number = 0; i < inner.length; i++) {
    const character: string = inner.charAt(i);

    /*
     * Angle brackets are deliberately not tracked: `=>` and comparison
     * operators would unbalance them, and generic arguments like
     * `count<Monitor>` never carry a top-level comma.
     */
    if (character === "(" || character === "[" || character === "{") {
      depth++;
    } else if (character === ")" || character === "]" || character === "}") {
      depth--;
    } else if (character === "," && depth === 0) {
      entries.push(inner.slice(entryStart, i));
      entryStart = i + 1;
    }
  }

  entries.push(inner.slice(entryStart));

  return entries.filter((entry: string): boolean => {
    return entry.trim().length > 0;
  });
}

// The query object of one request, whitespace collapsed.
function queryOf(entry: string): string {
  const queryIndex: number = entry.indexOf("query:");

  expect(queryIndex).toBeGreaterThanOrEqual(0);

  return balancedBlock(entry, entry.indexOf("{", queryIndex), "{", "}")
    .replace(/\s+/g, " ")
    .replace(/,\s*}/g, " }");
}

const HOME_SOURCE: string = readDashboardCode("Pages", "Home", "Home.tsx");

const OVERVIEW_DATA_SOURCE: string = readDashboardCode(
  "Components",
  "Home",
  "HomeOverviewData.ts",
);

const OVERVIEW_HOOK_SOURCE: string = readDashboardCode(
  "Components",
  "Home",
  "UseHomeOverview.ts",
);

const GETTING_STARTED_SOURCE: string = readDashboardCode(
  "Components",
  "Home",
  "GettingStarted.tsx",
);

const RESOURCES_SOURCE: string = readDashboardCode(
  "Components",
  "Home",
  "ProjectResources.tsx",
);

const UPCOMING_SOURCE: string = readDashboardCode(
  "Components",
  "Home",
  "UpcomingMaintenance.tsx",
);

const STRIP_SOURCE: string = readDashboardCode(
  "Components",
  "Home",
  "OverviewStats.tsx",
);

/*
 * Home's Active incidents number opens Incidents > Active Incidents, the
 * product's own list (#6857). Home used to keep a copy of that list, with a
 * side menu of its own; the copy is gone, and the list it opens is held to
 * the same rule the copy was.
 */
const ACTIVE_INCIDENTS_SOURCE: string = readDashboardCode(
  "Pages",
  "Incidents",
  "Unresolved.tsx",
);

// The colon: fetchHomeOverviewParts, defined first, starts with the same name.
const BATCH_BODY: string = arrowFunctionBody(
  OVERVIEW_DATA_SOURCE,
  "export const fetchHomeOverview:",
);

/*
 * What answers Home's one request (#12710): the server reads each part and
 * total there, in Common.
 */
const SERVER_SOURCE: string = stripComments(
  fs.readFileSync(
    path.join(
      APP_ROOT,
      "..",
      "Common",
      "Server",
      "API",
      "DashboardHomeOverviewAPI.ts",
    ),
    "utf8",
  ),
);

/*
 * The body of one read in the server's table of reads - `[marker]: (...)
 * => {` - for a part or a total.
 */
function entryBody(source: string, marker: string): string {
  const markerIndex: number = source.indexOf(marker);

  expect({ marker, found: markerIndex >= 0 }).toEqual({ marker, found: true });

  const arrowIndex: number = source.indexOf("=> {", markerIndex);

  expect(arrowIndex).toBeGreaterThan(markerIndex);

  return balancedBlock(source, source.indexOf("{", arrowIndex), "{", "}");
}

const PART_READS: Array<string> = [
  "[HomeOverviewPart.ActiveIncidents]",
  "[HomeOverviewPart.ActiveAlerts]",
  "[HomeOverviewPart.NotOperationalMonitors]",
  "[HomeOverviewPart.OngoingMaintenance]",
  "[HomeOverviewPart.SlosNeedingAttention]",
];

describe("Home's one batch", () => {
  test("fetchHomeOverview awaits exactly one thing: its one request", () => {
    const awaits: Array<string> = BATCH_BODY.match(/\bawait\b/g) || [];

    expect(awaits.length).toBe(1);
    expect(BATCH_BODY).toMatch(/await\s+fetchHomeOverviewRead\(\s*projectId,/);
  });

  test("every part, both totals and the signals of the products in use are one request; Data Observability's issues set out beside it, never in it nor behind it (#12726)", () => {
    // The one request: the whole of Home, and the signals of what the project uses.
    expect(BATCH_BODY).toMatch(
      /fetchHomeOverviewRead\(\s*projectId,\s*\{\s*\.\.\.WHOLE_HOME_OVERVIEW,\s*signals: getHomeOverviewSignalsOf\(products\),\s*\},\s*ownedBy,\s*\)/,
    );

    /*
     * The Owner chip's filter (#12701), if any, rides in that request, and
     * the products' open work, which has no owners, is not read while it
     * filters: no signal, and no Data Observability issues.
     */
    expect(BATCH_BODY).toContain(
      "const products: ReadonlyArray<ProductKey> = ownedBy ? [] : activeProducts;",
    );
    expect(BATCH_BODY).toMatch(/\bproducts\.includes\(/);
    expect(BATCH_BODY).not.toContain("activeProducts.includes(");

    // Data Observability's issues are set out before it is awaited, and never awaited here.
    const setOut: number = BATCH_BODY.indexOf("readDataObservabilityLater()");
    const awaited: number = BATCH_BODY.indexOf("await fetchHomeOverviewRead");

    expect(setOut).toBeGreaterThan(-1);
    expect(setOut).toBeLessThan(awaited);
    expect(BATCH_BODY).not.toMatch(/await\s+dataObservability/);

    // What comes late is handed on as what lands later, not waited for.
    expect(BATCH_BODY).toContain(
      "later.push(readSignalsLater(projectId, answer.late));",
    );

    // The whole of it: every part and both totals.
    const whole: string = balancedBlock(
      OVERVIEW_DATA_SOURCE,
      OVERVIEW_DATA_SOURCE.indexOf(
        "{",
        OVERVIEW_DATA_SOURCE.indexOf("export const WHOLE_HOME_OVERVIEW"),
      ),
      "{",
      "}",
    );

    expect(whole).toContain("parts: HOME_OVERVIEW_PARTS");
    expect(whole).toContain("totals: HOME_OVERVIEW_TOTALS");
    expect(
      arrowFunctionBody(
        OVERVIEW_DATA_SOURCE,
        "export const fetchWholeHomeOverview",
      ),
    ).toContain("fetchHomeOverviewParts(");

    // And it is one request: one POST to the server's route.
    const request: string = arrowFunctionBody(
      OVERVIEW_DATA_SOURCE,
      "export const fetchHomeOverviewRead",
    );

    expect(request.match(/API\.post</g) || []).toHaveLength(1);
    expect(request).toContain("DASHBOARD_HOME_OVERVIEW_ROUTE");
    expect(
      arrowFunctionBody(
        OVERVIEW_DATA_SOURCE,
        "export const fetchHomeOverviewParts",
      ),
    ).toContain("fetchHomeOverviewRead(");

    // No list or count is read from here at all: no signal, no status list.
    expect(OVERVIEW_DATA_SOURCE).not.toContain("ModelAPI.getList");
    expect(OVERVIEW_DATA_SOURCE).not.toContain("ModelAPI.count");
    expect(OVERVIEW_DATA_SOURCE).not.toContain("getSecurityCaseValues");
  });

  test("the server reads every part and total it is asked for side by side", () => {
    const read: string = arrowFunctionBody(
      SERVER_SOURCE,
      "export const readDashboardHomeOverview",
    );
    const reads: Array<string> = promiseAllEntries(read);

    expect(reads).toHaveLength(2);
    expect(reads[0]).toMatch(/Promise\.all\(\s*data\.request\.parts\.map/);
    expect(reads[1]).toMatch(/Promise\.all\(\s*data\.request\.totals\.map/);
  });

  test("the two set-up totals count everything not archived", () => {
    const monitors: string = entryBody(
      SERVER_SOURCE,
      "[HomeOverviewTotal.TotalMonitors]",
    );
    const slos: string = entryBody(
      SERVER_SOURCE,
      "[HomeOverviewTotal.TotalSlos]",
    );

    expect(monitors).toContain("readTotal<Monitor>");
    expect(monitors).toContain("service: MonitorService");
    expect(slos).toContain("readTotal<ServiceLevelObjective>");
    expect(slos).toContain("service: ServiceLevelObjectiveService");

    /*
     * Every monitor that is not archived, whatever its status or whether it
     * is enabled: zero means the project has none in its Monitors list.
     */
    expect(queryOf(monitors)).toBe(
      "{ projectId: data.projectId, isArchived: false }",
    );

    // Archived SLOs are gone from the SLOs list; disabled ones are set up.
    expect(queryOf(slos)).toBe(
      "{ projectId: data.projectId, isArchived: false }",
    );
  });

  test("the Dashboard never reads a state list for Home: the server works out the states", () => {
    for (const source of [OVERVIEW_DATA_SOURCE, OVERVIEW_HOOK_SOURCE]) {
      expect(source).not.toContain("getUnresolvedIncidentStates");
      expect(source).not.toContain("getUnresolvedAlertStates");
      expect(source).not.toContain("getInProgressScheduledMaintenanceStates");
      expect(source).not.toContain("ModelListCache");
    }
  });

  test("each state-scoped part works out its own states on the server, and asks nothing when there are none", () => {
    const chains: Array<[string, string]> = [
      ["[HomeOverviewPart.ActiveIncidents]", "getUnresolvedIncidentStateIds"],
      ["[HomeOverviewPart.ActiveAlerts]", "getUnresolvedAlertStateIds"],
      [
        "[HomeOverviewPart.OngoingMaintenance]",
        "getInProgressScheduledMaintenanceStateIds",
      ],
    ];

    for (const [marker, stateRead] of chains) {
      const body: string = entryBody(SERVER_SOURCE, marker);

      expect({ marker, reads: body.includes(stateRead) }).toEqual({
        marker,
        reads: true,
      });
      // No open (or in-progress) state: an empty part, and no read.
      expect(body).toMatch(/\.length === 0\)\s*\{\s*return EMPTY_PART/);
      expect(body.indexOf(stateRead)).toBeLessThan(body.indexOf("readPage<"));
    }
  });

  test("every part reads its first few rows and the count of all of them, as one page", () => {
    for (const marker of PART_READS) {
      expect({ marker, page: entryBody(SERVER_SOURCE, marker) }).toEqual({
        marker,
        page: expect.stringContaining("readPage<"),
      });
    }

    const page: string = arrowFunctionBody(
      SERVER_SOURCE,
      "export const readPage",
    );

    expect(page).toMatch(/limit: HOME_ATTENTION_LIST_LIMIT/);
    expect(page).toContain("data.service.findBy(");
    expect(page).toContain("data.service.countBy(");
  });

  test("the strip makes no request of its own", () => {
    expect(STRIP_SOURCE).not.toContain("ModelAPI");
    expect(STRIP_SOURCE).not.toContain("useEffect");
  });
});

describe("Home and its cards", () => {
  test("Home hands the cards a project id memoized on its string value", () => {
    /*
     * ProjectUtil.getCurrentProjectId() constructs a fresh ObjectID on every
     * call, so passing its raw result down would change the prop's identity
     * on every Home re-render (the clock ticks once a minute) and re-fire
     * their fetch effects. The id handed down must be memoized, and the
     * memo keyed on the id's STRING value.
     */
    const memoIndex: number = HOME_SOURCE.indexOf("useMemo(");

    expect(memoIndex).toBeGreaterThanOrEqual(0);

    const memoCall: string = balancedBlock(
      HOME_SOURCE,
      HOME_SOURCE.indexOf("(", memoIndex),
      "(",
      ")",
    );

    expect(memoCall).toContain("ObjectID");

    const depsMatch: RegExpMatchArray | null = memoCall.match(
      /\[\s*([A-Za-z0-9_$]+)\s*\]\s*\)$/,
    );

    expect(depsMatch).not.toBeNull();

    const depName: string = depsMatch![1] as string;

    expect(HOME_SOURCE).toMatch(
      new RegExp(
        `${depName}[^;]*=[^;]*getCurrentProjectId\\(\\)\\?\\.toString\\(\\)`,
      ),
    );

    // The batch and the cards get the memoized id, never the raw getter.
    expect(HOME_SOURCE).toMatch(/useHomeOverview\(\s*currentProjectId\b/);
    expect(HOME_SOURCE).not.toMatch(
      /<(?:GettingStarted|ProjectResources|UpcomingMaintenance)[^/>]*getCurrentProjectId/,
    );
    for (const card of [
      "GettingStarted",
      "ProjectResources",
      "UpcomingMaintenance",
    ]) {
      expect(HOME_SOURCE).toMatch(
        new RegExp(`<${card}[^>]*projectId=\\{currentProjectId\\}`),
      );
    }
  });

  test("Home itself gates nothing on a load: every card paints its own loading state", () => {
    /*
     * The old Home parked its widgets behind its own incident-states fetch.
     * Nothing on the page waits for anything but itself now.
     */
    expect(loadingGateBlocks(HOME_SOURCE)).toEqual([]);
    expect(HOME_SOURCE).not.toContain("getUnresolvedIncidentStates");
  });

  test("the batch and every card key their fetch effects on the id's string form", () => {
    /*
     * Belt and braces on the consumer side: a caller that rebuilds the
     * ObjectID every render must not re-fire the requests. Home's owner
     * filter (#12701) likewise: the batch and Upcoming maintenance read
     * again when it changes, keyed on its string form, never on the
     * OwnedBy built again on each render.
     */
    const hookEffect: string = useEffectContaining(
      OVERVIEW_HOOK_SOURCE,
      "load({ isRefresh: false })",
    );

    expect(hookEffect).toMatch(
      /\[\s*projectIdString\s*,\s*ownerFilterKey\s*\]\s*\)$/,
    );
    expect(OVERVIEW_HOOK_SOURCE).toMatch(
      /projectIdString[^;]*=[^;]*projectId\.toString\(\)/,
    );

    for (const source of [OVERVIEW_HOOK_SOURCE, UPCOMING_SOURCE]) {
      expect(source).toMatch(
        /ownerFilterKey: string = ownedBy \? ownedBy\.toString\(\) : "";/,
      );
    }

    const keyedOnProjectAndRefresh: RegExp =
      /\[\s*projectIdString\s*,\s*props\.refreshKey\s*\]\s*\)$/;
    /*
     * Upcoming maintenance reads again when one of the project's events
     * changes, too (#8963): its own key, bumped as it hears one.
     */
    const keyedOnProjectRefreshAndChanges: RegExp =
      /\[\s*projectIdString\s*,\s*ownerFilterKey\s*,\s*props\.refreshKey\s*,\s*liveRefreshKey\s*\]\s*\)$/;

    for (const [name, source, needle, keyedOn] of [
      [
        "ProjectResources",
        RESOURCES_SOURCE,
        "Promise.all",
        keyedOnProjectAndRefresh,
      ],
      [
        "UpcomingMaintenance",
        UPCOMING_SOURCE,
        "fetchUpcomingMaintenance(",
        keyedOnProjectRefreshAndChanges,
      ],
    ] as Array<[string, string, string, RegExp]>) {
      const effect: string = useEffectContaining(source, needle);

      expect({
        name,
        keyedOnString: keyedOn.test(effect),
      }).toEqual({ name, keyedOnString: true });
    }

    const gettingStartedEffect: string = useEffectContaining(
      GETTING_STARTED_SOURCE,
      "fetchWelcomeChecklist()",
    );

    expect(gettingStartedEffect).toMatch(/\[\s*projectIdString\s*\]\s*\)$/);
    expect(GETTING_STARTED_SOURCE).toMatch(
      /projectIdString: string = props\.projectId\.toString\(\)/,
    );
  });

  test("a response for a project that was left, or for an older request, is dropped", () => {
    // The hook numbers its loads and writes only the latest one's result.
    expect(OVERVIEW_HOOK_SOURCE).toMatch(
      /requestNumber !== latestRequest\.current/,
    );
    // The cards that read on their own stop listening when they unmount.
    for (const source of [RESOURCES_SOURCE, UPCOMING_SOURCE]) {
      expect(source).toMatch(/isCurrent = false/);
      expect(source).toMatch(/if \(!?isCurrent\)/);
    }
  });

  test("a tab nobody reads makes no requests: the hook refreshes on return, it does not poll", () => {
    expect(OVERVIEW_HOOK_SOURCE).toContain("visibilitychange");
    expect(OVERVIEW_HOOK_SOURCE).not.toMatch(/setInterval\(/);
    expect(HOME_SOURCE).not.toMatch(/setInterval\(/);
  });
});

describe("Getting Started", () => {
  /*
   * The Welcome checklist (issue #6803) is ONE server answer - goals, steps
   * ticked on outcomes, hidden or finished - instead of four count requests
   * per visit. Finished and hidden are the server's, for every device, so
   * the old short-circuits on this browser's storage are gone with the
   * counts they guarded.
   */
  test("its effect makes one read, and counts nothing", () => {
    const effect: string = useEffectContaining(
      GETTING_STARTED_SOURCE,
      "fetchWelcomeChecklist()",
    );

    expect(effect.match(/fetchWelcomeChecklist\(\)/g)).toHaveLength(1);
    expect(effect).not.toContain("ModelAPI");
    expect(GETTING_STARTED_SOURCE).not.toContain("ModelAPI.count");
  });

  test("what the old checklist kept in this browser is sent first, once, and only then is the card read", () => {
    const effect: string = useEffectContaining(
      GETTING_STARTED_SOURCE,
      "fetchWelcomeChecklist()",
    );

    const legacyIndex: number = effect.indexOf("sendLegacyBrowserState(");
    const fetchIndex: number = effect.indexOf("fetchWelcomeChecklist()");

    expect(legacyIndex).toBeGreaterThanOrEqual(0);
    expect(fetchIndex).toBeGreaterThan(legacyIndex);
    // The answer to the old state is the card: no second read after it.
    expect(effect).toMatch(
      /fromLegacy \|\| \(await fetchWelcomeChecklist\(\)\)/,
    );
  });

  test("a response for a project that was left is dropped", () => {
    const effect: string = useEffectContaining(
      GETTING_STARTED_SOURCE,
      "fetchWelcomeChecklist()",
    );

    expect(effect).toMatch(/isCurrent = false/);
    expect(effect).toMatch(/if \(isCurrent\)/);
  });
});

describe("the Active Incidents list Home's number opens", () => {
  test("is the Incidents product's own list, not a page of Home's", () => {
    expect(STRIP_SOURCE).toContain("pageMap: PageMap.UNRESOLVED_INCIDENTS,");
    expect(
      fs.existsSync(
        path.join(DASHBOARD_SRC, "Pages", "Home", "ActiveIncidents.tsx"),
      ),
    ).toBe(false);
  });

  test("the incidents table waits for the unresolved states its query is scoped by", () => {
    /*
     * The states are not dead weight - the table's query is scoped by
     * them, so the table must not be drawn before they are read.
     */
    const waitIndex: number = ACTIVE_INCIDENTS_SOURCE.indexOf(
      "if (!unresolvedStateIds)",
    );
    const tableIndex: number =
      ACTIVE_INCIDENTS_SOURCE.indexOf("<IncidentsTable");

    expect(waitIndex).toBeGreaterThanOrEqual(0);
    expect(tableIndex).toBeGreaterThan(waitIndex);
    expect(
      ACTIVE_INCIDENTS_SOURCE.slice(tableIndex).replace(/\s+/g, " "),
    ).toContain(
      "currentIncidentStateId: new Includes( unresolvedStateIds.map(",
    );
  });

  test("the list still surfaces its loading and error states", () => {
    const code: string = ACTIVE_INCIDENTS_SOURCE.replace(/\s+/g, " ");

    expect(code).toContain("if (error) { return <ErrorMessage");
    expect(code).toContain("if (!unresolvedStateIds) { return <PageSkeleton");
  });
});
