import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";

/*
 * Source wiring of "Declare Incident" in an alert's header, and of
 * acknowledging the alerts an incident is declared from. App has no renderer,
 * so the files are read as text and only the invariants that would silently
 * break the feature - or its permission and privacy guarantees - if they
 * drifted are pinned:
 *
 *   - the alert header offers the action whatever state the alert is in
 *     (resolved included), gated on creating the incident and then the link,
 *     hidden while permissions are unknown, and navigating to the prefilled
 *     create page; the other event headers do not grow it. The headers
 *     may carry the page's own actions after it - the Join call button of
 *     the event's video call - but only the alert header builds one;
 *   - EventStatusPanel renders non-state actions after the state actions and
 *     before "More actions", neutral, never counted as state actions, and
 *     counts them in the room the actions need beside the pills (the header
 *     lays itself out by its own width);
 *   - the create page only asks the server to acknowledge the alerts when it
 *     is also linking them and the box is offered, allowed and ticked, its
 *     two extra reads can never take the page down, and the incidents an
 *     alert is already linked to open in a new tab, under a note worded by
 *     whether every alert or only some are linked;
 *   - the server refuses an impossible acknowledgement before the incident
 *     number is taken, checks the caller's right to change the state of the
 *     alerts it will acknowledge - only those not acknowledged yet - before
 *     anything is written as root, writes exactly those alerts a few at a
 *     time, and never makes the request wait for (or fail because of) the
 *     acknowledgements.
 *
 * The behaviour behind these is covered by jsdom tests in Common
 * (EventStatusPanel, ChangeAlertState, the create page), by the service tests
 * (IncidentAlertService, IncidentCreateFromAlerts) and by the offline
 * EventOverview Playwright suite.
 */

const APP_ROOT: string = path.join(__dirname, "../..");
const PACKAGES_ROOT: string = path.join(APP_ROOT, "..");
const REPO_ROOT: string = path.join(PACKAGES_ROOT, "..");
const DASHBOARD_SRC: string = path.join(APP_ROOT, "FeatureSet/Dashboard/src");
const COMMON_ROOT: string = path.join(PACKAGES_ROOT, "Common");
const RUST_INCIDENT_RECORDS_HOOKS: string = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-incidents/src/hooks/records",
);

const ALERT_CHANGE_STATE: string = "Components/Alert/ChangeState.tsx";
const DECLARE_FROM_ALERT: string =
  "Components/Alert/DeclareIncidentFromAlert.ts";
const BULK_HOOK: string = "Components/Alert/BulkIncidentLinkActions.tsx";
const EVENT_STATUS_PANEL: string = "Components/EventView/EventStatusPanel.tsx";
const EVENT_STATE_MENU: string = "Components/EventView/EventStateMenu.ts";
const ACKNOWLEDGE_ON_DECLARE: string =
  "Components/Incident/AcknowledgeAlertsOnDeclare.ts";
const ALERT_OVERVIEW_PAGE: string = "Pages/Alerts/View/Index.tsx";
const ALERT_LINKED_INCIDENTS_PAGE: string = "Pages/Alerts/View/Incidents.tsx";
const CREATE_PAGE: string = "Pages/Incidents/Create.tsx";

// The other headers built on EventStatusPanel: none of them declares incidents.
const OTHER_EVENT_HEADERS: Array<string> = [
  "Components/Incident/ChangeState.tsx",
  "Components/IncidentEpisode/ChangeState.tsx",
  "Components/AlertEpisode/ChangeState.tsx",
  "Components/ScheduledMaintenance/ChangeState.tsx",
];

const INCIDENT_ALERT_LINK_TYPES: string = "Types/Incident/IncidentAlertLink.ts";

function stripComments(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|\s)\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

function readRaw(relativePath: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8");
}

// Comments removed (they may legitimately mention anything), whitespace squashed.
function readCode(relativePath: string): string {
  return stripComments(readRaw(relativePath));
}

// Comments and all whitespace removed, so Prettier can reflow freely.
function dense(relativePath: string): string {
  return readCode(relativePath).replace(/\s+/g, "");
}

// The same, for a file under packages/Common.
function denseCommon(relativePath: string): string {
  return stripComments(
    fs.readFileSync(path.join(COMMON_ROOT, relativePath), "utf8"),
  ).replace(/\s+/g, "");
}

/*
 * The source between two markers. Throws rather than returning empty: a
 * marker that moved would otherwise let every assertion below pass vacuously.
 */
