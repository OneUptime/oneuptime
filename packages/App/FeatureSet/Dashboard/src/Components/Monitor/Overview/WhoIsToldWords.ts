import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { formatNameList } from "../../AiAccess/AiAccessModes";
import { CHANNEL_NAMES } from "../../OnCallTestPage/OnCallTestPageWords";
import { EPISODE_RULES_TAB_QUERY } from "../../Rules/EpisodeRulesTabQuery";
import Route from "Common/Types/API/Route";
import Dictionary from "Common/Types/Dictionary";
import {
  WhoIsToldBreak,
  WhoIsToldBreakKind,
  WhoIsToldCriteria,
  WhoIsToldDeclaration,
  WhoIsToldDependency,
  WhoIsToldEscalationLevel,
  WhoIsToldEvent,
  WhoIsToldFix,
  WhoIsToldGroupingRule,
  WhoIsToldHeadline,
  WhoIsToldMaintenanceWindow,
  WhoIsToldMonitorGroup,
  WhoIsToldOwnerAddedBy,
  WhoIsToldOwnerMatch,
  WhoIsToldOwnerNotReached,
  WhoIsToldOwnerProblem,
  WhoIsToldOwners,
  WhoIsToldOwnersSource,
  WhoIsToldPagingState,
  WhoIsToldPerson,
  WhoIsToldPersonProblem,
  WhoIsToldPolicy,
  WhoIsToldRepeatPolicy,
  WhoIsToldResult,
  WhoIsToldRule,
  WhoIsToldServerChannel,
  WhoIsToldStatusPage,
  WhoIsToldWorkflow,
  WhoIsToldWorkflowTrigger,
  WhoIsToldWorkspaceRule,
  getReachablePeople,
  getWhoIsToldEpisodePolicies,
  getWhoIsToldHeadline,
  getWhoIsToldOwnersNotReached,
  getWhoIsToldPagingState,
  isWhoIsToldLeftToEpisode,
} from "Common/Types/Monitor/WhoIsTold";
import WorkspaceType, {
  getWorkspaceTypeDisplayName,
} from "Common/Types/Workspace/WorkspaceType";
import ObjectID from "Common/Types/ObjectID";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import { OnCallTestPageRecordKind } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import { joinSentences } from "Common/UI/Components/DeleteConfirmation/DeleteConsequences";
import {
  composedValue,
  formatList,
  PluralTemplate,
  TemplateValue,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { recordNameInSentence } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";

/*
 * "WHEN THIS GOES DOWN" IN THE READER'S WORDS (Types/Monitor/WhoIsTold).
 *
 * The server says what happens as data; every sentence the card shows is
 * one whole sentence looked up here, with the project's own names - a
 * status, a severity, a policy, a person - set into it. The server's
 * English sentence of a break is what other readers of the API (Setup
 * health, #6812) show; the card writes its own, in the reader's language.
 */

// The most people named in a sentence; more are counted.
export const WHO_IS_TOLD_MAX_NAMED_PEOPLE: number = 3;

/*
 * What happens first: the status it sets, and what it opens, its severity
 * in brackets - a new project's severities are named "Critical Incident"
 * and the rest, so "opens a {{severity}} incident" read "opens a Critical
 * Incident incident" on every monitor's page (#7368), as the Website down
 * summary had read before it took the brackets.
 */
export const OPENS_SENTENCES: Readonly<
  Record<"statusAndIncident" | "statusAndAlert" | "incident" | "alert", string>
> = {
  statusAndIncident: translationKey(
    "OneUptime marks it {{status}} and opens an incident ({{severity}}).",
  ),
  statusAndAlert: translationKey(
    "OneUptime marks it {{status}} and opens an alert ({{severity}}).",
  ),
  incident: translationKey("OneUptime opens an incident ({{severity}})."),
  alert: translationKey("OneUptime opens an alert ({{severity}})."),
};

/*
 * The chain's Opens row: what the criteria opens, its severity in brackets -
 * and the episode of it, when the reader is told no more of that.
 */
export const OPENS_CHAIN_LINES: Readonly<
  Record<"incident" | "alert" | "episode", string>
> = {
  incident: translationKey("An incident ({{severity}})"),
  alert: translationKey("An alert ({{severity}})"),
  episode: translationKey("An episode ({{severity}})"),
};

/*
 * An event's severity as a value of these sentences, by its kind's list
 * (Common/Utils/DefaultRecordNames): a severity a project starts with -
 * "Critical Incident", "High" - in the reader's words, one the project
 * named itself as written.
 */
export function getWhoIsToldSeverityValue(
  event: Pick<WhoIsToldEvent, "kind" | "severityName">,
): TemplateValue {
  return recordNameInSentence(
    event.kind === OnCallTestPageRecordKind.Alert
      ? StateListType.AlertSeverity
      : StateListType.IncidentSeverity,
    event.severityName,
  );
}

/*
 * The status a criteria sets, as a value of these sentences: "Offline" in
 * the reader's words, a status the project named itself as written.
 */
export function getWhoIsToldStatusValue(statusName: string): TemplateValue {
  return recordNameInSentence(StateListType.MonitorStatus, statusName);
}

// Who it emails as owners.
const OWNER_SENTENCES: Readonly<
  Record<WhoIsToldOwnersSource, { named: string; unnamed: string }>
> = {
  [WhoIsToldOwnersSource.Named]: {
    named: translationKey("It emails its owners ({{names}})."),
    unnamed: translationKey("It emails its owners."),
  },
  [WhoIsToldOwnersSource.OwnerRules]: {
    named: translationKey(
      "It emails the owners added by owner rules ({{names}}).",
    ),
    unnamed: translationKey("It emails the owners added by owner rules."),
  },
  [WhoIsToldOwnersSource.ProjectOwners]: {
    named: translationKey("It emails the Project Owners ({{names}})."),
    unnamed: translationKey("It emails the Project Owners."),
  },
  [WhoIsToldOwnersSource.MonitorOwners]: {
    named: translationKey("It emails the monitor's owners ({{names}})."),
    unnamed: translationKey("It emails the monitor's owners."),
  },
};

/*
 * OWNERS THE READER CAN'T SEE (#20117): the Created email also goes to
 * owners of a network device, host, cluster or service that the reader may
 * not read. They are said after the owners that are named: "It emails its
 * owners (Ben Ito and owners you can't see)." With nobody named, the
 * sentence that names nobody says it, and the chain's Emails row says these
 * words alone.
 */
export const HIDDEN_OWNERS: Readonly<{ alone: string; afterNames: string }> = {
  alone: translationKey("Owners you can't see"),
  afterNames: translationKey("owners you can't see"),
};

/*
 * AN OWNER THE PAGE REACHES FIRST (#8860). The owners' Created email leaves
 * out everyone the record's on-call page reached already (#7987), so an
 * owner a policy's first level pages at once is told once, by the page:
 * "It emails its owners (Ben Ito). Ana Lopez is paged, so isn't emailed as
 * an owner too." - or this sentence alone, when the page reaches every
 * owner (a new project's one person, its owner, on call). Who is so is the
 * server's (getWhoIsToldOwnersAsTold), matched by user id.
 */
export const PAGED_OWNERS_SENTENCES: Readonly<{
  owners: PluralTemplate;
  projectOwners: PluralTemplate;
}> = {
  owners: {
    one: "{{names}} is paged, so isn't emailed as an owner too.",
    other: "{{names}} are paged, so aren't emailed as owners too.",
  },
  // The Project Owners stand in for a record with no owners.
  projectOwners: {
    one: "{{names}} is paged, so isn't emailed as a Project Owner too.",
    other: "{{names}} are paged, so aren't emailed as Project Owners too.",
  },
};

const PAGES_PEOPLE_SENTENCE: string = translationKey(
  "It pages {{people}} through {{policies}}.",
);

const PAGES_MANY_SENTENCE: PluralTemplate = {
  one: "It pages {{count}} person through {{policies}}.",
  other: "It pages {{count}} people through {{policies}}.",
};

const PAGING_HIDDEN_SENTENCE: string = translationKey(
  "It pages the people on call through an on-call policy you can't see.",
);

const PAGING_UNREACHABLE_SENTENCE: string = translationKey(
  "Its on-call policies reach nobody who can be paged right now.",
);

const NOBODY_PAGED_SENTENCE: string = translationKey("Nobody is paged.");

/*
 * WHOM THE EPISODE OF WHAT OPENS PAGES (#12124). The episode a grouping
 * rule opens runs on-call policies of its own - the rule's, and those of
 * the episode on-call rules that match it - so an incident or an alert
 * that pages nobody itself may still page through it. Said after its own
 * paging, the grouping rule by name; one the reader can't see as such.
 * A rule that waits for more matching records opens the episode only once
 * that many are ongoing, and the card says so - and what an alert no longer
 * tells itself, when its rule notifies on the episode instead (#18921). An
 * episode that is private and not the reader's to see is said to be that, in
 * place of whom it pages (#20484).
 */
export const EPISODE_WORDS: Readonly<{
  pagesPeople: string;
  pagesMany: PluralTemplate;
  pagingHidden: string;
  pagingUnreachable: string;
  hidden: string;
  hiddenRule: string;
  noPolicyOfItsOwn: string;
  noPolicyOfItsOwnHidden: string;
  opensOnceAlerts: PluralTemplate;
  opensOnceIncidents: PluralTemplate;
  notifiesInstead: string;
  notifiesInsteadOnceOpen: string;
}> = {
  pagesPeople: translationKey(
    "It's grouped into an episode by {{rule}}, which pages {{people}} through {{policies}}.",
  ),
  pagesMany: {
    one: "It's grouped into an episode by {{rule}}, which pages {{count}} person through {{policies}}.",
    other:
      "It's grouped into an episode by {{rule}}, which pages {{count}} people through {{policies}}.",
  },
  pagingHidden: translationKey(
    "It's grouped into an episode by {{rule}}, which pages the people on call through an on-call policy you can't see.",
  ),
  pagingUnreachable: translationKey(
    "It's grouped into an episode by {{rule}}, whose on-call policies reach nobody who can be paged right now.",
  ),
  hidden: translationKey(
    "It's grouped into an episode by {{rule}}. The episode is private, so you can't see who it tells.",
  ),
  hiddenRule: translationKey("a grouping rule you can't see"),
  // The chain's On-call policy row of a record its episode pages, or may page, for.
  noPolicyOfItsOwn: translationKey("None of its own: its episode pages"),
  noPolicyOfItsOwnHidden: translationKey(
    "None of its own: its episode is private, so you can't see who it pages",
  ),
  opensOnceAlerts: {
    one: "The episode opens only once {{count}} matching alert is ongoing.",
    other: "The episode opens only once {{count}} matching alerts are ongoing.",
  },
  opensOnceIncidents: {
    one: "The episode opens only once {{count}} matching incident is ongoing.",
    other:
      "The episode opens only once {{count}} matching incidents are ongoing.",
  },
  notifiesInstead: translationKey(
    "The alert itself pages nobody, emails no owners and posts nothing in chat: its grouping rule notifies on the episode instead.",
  ),
  // Said after opensOnceAlerts.
  notifiesInsteadOnceOpen: translationKey(
    "From then on, alerts in it no longer page, email owners or post in chat themselves.",
  ),
};

const STATUS_ONLY_SENTENCE: string = translationKey(
  "OneUptime marks it {{status}}. It opens no incident or alert, so nobody is paged.",
);

const MORE_CRITERIA_SENTENCE: PluralTemplate = {
  one: "{{count}} more criteria opens an incident or alert.",
  other: "{{count}} more criteria open incidents or alerts.",
};

// A break, by kind, in the reader's words.
export const BREAK_SENTENCES: Readonly<{
  nothingHappens: string;
  nobodyPagedIncidents: string;
  nobodyPagedAlerts: string;
  nobodyPagedNoPolicy: string;
  onlyIncidentsHaveRules: string;
  episodePagesNobody: string;
  policyHasNoLevels: string;
  hiddenPolicyHasNoLevels: string;
  policyReachesNobody: string;
  hiddenPolicyReachesNobody: string;
  policyLaterLevelReachesNobody: string;
  hiddenPolicyLaterLevelReachesNobody: string;
  policyBrokenRepeatLoop: string;
  hiddenPolicyBrokenRepeatLoop: string;
  personProblems: Readonly<Record<WhoIsToldPersonProblem, string>>;
  channelOff: string;
  noBalance: string;
  serverCannotSend: Readonly<Record<WhoIsToldServerChannel, string>>;
}> = {
  nothingHappens: translationKey(
    "No criteria of this monitor changes its status or opens an incident or an alert, so nobody is told when it goes down.",
  ),
  nobodyPagedIncidents: translationKey(
    "Nobody is paged: no on-call rule matches incidents from this monitor.",
  ),
  nobodyPagedAlerts: translationKey(
    "Nobody is paged: no on-call rule matches alerts from this monitor.",
  ),
  /*
   * A project with no on-call policy yet: Set Up Paging opens the on-call
   * guided setup, which makes one, rather than rules with nothing to page
   * (#7369).
   */
  nobodyPagedNoPolicy: translationKey(
    "Nobody is paged: this project has no on-call policy yet.",
  ),
  onlyIncidentsHaveRules: translationKey(
    "Nobody is paged for this monitor's alerts: only incidents have on-call rules.",
  ),
  episodePagesNobody: translationKey(
    "Nobody is paged once this monitor's alerts are in an episode: their grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode.",
  ),
  policyHasNoLevels: translationKey(
    "On-call policy {{policy}} has no escalation rules, so it pages nobody.",
  ),
  hiddenPolicyHasNoLevels: translationKey(
    "An on-call policy has no escalation rules, so it pages nobody.",
  ),
  policyReachesNobody: translationKey(
    "On-call policy {{policy}} reaches nobody right now: nobody is on call in its first escalation rule.",
  ),
  hiddenPolicyReachesNobody: translationKey(
    "An on-call policy reaches nobody right now: nobody is on call in its first escalation rule.",
  ),
  policyLaterLevelReachesNobody: translationKey(
    "On-call policy {{policy}} reaches nobody right now in escalation level {{level}}: nobody is on call there.",
  ),
  hiddenPolicyLaterLevelReachesNobody: translationKey(
    "An on-call policy reaches nobody right now in escalation level {{level}}: nobody is on call there.",
  ),
  policyBrokenRepeatLoop: translationKey(
    "On-call policy {{policy}} has repeat turned on with 0 repeats, so it stops after one pass.",
  ),
  hiddenPolicyBrokenRepeatLoop: translationKey(
    "An on-call policy has repeat turned on with 0 repeats, so it stops after one pass.",
  ),
  personProblems: {
    [WhoIsToldPersonProblem.OptedOut]: translationKey(
      "{{name}} opted out of pages of this severity.",
    ),
    [WhoIsToldPersonProblem.NoRuleNoFallback]: translationKey(
      "{{name}} has no on-call rule for this severity, and this project doesn't fall back to verified methods.",
    ),
    [WhoIsToldPersonProblem.NoVerifiedMethod]: translationKey(
      "{{name}} has no verified notification method.",
    ),
    [WhoIsToldPersonProblem.ChannelsOff]: translationKey(
      "{{name}} is reached only by channels that are switched off.",
    ),
    // As On-Call Readiness counts such a number or address: reaching nobody (#13085, #13086).
    [WhoIsToldPersonProblem.PagesNotDelivered]: translationKey(
      "{{name}} is paged only where their last pages were not delivered.",
    ),
  },
  channelOff: translationKey(
    "{{channel}} is off in this project, so pages that use it are not sent.",
  ),
  noBalance: translationKey(
    "This project has no balance left for SMS and calls, so they are not sent.",
  ),
  serverCannotSend: {
    [WhoIsToldServerChannel.Email]: translationKey(
      "This server can't send email yet, so nobody is emailed.",
    ),
    [WhoIsToldServerChannel.SMS]: translationKey(
      "This server can't send SMS yet, so SMS pages are not sent.",
    ),
    [WhoIsToldServerChannel.Call]: translationKey(
      "This server can't make phone calls yet, so call pages are not sent.",
    ),
    [WhoIsToldServerChannel.Push]: translationKey(
      "Push notifications are turned off on this server, so push pages are not sent.",
    ),
  },
};

/*
 * Said after the channels of somebody no rule of theirs can page for the
 * severity: those channels are what the project's fallback picks of their
 * methods, not every one they verified (#7528). They have no rule for it, or
 * each goes through a channel that is switched off (#18293).
 */
export const FALLBACK_CHANNELS_NOTE: string = translationKey(
  "Picked by the fallback: no on-call rule of theirs can page them for this severity",
);

/*
 * A PRIVATE RECORD (#7213). A privacy rule - or the criteria - makes an
 * incident or alert private as it is created: it shows on no status page,
 * tells no subscriber, and only its owners, the Project Owners and the
 * Project Admins can see it. A reader who will not be able to see it is
 * told only that it opens, and that it is private.
 */
export const PRIVATE_WORDS: Readonly<{
  hiddenSentence: string;
  byCriteria: string;
  byRules: PluralTemplate;
  whoCanSee: string;
  offStatusPages: string;
}> = {
  // The card's first words, and the chain, for a record the reader can't see.
  hiddenSentence: translationKey(
    "It's private, so you can't see who it tells.",
  ),
  byCriteria: translationKey("The criteria makes it private."),
  byRules: {
    one: "Privacy rule {{rules}} makes it private.",
    other: "Privacy rules {{rules}} make it private.",
  },
  whoCanSee: translationKey(
    "Only its owners, Project Owners and Project Admins can see it.",
  ),
  // The status pages that show the monitor show no private incident.
  offStatusPages: translationKey("None: it's private"),
};

/*
 * THE INCIDENT AN ALERT BECOMES (#7216): the first alert incident rule that
 * matches the alert declares an incident from it - right away, or once the
 * alert has stayed open for the rule's wait - and that incident is told as
 * any incident is. One whole sentence for each: a rule the reader can't see
 * is said as such, never by an empty name.
 */
export const DECLARES_WORDS: Readonly<{
  now: string;
  nowHiddenRule: string;
  afterWait: PluralTemplate;
  afterWaitHiddenRule: PluralTemplate;
}> = {
  now: translationKey(
    "Alert incident rule {{rule}} declares an incident ({{severity}}) from it right away.",
  ),
  nowHiddenRule: translationKey(
    "An alert incident rule you can't see declares an incident ({{severity}}) from it right away.",
  ),
  afterWait: {
    one: "If it's still open after {{count}} minute, alert incident rule {{rule}} declares an incident ({{severity}}) from it.",
    other:
      "If it's still open after {{count}} minutes, alert incident rule {{rule}} declares an incident ({{severity}}) from it.",
  },
  afterWaitHiddenRule: {
    one: "If it's still open after {{count}} minute, an alert incident rule you can't see declares an incident ({{severity}}) from it.",
    other:
      "If it's still open after {{count}} minutes, an alert incident rule you can't see declares an incident ({{severity}}) from it.",
  },
};

/*
 * THE LABEL RULES THAT CHANGE WHO IS PAGED (#7212): label rules run before
 * on-call rules, so an on-call rule can match a label one of them adds. The
 * chain names them only when they change which on-call rules page.
 */
export const LABEL_RULES_NOTE: string = translationKey(
  "Their labels change which on-call rules page it.",
);

/*
 * THE OWNERS THAT MAKE AN ON-CALL RULE MATCH (#9407): an alert on-call
 * rule's Alert Owner condition matches on who owns the alert - whom its
 * criteria names, the network device's owners and whom its owner rules add
 * - so the chain says which owner made the rule match, as it names a label
 * rule whose label did. A rule the reader can't see is said as such.
 */
export const OWNER_MATCH_WORDS: Readonly<{
  sentence: string;
  hiddenRuleSentence: string;
}> = {
  sentence: translationKey("It's owned by {{owners}}, so {{rule}} matches."),
  hiddenRuleSentence: translationKey(
    "It's owned by {{owners}}, so a rule you can't see matches.",
  ),
};

// One owner match's sentence, the rule named as the event's rules name it.
export function getOwnerMatchSentence(data: {
  match: WhoIsToldOwnerMatch;
  rules: ReadonlyArray<WhoIsToldRule>;
  translator: Translator;
}): string {
  const ruleName: string =
    data.rules.find((rule: WhoIsToldRule): boolean => {
      return rule.id === data.match.ruleId;
    })?.name || "";
  const owners: TemplateValue = composedValue(
    (sentence: Translator): string => {
      return formatList(data.match.ownerNames, sentence);
    },
  );

  return ruleName
    ? data.translator.translateTemplate(
        OWNER_MATCH_WORDS.sentence,
        { owners: owners, rule: ruleName },
        { setsValuesApart: true },
      )
    : data.translator.translateTemplate(
        OWNER_MATCH_WORDS.hiddenRuleSentence,
        { owners: owners },
        { setsValuesApart: true },
      );
}

/*
 * A status page that shows the monitor through a monitor group (#7214): the
 * group is what to edit, so it is named. A group the reader can't see keeps
 * its place without its name.
 */
export const STATUS_PAGE_THROUGH_GROUPS: string = translationKey(
  "{{page}} (through {{groups}})",
);
export const HIDDEN_MONITOR_GROUP: string = translationKey(
  "a group you can't see",
);

/*
 * OWNERS NO CREATED EMAIL REACHES (#7572): why each is not emailed, and
 * where they are named - the criteria, the network device the monitor
 * watches, or an owner rule. A person who is not a member of the project
 * is never named, nor a team of another project; a team of the project is.
 */
export const OWNER_NOT_EMAILED_WORDS: Readonly<{
  problems: Readonly<Record<WhoIsToldOwnerProblem, string>>;
  addedBy: Readonly<{
    criteria: string;
    networkDevice: string;
    ownerRule: string;
    hiddenOwnerRule: string;
    groupingRule: string;
    hiddenGroupingRule: string;
    episodeOwnerRule: string;
    hiddenEpisodeOwnerRule: string;
  }>;
  listLabel: string;
}> = {
  problems: {
    [WhoIsToldOwnerProblem.NotInProject]: translationKey(
      "Someone named as an owner isn't a member of this project, so isn't emailed.",
    ),
    [WhoIsToldOwnerProblem.TeamHasNobodyInProject]: translationKey(
      "Team {{team}} has nobody in it who is a member of this project, so nobody is emailed through it.",
    ),
    [WhoIsToldOwnerProblem.TeamOfAnotherProject]: translationKey(
      "A team of another project is named as an owner, so nobody is emailed through it.",
    ),
  },
  addedBy: {
    criteria: translationKey("Named in the criteria."),
    networkDevice: translationKey(
      "An owner of the network device this monitor watches.",
    ),
    ownerRule: translationKey("Added by owner rule {{rule}}."),
    hiddenOwnerRule: translationKey("Added by an owner rule you can't see."),
    // An episode's owners (#20122).
    groupingRule: translationKey(
      "Named as an episode owner in grouping rule {{rule}}.",
    ),
    hiddenGroupingRule: translationKey(
      "Named as an episode owner in a grouping rule you can't see.",
    ),
    episodeOwnerRule: translationKey("Added by episode owner rule {{rule}}."),
    hiddenEpisodeOwnerRule: translationKey(
      "Added by an episode owner rule you can't see.",
    ),
  },
  listLabel: translationKey("Owners who aren't emailed"),
};

// "Ana Lopez", or "Someone" when the name is not known.
function nameOr(name: string | undefined, translator: Translator): string {
  return name || translator.translateText("Someone") || "Someone";
}

// A channel's name in the reader's words.
export function getChannelName(
  channel: OnCallPageChannel,
  translator: Translator,
): string {
  const name: string = CHANNEL_NAMES[channel] || channel;
  return translator.translateText(name) || name;
}

// One break, as one sentence in the reader's language.
export function getBreakSentence(
  brk: WhoIsToldBreak,
  translator: Translator,
): string {
  switch (brk.kind) {
    case WhoIsToldBreakKind.NothingHappens:
      return translator.translateTemplate(BREAK_SENTENCES.nothingHappens);
    case WhoIsToldBreakKind.NobodyPaged:
      if (brk.fix === WhoIsToldFix.OnCallGuidedSetup) {
        return translator.translateTemplate(
          BREAK_SENTENCES.nobodyPagedNoPolicy,
        );
      }

      return translator.translateTemplate(
        brk.recordKind === OnCallTestPageRecordKind.Alert
          ? BREAK_SENTENCES.nobodyPagedAlerts
          : BREAK_SENTENCES.nobodyPagedIncidents,
      );
    case WhoIsToldBreakKind.OnlyIncidentsHaveRules:
      return translator.translateTemplate(
        BREAK_SENTENCES.onlyIncidentsHaveRules,
      );
    case WhoIsToldBreakKind.EpisodePagesNobody:
      return translator.translateTemplate(BREAK_SENTENCES.episodePagesNobody);
    case WhoIsToldBreakKind.PolicyHasNoLevels:
      return brk.policyName
        ? translator.translateTemplate(BREAK_SENTENCES.policyHasNoLevels, {
            policy: brk.policyName,
          })
        : translator.translateTemplate(BREAK_SENTENCES.hiddenPolicyHasNoLevels);
    case WhoIsToldBreakKind.PolicyReachesNobody:
      return brk.policyName
        ? translator.translateTemplate(BREAK_SENTENCES.policyReachesNobody, {
            policy: brk.policyName,
          })
        : translator.translateTemplate(
            BREAK_SENTENCES.hiddenPolicyReachesNobody,
          );
    case WhoIsToldBreakKind.PolicyLaterLevelReachesNobody:
      return brk.policyName
        ? translator.translateTemplate(
            BREAK_SENTENCES.policyLaterLevelReachesNobody,
            {
              policy: brk.policyName,
              level: String(brk.levelOrder || 2),
            },
          )
        : translator.translateTemplate(
            BREAK_SENTENCES.hiddenPolicyLaterLevelReachesNobody,
            {
              level: String(brk.levelOrder || 2),
            },
          );
    case WhoIsToldBreakKind.PolicyBrokenRepeatLoop:
      return brk.policyName
        ? translator.translateTemplate(BREAK_SENTENCES.policyBrokenRepeatLoop, {
            policy: brk.policyName,
          })
        : translator.translateTemplate(
            BREAK_SENTENCES.hiddenPolicyBrokenRepeatLoop,
          );
    case WhoIsToldBreakKind.PersonUnreachable:
      return translator.translateTemplate(
        BREAK_SENTENCES.personProblems[
          brk.problem || WhoIsToldPersonProblem.NoVerifiedMethod
        ],
        { name: nameOr(brk.userName, translator) },
      );
    case WhoIsToldBreakKind.ChannelOff:
      return translator.translateTemplate(BREAK_SENTENCES.channelOff, {
        channel: composedValue((sentence: Translator): string => {
          return getChannelName(
            (brk.channel as OnCallPageChannel) || OnCallPageChannel.SMS,
            sentence,
          );
        }),
      });
    case WhoIsToldBreakKind.NoBalance:
      return translator.translateTemplate(BREAK_SENTENCES.noBalance);
    case WhoIsToldBreakKind.ServerCannotSend:
      return translator.translateTemplate(
        BREAK_SENTENCES.serverCannotSend[
          (brk.channel as WhoIsToldServerChannel) ||
            WhoIsToldServerChannel.Email
        ],
      );
  }

  return brk.message;
}

// Where a break is put right, and the link's words.
export interface WhoIsToldFixLink {
  route: Route;
  text: string;
}

const FIX_WORDS: Readonly<Record<WhoIsToldFix, string>> = {
  [WhoIsToldFix.MonitorCriteria]: translationKey("Open Criteria"),
  [WhoIsToldFix.IncidentOnCallRules]: translationKey("Set Up Paging"),
  [WhoIsToldFix.AlertOnCallRules]: translationKey("Set Up Paging"),
  [WhoIsToldFix.AlertGroupingRules]: translationKey("Open Grouping Rules"),
  [WhoIsToldFix.OnCallGuidedSetup]: translationKey("Set Up Paging"),
  [WhoIsToldFix.OnCallPolicy]: translationKey("Open On-Call Policy"),
  [WhoIsToldFix.OnCallReadiness]: translationKey("Open Readiness"),
  [WhoIsToldFix.ProjectNotificationSettings]: translationKey(
    "Open Notification Channels",
  ),
  [WhoIsToldFix.ProjectBilling]: translationKey("Open Billing"),
  [WhoIsToldFix.ServerSettings]: translationKey("Open Admin Dashboard"),
};

const FIX_PAGES: Readonly<Partial<Record<WhoIsToldFix, PageMap>>> = {
  [WhoIsToldFix.MonitorCriteria]: PageMap.MONITOR_VIEW_CRITERIA,
  [WhoIsToldFix.IncidentOnCallRules]: PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES,
  [WhoIsToldFix.AlertOnCallRules]: PageMap.ALERTS_SETTINGS_ON_CALL_RULES,
  [WhoIsToldFix.AlertGroupingRules]: PageMap.ALERTS_SETTINGS_GROUPING_RULES,
  /*
   * No policy yet: the on-call guided setup makes the project's first, with
   * the rules that page it for every new incident and alert (#7369).
   */
  [WhoIsToldFix.OnCallGuidedSetup]: PageMap.ON_CALL_DUTY_GUIDED_SETUP,
  [WhoIsToldFix.OnCallPolicy]: PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION,
  [WhoIsToldFix.OnCallReadiness]: PageMap.ON_CALL_DUTY_READINESS,
  [WhoIsToldFix.ProjectNotificationSettings]:
    PageMap.SETTINGS_NOTIFICATION_SETTINGS,
  [WhoIsToldFix.ProjectBilling]: PageMap.SETTINGS_BILLING,
};

/*
 * The page of the Dashboard that puts a break right. The server's settings
 * are the Admin Dashboard's (the card links them for the server's admins
 * only); a policy the caller may not read gets the policies list. A monitor
 * not created yet (monitorId null, #7055) has no Criteria page: its
 * criteria are the form the card is on.
 */
export function getFixLink(data: {
  brk: WhoIsToldBreak;
  monitorId: ObjectID | null;
  translator: Translator;
}): WhoIsToldFixLink | null {
  let pageMap: PageMap | undefined = FIX_PAGES[data.brk.fix];

  if (!pageMap) {
    return null;
  }

  let modelId: ObjectID | undefined = undefined;

  if (data.brk.fix === WhoIsToldFix.MonitorCriteria) {
    if (!data.monitorId) {
      return null;
    }

    modelId = data.monitorId;
  }

  if (data.brk.fix === WhoIsToldFix.OnCallPolicy) {
    if (data.brk.policyId && data.brk.policyName) {
      modelId = new ObjectID(data.brk.policyId);
    } else {
      pageMap = PageMap.ON_CALL_DUTY_POLICIES;
    }
  }

  const route: Route = RouteMap[pageMap] as Route;
  const text: string = FIX_WORDS[data.brk.fix];

  return {
    route: modelId
      ? RouteUtil.populateRouteParams(route, { modelId: modelId })
      : RouteUtil.populateRouteParams(route),
    text: data.translator.translateText(text) || text,
  };
}

export const ADMIN_DASHBOARD_FIX_WORDS: string =
  FIX_WORDS[WhoIsToldFix.ServerSettings];

// The words of the link that puts a fix's break right, in English (the docs name them).
export function getFixWords(fix: WhoIsToldFix): string {
  return FIX_WORDS[fix];
}

// "Ana Lopez and Ben Ito", in the sentence's language.
function nameList(
  names: ReadonlyArray<string>,
  translator: Translator,
): string {
  return formatNameList(names, "and", translator);
}

function getOwnersSentence(
  owners: WhoIsToldOwners,
  translator: Translator,
): string {
  const names: Array<string> = [...owners.userNames, ...owners.teamNames].slice(
    0,
    WHO_IS_TOLD_MAX_NAMED_PEOPLE,
  );
  const more: number =
    owners.userNames.length + owners.teamNames.length - names.length;
  const sentences: { named: string; unnamed: string } =
    OWNER_SENTENCES[owners.source];

  if (names.length === 0) {
    return translator.translateTemplate(sentences.unnamed);
  }

  return translator.translateTemplate(sentences.named, {
    names: composedValue((sentence: Translator): string => {
      const listed: Array<string> = [...names];

      if (more > 0) {
        listed.push(
          sentence.translatePlural(
            { one: "{{count}} more", other: "{{count}} more" },
            more,
          ),
        );
      }

      if (owners.hasHiddenOwners) {
        listed.push(
          sentence.translateText(HIDDEN_OWNERS.afterNames) ||
            HIDDEN_OWNERS.afterNames,
        );
      }

      return nameList(listed, sentence);
    }),
  });
}

/*
 * The owners the page reaches first, as one sentence (#8860): "Ana Lopez
 * is paged, so isn't emailed as an owner too." - the first few by name,
 * the rest counted. Null when the page reaches no owner first, or the
 * server does not say.
 */
export function getPagedOwnersSentence(
  owners: WhoIsToldOwners,
  translator: Translator,
): string | null {
  const paged: Array<string> = (owners.pagedOwners || []).map(
    (owner: { name: string }): string => {
      return nameOr(owner.name, translator);
    },
  );

  if (paged.length === 0) {
    return null;
  }

  const names: Array<string> = paged.slice(0, WHO_IS_TOLD_MAX_NAMED_PEOPLE);
  const more: number = paged.length - names.length;

  return translator.translatePlural(
    owners.source === WhoIsToldOwnersSource.ProjectOwners
      ? PAGED_OWNERS_SENTENCES.projectOwners
      : PAGED_OWNERS_SENTENCES.owners,
    paged.length,
    {
      names: composedValue((sentence: Translator): string => {
        return more > 0
          ? nameList(
              [
                ...names,
                sentence.translatePlural(
                  { one: "{{count}} more", other: "{{count}} more" },
                  more,
                ),
              ],
              sentence,
            )
          : nameList(names, sentence);
      }),
    },
  );
}

/*
 * Who what opens emails, and who it does not as the page reaches them
 * first (#8860): the owners' sentence - left out when the page reaches
 * every owner, as the email then reaches nobody - then the paged one's.
 */
export function getOwnersSentences(
  owners: WhoIsToldOwners,
  translator: Translator,
): Array<string> {
  const paged: string | null = getPagedOwnersSentence(owners, translator);
  const isAnybodyStillEmailed: boolean =
    owners.userNames.length + owners.teamNames.length > 0 ||
    Boolean(owners.hasHiddenOwners);

  if (!paged) {
    return [getOwnersSentence(owners, translator)];
  }

  return isAnybodyStillEmailed
    ? [getOwnersSentence(owners, translator), paged]
    : [paged];
}

// The policies' names a sentence says, the readable ones.
function policyNames(policies: ReadonlyArray<WhoIsToldPolicy>): Array<string> {
  return policies
    .filter((policy: WhoIsToldPolicy): boolean => {
      return !policy.isHidden && Boolean(policy.name);
    })
    .map((policy: WhoIsToldPolicy): string => {
      return policy.name;
    });
}

function getPagingSentence(
  event: WhoIsToldEvent,
  translator: Translator,
): string {
  const state: WhoIsToldPagingState = getWhoIsToldPagingState(event);

  if (state === WhoIsToldPagingState.Nobody) {
    return translator.translateTemplate(NOBODY_PAGED_SENTENCE);
  }

  if (state === WhoIsToldPagingState.Hidden) {
    return translator.translateTemplate(PAGING_HIDDEN_SENTENCE);
  }

  if (state === WhoIsToldPagingState.Unreachable) {
    return translator.translateTemplate(PAGING_UNREACHABLE_SENTENCE);
  }

  const people: Array<WhoIsToldPerson> = getReachablePeople(event.policies);
  const names: Array<string> = policyNames(event.policies);
  const policies: ReturnType<typeof composedValue> = composedValue(
    (sentence: Translator): string => {
      return nameList(names, sentence);
    },
  );

  if (people.length > WHO_IS_TOLD_MAX_NAMED_PEOPLE) {
    return translator.translatePlural(PAGES_MANY_SENTENCE, people.length, {
      policies: policies,
    });
  }

  return translator.translateTemplate(PAGES_PEOPLE_SENTENCE, {
    people: composedValue((sentence: Translator): string => {
      return nameList(
        people.map((person: WhoIsToldPerson): string => {
          return nameOr(person.name, sentence);
        }),
        sentence,
      );
    }),
    policies: policies,
  });
}

/*
 * How many matching records the grouping rule waits for before it opens
 * the episode (#12124): null when the first one opens it.
 */
export function getEpisodeOpensSentence(
  rule: WhoIsToldGroupingRule,
  translator: Translator,
): string | null {
  const count: number = rule.episode?.recordsToOpen || 0;

  if (count <= 1) {
    return null;
  }

  return translator.translatePlural(
    rule.kind === OnCallTestPageRecordKind.Alert
      ? EPISODE_WORDS.opensOnceAlerts
      : EPISODE_WORDS.opensOnceIncidents,
    count,
  );
}

/*
 * What a grouping rule that notifies on its episode instead of each alert
 * (#18921) leaves the alerts to tell themselves: nothing - or, when it waits
 * for more matching alerts, nothing once the episode is open. Null for a
 * rule that leaves each alert its own notifications.
 */
export function getNotifiesInsteadSentence(
  rule: WhoIsToldGroupingRule,
  translator: Translator,
): string | null {
  if (!rule.notifiesOnEpisodeOnly) {
    return null;
  }

  return translator.translateTemplate(
    isWhoIsToldLeftToEpisode({ groupingRule: rule })
      ? EPISODE_WORDS.notifiesInstead
      : EPISODE_WORDS.notifiesInsteadOnceOpen,
  );
}

/*
 * WHOM THE EPISODE OF WHAT OPENS PAGES (#12124), as getPagingSentence says
 * whom it pages itself: the grouping rule by name, and the people its
 * policies reach, or that the reader can't see the episode - then how many
 * matching records it waits for, and that from then on it notifies instead of
 * the alerts. Empty when no grouping rule groups it, or its episode pages no
 * policy.
 */
function getEpisodeSentences(
  event: WhoIsToldEvent,
  translator: Translator,
): Array<string> {
  const rule: WhoIsToldGroupingRule | undefined = event.groupingRule;
  const policies: Array<WhoIsToldPolicy> = getWhoIsToldEpisodePolicies(event);
  const isHidden: boolean = Boolean(rule?.episode?.isHidden);

  if (!rule || (policies.length === 0 && !isHidden)) {
    return [];
  }

  const ruleValue: TemplateValue = rule.name
    ? rule.name
    : composedValue((sentence: Translator): string => {
        return (
          sentence.translateText(EPISODE_WORDS.hiddenRule) ||
          EPISODE_WORDS.hiddenRule
        );
      });

  const state: WhoIsToldPagingState = getWhoIsToldPagingState({
    policies: policies,
  });

  let paging: string;

  if (isHidden) {
    paging = translator.translateTemplate(
      EPISODE_WORDS.hidden,
      { rule: ruleValue },
      { setsValuesApart: true },
    );
  } else if (state === WhoIsToldPagingState.Hidden) {
    paging = translator.translateTemplate(
      EPISODE_WORDS.pagingHidden,
      { rule: ruleValue },
      { setsValuesApart: true },
    );
  } else if (state === WhoIsToldPagingState.Unreachable) {
    paging = translator.translateTemplate(
      EPISODE_WORDS.pagingUnreachable,
      { rule: ruleValue },
      { setsValuesApart: true },
    );
  } else {
    const people: Array<WhoIsToldPerson> = getReachablePeople(policies);
    const names: Array<string> = policyNames(policies);
    const policiesValue: TemplateValue = composedValue(
      (sentence: Translator): string => {
        return nameList(names, sentence);
      },
    );

    paging =
      people.length > WHO_IS_TOLD_MAX_NAMED_PEOPLE
        ? translator.translatePlural(
            EPISODE_WORDS.pagesMany,
            people.length,
            { rule: ruleValue, policies: policiesValue },
            { setsValuesApart: true },
          )
        : translator.translateTemplate(
            EPISODE_WORDS.pagesPeople,
            {
              rule: ruleValue,
              people: composedValue((sentence: Translator): string => {
                return nameList(
                  people.map((person: WhoIsToldPerson): string => {
                    return nameOr(person.name, sentence);
                  }),
                  sentence,
                );
              }),
              policies: policiesValue,
            },
            { setsValuesApart: true },
          );
  }

  const opens: string | null = getEpisodeOpensSentence(rule, translator);

  if (!opens) {
    return [paging];
  }

  const notifiesInstead: string | null = getNotifiesInsteadSentence(
    rule,
    translator,
  );

  return notifiesInstead ? [paging, opens, notifiesInstead] : [paging, opens];
}

/*
 * Who what opens pages: itself, then through its episode (#12124). Its own
 * "Nobody is paged." is left out when its episode pages, or may for all the
 * reader can see, and when `saysNobody` is off.
 */
function getPagingSentences(
  event: WhoIsToldEvent,
  translator: Translator,
  saysNobody: boolean,
): Array<string> {
  const episode: Array<string> = getEpisodeSentences(event, translator);
  const pagesItself: boolean =
    getWhoIsToldPagingState(event) !== WhoIsToldPagingState.Nobody;

  return pagesItself || (saysNobody && episode.length === 0)
    ? [getPagingSentence(event, translator), ...episode]
    : episode;
}

/*
 * The sentence of the incident an alert incident rule declares from an
 * alert (#7216): the rule, how long the alert must stay open first, and
 * the incident's severity.
 */
export function getDeclaresSentence(
  declaration: WhoIsToldDeclaration,
  translator: Translator,
): string {
  const severity: TemplateValue = getWhoIsToldSeverityValue(
    declaration.incident,
  );
  const isRuleHidden: boolean = !declaration.rule.name;

  if (declaration.waitInMinutes > 0) {
    return translator.translatePlural(
      isRuleHidden
        ? DECLARES_WORDS.afterWaitHiddenRule
        : DECLARES_WORDS.afterWait,
      declaration.waitInMinutes,
      {
        severity: severity,
        ...(isRuleHidden ? {} : { rule: declaration.rule.name }),
      },
      { setsValuesApart: true },
    );
  }

  return translator.translateTemplate(
    isRuleHidden ? DECLARES_WORDS.nowHiddenRule : DECLARES_WORDS.now,
    {
      severity: severity,
      ...(isRuleHidden ? {} : { rule: declaration.rule.name }),
    },
    { setsValuesApart: true },
  );
}

/*
 * Who what opens tells, after what opens is said: its owners and who it
 * pages, itself and through the episode a grouping rule opens for it
 * (#12124) - or, for a private record the reader can't see, only that it
 * is private (#7213). An alert left to its episode (#18921) says that in
 * place of its owners. An alert an incident rule turns into an incident
 * says that next, and who the incident pages (#7216); its own "Nobody is
 * paged." is left out then, as nothing stops the incident's page.
 */
function getToldSentences(
  event: WhoIsToldEvent,
  translator: Translator,
): Array<string> {
  if (event.isHidden) {
    return [translator.translateTemplate(PRIVATE_WORDS.hiddenSentence)];
  }

  const sentences: Array<string> = isWhoIsToldLeftToEpisode(event)
    ? [translator.translateTemplate(EPISODE_WORDS.notifiesInstead)]
    : getOwnersSentences(event.owners, translator);

  if (!event.declares) {
    return [...sentences, ...getPagingSentences(event, translator, true)];
  }

  sentences.push(...getPagingSentences(event, translator, false));

  const incident: WhoIsToldEvent = event.declares.incident;

  sentences.push(getDeclaresSentence(event.declares, translator));

  if (incident.isHidden) {
    sentences.push(translator.translateTemplate(PRIVATE_WORDS.hiddenSentence));
  } else {
    sentences.push(...getPagingSentences(incident, translator, true));
  }

  return sentences;
}

/*
 * Who is told, without what opens (#7055): the owners and paging sentences
 * of what the card's first words describe, for a summary that says what
 * opens in a row of its own (the website guided setup's). Empty when no
 * criteria opens anything.
 */
export function getWhoIsToldToldSentences(
  result: Pick<WhoIsToldResult, "criteria">,
  translator: Translator,
): Array<string> {
  const headline: WhoIsToldHeadline | null = getWhoIsToldHeadline(result);

  if (!headline || !headline.event) {
    return [];
  }

  return getToldSentences(headline.event, translator);
}

/*
 * What the card says when nothing breaks the chain: of all of it, or of what
 * the reader can see, when something that opens is private and not theirs to
 * see - whether that tells anybody is not said to them (#20484).
 */
export const NOTHING_STOPS_WORDS: Readonly<{ all: string; seen: string }> = {
  all: translationKey("Nothing stops the chain."),
  seen: translationKey("Nothing you can see stops the chain."),
};

// Whether an incident or alert is hidden from the reader, or what opens with it.
function hidesARecord(event: WhoIsToldEvent): boolean {
  return Boolean(
    event.isHidden ||
      event.groupingRule?.episode?.isHidden ||
      (event.declares && hidesARecord(event.declares.incident)),
  );
}

export function getNothingStopsSentence(
  result: Pick<WhoIsToldResult, "criteria">,
  translator: Translator,
): string {
  const hidesSomething: boolean = result.criteria.some(
    (item: WhoIsToldCriteria): boolean => {
      return item.events.some(hidesARecord);
    },
  );

  return translator.translateTemplate(
    hidesSomething ? NOTHING_STOPS_WORDS.seen : NOTHING_STOPS_WORDS.all,
  );
}

/*
 * Why a private record is private, and who can see it, for the chain's
 * Private row (#7213): the privacy rules by name - one the reader can't
 * see as such - or the criteria. A record the reader can't see, or an
 * episode (#20484), says only that they can't see who it tells.
 */
export function getPrivateSentences(
  event: Pick<WhoIsToldEvent, "privacyRules" | "isHidden">,
  translator: Translator,
): Array<string> {
  const rules: Array<WhoIsToldRule> = event.privacyRules || [];
  const sentences: Array<string> = [];

  if (rules.length > 0) {
    sentences.push(
      translator.translatePlural(PRIVATE_WORDS.byRules, rules.length, {
        rules: composedValue((sentence: Translator): string => {
          return nameList(
            rules.map((rule: WhoIsToldRule): string => {
              return (
                rule.name ||
                sentence.translateText("A rule you can't see") ||
                "A rule you can't see"
              );
            }),
            sentence,
          );
        }),
      }),
    );
  } else if (!event.isHidden) {
    sentences.push(translator.translateTemplate(PRIVATE_WORDS.byCriteria));
  }

  sentences.push(
    translator.translateTemplate(
      event.isHidden ? PRIVATE_WORDS.hiddenSentence : PRIVATE_WORDS.whoCanSee,
    ),
  );

  return sentences;
}

/*
 * A status page as the chain names it: "Payments Status (through
 * Checkout)" when it shows the monitor through a monitor group (#7214), a
 * group the reader can't see as such; a page they can't see as such.
 */
export function getStatusPageText(
  page: WhoIsToldStatusPage,
  translator: Translator,
): string {
  const name: string =
    page.name ||
    translator.translateText("A status page you can't see") ||
    "A status page you can't see";
  const groups: Array<WhoIsToldMonitorGroup> = page.groups || [];

  if (groups.length === 0) {
    return name;
  }

  return translator.translateTemplate(
    STATUS_PAGE_THROUGH_GROUPS,
    {
      page: name,
      groups: composedValue((sentence: Translator): string => {
        return formatList(
          groups.map((group: WhoIsToldMonitorGroup): string => {
            return (
              group.name ||
              sentence.translateText(HIDDEN_MONITOR_GROUP) ||
              HIDDEN_MONITOR_GROUP
            );
          }),
          sentence,
        );
      }),
    },
    { setsValuesApart: true },
  );
}

// An owner no Created email reaches, with what the chain says it of (#7572).
export interface WhoIsToldOwnerNotEmailed {
  owner: WhoIsToldOwnerNotReached;
  // Of the incident or the alert that names them: whose rules to open.
  recordKind: OnCallTestPageRecordKind;
}

/*
 * Every owner no Created email reaches, of everything the chain opens that
 * the reader may see, episodes with it - each once, though two criteria name
 * them.
 */
export function getOwnersNotEmailed(
  result: Pick<WhoIsToldResult, "criteria">,
): Array<WhoIsToldOwnerNotEmailed> {
  const items: Array<WhoIsToldOwnerNotEmailed> = [];
  const seen: Set<string> = new Set<string>();

  const add: (event: WhoIsToldEvent) => void = (
    event: WhoIsToldEvent,
  ): void => {
    if (event.isHidden) {
      return;
    }

    for (const owner of getWhoIsToldOwnersNotReached(event)) {
      const key: string = [
        owner.kind,
        owner.id,
        owner.problem,
        owner.addedBy,
        owner.rule ? `${event.kind} ${owner.rule.id}` : "",
      ].join("|");

      if (seen.has(key)) {
        continue;
      }

      seen.add(key);
      items.push({ owner: owner, recordKind: event.kind });
    }
  };

  for (const item of result.criteria) {
    for (const event of item.events) {
      add(event);

      if (event.declares) {
        add(event.declares.incident);
      }
    }
  }

  return items;
}

// Why an owner isn't emailed, then where they are named: two sentences.
export function getOwnerNotEmailedSentences(
  item: WhoIsToldOwnerNotEmailed,
  translator: Translator,
): Array<string> {
  const owner: WhoIsToldOwnerNotReached = item.owner;
  const why: string =
    owner.problem === WhoIsToldOwnerProblem.TeamHasNobodyInProject
      ? translator.translateTemplate(
          OWNER_NOT_EMAILED_WORDS.problems[owner.problem],
          { team: owner.name || "" },
          { setsValuesApart: true },
        )
      : translator.translateTemplate(
          OWNER_NOT_EMAILED_WORDS.problems[owner.problem],
        );

  const words: typeof OWNER_NOT_EMAILED_WORDS.addedBy =
    OWNER_NOT_EMAILED_WORDS.addedBy;

  // The rule that names them, or that it is one the reader can't see.
  const byRule: (named: string, hidden: string) => string = (
    named: string,
    hidden: string,
  ): string => {
    return owner.rule?.name
      ? translator.translateTemplate(
          named,
          { rule: owner.rule.name },
          { setsValuesApart: true },
        )
      : translator.translateTemplate(hidden);
  };

  let where: string;

  switch (owner.addedBy) {
    case WhoIsToldOwnerAddedBy.Criteria:
      where = translator.translateTemplate(words.criteria);
      break;
    case WhoIsToldOwnerAddedBy.NetworkDevice:
      where = translator.translateTemplate(words.networkDevice);
      break;
    case WhoIsToldOwnerAddedBy.GroupingRule:
      where = byRule(words.groupingRule, words.hiddenGroupingRule);
      break;
    case WhoIsToldOwnerAddedBy.EpisodeOwnerRule:
      where = byRule(words.episodeOwnerRule, words.hiddenEpisodeOwnerRule);
      break;
    default:
      where = byRule(words.ownerRule, words.hiddenOwnerRule);
  }

  return [why, where];
}

// The words of each place an owner who isn't emailed is put right.
export const OWNER_FIX_WORDS: Readonly<{
  criteria: string;
  networkDevice: string;
  ownerRules: string;
  groupingRules: string;
  team: string;
}> = {
  criteria: FIX_WORDS[WhoIsToldFix.MonitorCriteria],
  networkDevice: translationKey("Open Network Device"),
  ownerRules: translationKey("Open Owner Rules"),
  groupingRules: FIX_WORDS[WhoIsToldFix.AlertGroupingRules],
  team: translationKey("Open Team"),
};

// Where an owner who isn't emailed is put right, as the analytics name it.
export enum WhoIsToldOwnerFix {
  MonitorCriteria = "MonitorCriteria",
  NetworkDevice = "NetworkDevice",
  OwnerRules = "OwnerRules",
  GroupingRules = "GroupingRules",
  EpisodeOwnerRules = "EpisodeOwnerRules",
  Team = "Team",
}

export interface WhoIsToldOwnerFixLink extends WhoIsToldFixLink {
  fix: WhoIsToldOwnerFix;
}

/*
 * The page that puts an owner who isn't emailed right: a team of the
 * project with nobody in it, its members; else where they are named - the
 * monitor's criteria (none for a monitor not created yet: the criteria are
 * on the page), the network device's owners, or the owner rules of the
 * incident or alert; an episode's owners, the grouping rules, or the owner
 * rules for episodes. Null when there is no such page to open.
 */
export function getOwnerNotEmailedFixLink(data: {
  item: WhoIsToldOwnerNotEmailed;
  monitorId: ObjectID | null;
  translator: Translator;
}): WhoIsToldOwnerFixLink | null {
  const owner: WhoIsToldOwnerNotReached = data.item.owner;
  const isAlert: boolean =
    data.item.recordKind === OnCallTestPageRecordKind.Alert;
  const link: (
    fix: WhoIsToldOwnerFix,
    pageMap: PageMap,
    text: string,
    page?: {
      modelId?: ObjectID | undefined;
      query?: Dictionary<string> | undefined;
    },
  ) => WhoIsToldOwnerFixLink = (
    fix: WhoIsToldOwnerFix,
    pageMap: PageMap,
    text: string,
    page?: {
      modelId?: ObjectID | undefined;
      query?: Dictionary<string> | undefined;
    },
  ): WhoIsToldOwnerFixLink => {
    return {
      fix: fix,
      route: RouteUtil.getPageRoute(pageMap, page),
      text: data.translator.translateText(text) || text,
    };
  };

  if (
    owner.problem === WhoIsToldOwnerProblem.TeamHasNobodyInProject &&
    ObjectID.isValidUUID(owner.id)
  ) {
    return link(
      WhoIsToldOwnerFix.Team,
      PageMap.TEAM_VIEW_MEMBERS,
      OWNER_FIX_WORDS.team,
      { modelId: new ObjectID(owner.id) },
    );
  }

  switch (owner.addedBy) {
    case WhoIsToldOwnerAddedBy.Criteria:
      return data.monitorId
        ? link(
            WhoIsToldOwnerFix.MonitorCriteria,
            PageMap.MONITOR_VIEW_CRITERIA,
            OWNER_FIX_WORDS.criteria,
            { modelId: data.monitorId },
          )
        : null;
    case WhoIsToldOwnerAddedBy.NetworkDevice:
      return owner.networkDeviceId &&
        ObjectID.isValidUUID(owner.networkDeviceId)
        ? link(
            WhoIsToldOwnerFix.NetworkDevice,
            PageMap.NETWORK_DEVICE_VIEW_OWNERS,
            OWNER_FIX_WORDS.networkDevice,
            { modelId: new ObjectID(owner.networkDeviceId) },
          )
        : null;
    case WhoIsToldOwnerAddedBy.OwnerRule:
      return link(
        WhoIsToldOwnerFix.OwnerRules,
        isAlert
          ? PageMap.ALERTS_SETTINGS_OWNER_RULES
          : PageMap.INCIDENTS_SETTINGS_OWNER_RULES,
        OWNER_FIX_WORDS.ownerRules,
      );
    case WhoIsToldOwnerAddedBy.GroupingRule:
      return link(
        WhoIsToldOwnerFix.GroupingRules,
        isAlert
          ? PageMap.ALERTS_SETTINGS_GROUPING_RULES
          : PageMap.INCIDENTS_SETTINGS_GROUPING_RULES,
        OWNER_FIX_WORDS.groupingRules,
      );
    case WhoIsToldOwnerAddedBy.EpisodeOwnerRule:
      return link(
        WhoIsToldOwnerFix.EpisodeOwnerRules,
        isAlert
          ? PageMap.ALERTS_SETTINGS_OWNER_RULES
          : PageMap.INCIDENTS_SETTINGS_OWNER_RULES,
        OWNER_FIX_WORDS.ownerRules,
        { query: EPISODE_RULES_TAB_QUERY },
      );
  }

  return null;
}

/*
 * What opens - with the status it sets, when this is the criteria's first
 * record - and who it tells: the sentences of one incident or alert.
 */
function getEventSentences(data: {
  event: WhoIsToldEvent;
  status: string | undefined;
  translator: Translator;
}): Array<string> {
  const isAlert: boolean = data.event.kind === OnCallTestPageRecordKind.Alert;

  let opens: string = isAlert
    ? OPENS_SENTENCES.alert
    : OPENS_SENTENCES.incident;

  if (data.status) {
    opens = isAlert
      ? OPENS_SENTENCES.statusAndAlert
      : OPENS_SENTENCES.statusAndIncident;
  }

  return [
    data.translator.translateTemplate(
      opens,
      {
        severity: getWhoIsToldSeverityValue(data.event),
        ...(data.status
          ? { status: getWhoIsToldStatusValue(data.status) }
          : {}),
      },
      // A Latin name stays in order on a right-to-left page.
      { setsValuesApart: true },
    ),
    ...getToldSentences(data.event, data.translator),
  ];
}

/*
 * WHAT ONE CRITERIA SETS OFF (#7074): the status it sets, each incident and
 * alert it opens and who each tells, in the card's words - what a Test
 * Monitor result that matches it would follow with. A criteria that opens
 * nothing says the status alone, as the card says it; one that sets no
 * status and opens nothing is no criteria of the chain's (the resolver
 * leaves it out), and its caller says so.
 */
export function getWhoIsToldCriteriaSentences(
  criteria: WhoIsToldResult["criteria"][number],
  translator: Translator,
): Array<string> {
  if (criteria.events.length === 0) {
    if (!criteria.statusName) {
      return [];
    }

    const sentences: Array<string> = [
      translator.translateTemplate(
        STATUS_ONLY_SENTENCE,
        { status: getWhoIsToldStatusValue(criteria.statusName) },
        { setsValuesApart: true },
      ),
    ];

    if (criteria.statusOwners) {
      sentences.push(getOwnersSentence(criteria.statusOwners, translator));
    }

    return sentences;
  }

  // The status is said once, with the first record it opens.
  return criteria.events.flatMap(
    (event: WhoIsToldEvent, index: number): Array<string> => {
      return getEventSentences({
        event: event,
        status: index === 0 ? criteria.statusName : undefined,
        translator: translator,
      });
    },
  );
}

/*
 * THE CARD'S FIRST WORDS: what happens when the monitor goes down, and who
 * is told, in two or three sentences. About the first criteria that opens
 * an incident or an alert (getWhoIsToldHeadline); with none, about the
 * first that changes the status. Empty when no criteria does anything -
 * the break says so.
 */
export function getWhoIsToldSentences(
  result: Pick<WhoIsToldResult, "criteria">,
  translator: Translator,
): Array<string> {
  const headline: WhoIsToldHeadline | null = getWhoIsToldHeadline(result);

  if (!headline || !headline.event) {
    const statusOnly: WhoIsToldResult["criteria"][number] | undefined =
      result.criteria.find(
        (item: WhoIsToldResult["criteria"][number]): boolean => {
          return Boolean(item.statusName);
        },
      );

    if (!statusOnly || !statusOnly.statusName) {
      return [];
    }

    const sentences: Array<string> = [
      translator.translateTemplate(
        STATUS_ONLY_SENTENCE,
        { status: getWhoIsToldStatusValue(statusOnly.statusName) },
        { setsValuesApart: true },
      ),
    ];

    if (statusOnly.statusOwners) {
      sentences.push(getOwnersSentence(statusOnly.statusOwners, translator));
    }

    return sentences;
  }

  const sentences: Array<string> = getEventSentences({
    event: headline.event,
    status: headline.criteria.statusName,
    translator: translator,
  });

  const more: number = result.criteria.filter(
    (item: WhoIsToldResult["criteria"][number]): boolean => {
      return item.events.length > 0 && item.id !== headline.criteria.id;
    },
  ).length;

  if (more > 0) {
    sentences.push(translator.translatePlural(MORE_CRITERIA_SENTENCE, more));
  }

  return sentences;
}

/*
 * The card's first words as one paragraph, run together the way the
 * reader's script writes them: a space after each sentence, but none after
 * a full-width stop (Japanese, Chinese). "" when no criteria does anything.
 */
export function getWhoIsToldSummary(
  result: Pick<WhoIsToldResult, "criteria">,
  translator: Translator,
): string {
  return joinSentences(getWhoIsToldSentences(result, translator));
}

// Level 2+ escalation heading inside a policy block.
export function getLaterLevelHeading(
  level: WhoIsToldEscalationLevel,
  translator: Translator,
): string {
  if (
    level.escalateAfterInMinutes !== undefined &&
    level.escalateAfterInMinutes > 0
  ) {
    return translator.translatePlural(
      {
        one: "Level {{level}} (after {{count}} minute)",
        other: "Level {{level}} (after {{count}} minutes)",
      },
      level.escalateAfterInMinutes,
      { level: String(level.order) },
    );
  }

  return translator.translateTemplate("Level {{level}}", {
    level: String(level.order),
  });
}

// Repeat policy summary line inside a policy block.
export function getRepeatPolicyText(
  repeatPolicy: WhoIsToldRepeatPolicy,
  translator: Translator,
): string | null {
  if (!repeatPolicy.isEnabled) {
    return null;
  }

  if (repeatPolicy.isBroken) {
    return (
      translator.translateText(
        "Repeat is turned on with 0 repeats, so paging stops after one pass.",
      ) || "Repeat is turned on with 0 repeats, so paging stops after one pass."
    );
  }

  return translator.translatePlural(
    {
      one: "Repeats {{count}} time if nobody acknowledges.",
      other: "Repeats {{count}} times if nobody acknowledges.",
    },
    repeatPolicy.repeatTimes,
  );
}

// One Slack, Microsoft Teams or Mattermost notification rule destination.
export function getWorkspaceRuleText(
  rule: WhoIsToldWorkspaceRule,
  translator: Translator,
): string {
  const workspaceName: string = rule.workspaceType
    ? getWorkspaceTypeDisplayName(rule.workspaceType as WorkspaceType) ||
      rule.workspaceType
    : translator.translateText("Chat") || "Chat";

  if (!rule.name && rule.channelNames.length === 0) {
    return translator.translateTemplate(
      "A {{workspace}} notification rule you can't see",
      { workspace: workspaceName },
      { setsValuesApart: true },
    );
  }

  const formattedChannels: Array<string> = rule.channelNames.map(
    (name: string): string => {
      return name.startsWith("#") ? name : `#${name}`;
    },
  );

  if (formattedChannels.length > 0 && rule.createsNewChannel) {
    return translator.translateTemplate(
      "{{workspace}}: {{channels}} and a new channel",
      {
        workspace: workspaceName,
        channels: composedValue((sentence: Translator): string => {
          return formatList(formattedChannels, sentence);
        }),
      },
      { setsValuesApart: true },
    );
  }

  if (formattedChannels.length > 0) {
    return translator.translateTemplate(
      "{{workspace}}: {{channels}}",
      {
        workspace: workspaceName,
        channels: composedValue((sentence: Translator): string => {
          return formatList(formattedChannels, sentence);
        }),
      },
      { setsValuesApart: true },
    );
  }

  if (rule.createsNewChannel) {
    return translator.translateTemplate(
      "{{workspace}}: creates a new channel",
      { workspace: workspaceName },
      { setsValuesApart: true },
    );
  }

  return translator.translateTemplate(
    "{{workspace}}: {{rule}}",
    { workspace: workspaceName, rule: rule.name },
    { setsValuesApart: true },
  );
}

// Grouping rule sentence: whether it routes into an episode with its own on-call policies.
export function getGroupingRuleSentence(
  rule: WhoIsToldGroupingRule,
  translator: Translator,
): string {
  const ruleName: string =
    rule.name ||
    translator.translateText("A rule you can't see") ||
    "A rule you can't see";

  if (rule.episodePolicies.length === 0) {
    return translator.translateTemplate(
      "Grouped into an episode by {{rule}}.",
      { rule: ruleName },
      { setsValuesApart: true },
    );
  }

  const hiddenPolicy: string =
    translator.translateText("an on-call policy you can't see") ||
    "an on-call policy you can't see";

  return translator.translateTemplate(
    "Grouped into an episode by {{rule}}, which pages {{policies}}.",
    {
      rule: ruleName,
      policies: composedValue((sentence: Translator): string => {
        return nameList(
          rule.episodePolicies.map((policy: WhoIsToldRule): string => {
            return policy.name || hiddenPolicy;
          }),
          sentence,
        );
      }),
    },
    { setsValuesApart: true },
  );
}

// One triggered workflow line.
export function getWorkflowText(
  workflow: WhoIsToldWorkflow,
  translator: Translator,
): string {
  const name: string =
    workflow.name ||
    translator.translateText("A workflow you can't see") ||
    "A workflow you can't see";

  switch (workflow.trigger) {
    case WhoIsToldWorkflowTrigger.IncidentCreated:
      return translator.translateTemplate(
        "{{workflow}} (on incident created)",
        { workflow: name },
        { setsValuesApart: true },
      );
    case WhoIsToldWorkflowTrigger.AlertCreated:
      return translator.translateTemplate(
        "{{workflow}} (on alert created)",
        { workflow: name },
        { setsValuesApart: true },
      );
    case WhoIsToldWorkflowTrigger.IncidentEpisodeCreated:
      return translator.translateTemplate(
        "{{workflow}} (on incident episode created)",
        { workflow: name },
        { setsValuesApart: true },
      );
    case WhoIsToldWorkflowTrigger.AlertEpisodeCreated:
      return translator.translateTemplate(
        "{{workflow}} (on alert episode created)",
        { workflow: name },
        { setsValuesApart: true },
      );
    default:
      return translator.translateTemplate(
        "{{workflow}} (on monitor status change)",
        { workflow: name },
        { setsValuesApart: true },
      );
  }
}

// One upstream dependency line.
export function getDependencyText(
  dependency: WhoIsToldDependency,
  translator: Translator,
): string {
  const name: string =
    dependency.monitorName ||
    translator.translateText("A monitor you can't see") ||
    "A monitor you can't see";

  if (dependency.isCurrentlySuppressing) {
    return dependency.currentStatusName
      ? translator.translateTemplate(
          "{{monitor}} is {{status}} and currently suppressing alerts for this monitor.",
          {
            monitor: name,
            status: getWhoIsToldStatusValue(dependency.currentStatusName),
          },
          { setsValuesApart: true },
        )
      : translator.translateTemplate(
          "{{monitor}} is currently suppressing alerts for this monitor.",
          { monitor: name },
          { setsValuesApart: true },
        );
  }

  return translator.translateTemplate(
    "{{monitor}} (suppresses alerts when down)",
    { monitor: name },
    { setsValuesApart: true },
  );
}

// One scheduled maintenance window line.
export function getMaintenanceWindowText(
  window: WhoIsToldMaintenanceWindow,
  translator: Translator,
): string {
  const title: string =
    window.title ||
    translator.translateText("A maintenance event you can't see") ||
    "A maintenance event you can't see";

  if (window.isOngoing) {
    return translator.translateTemplate(
      "{{title}} (in progress, suppressing alerts)",
      { title: title },
      { setsValuesApart: true },
    );
  }

  return translator.translateTemplate(
    "{{title}} (upcoming)",
    { title: title },
    { setsValuesApart: true },
  );
}
