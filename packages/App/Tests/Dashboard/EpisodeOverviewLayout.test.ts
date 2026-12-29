import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The incident episode and alert episode overviews were a single column: a
 * two-column details card, a legacy stepper, two fixed-width info cards and
 * a feed, with a full-page loader that unmounted everything on every change.
 * They now follow the incident page: a header built on EventStatusPanel, one
 * stat bar, and a two-thirds / one-third grid with the member list first.
 *
 * App's node test environment cannot render React, so the layout contract is
 * pinned here as comment-stripped, whitespace-squashed source. Behaviour is
 * covered by the RTL suites in Common/Tests/App/Dashboard
 * (IncidentEpisodeViewFields, AlertEpisodeViewFields, EpisodeMembersCard,
 * EpisodeChangeState).
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

function readSquashed(relativePath: string): string {
  return fs
    .readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/^\s*\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

function indexOfOrFail(source: string, fragment: string): number {
  const index: number = source.indexOf(fragment);

  if (index < 0) {
    throw new Error(`Expected source to contain: ${fragment}`);
  }

  return index;
}

function countOccurrences(source: string, fragment: string): number {
  return source.split(fragment).length - 1;
}

/*
 * Squashed source with the spaces prettier puts inside a call's parentheses,
 * and a call's trailing comma, taken out: "f( a, b, )" reads "f(a, b)"
 * however wide the line was that prettier wrapped.
 */
function tight(text: string): string {
  return text
    .replace(/,\s*\)/g, ")")
    .replace(/\(\s+/g, "(")
    .replace(/\s+\)/g, ")");
}

interface EpisodePage {
  name: string;
  pagePath: string;
  changeStatePath: string;
  feedPath: string;
  memberModel: string;
  // The episode's own key, as the feed and timelines take it.
  episodeIdField: string;
  // What says which members the episode holds, and its model.
  membership: string;
  membershipModel: string;
  memberSortField: string;
  // The rule its first member is picked by (EpisodeFirstMember).
  firstMember: string;
  countLabel: string;
  countField: string;
  cardTitle: string;
  feedElement: string;
  // What follows refreshToken on the feed element, up to its closing "/>".
  feedElementRest: string;
  viewAllPage: string;
  memberViewPage: string;
  memberSelect: string;
  memberRow: string;
  startedAt: string;
  // The episode's own model, which the What happened card edits.
  episodeModel: string;
  // The first tile of the stat bar.
  startLabel: string;
  // The owners the header names, and where its Add owners goes.
  ownerUserModel: string;
  ownerTeamModel: string;
  ownersPage: string;
  // The list its states are of, which its tiles read their names by.
  stateList: string;
}