function sectionBetween(source: string, start: string, end: string): string {
  const startsAt: number = source.indexOf(start);

  if (startsAt < 0) {
    throw new Error(`Expected to find ${start}`);
  }

  const from: number = startsAt + start.length;
  const to: number = source.indexOf(end, from);

  if (to < 0) {
    throw new Error(`Expected to find ${end} after ${start}`);
  }

  return source.slice(from, to);
}

/*
 * The inside of the block that opens at `openAt` (which must be a "{"), by
 * counting braces. Dense source has no comments left, and the files read here
 * hold no unbalanced brace inside a string.
 */
function blockAt(source: string, openAt: number): string {
  if (source[openAt] !== "{") {
    throw new Error(`Expected a "{" at ${openAt}`);
  }

  let depth: number = 0;

  for (let index: number = openAt; index < source.length; index++) {
    const character: string = source[index]!;

    if (character === "{") {
      depth++;
    } else if (character === "}") {
      depth--;

      if (depth === 0) {
        return source.slice(openAt + 1, index);
      }
    }
  }

  throw new Error(`Unbalanced block at ${openAt}`);
}

/*
 * The body of the function that starts at `marker`: the block opened by the
 * first `opener` after it (default: an arrow function's "=>{").
 */
function bodyOf(
  source: string,
  marker: string,
  opener: string = "=>{",
): string {
  const startsAt: number = source.indexOf(marker);

  if (startsAt < 0) {
    throw new Error(`Expected to find ${marker}`);
  }

  const openerAt: number = source.indexOf(opener, startsAt);

  if (openerAt < 0) {
    throw new Error(`Expected to find ${opener} after ${marker}`);
  }

  return blockAt(source, openerAt + opener.length - 1);
}

function countOf(source: string, needle: string): number {
  return source.split(needle).length - 1;
}

