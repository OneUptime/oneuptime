import fs from "fs";
import path from "path";
import ts from "typescript";
import { describe, expect, test } from "@jest/globals";

/*
 * Every step an incident, alert or episode create sets off is decided for a
 * record that starts already acknowledged or resolved (Common/Utils/
 * StartingStage): either it runs for every record - its rules, its owners,
 * its feed, its first state - or it is decided by where the record starts.
 *
 * A record created at or past the acknowledged state pages nobody, and one
 * created at or past the resolved state is also not grouped, not remediated,
 * not investigated and gets no workspace channel (and an alert has OneUptime
 * AI check no open incident again: IncidentFollowUpCheck), nor does it set
 * off the outage check that hands the pages OneUptime AI holds to people
 * (AiFirstResponder.onRecordCreated). The behaviour is pinned per kind in
 * CreatedClosedNoAutomations.test.ts; this guard keeps it from coming undone
 * as steps are added or moved:
 *
 *   - each service's onCreateSuccess reads the stage its onBeforeCreate
 *     handed over (StartingStageUtil.fromCarryForward), and onBeforeCreate
 *     reads it from the state service (getStartingStage), never with an
 *     order comparison of its own;
 *   - every awaited step of onCreateSuccess - and of the methods that run
 *     the rest of an incident's, alert's or episode's steps, where it was
 *     made or in its follow-up job, every step of one whose server stopped
 *     first among them (RecordCreatedFollowUp, #12323, #12531) - is listed
 *     below as running for every record, as decided by isOngoing, as handed
 *     isOngoing to decide on itself, or as the on-call fan-out; a step that
 *     is in none of the lists fails here, so a new step has to be decided
 *     for a record created already over. A call an awaited step's callback
 *     hands back runs as part of it, and is a step too: the on-call fan-out
 *     runs inside OnCallPageTiming.runAsRecordIsCreated, which times its
 *     pages from the record's creation and runs nothing but the fan-out;
 *   - a step listed as decided by isOngoing sits under a condition on it,
 *     and a step listed as handed it gets it as an argument;
 *   - grouping may open (or reopen) an episode only for a record that pages
 *     (pagesOnCall): an episode it opens runs its own on-call policies;
 *   - the on-call fan-out takes the stage and checks pagesOnCall before any
 *     OnCallDutyPolicyService.executePolicy call - the only calls of it in
 *     these services - and leaves the line saying nobody was paged to
 *     OnCallNotRunOnCreate, which writes it to the record's own feed;
 *   - an episode is resolved from the moment it exists exactly when it
 *     starts resolved (its resolvedAt follows the stage), and an incident
 *     records that it holds its monitors (Incident.holdsMonitors) exactly
 *     when it starts ongoing, so a resolve gives back only what it holds.
 *
 * Only real syntax is read, through the TypeScript AST.
 */

const SERVICES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../Server/Services",
);

interface ServiceSteps {
  file: string;
  /*
   * The methods a create's steps run in: onCreateSuccess, then those that
   * run the rest of them, where the record was made or in its follow-up job
   * (RecordCreatedFollowUp, #12323, #12531) - and every step of a record
   * whose server stopped before handing them over.
   */
  stepMethods: Array<string>;
  // Steps that run for every record, whatever state it starts in, and why.
  always: Record<string, string>;
  // Steps that run only for a record that does not start resolved.
  decidedByOngoing: Array<string>;
  /*
   * Steps that run for every record and are told whether it starts
   * resolved, to decide on it themselves - the AI investigation runner,
   * which records why it did not start in its own order.
   */
  handedIsOngoing: Array<string>;
  // The grouping step, told whether it may open an episode.
  grouping?: string | undefined;
  // The method that runs the on-call policies, deciding on pagesOnCall.
  onCallFanOut: string;
}