const EPISODE_PAGES: Array<EpisodePage> = [
  {
    name: "Incident episode",
    pagePath: "Pages/Incidents/EpisodeView/Index.tsx",
    changeStatePath: "Components/IncidentEpisode/ChangeState.tsx",
    feedPath: "Components/IncidentEpisode/IncidentEpisodeFeed.tsx",
    memberModel: "Incident",
    episodeIdField: "incidentEpisodeId",
    membership: "INCIDENT_EPISODE_MEMBERSHIP",
    membershipModel: "IncidentEpisodeMember",
    memberSortField: "declaredAt",
    firstMember: "INCIDENT_EPISODE_FIRST_MEMBER",
    countLabel: "Incidents",
    countField: "incidentCount",
    cardTitle: "Incidents in this episode",
    feedElement: "<IncidentEpisodeFeedElement",
    /*
     * The incident episode feed also takes the public note notify default,
     * and where the episode stands, for Execute On-Call Policy (#7839).
     */
    feedElementRest:
      "notifyStatusPageSubscribersByDefault={ notifyStatusPageSubscribersByDefault } isPrivate={!PrivateRecordPublicNotes.takesPublicNotes(episode)} standing={timing.standing} />",
    viewAllPage: "PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS",
    memberViewPage: "PageMap.INCIDENT_VIEW",
    memberSelect: "INCIDENT_EPISODE_MEMBER_SELECT",
    memberRow: "getIncidentEpisodeMemberRow",
    startedAt:
      "startedAt: episode?.declaredAt || episode?.createdAt || undefined",
    episodeModel: "IncidentEpisode",
    startLabel: "Declared",
    ownerUserModel: "IncidentEpisodeOwnerUser",
    ownerTeamModel: "IncidentEpisodeOwnerTeam",
    ownersPage: "PageMap.INCIDENT_EPISODE_VIEW_OWNERS",
    stateList: "StateListType.IncidentState",
  },
  {
    name: "Alert episode",
    pagePath: "Pages/Alerts/EpisodeView/Index.tsx",
    changeStatePath: "Components/AlertEpisode/ChangeState.tsx",
    feedPath: "Components/AlertEpisode/AlertEpisodeFeed.tsx",
    memberModel: "Alert",
    episodeIdField: "alertEpisodeId",
    membership: "ALERT_EPISODE_MEMBERSHIP",
    membershipModel: "AlertEpisodeMember",
    memberSortField: "createdAt",
    firstMember: "ALERT_EPISODE_FIRST_MEMBER",
    countLabel: "Alerts",
    countField: "alertCount",
    cardTitle: "Alerts in this episode",
    feedElement: "<AlertEpisodeFeedElement",
    // Execute On-Call Policy follows where the episode stands (#7839).
    feedElementRest: "standing={timing.standing} />",
    viewAllPage: "PageMap.ALERT_EPISODE_VIEW_ALERTS",
    memberViewPage: "PageMap.ALERT_VIEW",
    memberSelect: "ALERT_EPISODE_MEMBER_SELECT",
    memberRow: "getAlertEpisodeMemberRow",
    startedAt: "startedAt: episode?.createdAt || undefined",
    episodeModel: "AlertEpisode",
    startLabel: "Created",
    ownerUserModel: "AlertEpisodeOwnerUser",
    ownerTeamModel: "AlertEpisodeOwnerTeam",
    ownersPage: "PageMap.ALERT_EPISODE_VIEW_OWNERS",
    stateList: "StateListType.AlertState",
  },
];