describe("Declare Incident in the alert header", () => {
  test("ChangeAlertState builds the action from the alert id and hands it to the panel", () => {
    const code: string = dense(ALERT_CHANGE_STATE);

    expect(code).toContain(
      'import{getDeclareIncidentFromAlertAction}from"./DeclareIncidentFromAlert";',
    );
    /*
     * With what the reader holds on the alert when it is private: the link to
     * the new incident is a part of it (PrivateRecordScope).
     */
    expect(code).toContain(
      "constdeclareIncidentAction:EventPanelAction|null=getDeclareIncidentFromAlertAction(props.alertId,privateRecordOptions);",
    );
    // Declare Incident first, then the page's own (its video call's Join call).
    expect(code).toContain(
      "constsecondaryActions:Array<EventPanelAction>=[...(declareIncidentAction?[declareIncidentAction]:[]),...(props.secondaryActions||[]),];",
    );
    // Built once, handed over once.
    expect(countOf(code, "getDeclareIncidentFromAlertAction(")).toBe(1);
    expect(countOf(code, "secondaryActions=")).toBe(1);

    const panelProps: string = sectionBetween(
      code,
      "<EventStatusPanel",
      "headerNotice=",
    );

    expect(panelProps).toContain("actions={getActions()}");
    expect(panelProps).toContain("secondaryActions={secondaryActions}");
  });

  /*
   * getActions() returns nothing for a resolved alert. The declare action is
   * built outside it, so a resolved alert keeps it - declaring after the fact
   * (for a postmortem, say) is allowed everywhere else too.
   */
  test("builds the action outside the state actions, so a resolved alert keeps it", () => {
    const code: string = dense(ALERT_CHANGE_STATE);
    const stateActions: string = bodyOf(code, "constgetActions:");

    expect(stateActions.startsWith("if(isResolved){return[];}")).toBe(true);
    expect(stateActions).not.toContain("Declare");
    expect(stateActions).not.toContain("secondaryActions");
    expect(stateActions).not.toContain("declareIncidentAction");

    // Nothing about the alert's state decides whether it is offered.
    const declareAt: number = code.indexOf("constdeclareIncidentAction:");
    const declaration: string = code.slice(
      declareAt,
      code.indexOf("constisAcknowledgeTarget:", declareAt),
    );

    expect(declaration).not.toContain("isResolved");
    expect(declaration).not.toContain("isAcknowledged");
    expect(declaration).not.toContain("currentAlertState");
    expect(code.indexOf("constdeclareIncidentAction:")).toBeGreaterThan(
      code.indexOf("constgetActions:"),
    );
  });

  test("keeps Acknowledge and Resolve as the state actions", () => {
    const stateActions: string = bodyOf(
      dense(ALERT_CHANGE_STATE),
      "constgetActions:",
    );

    expect(stateActions).toContain('label:"Acknowledge"');
    expect(stateActions).toContain('id:"alert-acknowledge-btn"');
    expect(countOf(stateActions, 'label:"Resolve"')).toBe(2);
  });

  test("the loading placeholder holds three buttons: Acknowledge, Resolve and Declare Incident", () => {
    const placeholder: string = sectionBetween(
      dense(ALERT_CHANGE_STATE),
      "exportconstAlertStatePlaceholder:",
      "constChangeAlertState:",
    );

    // The shared header skeleton, at the alert header's own size.
    expect(placeholder).toContain(
      '<EventHeaderSkeletontestId="alert-state-placeholder"loadingText="Loadingalertstatus"buttonCount={3}factCount={4}/>',
    );
    // Its third button is as wide as Declare Incident.
    expect(dense("Components/EventView/EventHeaderSkeleton.tsx")).toContain(
      'constBUTTON_WIDTHS:Array<string>=["w-32","w-24","w-36","w-28"];',
    );
  });

  test("gates on creating the incident first, then the link", () => {
    const code: string = dense(DECLARE_FROM_ALERT);
    const gate: string = bodyOf(
      code,
      "exportconstgetDeclareIncidentFromAlertsGate:",
    );

    const incidentCheck: string =
      "constincidentGate:PermissionGateResult=PermissionGate.check(newIncident(),ModelAction.Create,);";
    const earlyReturn: string =
      "if(!incidentGate.isAllowed){returnincidentGate;}";
    // The link is a part of the alert: held to a private alert's owners.
    const linkCheck: string =
      "returnPermissionGate.check(newIncidentAlert(),ModelAction.Create,linkOptions,);";

    expect(gate.indexOf(incidentCheck)).toBe(0);
    expect(gate.indexOf(earlyReturn)).toBeGreaterThan(
      gate.indexOf(incidentCheck),
    );
    expect(gate.indexOf(linkCheck)).toBeGreaterThan(gate.indexOf(earlyReturn));
    // No other gate joins in.
    expect(countOf(gate, "PermissionGate.check(")).toBe(2);
  });

  test("hides the action while the answer is unknown, and locks it with the reason otherwise", () => {
    const action: string = bodyOf(
      dense(DECLARE_FROM_ALERT),
      "exportconstgetDeclareIncidentFromAlertAction:",
    );

    const gateCall: string =
      "constgate:PermissionGateResult=getDeclareIncidentFromAlertsGate(linkOptions);";
    const hidden: string =
      "if(!gate.isAllowed&&!gate.disabledReason){returnnull;}";
    const locked: string =
      "if(!gate.isAllowed){return{...action,isDisabled:true,tooltip:gate.disabledReason,onClick:()=>{},};}returnaction;";

    expect(action.indexOf(gateCall)).toBe(0);
    expect(action.indexOf(hidden)).toBeGreaterThan(action.indexOf(gateCall));
    expect(action.indexOf("constaction:EventPanelAction={")).toBeGreaterThan(
      action.indexOf(hidden),
    );
    expect(action.endsWith(locked)).toBe(true);
  });

  test("is the Declare Incident button: its id, the shared title, the alert icon, and the prefilled create page", () => {
    const code: string = dense(DECLARE_FROM_ALERT);
    const action: string = bodyOf(
      code,
      "exportconstgetDeclareIncidentFromAlertAction:",
    );

    expect(code).toContain(
      'exportconstDECLARE_INCIDENT_FROM_ALERT_BUTTON_ID:string="alert-declare-incident-btn";',
    );
    expect(code).toContain(
      'import{DECLARE_INCIDENT_ACTION_TITLE,getDeclareIncidentFromAlertsRoute,}from"./BulkIncidentLinkActions";',
    );
    expect(action).toContain(
      "constaction:EventPanelAction={id:DECLARE_INCIDENT_FROM_ALERT_BUTTON_ID,label:DECLARE_INCIDENT_ACTION_TITLE,icon:IconProp.Alert,onClick:()=>{Navigation.navigate(getDeclareIncidentFromAlertsRoute([alertId.toString()]),);},};",
    );

    // The same title, icon and route as the bulk action and the Linked Incidents page.
    expect(dense(BULK_HOOK)).toContain(
      'exportconstDECLARE_INCIDENT_ACTION_TITLE:string="DeclareIncident";',
    );
    expect(dense(ALERT_LINKED_INCIDENTS_PAGE)).toContain(
      'title:"DeclareIncident",buttonStyle:ButtonStyleType.NORMAL,icon:IconProp.Alert,onClick:()=>{Navigation.navigate(getDeclareIncidentFromAlertsRoute([modelId.toString()]),);},',
    );
  });

  test("costs the header no request", () => {
    const code: string = dense(DECLARE_FROM_ALERT);

    expect(code).not.toContain("ModelAPI");
    expect(code).not.toContain("API.");
    expect(code).not.toContain("await");
    expect(code).not.toContain("useEffect");
  });

  test("reaches the alert overview through ChangeAlertState, which still loads no links", () => {
    const overview: string = readCode(ALERT_OVERVIEW_PAGE);

    expect(dense(ALERT_OVERVIEW_PAGE)).toContain(
      'importChangeAlertStatefrom"../../../Components/Alert/ChangeState";',
    );
    expect(dense(ALERT_OVERVIEW_PAGE)).toContain(
      "<ChangeAlertStatealertId={modelId}",
    );
    expect(overview).not.toContain("IncidentAlert");
    expect(overview).not.toContain("DeclareIncidentFromAlert");
    /*
     * The header actions the page adds are its video call's Join call and
     * Open in Slack / Microsoft Teams - links out, not a way to declare.
     */
    expect(countOf(dense(ALERT_OVERVIEW_PAGE), "secondaryActions=")).toBe(1);
    expect(dense(ALERT_OVERVIEW_PAGE)).toContain(
      "secondaryActions={[...passOn.actions,...heroPostUpdate.actions,...(joinVideoCallAction?[joinVideoCallAction]:[]),...getOpenInChatActions(channelLinks),]}",
    );
  });

  test.each(OTHER_EVENT_HEADERS)("%s does not offer it", (file: string) => {
    const code: string = dense(file);

    expect(code).toContain("<EventStatusPanel");
    // It may pass on the page's own header actions, but builds none.
    expect(code).not.toContain("constsecondaryActions");
    expect(code).not.toContain("DeclareIncidentFromAlert");
    expect(code).not.toContain("alert-declare-incident-btn");
  });
});