const SERVICES: Array<ServiceSteps> = [
  {
    file: "IncidentService.ts",
    stepMethods: [
      "onCreateSuccess",
      "followUpCreated",
      "changeMonitorsForCreatedIncident",
      "runCreatedFollowUpJob",
      "takeOverCreated",
    ],
    always: {
      "this.findOneById": "reads the incident its created feed entry names",
      "followUp.handOver": "hands the rest of its steps to its follow-up job",
      "this.followUpCreated": "the rest of its steps, each decided on its own",
      "steps.run": "runs each step of its follow-up job once",
      "OnCallRulesPagingOfCreate.getForTakeOver":
        "which on-call policies it lists, as its rules paged where it was made - worked out once, kept for its follow-up job (#13626)",
      "steps.runLeft":
        "runs its paging step in its follow-up job, when the server that made it left it there as it failed - the fan-out decides on the stage (#13595)",
      "this.readCreatedIncidentForFollowUp":
        "reads the incident its follow-up job's steps run on",
      "this.readCreatedIncidentForFeed":
        "reads the incident its created feed entry names, in its follow-up job",
      "this.takeOverCreated":
        "every step of an incident whose server stopped before handing them over",
      "IncidentStateTimelineService.countBy":
        "whether its first state is in already, when its steps are taken over",
      "IncidentPrivacyRuleEngineService.applyRulesToIncident":
        "who may see the incident",
      "this.createIncidentFeedAsync": "the created feed entry",
      "ChannelMembersNotAddedNotice.noteAll":
        "who its new channels could not add - nobody, when it opened none",
      "IncidentAlertService.createDeclaredFromAlertsFeedItem":
        "the alerts it was declared from",
      "IncidentAlertService.copyAlertOwnersToIncident":
        "its owners, from the alerts it was declared from - and who may see it",
      "this.handleIncidentStateChangeAsync": "its first state",
      "this.addMonitorCreateAdditions":
        "what the monitor that opened it handed over with the create (#12533)",
      "MonitorCreateAdditionsUtil.applyToIncident":
        "what the monitor that opened it handed over - the OpenStack rules' owners and labels, the notices, its criteria's member roles - when its steps are taken over (#12533)",
      "this.addOwners": "its owners",
      "this.releaseCreatedNotificationHeldForOwners":
        "its owners' created notification",
      "IncidentOwnerRuleEngineService.applyRulesToIncident": "its owners",
      "IncidentLabelRuleEngineService.applyRulesToIncident": "its labels",
      "IncidentOnCallRuleEngineService.applyRulesToIncident":
        "which on-call policies it lists",
      "this.refreshReminderSchedule":
        "reminders, which never come for a resolved incident",
      "this.linkAlertsDeclaredWithIncident": "the alerts it was declared from",
      "WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate":
        "the owners its notification rules match on as it is created (#11146)",
      "WorkspaceCreatedMessageFirst.postHeld":
        "what was posted about it while its created message waited (#11146)",
      "WorkspaceCreatedMessageFirst.hold":
        "its other messages wait for its created message, on every App server (#11198)",
      "WorkspaceCreatedMessageFirst.handOver":
        "its other messages wait for the created message its job posts, wherever it runs (#12323)",
      "this.isIncidentResolved":
        "whether it was resolved before its job ran, which then opens no channel for it (#12323)",
    },
    decidedByOngoing: [
      "this.handleIncidentWorkspaceOperationsAsync",
      "this.handleMonitorStatusChangeAsync",
      "this.disableActiveMonitoringIfManualIncident",
      "RunbookRuleEngineService.applyRulesToIncident",
      "IncidentGroupingEngineService.processIncident",
      "IncidentSlaService.createSlaForIncident",
      "AutoRemediationRuleEngineService.onIncidentCreated",
      "AiFirstResponder.onRecordCreated",
      "RunbookExecutionService.countBy",
    ],
    handedIsOngoing: [
      "AIIncidentInvestigationRunner.investigateNewIncident",
      "this.changeMonitorsForCreatedIncident",
    ],
    grouping: "IncidentGroupingEngineService.processIncident",
    onCallFanOut: "executeOnCallDutyPoliciesAsync",
  },
  {
    file: "AlertService.ts",
    stepMethods: [
      "onCreateSuccess",
      "followUpCreated",
      "runCreatedFollowUpJob",
      "takeOverCreated",
    ],
    always: {
      "followUp.handOver": "hands the rest of its steps to its follow-up job",
      "this.followUpCreated": "the rest of its steps, each decided on its own",
      "steps.run": "runs each step of its follow-up job once",
      "OnCallRulesPagingOfCreate.getForTakeOver":
        "which on-call policies it lists, as its rules paged where it was made - worked out once, kept for its follow-up job (#13626)",
      "steps.runLeft":
        "runs its paging step in its follow-up job, when the server that made it left it there as it failed - the fan-out decides on the stage (#13595)",
      "this.readCreatedAlertForFollowUp":
        "reads the alert its follow-up job's steps run on",
      "this.readSuppressingGroupingRule":
        "whether a grouping rule that notifies on the episode instead of each alert grouped it - not a person, an API key or a workflow - which skips its own notifications (#13540)",
      "this.takeOverCreated":
        "every step of an alert whose server stopped before handing them over",
      "AlertStateTimelineService.countBy":
        "whether its first state is in already, when its steps are taken over",
      "AlertPrivacyRuleEngineService.applyRulesToAlert":
        "who may see the alert",
      "this.createAlertFeedAsync": "the created feed entry",
      "ChannelMembersNotAddedNotice.noteAll":
        "who its new channels could not add - nobody, when it opened none",
      "this.handleAlertStateChangeAsync": "its first state",
      "this.addMonitorCreateAdditions":
        "what the monitor that raised it handed over with the create (#12533)",
      "MonitorCreateAdditionsUtil.applyToAlert":
        "what the monitor that raised it handed over - the OpenStack rules' owners and labels, what a data alert is about - when its steps are taken over (#12533)",
      "this.addOwners": "its owners",
      "this.releaseCreatedNotificationHeldForOwners":
        "its owners' created notification",
      "AlertOwnerRuleEngineService.applyRulesToAlert": "its owners",
      "AlertLabelRuleEngineService.applyRulesToAlert": "its labels",
      "AlertOnCallRulesOnOwnerChange.waitForOwnersOfCreate":
        "the owners its on-call rules match on (#9407)",
      "AlertOnCallRuleEngineService.applyRulesToAlert":
        "which on-call policies it lists",
      "this.refreshReminderSchedule":
        "reminders, which never come for a resolved alert",
      "WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate":
        "the owners its notification rules match on as it is created (#11146)",
      "WorkspaceCreatedMessageFirst.postHeld":
        "what was posted about it while its created message waited (#11146)",
      "WorkspaceCreatedMessageFirst.hold":
        "its other messages wait for its created message, on every App server (#11198)",
      "WorkspaceCreatedMessageFirst.handOver":
        "its other messages wait for the created message its job posts, wherever it runs (#12323)",
      "this.isAlertResolved":
        "whether it was resolved before its job ran, which then opens no channel for it (#12323)",
    },
    decidedByOngoing: [
      "this.handleAlertWorkspaceOperationsAsync",
      "RunbookRuleEngineService.applyRulesToAlert",
      "AlertGroupingEngineService.processAlert",
      "AutoRemediationRuleEngineService.onAlertCreated",
      "IncidentFollowUpCheck.onAlertOpened",
      "AiFirstResponder.onRecordCreated",
      "AlertIncidentRuleEngineService.applyRulesToAlert",
      "RunbookExecutionService.countBy",
    ],
    handedIsOngoing: ["AIAlertInvestigationRunner.investigateNewAlert"],
    grouping: "AlertGroupingEngineService.processAlert",
    onCallFanOut: "executeAlertOnCallDutyPoliciesAsync",
  },
  {
    file: "AlertEpisodeService.ts",
    stepMethods: [
      "onCreateSuccess",
      "followUpCreated",
      "runCreatedFollowUpJob",
      "takeOverCreated",
    ],
    always: {
      "firstSteps.run":
        "runs each of its first steps once, told to its follow-up job (#12531)",
      "followUp.handOver": "hands the rest of its steps to its follow-up job",
      "this.followUpCreated": "the rest of its steps, each decided on its own",
      "steps.run": "runs each step of its follow-up job once",
      "OnCallRulesPagingOfCreate.getForTakeOver":
        "which on-call policies it lists, as its rules paged where it was made - worked out once, kept for its follow-up job (#13626)",
      "steps.runLeft":
        "runs its paging step in its follow-up job, when the server that made it left it there as it failed - the fan-out decides on the stage (#13595)",
      "this.readCreatedEpisodeForFollowUp":
        "reads the episode its follow-up job's steps run on",
      "this.takeOverCreated":
        "every step of an episode whose server stopped before handing them over",
      "AlertEpisodeStateTimelineService.countBy":
        "whether its first state is in already, when its steps are taken over",
      "AlertEpisodeMemberService.findBy":
        "which of the alerts it was created with are in it, when its steps are taken over",
      "ruleInputs.ensureReady":
        "reads a grouping-rule episode's rule inputs back under its membership lock before its rules match (#13653)",
      "AlertEpisodePrivacyRuleEngineService.applyRulesToEpisode":
        "who may see the episode",
      "this.changeEpisodeState": "its first state",
      "this.createEpisodeCreatedFeed": "the created feed entry",
      "ChannelMembersNotAddedNotice.noteAll":
        "who its new channels could not add - nobody, when it opened none",
      "OwnerRuleAssignment.addOwnersPickedOnCreate":
        "the owners picked on its create form, or its grouping rule's Episode Owners (#12693)",
      "GroupingRuleEpisodeAdditionsUtil.applyToAlertEpisode":
        'the "Episode Created by grouping rule" entry its grouping rule handed over with the create (#12693)',
      "AlertEpisodeOwnerRuleEngineService.applyRulesToEpisode": "its owners",
      "AlertEpisodeLabelRuleEngineService.applyRulesToEpisode": "its labels",
      "AlertEpisodeOnCallRuleEngineService.applyRulesToEpisode":
        "which on-call policies it lists",
      "AlertEpisodeMemberService.createAlertsAddedFeedItem":
        "the entry naming the alerts it was created with",
      "WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate":
        "the owners its notification rules match on as it is created (#11188)",
      "WorkspaceCreatedMessageFirst.postHeld":
        "what was posted about it while its created message waited (#11188)",
      "WorkspaceCreatedMessageFirst.hold":
        "its other messages wait for its created message, on every App server (#11198)",
      "WorkspaceCreatedMessageFirst.handOver":
        "its other messages wait for the created message its job posts, wherever it runs (#12531)",
      "this.isEpisodeResolved":
        "whether it was resolved before its job ran, which then opens no channel for it (#12531)",
    },
    decidedByOngoing: ["this.handleEpisodeWorkspaceOperationsAsync"],
    handedIsOngoing: [],
    onCallFanOut: "executeEpisodeOnCallDutyPoliciesAsync",
  },
  {
    file: "IncidentEpisodeService.ts",
    stepMethods: [
      "onCreateSuccess",
      "followUpCreated",
      "runCreatedFollowUpJob",
      "takeOverCreated",
    ],
    always: {
      "firstSteps.run":
        "runs each of its first steps once, told to its follow-up job (#12531)",
      "followUp.handOver": "hands the rest of its steps to its follow-up job",
      "this.followUpCreated": "the rest of its steps, each decided on its own",
      "steps.run": "runs each step of its follow-up job once",
      "OnCallRulesPagingOfCreate.getForTakeOver":
        "which on-call policies it lists, as its rules paged where it was made - worked out once, kept for its follow-up job (#13626)",
      "steps.runLeft":
        "runs its paging step in its follow-up job, when the server that made it left it there as it failed - the fan-out decides on the stage (#13595)",
      "this.readCreatedEpisodeForFollowUp":
        "reads the episode its follow-up job's steps run on",
      "this.takeOverCreated":
        "every step of an episode whose server stopped before handing them over",
      "IncidentEpisodeStateTimelineService.countBy":
        "whether its first state is in already, when its steps are taken over",
      "IncidentEpisodeMemberService.findBy":
        "which of the incidents it was created with are in it, when its steps are taken over",
      "ruleInputs.ensureReady":
        "reads a grouping-rule episode's rule inputs back under its membership lock before its rules match (#13653)",
      "IncidentEpisodePrivacyRuleEngineService.applyRulesToEpisode":
        "who may see the episode",
      "this.changeEpisodeState": "its first state",
      "this.createEpisodeCreatedFeed": "the created feed entry",
      "ChannelMembersNotAddedNotice.noteAll":
        "who its new channels could not add - nobody, when it opened none",
      "OwnerRuleAssignment.addOwnersPickedOnCreate":
        "the owners picked on its create form, or its grouping rule's Episode Owners (#12693)",
      "GroupingRuleEpisodeAdditionsUtil.applyToIncidentEpisode":
        'the member roles and the "Episode Created by grouping rule" entry its grouping rule handed over with the create (#12693)',
      "IncidentEpisodeOwnerRuleEngineService.applyRulesToEpisode": "its owners",
      "IncidentEpisodeLabelRuleEngineService.applyRulesToEpisode": "its labels",
      "IncidentEpisodeOnCallRuleEngineService.applyRulesToEpisode":
        "which on-call policies it lists",
      "IncidentEpisodeMemberService.createIncidentsAddedFeedItem":
        "the entry naming the incidents it was created with",
      "WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate":
        "the owners its notification rules match on as it is created (#11188)",
      "WorkspaceCreatedMessageFirst.postHeld":
        "what was posted about it while its created message waited (#11188)",
      "WorkspaceCreatedMessageFirst.hold":
        "its other messages wait for its created message, on every App server (#11198)",
      "WorkspaceCreatedMessageFirst.handOver":
        "its other messages wait for the created message its job posts, wherever it runs (#12531)",
      "this.isEpisodeResolved":
        "whether it was resolved before its job ran, which then opens no channel for it (#12531)",
    },
    decidedByOngoing: ["this.handleEpisodeWorkspaceOperationsAsync"],
    handedIsOngoing: [],
    onCallFanOut: "executeEpisodeOnCallDutyPoliciesAsync",
  },
];