describe("episode overview layout", () => {
  test.each(EPISODE_PAGES)(
    "$name shows a skeleton on first load and never unmounts on refresh",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      expect(source).toContain(
        "const [loadedModelId, setLoadedModelId] = useState<string | null>(null);",
      );
      /*
       * Decided at render time against the id in the URL, so moving to
       * another episode on the same route (the page is not remounted) shows
       * the skeleton on its very first render instead of mounting every card
       * with the new id over the previous episode's numbers.
       */
      expect(source).toContain(
        'if (loadedModelId !== modelIdString) { return ( <EventOverviewSkeleton statCount={4} loadingText="Loading episode" /> ); }',
      );
      expect(source).not.toContain("isFirstLoad");
      // The old full-page loader unmounted every card on each state change.
      expect(source).not.toContain("PageLoader");
      expect(source).not.toContain("setIsLoading(true)");
      // Only a retry of a failed first load goes back to the skeleton.
      expect(countOccurrences(source, "setLoadedModelId(null)")).toBe(1);
      expect(source).toContain("setLoadedModelId(requestedModelId);");

      // A reload fired by a card of the previous episode is dropped.
      const guard: number = indexOfOrFail(
        source,
        "if (requestedModelId !== currentModelIdRef.current) { return; }",
      );

      expect(guard).toBeLessThan(
        indexOfOrFail(
          source,
          "const requestId: number = requestIdRef.current + 1;",
        ),
      );
      expect(source).toContain(
        "useEffect(() => { currentModelIdRef.current = modelIdString; hasLoadedRef.current = false;",
      );

      // A refresh that fails keeps the page and reports inline.
      expect(source).toContain("if (hasLoadedRef.current) { setRefreshError(");
      // Stale responses (a newer request, or another episode) are dropped.
      expect(source).toContain(
        "if (requestId !== requestIdRef.current) { return; }",
      );
      // A failed first load offers a retry.
      expect(source).toContain("<ErrorMessage message={error} onRefreshClick=");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name loads its timing data in parallel",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      expect(source).toContain("await Promise.all([");
      expect(source).toContain(`${page.countField}: true`);
      expect(source).toContain("resolvedAt: true");
      expect(source).toContain(page.startedAt);
      // Never measured from "now" or the first timeline entry any more.
      expect(source).not.toContain("|| new Date()");
      expect(source).not.toContain("episodeStateTimeline[0]?.startsAt");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name renders the header, then one four-cell stat bar, then the grid",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      const header: number = indexOfOrFail(source, "<ChangeEpisodeState");
      const statBar: number = indexOfOrFail(
        source,
        '<EventStatBar columns={4} ariaLabel="Episode timing">',
      );
      const grid: number = indexOfOrFail(
        source,
        '<div className="grid grid-cols-1 items-start gap-6 xl:grid-cols-3">',
      );

      expect(header).toBeLessThan(statBar);
      expect(statBar).toBeLessThan(grid);

      expect(countOccurrences(source, '<EventStatTile variant="segment"')).toBe(
        4,
      );
      /*
       * "<state's name> in", translated whole, the name read by its list
       * (Common/Utils/DefaultRecordNames): the default "Resolved" in the
       * reader's words, a state the project named "Open" as written (#8064).
       */
      expect(source).toContain(
        `label={translator.translateTemplate("{{stateName}} in", { stateName: recordNameInSentence( ${page.stateList}, timing.acknowledgedStateName, ), })}`,
      );
      expect(source).toContain(
        `label={translator.translateTemplate("{{stateName}} in", { stateName: recordNameInSentence( ${page.stateList}, timing.resolvedStateName, ), })}`,
      );
      expect(source).not.toContain("translatableTerm(timing.");
      expect(source).toContain(`label="${page.countLabel}"`);

      /*
       * The bar opens on when the episode started and who opened it; how
       * long it has lasted is the header's alone, beside its state.
       */
      const startTile: string = tight(
        source.slice(
          indexOfOrFail(source, "<EventStatTile"),
          indexOfOrFail(
            source,
            'label={translator.translateTemplate("{{stateName}} in", { stateName: recordNameInSentence(',
          ),
        ),
      );

      expect(startTile).toContain(`label="${page.startLabel}"`);
      expect(startTile).toContain("icon={IconProp.Calendar}");
      // The time, then its zone, smaller (EventStartTileValue).
      expect(startTile).toContain(
        "timing.durationStartsAt ? (<EventStartTileValue startedAt={timing.durationStartsAt} />) : undefined",
      );
      expect(startTile).toContain(
        "description={getEventStartedByText({ user: episode?.createdByUser, isCreatedAutomatically: episode?.isManuallyCreated === false, }, translator)}",
      );
      expect(source).not.toContain('label="Duration"');
      expect(source).not.toContain("<LiveDuration");

      // The legacy fixed-width row is gone.
      expect(source).not.toContain("InfoCard");
      expect(source).not.toContain("w-1/2");
      expect(source).not.toContain("space-x-5");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name puts members, telemetry and feed on the left and details on the right",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      const leftColumn: number = indexOfOrFail(
        source,
        '<div className="min-w-0 xl:col-span-2">',
      );
      const whatHappened: number = indexOfOrFail(
        source,
        `<EventWhatHappenedCard<${page.episodeModel}>`,
      );
      const members: number = indexOfOrFail(
        source,
        `<EpisodeMembersCard<${page.memberModel}, ${page.membershipModel}>`,
      );
      const telemetry: number = indexOfOrFail(
        source,
        "<TelemetrySnapshotPanel",
      );
      const feed: number = indexOfOrFail(source, page.feedElement);
      const rightColumn: number = indexOfOrFail(
        source,
        '<div className="min-w-0 xl:col-span-1">',
      );
      const details: number = indexOfOrFail(source, "<CardModelDetail<");

      // What happened leads, before the members it groups.
      expect(leftColumn).toBeLessThan(whatHappened);
      expect(whatHappened).toBeLessThan(members);
      expect(members).toBeLessThan(telemetry);
      expect(telemetry).toBeLessThan(feed);
      expect(feed).toBeLessThan(rightColumn);
      expect(rightColumn).toBeLessThan(details);
    },
  );

  test.each(EPISODE_PAGES)(
    "$name wires the member card to the right model, fields and routes",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      expect(source).toContain(`modelType={${page.memberModel}}`);
      expect(source).toContain(`membership={${page.membership}}`);
      expect(source).toContain(`sortField="${page.memberSortField}"`);
      expect(source).toContain(`select={${page.memberSelect}}`);
      expect(source).toContain(`toRow={${page.memberRow}}`);
      expect(source).toContain(`title="${page.cardTitle}"`);
      expect(source).toContain(`RouteMap[${page.viewAllPage}] as Route`);
      expect(source).toContain(`RouteMap[${page.memberViewPage}] as Route`);
      expect(source).toContain("refreshToken={contentRefreshToken}");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name reads its members by the episode's membership, never by their episode column",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      /*
       * A member's own incidentEpisodeId / alertEpisodeId names only the
       * latest episode it is in, so a list by it misses every member that
       * joined a later episode too. Neither the card nor the telemetry
       * snapshot's first member may read it.
       */
      expect(source).not.toContain(
        `modelType: ${page.memberModel}, query: { ${page.episodeIdField}`,
      );
      expect(source).not.toContain(`episodeIdField="${page.episodeIdField}"`);

      /*
       * The telemetry's first member, by the rule the episode's Root Cause
       * page picks it by too (issue #6320): its earliest started member, by
       * the membership.
       */
      expect(source).toContain(
        `fetchFirstEpisodeMember<${page.memberModel}, ${page.membershipModel}>({ episodeId: modelId, kind: ${page.firstMember},`,
      );
      expect(source).not.toContain("fetchEpisodeMembers<");

      const firstMember: string = readSquashed(
        "Components/EpisodeView/EpisodeFirstMember.ts",
      );

      expect(firstMember).toContain(
        `${page.firstMember}: EpisodeFirstMemberKind< ${page.memberModel}, ${page.membershipModel} > = { membership: ${page.membership}, modelType: ${page.memberModel}, startedAtField: "${page.memberSortField}", };`,
      );
      expect(firstMember).toContain(
        "await fetchEpisodeMembers< TMember, TMembership >({ episodeId: data.episodeId, membership: data.kind.membership, modelType: data.kind.modelType, select: data.select, sortField: data.kind.startedAtField, sortOrder: SortOrder.Ascending, limit: 1, });",
      );
      expect(firstMember).not.toContain("ModelAPI");

      const card: string = readSquashed(
        "Components/EpisodeView/EpisodeMembersCard.tsx",
      );

      expect(card).toContain(
        "await fetchEpisodeMembers< TMember, TMembership >({ episodeId: props.episodeId, membership: props.membership,",
      );
      expect(card).not.toContain("ModelAPI");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name refreshes children in place after changes",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      expect(source).toContain("refreshToken={headerRefreshToken}");
      expect(source).toContain("refresher={detailsRefresher}");
      expect(source).toContain(
        `${page.feedElement} ${page.episodeIdField}={modelId} refreshToken={contentRefreshToken} ${page.feedElementRest}`,
      );
      expect(source).toContain("onSaveSuccess={() => {");
      expect(source).toContain("onActionComplete={async () => {");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name details card is compact, single column and ends with the episode ID",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      expect(source).toContain("showDetailsInNumberOfColumns: 1,");
      expect(source).toContain("style: DetailStyle.Compact,");

      const fieldsStart: number = indexOfOrFail(source, "fields: [ { field: {");
      const detailFields: string = source.slice(fieldsStart);
      const titles: Array<string> = Array.from(
        detailFields.matchAll(/title: "([^"]+)", fieldType: FieldType\./g),
      ).map((match: RegExpMatchArray) => {
        return match[1]!;
      });

      expect(titles).toEqual([
        "Episode Number",
        "Current State",
        "Episode Severity",
        page.countLabel === "Incidents" ? "Incident Count" : "Alert Count",
        "Grouping Rule",
        "On-Call Policies",
        "Created At",
        "Labels",
        "Episode ID",
      ]);

      // The title is the header's job now; the edit form still has it.
      expect(detailFields).not.toContain('title: "Episode Title", fieldType');
      expect(source).toContain(
        'field: { title: true, }, title: "Episode Title", fieldType: FormFieldSchemaType.Text,',
      );
      // One page: the labels fold under Advanced rather than walk a step.
      expect(source).toContain("getLabelsFormField<");
      expect(source).not.toContain('id: "labels"');
      // No more hand-rolled SVG chip for the number.
      expect(source).not.toContain("<svg");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name layout hands its side menu the id from the route on every render",
    (page: EpisodePage) => {
      const layout: string = readSquashed(
        page.pagePath.replace("Index.tsx", "Layout.tsx"),
      );
      const sideMenu: string = readSquashed(
        page.pagePath.replace("Index.tsx", "SideMenu.tsx"),
      );

      expect(layout).toContain("const { id } = useParams();");
      expect(layout).toContain(
        'const modelId: ObjectID = new ObjectID(id || "");',
      );
      expect(layout).toContain("sideMenu={<SideMenu modelId={modelId} />}");

      for (const hook of ["useState", "useEffect", "useMemo", "useRef"]) {
        expect(sideMenu).not.toContain(hook);
      }

      expect(
        countOccurrences(sideMenu, "{ modelId: props.modelId }"),
      ).toBeGreaterThan(3);
    },
  );

  test.each(EPISODE_PAGES)(
    "$name leads with what happened, read with the episode's own row",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      // The page's one read of the episode carries what the card shows.
      const read: string = source.slice(
        indexOfOrFail(source, `modelType: ${page.episodeModel}, id: modelId,`),
      );

      for (const column of [
        "description: true,",
        "rootCause: true,",
        "createdByUser: { name: true, email: true, },",
        // Whether a grouping rule opened it, for Automatically.
        "isManuallyCreated: true,",
      ]) {
        expect(read.slice(0, 700)).toContain(column);
      }

      const card: string = source.slice(
        indexOfOrFail(source, `<EventWhatHappenedCard<${page.episodeModel}>`),
      );
      const cardProps: string = card.slice(0, card.indexOf("/>"));

      expect(cardProps).toContain(`modelType={${page.episodeModel}}`);
      expect(cardProps).toContain("description={episode?.description}");
      expect(cardProps).toContain("rootCause={episode?.rootCause}");
      // A save reloads in place and refreshes the feed: no skeleton.
      expect(cardProps).toContain("refreshInPlace();");
      expect(cardProps).toContain("setContentRefreshToken(");
      /*
       * A status page that shows an incident episode shows its description,
       * so its edit dialog says so; an alert episode's is seen nowhere.
       */
      if (page.episodeModel === "IncidentEpisode") {
        expect(cardProps).toContain('statusPageRecord="episode"');
      } else {
        expect(cardProps).not.toContain("statusPageRecord");
      }
    },
  );

  test.each(EPISODE_PAGES)(
    "$name names its owners first in the header, offering Add owners while open",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);

      expect(source).toContain(
        `const owners: EventOwnersState = useEventOwners({ ownerUserModelType: ${page.ownerUserModel}, ownerTeamModelType: ${page.ownerTeamModel}, resourceIdField: "${page.episodeIdField}", resourceId: modelId, });`,
      );

      const ownersFact: string = source.slice(
        indexOfOrFail(source, "getOwnersFact({ owners: owners.owners,"),
      );

      expect(ownersFact.slice(0, 300)).toContain(
        `RouteMap[${page.ownersPage}] as Route`,
      );
      /*
       * While it is open, to a reader who may add an owner - right there:
       * the owners read again, and the episode's feed when one was added.
       */
      expect(ownersFact.slice(0, 700)).toContain(
        "addOwners: !timing.isResolved && owners.canAddOwners ? { target: owners.target, onOwnersChanged: async (change: OwnersChange): Promise<void> => { if (change.wasAdded) { setContentRefreshToken((token: number): number => { return token + 1; }); } await owners.refresh(); }, } : undefined,",
      );
      expect(source).toContain(
        "<ChangeEpisodeState episodeId={modelId} peopleFacts={peopleFacts}",
      );
    },
  );

  test("only the incident episode names a commander, from its roles card", () => {
    const incident: string = readSquashed(EPISODE_PAGES[0]!.pagePath);
    const alert: string = readSquashed(EPISODE_PAGES[1]!.pagePath);

    /*
     * Assign gives the role right there, to a reader who may give one: the
     * episode's role row, the person named at once, the roles card and the
     * episode's feed read again.
     */
    expect(incident).toContain(
      "const mayAssignRoles: boolean = roleGates.mayAssign; const commanderFact: EventStatusFact | null = getCommanderFact({ holding: primaryRole, onAssign: timing.isResolved || !primaryRole || !mayAssignRoles ? undefined : async (person: PeoplePickerOption): Promise<void> => { const episodeId: string = modelIdString; await assignIncidentEpisodeRole({ incidentEpisodeId: new ObjectID(episodeId), userId: new ObjectID(person.id), roleId: new ObjectID(primaryRole.role.id), });",
    );
    expect(incident).toContain("withRoleGiven({");
    expect(incident).toContain(
      "setRolesRefreshToken((token: number): number => { return token + 1; });",
    );
    /*
     * The commander's name hands the role on (#10195) while the episode is
     * open, to a reader who may change the role row's person: one update
     * of the episode's row, which its incidents follow on the server.
     */
    expect(incident).toContain(
      "const mayReassignRoles: boolean = roleGates.mayReassign;",
    );
    /*
     * Assign and the name ask the roles card's own gates (#10272): the
     * role row's create and its person's update, with what the reader
     * holds on a private episode's role row and what the server says they
     * may do on this episode (useEpisodeRoleGates). The page no longer
     * builds role gates of its own: built there, they let the header offer
     * the commander's hand-over where the roles card below it locked
     * Reassign.
     */
    const roleGates: string = readSquashed("Utils/EventRoleGates.ts");

    expect(incident).toContain(
      "const roleGates: EventRoleGates = useEpisodeRoleGates();",
    );
    expect(roleGates).toContain(
      "const EPISODE_ROLE_ROW: IncidentEpisodeRoleMember = new IncidentEpisodeRoleMember();",
    );
    expect(tight(roleGates)).toContain(
      "export const useEpisodeRoleGates: () => EventRoleGates = (): EventRoleGates => { const options: PermissionGateOptions | undefined = usePrivateRecordGateOptions(EPISODE_ROLE_ROW); return { mayAssign: PermissionGate.check(EPISODE_ROLE_ROW, ModelAction.Create, options).isAllowed, mayReassign: getEpisodeRoleReassignGate(options).isAllowed, }; };",
    );
    expect(incident).not.toContain("getEpisodeRoleReassignGate(");
    expect(incident).not.toContain("new IncidentEpisodeRoleMember()");
    expect(incident).not.toContain("privateRecordGate(");
    expect(incident).toContain(
      "onReassign: timing.isResolved || !primaryRole || !mayReassignRoles ? undefined : async ( member: EventRoleMember, person: PeoplePickerOption, ): Promise<void> => { const episodeId: string = modelIdString; await reassignIncidentEpisodeRole({ memberId: new ObjectID(member.memberId!), userId: new ObjectID(person.id), });",
    );
    expect(incident).toContain("withRoleReassigned({");
    expect(incident).toContain(
      'headerLayout="stacked" onRolesLoaded={onRolesLoaded} refreshToken={rolesRefreshToken}',
    );
    // Nothing takes the reader to the roles card any more.
    expect(incident).not.toContain("useRoleAssignRequest");
    expect(incident).not.toContain("EVENT_ROLES_CARD_ID");
    expect(incident).not.toContain("assignRequest");
    // The commander first, then the owners.
    expect(
      indexOfOrFail(incident, "peopleFacts.push(commanderFact);"),
    ).toBeLessThan(indexOfOrFail(incident, "peopleFacts.push(ownersFact);"));

    expect(alert).not.toContain("getCommanderFact");
    expect(alert).not.toContain("onRolesLoaded");
    expect(alert).not.toContain("useRoleAssignRequest");
  });

  test("only the incident episode page has episode roles", () => {
    const incident: string = readSquashed(EPISODE_PAGES[0]!.pagePath);
    const alert: string = readSquashed(EPISODE_PAGES[1]!.pagePath);

    const details: number = indexOfOrFail(incident, "<CardModelDetail<");
    const roles: number = indexOfOrFail(
      incident,
      "<IncidentEpisodeMemberRoleAssignment",
    );

    expect(details).toBeLessThan(roles);
    expect(alert).not.toContain("MemberRoleAssignment");
  });
});