describe("EventStatusPanel secondary actions", () => {
  test("are a typed prop of their own, not state actions", () => {
    const code: string = dense(EVENT_STATUS_PANEL);

    expect(code).toContain(
      "exportinterfaceEventPanelAction{id:string;label:string;icon?:IconProp|undefined;onClick:()=>void;isDisabled?:boolean|undefined;tooltip?:string|undefined;shortcutKey?:string|undefined;href?:string|undefined;menuItems?:Array<EventPanelMenuItem>|undefined;}",
    );
    expect(code).toContain(
      "exportinterfaceEventPanelMenuItem{id:string;label:string;icon?:IconProp|undefined;onClick:()=>void;}",
    );
    expect(code).toContain(
      "secondaryActions?:Array<EventPanelAction>|undefined;",
    );
  });

  test("render after the state actions and before the More actions menu, whatever the state", () => {
    const code: string = dense(EVENT_STATUS_PANEL);
    const group: string = sectionBetween(
      code,
      'aria-label={translateLabel("Eventactions")}',
      "</section>",
    );

    // Unconditional: shown even when no state action is left (a resolved alert).
    expect(code).toContain(
      "constsecondaryActions:Array<EventPanelAction>=props.secondaryActions||[];",
    );
    expect(group).toContain(
      "{stateActions.map((action:EventStateAction)=>{returngetActionButton(action);})}{secondaryActions.map((action:EventPanelAction)=>{returngetSecondaryActionButton(action);})}</div>):(<></>)}{moreMenu?(",
    );
    expect(countOf(code, "getSecondaryActionButton(action)")).toBe(1);
    // The state actions are only held back by who may change the state.
    expect(code).toContain(
      "conststateActions:Array<EventStateAction>=isStateChangeHidden?[]:props.actions;",
    );
  });

  test("never hide a state from the More actions menu", () => {
    const code: string = dense(EVENT_STATUS_PANEL);

    /*
     * The menu offers the states the shared rule lets the record move into
     * (EventStateMenu), less only those a state action's button offers. Its
     * states are the panel's: an archived one only while the record is in
     * it (Common/Utils/ArchivableValues), never one to move to.
     */
    expect(code).toContain(
      "conststates:Array<EventStateItem>=props.states.filter((state:EventStateItem):boolean=>{return!state.isArchived||state.id===props.currentStateId;},);",
    );
    expect(code).toContain(
      "conststatesForMenu:Array<EventStateItem>=getEventStateMenuStates({list:props.stateList,states:states,currentStateId:props.currentStateId,buttonStateIds:props.actions.map((action:EventStateAction):string=>{returnaction.stateId;}),});",
    );

    const menuRules: string = sectionBetween(
      code,
      "conststatesForMenu:",
      "constsecondaryActions:",
    );

    expect(menuRules).not.toContain("secondaryActions");
    expect(menuRules).not.toContain("EventPanelAction");
    expect(dense(EVENT_STATE_MENU)).not.toContain("secondaryActions");
    expect(dense(EVENT_STATE_MENU)).not.toContain("EventPanelAction");
  });

  test("are neutral buttons that obey the panel's disabled state and never change state", () => {
    const button: string = bodyOf(
      dense(EVENT_STATUS_PANEL),
      "constgetSecondaryActionButton:",
    );

    expect(button).toContain(
      "consttranslatedActionLabel:string=translateLabel(action.label);",
    );
    expect(dense(EVENT_STATUS_PANEL)).toContain(
      "consttranslateLabel:(label:string)=>string=(label:string):string=>{returntranslateString(label)||label;};",
    );
    expect(button).toContain(
      "constisDisabled:boolean=Boolean(props.isDisabled||action.isDisabled);",
    );
    expect(button).toContain(
      "onClick={()=>{if(isDisabled){return;}action.onClick();}}",
    );
    expect(button).toContain(
      "getEventHeaderButtonClassName({isPrimary:false,isLocked:isDisabled,})",
    );
    expect(button).not.toContain("isPrimary:true");
    // Locked only by itself or the panel, never by who may change the state.
    expect(button).not.toContain("stateChangeLockReason");
    expect(button).not.toContain("onActionClick");
    expect(button).not.toContain("onStateSelect");
  });

  test("put a locked action's reason on a focusable wrapper, since a disabled button shows no tooltip", () => {
    const button: string = bodyOf(
      dense(EVENT_STATUS_PANEL),
      "constgetSecondaryActionButton:",
    );

    expect(button).toContain(
      "consthasReachableTooltip:boolean=isDisabled&&Boolean(translatedTooltip);",
    );
    expect(button).toContain("if(!hasReachableTooltip){returnbutton;}");
    expect(button).toContain(
      "return(<Tooltipkey={action.id}text={translatedTooltip}>",
    );
    expect(button).toContain(
      "tabIndex={0}data-testid={`${action.id}-disabled-wrapper`}>{button}</span></Tooltip>);",
    );
  });
});