/*
 * What the on-call fan-out runs inside: it times the pages the fan-out starts
 * from the record's creation (OnCallPageTiming) and runs the fan-out it is
 * handed, so it is part of the fan-out - and the fan-out it hands back is
 * read as a step of its own (awaitedCalls).
 */
const ON_CALL_FAN_OUT_TIMING: string = "OnCallPageTiming.runAsRecordIsCreated";

const ONGOING_CONDITION: RegExp = /\bisOngoing\b/;
const PAGES_ON_CALL_CONDITION: RegExp = /\bStartingStageUtil\.pagesOnCall\(/;
const MAY_OPEN_EPISODE_OPTION: RegExp =
  /\bmayOpenEpisode:\s*StartingStageUtil\.pagesOnCall\(\s*startingStage\s*\)/;

function parse(file: string): ts.SourceFile {
  const fullPath: string = path.join(SERVICES_DIRECTORY, file);
  return ts.createSourceFile(
    fullPath,
    fs.readFileSync(fullPath, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
}

function methodOf(
  source: ts.SourceFile,
  name: string,
): ts.MethodDeclaration | undefined {
  let found: ts.MethodDeclaration | undefined = undefined;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      !found &&
      ts.isMethodDeclaration(node) &&
      node.name.getText(source) === name
    ) {
      found = node;
      return;
    }
    ts.forEachChild(node, visit);
  };

  visit(source);
  return found;
}

function eachNode(node: ts.Node, visit: (child: ts.Node) => void): void {
  visit(node);
  ts.forEachChild(node, (child: ts.Node) => {
    eachNode(child, visit);
  });
}

/*
 * The calls a callback hands back: its expression body, or what its own
 * return statements return (a function inside it returns for itself).
 */
function callsHandedBack(node: ts.Expression): Array<ts.CallExpression> {
  if (!ts.isArrowFunction(node) && !ts.isFunctionExpression(node)) {
    return [];
  }

  if (!ts.isBlock(node.body)) {
    return ts.isCallExpression(node.body) ? [node.body] : [];
  }

  const returned: Array<ts.CallExpression> = [];

  const visit: (child: ts.Node) => void = (child: ts.Node): void => {
    if (ts.isFunctionLike(child)) {
      return;
    }

    if (
      ts.isReturnStatement(child) &&
      child.expression &&
      ts.isCallExpression(child.expression)
    ) {
      returned.push(child.expression);
    }

    ts.forEachChild(child, visit);
  };

  ts.forEachChild(node.body, visit);

  return returned;
}

/*
 * The callee of every awaited call, as written: "this.addOwners" - and of
 * every call an awaited call's callback hands back, which runs as part of
 * it (the on-call fan-out, inside ON_CALL_FAN_OUT_TIMING).
 */
function awaitedCalls(
  source: ts.SourceFile,
  root: ts.Node,
): Array<{ callee: string; call: ts.CallExpression }> {
  const calls: Array<{ callee: string; call: ts.CallExpression }> = [];

  eachNode(root, (node: ts.Node) => {
    if (ts.isAwaitExpression(node) && ts.isCallExpression(node.expression)) {
      calls.push({
        callee: node.expression.expression.getText(source),
        call: node.expression,
      });

      for (const argument of node.expression.arguments) {
        for (const handedBack of callsHandedBack(argument)) {
          calls.push({
            callee: handedBack.expression.getText(source),
            call: handedBack,
          });
        }
      }
    }
  });

  return calls;
}

interface Step {
  callee: string;
  call: ts.CallExpression;
  // The method it is a step of: what decides on it is looked for in there.
  method: ts.MethodDeclaration;
}

// The awaited steps of each of the service's step methods.
function stepsOf(source: ts.SourceFile, service: ServiceSteps): Array<Step> {
  return service.stepMethods.flatMap((name: string): Array<Step> => {
    const method: ts.MethodDeclaration | undefined = methodOf(source, name);

    if (!method) {
      throw new Error(`${service.file} has no method ${name}`);
    }

    return awaitedCalls(source, method).map(
      (step: { callee: string; call: ts.CallExpression }): Step => {
        return { ...step, method: method };
      },
    );
  });
}

// Every call of `callee` in the service's step methods, awaited or not.
function callsOf(
  source: ts.SourceFile,
  service: ServiceSteps,
  callee: string,
): Array<ts.CallExpression> {
  const calls: Array<ts.CallExpression> = [];

  for (const name of service.stepMethods) {
    eachNode(methodOf(source, name)!, (node: ts.Node) => {
      if (
        ts.isCallExpression(node) &&
        node.expression.getText(source) === callee
      ) {
        calls.push(node);
      }
    });
  }

  return calls;
}

function containsReturn(node: ts.Node): boolean {
  let found: boolean = false;

  eachNode(node, (child: ts.Node) => {
    if (ts.isReturnStatement(child)) {
      found = true;
    }
  });

  return found;
}

/*
 * Whether `node` runs only on a condition that matches `condition`, within
 * `boundary`: inside an if (or a ternary) on it, or after an if on it that
 * returns.
 */
function isDecidedBy(
  source: ts.SourceFile,
  node: ts.Node,
  boundary: ts.Node,
  condition: RegExp,
): boolean {
  let child: ts.Node = node;
  let current: ts.Node | undefined = node.parent;

  while (current && child !== boundary) {
    if (
      ts.isIfStatement(current) &&
      child !== current.expression &&
      condition.test(current.expression.getText(source))
    ) {
      return true;
    }

    if (
      ts.isConditionalExpression(current) &&
      child !== current.condition &&
      condition.test(current.condition.getText(source))
    ) {
      return true;
    }

    if (ts.isBlock(current)) {
      for (const statement of current.statements) {
        if (statement === child) {
          break;
        }

        if (
          ts.isIfStatement(statement) &&
          condition.test(statement.expression.getText(source)) &&
          containsReturn(statement.thenStatement)
        ) {
          return true;
        }
      }
    }

    if (current === boundary) {
      break;
    }

    child = current;
    current = current.parent;
  }

  return false;
}

describe.each(SERVICES)(
  "$file: what a create sets off",
  (service: ServiceSteps) => {
    const source: ts.SourceFile = parse(service.file);
    const onCreateSuccess: ts.MethodDeclaration | undefined = methodOf(
      source,
      "onCreateSuccess",
    );
    const onBeforeCreate: ts.MethodDeclaration | undefined = methodOf(
      source,
      "onBeforeCreate",
    );

    test("onBeforeCreate reads where the record starts from the state service, and hands it on", () => {
      expect(onBeforeCreate).toBeDefined();
      const text: string = onBeforeCreate!.getText(source);

      expect(text).toMatch(/StateService\.getStartingState\(/);
      expect(text).toMatch(/startingStage: startingStage/);
      // No comparison of its own: the rule lives in StartingStage.
      expect(text).not.toMatch(/\.order\b/);
      expect(text).not.toMatch(/isResolvedState|isAcknowledgedState/);
    });

    test("onCreateSuccess reads the stage onBeforeCreate handed over", () => {
      expect(onCreateSuccess).toBeDefined();
      expect(onCreateSuccess!.getText(source)).toMatch(
        /StartingStageUtil\.fromCarryForward\(\s*onCreate\.carryForward,?\s*\)/,
      );
    });

    test("every awaited step is decided for a record created already acknowledged or resolved", () => {
      const known: Set<string> = new Set<string>([
        ...Object.keys(service.always),
        ...service.decidedByOngoing,
        ...service.handedIsOngoing,
        `this.${service.onCallFanOut}`,
        ON_CALL_FAN_OUT_TIMING,
      ]);

      const undecided: Array<string> = stepsOf(source, service)
        .map((step: { callee: string }): string => {
          return step.callee;
        })
        .filter((callee: string): boolean => {
          return !known.has(callee);
        });

      expect(undecided).toEqual([]);
    });

    test("the steps that answer a live problem run only for a record that does not start resolved", () => {
      const steps: Array<Step> = stepsOf(source, service).filter(
        (step: Step): boolean => {
          return service.decidedByOngoing.includes(step.callee);
        },
      );

      // Each listed step is still there to decide on.
      expect(
        Array.from(
          new Set(
            steps.map((step: { callee: string }): string => {
              return step.callee;
            }),
          ),
        ).sort(),
      ).toEqual([...service.decidedByOngoing].sort());

      const ungated: Array<string> = steps
        .filter((step: Step): boolean => {
          return !isDecidedBy(
            source,
            step.call,
            step.method,
            ONGOING_CONDITION,
          );
        })
        .map((step: { callee: string }): string => {
          return step.callee;
        });

      expect(ungated).toEqual([]);
    });

    test("the steps handed whether the record starts resolved get it as an argument", () => {
      // Each is still a step, awaited somewhere...
      expect(
        Array.from(
          new Set(
            stepsOf(source, service)
              .filter((step: Step): boolean => {
                return service.handedIsOngoing.includes(step.callee);
              })
              .map((step: Step): string => {
                return step.callee;
              }),
          ),
        ).sort(),
      ).toEqual([...service.handedIsOngoing].sort());

      // ...and every call of it, awaited or handed on, is told.
      for (const callee of service.handedIsOngoing) {
        for (const call of callsOf(source, service, callee)) {
          expect(
            call.arguments
              .map((argument: ts.Expression): string => {
                return argument.getText(source);
              })
              .join(" "),
          ).toMatch(ONGOING_CONDITION);
        }
      }
    });

    if (service.grouping) {
      test("grouping may open or reopen an episode only for a record that pages", () => {
        const calls: Array<ts.CallExpression> = callsOf(
          source,
          service,
          service.grouping!,
        );

        // Where it is made, and when its steps are taken over.
        expect(calls.length).toBeGreaterThan(0);

        for (const call of calls) {
          expect(call.arguments).toHaveLength(2);
          expect(call.arguments[1]!.getText(source)).toMatch(
            MAY_OPEN_EPISODE_OPTION,
          );
        }
      });
    }

    test("the steps that run for every record are not held back by the stage", () => {
      const held: Array<string> = stepsOf(source, service)
        .filter((step: Step): boolean => {
          return Object.prototype.hasOwnProperty.call(
            service.always,
            step.callee,
          );
        })
        .filter((step: Step): boolean => {
          return isDecidedBy(source, step.call, step.method, ONGOING_CONDITION);
        })
        .map((step: { callee: string }): string => {
          return step.callee;
        });

      expect(held).toEqual([]);
    });

    test("the on-call fan-out takes the stage and pages only a record that starts open", () => {
      const fanOut: ts.MethodDeclaration | undefined = methodOf(
        source,
        service.onCallFanOut,
      );

      expect(fanOut).toBeDefined();
      expect(
        fanOut!.parameters.map((parameter: ts.ParameterDeclaration): string => {
          return parameter.name.getText(source);
        }),
      ).toContain("startingStage");

      const executions: Array<ts.CallExpression> = [];

      eachNode(source, (node: ts.Node) => {
        if (
          ts.isCallExpression(node) &&
          node.expression.getText(source) ===
            "OnCallDutyPolicyService.executePolicy"
        ) {
          executions.push(node);
        }
      });

      expect(executions.length).toBeGreaterThan(0);

      for (const execution of executions) {
        // Only inside the fan-out...
        expect(
          fanOut!.getStart(source) <= execution.getStart(source) &&
            execution.getEnd() <= fanOut!.getEnd(),
        ).toBe(true);

        // ...and only once pagesOnCall said so.
        expect(
          isDecidedBy(source, execution, fanOut!, PAGES_ON_CALL_CONDITION),
        ).toBe(true);
      }
    });

    test("the fan-out leaves the line saying nobody was paged to OnCallNotRunOnCreate", () => {
      const fanOut: ts.MethodDeclaration | undefined = methodOf(
        source,
        service.onCallFanOut,
      );

      const lines: Array<ts.CallExpression> = [];

      eachNode(fanOut!, (node: ts.Node) => {
        if (
          ts.isCallExpression(node) &&
          node.expression.getText(source) ===
            "OnCallNotRunOnCreate.createFeedItem"
        ) {
          lines.push(node);
        }
      });

      expect(lines).toHaveLength(1);

      // Only for a record that does not page.
      expect(
        isDecidedBy(source, lines[0]!, fanOut!, PAGES_ON_CALL_CONDITION),
      ).toBe(true);

      // No line of its own, anywhere in the service.
      expect(source.getText()).not.toMatch(
        /OnCallNotRunOnCreate\.getFeedMarkdown\(/,
      );
    });

    test("onCreateSuccess hands the stage to the on-call fan-out", () => {
      const fanOutCalls: Array<ts.CallExpression> = awaitedCalls(
        source,
        onCreateSuccess!,
      )
        .filter((step: { callee: string }): boolean => {
          return step.callee === `this.${service.onCallFanOut}`;
        })
        .map((step: { call: ts.CallExpression }): ts.CallExpression => {
          return step.call;
        });

      expect(fanOutCalls).toHaveLength(1);

      // And so does every other step method that pages: a take-over's.
      for (const call of callsOf(
        source,
        service,
        `this.${service.onCallFanOut}`,
      )) {
        expect(
          call.arguments.map((argument: ts.Expression): string => {
            return argument.getText(source);
          }),
        ).toContain("startingStage");
      }
    });

    test("the page timing the fan-out runs inside runs the fan-out, and nothing else", () => {
      const timings: Array<ts.CallExpression> = stepsOf(source, service)
        .filter((step: Step): boolean => {
          return step.callee === ON_CALL_FAN_OUT_TIMING;
        })
        .map((step: Step): ts.CallExpression => {
          return step.call;
        });

      for (const timing of timings) {
        expect(
          timing.arguments
            .flatMap(callsHandedBack)
            .map((call: ts.CallExpression): string => {
              return call.expression.getText(source);
            }),
        ).toEqual([`this.${service.onCallFanOut}`]);
      }
    });
  },
);

describe.each(["AlertEpisodeService.ts", "IncidentEpisodeService.ts"])(
  "%s: resolvedAt follows the stage",
  (file: string) => {
    test("onBeforeCreate stamps resolvedAt exactly when the episode starts resolved - the one rule's resolved, as its first timeline row reads it - with no lookup of its own", () => {
      const source: ts.SourceFile = parse(file);
      const text: string = methodOf(source, "onBeforeCreate")!.getText(source);

      expect(text).toMatch(
        /if \(pickedStart\?\.stage === StartingStage\.Resolved\) \{\s*createBy\.data\.resolvedAt = /,
      );
      expect(text).not.toMatch(/isResolved\w*State\(/);
    });
  },
);

describe("IncidentService.ts: whether an incident holds its monitors", () => {
  const source: ts.SourceFile = parse("IncidentService.ts");

  test("onBeforeCreate records it from where the incident starts, whatever the write sent", () => {
    const text: string = methodOf(source, "onBeforeCreate")!.getText(source);

    expect(text).toMatch(
      /createBy\.data\.holdsMonitors = StartingStageUtil\.isOngoing\(startingStage\);/,
    );
  });

  test("the first state no longer carries a signal of its own: the column says it", () => {
    expect(source.getText()).not.toMatch(/neverHeldItsMonitors/);
    expect(source.getText()).not.toMatch(
      /INCIDENT_NEVER_HELD_ITS_MONITORS_KEY/,
    );
  });

  test("it is recorded as OneUptime, never through the caller's permissions or hooks", () => {
    const text: string = methodOf(source, "recordHoldsMonitors")!.getText(
      source,
    );

    expect(text).toMatch(/isRoot: true/);
    expect(text).toMatch(/ignoreHooks: true/);
  });
});

describe("IncidentStateTimelineService.ts: which resolve gives the monitors back", () => {
  const timelineSource: ts.SourceFile = ts.createSourceFile(
    "IncidentStateTimelineService.ts",
    fs.readFileSync(
      path.join(SERVICES_DIRECTORY, "IncidentStateTimelineService.ts"),
      "utf8",
    ),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );

  test("only a resolve gives monitors back, and only the monitors the incident holds - then it holds nothing", () => {
    const onCreateSuccess: ts.MethodDeclaration = methodOf(
      timelineSource,
      "onCreateSuccess",
    )!;

    const giveBacks: Array<ts.CallExpression> = [];
    const releases: Array<ts.CallExpression> = [];

    eachNode(onCreateSuccess, (node: ts.Node) => {
      if (!ts.isCallExpression(node)) {
        return;
      }

      const callee: string = node.expression.getText(timelineSource);

      if (callee === "IncidentService.markMonitorsActiveForMonitoring") {
        giveBacks.push(node);
      }

      if (callee === "IncidentService.recordHoldsMonitors") {
        releases.push(node);
      }
    });

    expect(giveBacks).toHaveLength(1);
    expect(releases).toHaveLength(1);

    // A resolve: the move of the current state into a resolved one.
    expect(
      isDecidedBy(
        timelineSource,
        giveBacks[0]!,
        onCreateSuccess,
        /\bresolvesIncident\b/,
      ),
    ).toBe(true);

    // Of what it holds - null (from before it was recorded) gives back too.
    for (const call of [giveBacks[0]!, releases[0]!]) {
      expect(
        isDecidedBy(
          timelineSource,
          call,
          onCreateSuccess,
          /holdsMonitors !== false/,
        ),
      ).toBe(true);
    }

    // And from then on it holds nothing.
    expect(releases[0]!.getText(timelineSource)).toMatch(
      /holdsMonitors: false/,
    );
    expect(giveBacks[0]!.getStart(timelineSource)).toBeLessThan(
      releases[0]!.getStart(timelineSource),
    );

    // Read off the incident, not off the timeline's rows.
    expect(onCreateSuccess.getText(timelineSource)).not.toMatch(
      /isFirstStateOfIncidentDeclaredResolved|INCIDENT_NEVER_HELD_ITS_MONITORS_KEY/,
    );
  });

  test("a resolve is decided by the one rule: into a resolved state, from one that is not, for the current row", () => {
    const text: string = methodOf(timelineSource, "onCreateSuccess")!.getText(
      timelineSource,
    );

    expect(text).toMatch(
      /const resolvesIncident: boolean =\s*!createdItem\.endsAt && isResolved && !previousStateWasResolved;/,
    );
    expect(text).toMatch(/ResolvedStateUtil\.isResolved\(/);
  });
});

describe("the guard's own detector", () => {
  const sample: ts.SourceFile = ts.createSourceFile(
    "sample.ts",
    `
    class Sample {
      async onCreateSuccess() {
        Promise.resolve()
          .then(async () => {
            if (!isOngoing) {
              return;
            }
            await Guarded.byEarlyReturn();
          })
          .then(async () => {
            if (a && isOngoing) {
              await Guarded.byIf();
            }
            await NotGuarded.after();
          })
          .then(async () => {
            const x = isOngoing ? await Guarded.byTernary() : null;
            await NotGuarded.plain();
          });
      }
    }
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );

  const method: ts.MethodDeclaration = methodOf(sample, "onCreateSuccess")!;

  test.each([
    ["Guarded.byEarlyReturn", true],
    ["Guarded.byIf", true],
    ["Guarded.byTernary", true],
    ["NotGuarded.after", false],
    ["NotGuarded.plain", false],
  ] as Array<[string, boolean]>)(
    "%s decided by isOngoing: %s",
    (callee: string, expected: boolean) => {
      const step: { callee: string; call: ts.CallExpression } | undefined =
        awaitedCalls(sample, method).find(
          (candidate: { callee: string }): boolean => {
            return candidate.callee === callee;
          },
        );

      expect(step).toBeDefined();
      expect(isDecidedBy(sample, step!.call, method, ONGOING_CONDITION)).toBe(
        expected,
      );
    },
  );
});