describe("episode header", () => {
  test.each(EPISODE_PAGES)(
    "$name header loads its own data without a page loader flash",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.changeStatePath);

      expect(source).toContain("refreshToken?: number | undefined;");
      expect(source).toContain(
        'return <EpisodeHeaderSkeleton loadingText="Loading episode" />;',
      );
      expect(source).toContain(
        "return <EpisodeHeaderError message={error} onRetry={retryLoad} />;",
      );
      expect(source).toContain("await Promise.all([");
      expect(source).toContain("episodeNumberWithPrefix: true");
      expect(source).toContain("isPrivate: true");
      expect(source).toContain("resolvedAt: true");
      expect(source).toContain("limit: LIMIT_PER_PROJECT");
      expect(source).not.toContain("PageLoader");
    },
  );

  test.each(EPISODE_PAGES)(
    "$name header passes identifier, title, severity, privacy, duration and facts",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.changeStatePath);

      expect(source).toContain(
        'episode?.episodeNumberWithPrefix || (episode?.episodeNumber ? "#" + episode.episodeNumber : undefined)',
      );
      expect(source).toContain(
        'title={episode?.title || translator.translateText("Untitled episode")}',
      );
      expect(source).toContain("isPrivate={episode?.isPrivate === true}");
      expect(source).toContain(
        "durationStartsAt={timing.durationStartsAt} durationEndsAt={timing.durationEndsAt}",
      );
      /*
       * The pill runs to the CURRENT resolution; the stat bar's "Resolved in"
       * counts to the FIRST. Sharing that label made a reopened episode
       * contradict itself.
       */
      expect(source).toContain(
        'durationPrefix={ timing.durationStartsAt ? timing.isResolved ? translationKey("Lasted") : translationKey("Ongoing for") : undefined }',
      );
      expect(source).not.toContain("${timing.resolvedStateName} in");
      expect(source).toContain(page.startedAt);
      // Who runs it first, then how the episode was formed.
      expect(source).toContain(
        "facts={[ ...(props.peopleFacts || []), ...getEpisodeHeaderFacts( {",
      );
      expect(source).toContain(
        "peopleFacts?: Array<EventStatusFact> | undefined;",
      );
      // Who opened it is the stat bar's Declared / Created tile now.
      expect(source).not.toContain("createdByName");
      expect(source).not.toContain("getEpisodeCreatorName");
      expect(source).toContain(
        `memberNoun: "${page.memberModel.toLowerCase()}"`,
      );
      // The next state, Resolve and the rest by the rule every header shares.
      expect(source).toContain(
        `getEventHeaderStateActions({ kind: EventStateKind.${page.memberModel}Episode,`,
      );
    },
  );
});