/*
 * The alert header holds three actions. Beside a side menu how wide the
 * header is says nothing about the window, so the header is a size
 * container: its actions sit beside the pills from the width they need -
 * worked out from every action's words, Declare Incident's included - and
 * under the title below it, never squeezing the title (EventHeaderLayout).
 */
describe("EventStatusPanel layout by its own width", () => {
  test("builds one actions group, placed by the top row's classes", () => {
    const code: string = dense(EVENT_STATUS_PANEL);

    expect(countOf(code, 'aria-label={translateLabel("Eventactions")}')).toBe(
      1,
    );
    expect(code).toContain(
      '<divclassName={topRow.actions}role="group"aria-label={translateLabel("Eventactions")}data-testid={EVENT_HEADER_TEST_IDS.actions}>',
    );
    expect(code).not.toContain("getActionsCluster");
  });

  test("counts Declare Incident in the room the actions need beside the pills", () => {
    const code: string = dense(EVENT_STATUS_PANEL);

    expect(code).toContain(
      "...secondaryActions.map((action:EventPanelAction):EventHeaderActionWidthInput=>{return{label:translateLabel(action.label),hasIcon:Boolean(action.icon),hasMenu:Boolean(action.menuItems&&action.menuItems.length>0),};},)",
    );
    expect(code).toContain(
      "constbesideWidthRem:number|null=getEventHeaderActionsBesideWidth({identifier:props.identifier,pills:pillTexts,hasPillIcon:Boolean(props.isPrivate),actions:actionWidths,hasMore:hasMore,});",
    );
    expect(code).toContain(
      "consttopRow:EventHeaderTopRowClassNames=getEventHeaderTopRowClassNames({besideWidthRem:besideWidthRem,hasMore:hasMore,});",
    );
  });

  test("lays nothing out by the window's breakpoints", () => {
    const panel: string = readCode(EVENT_STATUS_PANEL);
    const layout: string = readCode(
      "Components/EventView/EventHeaderLayout.ts",
    );
    const windowBreakpoint: RegExp = /(^|[\s"`])(md|lg|xl|2xl):/;

    expect(windowBreakpoint.test(panel)).toBe(false);
    expect(windowBreakpoint.test(layout)).toBe(false);
    // The phone gutter is the only window width the header follows.
    expect(layout).toContain('"px-4 py-4 sm:px-5"');
  });
});

describe("the create-incident page asking to acknowledge the alerts", () => {
  test("sends the acknowledge key only while linking alerts, and only when it will acknowledge them", () => {
    const code: string = dense(CREATE_PAGE);
    const onBeforeCreate: string = bodyOf(
      code,
      "onBeforeCreate={async(item:Incident,miscDataProps:JSONObject,formValues:JSONObject,):Promise<Incident>=>{",
    );
    const linkingBranch: string = bodyOf(
      onBeforeCreate,
      "if(alertsToLink.length>0)",
      "){",
    );

    expect(linkingBranch).toContain(
      "miscDataProps[INCIDENT_ALERT_IDS_TO_LINK_KEY]=alertsToLink.map(",
    );
    expect(linkingBranch).toContain(
      "if(willAcknowledgeAlerts){miscDataProps[INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY]=true;}",
    );

    // Nowhere else: not outside that branch, and not anywhere else on the page.
    expect(
      countOf(onBeforeCreate, "INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY"),
    ).toBe(1);
    expect(countOf(code, "INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY")).toBe(2);
    expect(code).toContain(
      "importIncidentFromAlerts,{AlertForIncidentPrefill,AlertOwnerIds,AlertsToAcknowledge,AlertStateForAcknowledgement,",
    );
    expect(code).toContain(
      'INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY,INCIDENT_ALERT_IDS_TO_LINK_KEY,INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY,INCIDENT_CREATE_ALERT_IDS_QUERY_PARAM,MAX_ALERTS_PER_INCIDENT_LINK_ACTION,}from"Common/Types/Incident/IncidentAlertLink";',
    );
  });

  test("will acknowledge only when there are alerts to acknowledge, the gate allows it and the box is ticked (by default)", () => {
    const code: string = dense(CREATE_PAGE);

    expect(code).toContain(
      "const[shouldAcknowledgeAlerts,setShouldAcknowledgeAlerts]=useState<boolean>(true);",
    );
    expect(code).toContain(
      "constacknowledgeGate:PermissionGateResult=getAcknowledgeAlertsGate();",
    );
    expect(code).toContain(
      "constisAcknowledgeOffered:boolean=alertsToAcknowledge!==null&&(acknowledgeGate.isAllowed||Boolean(acknowledgeGate.disabledReason));",
    );
    expect(code).toContain(
      "constwillAcknowledgeAlerts:boolean=alertsToAcknowledge!==null&&acknowledgeGate.isAllowed&&shouldAcknowledgeAlerts;",
    );
  });

  test("shows the box only when offered, locked with the reason when not allowed, and the note whenever alerts will keep escalating", () => {
    const code: string = dense(CREATE_PAGE);

    expect(code).toContain(
      '{isAcknowledgeOffered&&alertsToAcknowledge&&(<divclassName="mt-3"data-testid="incident-create-acknowledge-alerts"><CheckboxElementdataTestId="incident-create-acknowledge-alerts-checkbox"title={getAcknowledgeAlertsTitle(alertsToAcknowledge,alertsToLink.length,translator,)}description={getAcknowledgeAlertsDescription(alertsToAcknowledge,acknowledgeGate.disabledReason,translator,)}value={willAcknowledgeAlerts}disabled={!acknowledgeGate.isAllowed}hoverText={acknowledgeGate.disabledReason}onChange={(value:boolean)=>{setShouldAcknowledgeAlerts(value);}}/></div>)}',
    );
    expect(code).toContain(
      '{alertsToAcknowledge&&!willAcknowledgeAlerts&&(<pclassName="mt-2"data-testid="incident-create-alerts-keep-escalating">{getAlertsKeepEscalatingNote(alertsToAcknowledge,alertsToLink.length,translator,)}</p>)}',
    );
  });

  /*
   * Acknowledging an alert on its own page is a new state timeline row, and
   * no permission to edit the alert: the box asks the same.
   */
  test("gates the box on writing the state timeline alone, worded as acknowledging an alert", () => {
    const code: string = dense(ACKNOWLEDGE_ON_DECLARE);
    const gate: string = bodyOf(code, "exportconstgetAcknowledgeAlertsGate:");

    expect(code).toContain(
      'constACKNOWLEDGE_GATE_OPTIONS:PermissionGateOptions={verb:"acknowledge",singularName:"alert",sentence:translationKey("Youdonothavepermissiontoacknowledgethisalert.",),};',
    );

    expect(gate).toBe(
      "returnPermissionGate.check(newAlertStateTimeline(),ModelAction.Create,ACKNOWLEDGE_GATE_OPTIONS,);",
    );
    expect(code).not.toContain("ModelAction.Update");
    expect(code).not.toContain("newAlert()");
  });

  test("reads alert states and existing links alongside the alerts, before the loader comes down", () => {
    const code: string = dense(CREATE_PAGE);
    const loader: string = bodyOf(code, "constfetchInitialValuesFromAlerts:");

    const reads: string =
      "awaitPromise.all([fetchAlertsToLink(parsedAlertIds.alertIds),fetchAlertSeverities(),fetchIncidentSeverities(),fetchAlertStates(),fetchIncidentsLinkedToAlerts(parsedAlertIds.alertIds),fetchAlertOwners(parsedAlertIds.alertIds),]);";

    expect(loader).toContain(reads);

    const readsAt: number = loader.indexOf(reads);
    const loaderDownAt: number = loader.lastIndexOf("setIsLoading(false);");

    for (const statement of [
      "setIncidentsLinkedToAlerts(existingLinks);",
      "setAlertsToAcknowledge(toAcknowledge&&toAcknowledge.alertIds.length>0?toAcknowledge:null,);",
    ]) {
      expect({
        statement: statement,
        afterReads: loader.indexOf(statement) > readsAt,
        beforeLoaderDown: loader.indexOf(statement) < loaderDownAt,
      }).toEqual({
        statement: statement,
        afterReads: true,
        beforeLoaderDown: true,
      });
    }

    // States that could not be read mean nothing is offered.
    expect(loader).toContain(
      "consttoAcknowledge:AlertsToAcknowledge|null=alertStates?IncidentFromAlerts.getAlertsToAcknowledge({",
    );
    expect(loader).toContain(":null;setAlertsToLink(alerts);");
  });

  test("reads the alert states fail-soft, so a failed read only leaves the box out", () => {
    const states: string = bodyOf(dense(CREATE_PAGE), "constfetchAlertStates:");

    expect(states.startsWith("try{")).toBe(true);
    expect(states.endsWith("}catch{returnnull;}")).toBe(true);
    expect(states).toContain(
      "awaitModelAPI.getList<AlertState>({modelType:AlertState,query:{},limit:LIMIT_PER_PROJECT,skip:0,select:{_id:true,order:true,isAcknowledgedState:true,isResolvedState:true,},sort:{order:SortOrder.Ascending},});",
    );
    expect(countOf(states, "await")).toBe(1);
  });

  test("reads the existing links fail-soft, so a failed read only leaves the hint out", () => {
    const links: string = bodyOf(
      dense(CREATE_PAGE),
      "constfetchIncidentsLinkedToAlerts:",
    );
    const tryAt: number = links.indexOf("try{");
    const readAt: number = links.indexOf(
      "awaitModelAPI.getList<IncidentAlert>({modelType:IncidentAlert,query:{alertId:newIncludes(alertIds),},",
    );
    const catchAt: number = links.indexOf("}catch{returnnewMap();}");

    expect(tryAt).toBeGreaterThan(-1);
    expect(readAt).toBeGreaterThan(tryAt);
    expect(catchAt).toBeGreaterThan(readAt);
    expect(countOf(links, "await")).toBe(1);
    expect(links.endsWith("returnbyAlertId;")).toBe(true);
  });

  /*
   * The alert read is the one the whole page depends on: its state is taken
   * as a plain id and compared with the fail-soft state list, rather than
   * joining the state into that read.
   */
  test("keeps the required alert read to the alert's own state id", () => {
    const alerts: string = bodyOf(
      dense(CREATE_PAGE),
      "constfetchAlertsToLink:",
    );

    expect(alerts).toContain("currentAlertStateId:true,");
    expect(alerts).not.toContain("currentAlertState:");
    expect(alerts).not.toContain("try{");
  });

  test("warns on the On-Call step when the acknowledged alerts leave nobody paged", () => {
    const code: string = dense(CREATE_PAGE);

    expect(code).toContain(
      'if(!item.onCallDutyPolicies||!Array.isArray(item.onCallDutyPolicies)||item.onCallDutyPolicies.length===0){return(<p>{translator.translateText("Noon-callpolicieswillbeexecutedwhenthisincidentiscreated.",)}{willAcknowledgeAlerts?`${translator.translateText(ACKNOWLEDGED_ALERTS_NO_ON_CALL_NOTE,)}`:""}</p>);}',
    );
  });
});

describe("the create-incident page flagging alerts that already have an incident", () => {
  const ONE_ALERT_ALL_LINKED: string =
    "This alert is already linked to an incident. If it is the same problem, update that incident instead of declaring another one.";
  const SEVERAL_ALERTS_ALL_LINKED: string =
    "These alerts are already linked to incidents. If it is the same problem, update that incident instead of declaring another one.";
  const SOME_ALERTS_LINKED: string =
    "Some of these alerts are already linked to an incident. If it is the same problem, link the other alerts to that incident from the alerts list instead of declaring another one.";

  /*
   * With every alert linked there is nothing left to link, so the note sends
   * the user to the existing incident; with only some, the others can still
   * be linked to it. The number of alerts only picks singular or plural.
   */
  test("words the note by whether every alert is linked, then by how many there are", () => {
    const note: string = bodyOf(
      dense(CREATE_PAGE),
      "constgetAlreadyLinkedNote:",
    );

    const everyLinkedAt: number = note.indexOf(
      'constisEveryAlertLinked:boolean=alerts.every((alert:Alert):boolean=>{return((incidentsLinkedToAlerts.get(alert._id?.toString()||"")||[]).length>0);});',
    );
    const branchAt: number = note.indexOf(
      "if(isEveryAlertLinked){returnalerts.length===1?",
    );

    expect(everyLinkedAt).toBe(0);
    expect(branchAt).toBeGreaterThan(everyLinkedAt);
    expect(countOf(note, "return")).toBe(3);

    // The exact words, in branch order: one alert, several, only some.
    const source: string = readCode(CREATE_PAGE);
    const words: string = sectionBetween(
      source,
      "const getAlreadyLinkedNote: GetAlreadyLinkedNoteFunction",
      "type GetIncidentReferenceFunction",
    );

    expect(words).toContain(
      `return alerts.length === 1 ? translateTemplate( "${ONE_ALERT_ALL_LINKED}", ) : translateTemplate( "${SEVERAL_ALERTS_ALL_LINKED}", ); }`,
    );
    expect(words).toContain(
      `return translateTemplate( "${SOME_ALERTS_LINKED}", ); }`,
    );
  });

  test("shows the note only when an alert is linked, from that one function", () => {
    const code: string = dense(CREATE_PAGE);

    expect(code).toContain(
      '{alertsToLink.some((alert:Alert):boolean=>{return((incidentsLinkedToAlerts.get(alert._id?.toString()||"",)||[]).length>0);})&&(<pclassName="mt-2"data-testid="incident-create-alerts-already-linked-note">{getAlreadyLinkedNote(alertsToLink,incidentsLinkedToAlerts,)}</p>)}',
    );
    expect(countOf(code, "getAlreadyLinkedNote(")).toBe(1);

    // The old count-only wording, which sent a lone alert to be linked again, is gone.
    const source: string = readCode(CREATE_PAGE);

    expect(source).not.toContain("alertsToLink.length === 1 ?");
    expect(source).not.toContain("Check that it is not the same problem");
  });

  /*
   * Following the link in the same tab would unmount a five-step form the
   * user may have half filled in; a new tab keeps it.
   */
  test("opens each incident an alert is already linked to in a new tab", () => {
    const hint: string = sectionBetween(
      dense(CREATE_PAGE),
      'data-testid="incident-create-alert-already-linked">',
      "</span>",
    );

    expect(hint).toContain(
      '<LinkclassName="font-mediumunderline"openInNewTab={true}to={RouteUtil.populateRouteParams(RouteMap[PageMap.INCIDENT_VIEW]asRoute,{modelId:newObjectID(incident._id!.toString(),),},)}>{getIncidentReference(incident)}</Link>',
    );
    expect(countOf(hint, "<Link")).toBe(1);

    // Link turns openInNewTab into target="_blank" with rel="noopener noreferrer".
    expect(denseCommon("UI/Components/Link/Link.tsx")).toContain(
      'if(props.openInNewTab){linkProps["target"]="_blank";linkProps["rel"]="noopenernoreferrer";}',
    );
  });
});

describe("the server acknowledging the alerts an incident is declared from", () => {
  test("shares one miscDataProps key between the page and the server", () => {
    expect(denseCommon(INCIDENT_ALERT_LINK_TYPES)).toContain(
      'exportconstINCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY:string="acknowledgeAlertsToLink";',
    );
  });

  test("Rust incident and alert hooks register Incident, Alert, IncidentStateTimeline and AlertStateTimeline", () => {
    const rustHooks: string = readRustModuleSource(RUST_INCIDENT_RECORDS_HOOKS);

    expect(rustHooks).toContain(
      "for record in [Record::Incident, Record::Alert]",
    );
    expect(rustHooks).toContain('timeline_table: "AlertStateTimeline"');
    expect(rustHooks).toContain("RecordHooks");
    expect(rustHooks).toContain("TimelineHooks");
  });
});