describe("episode feeds", () => {
  test.each(EPISODE_PAGES)(
    "$name feed reloads on refreshToken and uses the Actions menu",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.feedPath);

      expect(source).toContain("refreshToken?: number | undefined;");
      expect(source).toContain("refreshToken: props.refreshToken,");
      // The shared Actions menu, named in the reader's language.
      expect(source).toContain("<FeedActionsMenu");
      expect(source).not.toContain("<span>Actions</span>");
      expect(source).toContain('text="Execute On-Call Policy"');
      /*
       * "Add Private Note" (and, on incident episodes, "Add Public Note")
       * come from useFeedNoteActions, which opens the episode's Notes page
       * composer in a dialog.
       */
      expect(source).toContain("...noteActions.menuItems,");
      expect(source).toContain("{noteActions.dialog}");
      /*
       * The flat card buttons are gone, and so is the icon-only Refresh:
       * Refresh, the sort order and the filter are in the feed's ⋯ menu.
       */
      expect(source).not.toContain('title: "Execute On-Call Policy"');
      expect(source).not.toContain('title: "Add Private Note"');
      expect(source).not.toContain('title: "Refresh"');
      expect(source).toContain("<FeedCard");
      expect(source).toContain("onRefresh={feed.refresh}");
      /*
       * The shared feed body: a skeleton while it loads, an error with Try
       * again, the timeline after.
       */
      expect(source).toContain("<FeedContent feed={feed}");
      // Kinds (icon, colour, folding) come from the exhaustive per-event-type table.
      expect(source).not.toContain("let icon: IconProp = IconProp.Circle;");
    },
  );

  test("the incident episode feed can add a public note", () => {
    const source: string = readSquashed(EPISODE_PAGES[0]!.feedPath);

    /*
     * "Notify status page subscribers" starts from the episode's own setting
     * instead of always ticked: the dialog's kind is built from it.
     * IncidentEpisodeNoteNotifyDefaultWiring covers the rest.
     */
    expect(source).toContain(
      "publicNoteKind: getIncidentEpisodePublicNoteKind({ incidentEpisodeId: props.incidentEpisodeId, isNotifyingByDefault: notifySubscribersByDefault, isPrivate: props.isPrivate, }),",
    );
    expect(source).toContain(
      "privateNoteKind: getIncidentEpisodePrivateNoteKind({ incidentEpisodeId: props.incidentEpisodeId, }),",
    );
    expect(source).not.toContain(
      "<ModelFormModal modalWidth={ModalWidth.Large}",
    );
  });

  test("alert episodes have no public notes, so their feed offers none", () => {
    const source: string = readSquashed(EPISODE_PAGES[1]!.feedPath);

    expect(source).not.toContain("Add Public Note");
    expect(source).not.toContain("publicNoteKind");
    expect(source).toContain(
      "privateNoteKind: getAlertEpisodePrivateNoteKind({ alertEpisodeId: props.alertEpisodeId, }),",
    );
  });
});

describe("episode overview right column fits its width", () => {
  /*
   * The right column is about 300px wide. The details card's side-by-side
   * header squeezed its title beside "Edit Incident Episode" into a column
   * one word wide.
   */
  test.each(EPISODE_PAGES)(
    "$name details card stacks its header and says Edit",
    (page: EpisodePage) => {
      const source: string = readSquashed(page.pagePath);
      const rightColumn: string = source.slice(
        indexOfOrFail(source, '<div className="min-w-0 xl:col-span-1">'),
      );

      expect(rightColumn).toContain(
        'cardProps={{ title: "Episode Details", description: "Key facts about this episode.", headerLayout: "stacked", }} isEditable={true} editButtonText="Edit"',
      );
      expect(source).not.toContain("Here are more details for this episode.");
    },
  );

  test("the incident episode roles card stacks its header", () => {
    const incident: string = readSquashed(EPISODE_PAGES[0]!.pagePath);

    expect(incident).toContain(
      '<IncidentEpisodeMemberRoleAssignment incidentEpisodeId={modelId} headerLayout="stacked"',
    );
  });
});
