import { IsBillingEnabled } from "../../EnvironmentConfig";
import PayAsYouGoBillingService from "../../Services/PayAsYouGoBillingService";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import { CheckOn } from "../../../Types/Monitor/CriteriaFilter";
import MonitorType from "../../../Types/Monitor/MonitorType";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import ComponentMetadata, {
  Argument,
  ComponentInputType,
  ComponentType,
} from "../../../Types/Workflow/Component";
import ComponentID from "../../../Types/Workflow/ComponentID";
import WorkflowComponents from "../../../Types/Workflow/Components";
import PaymentRequiredException from "../../../Types/Exception/PaymentRequiredException";
import ObjectID from "../../../Types/ObjectID";

/*
 * FEATURES A TRIAL WITHOUT A CARD IS HELD BACK FROM, ON ONEUPTIME CLOUD.
 *
 * Some features have OneUptime's own servers connect to a host the
 * project's members name, or run code they write: database data sources
 * and what reads them (data checks, data assets, data stores), data
 * security scans, BI connections, custom code and browser monitors,
 * workflows and runbooks, custom LLM providers, and custom SMS and call
 * providers. An account costs nothing to make, so on OneUptime Cloud a
 * project uses these only once it pays (PayAsYouGoBillingService.
 * paysForHeldBackFeatures): a paid plan in force, a reseller or marketplace
 * agreement, or a payment method on file. A trial or Free project adds a
 * card on the billing page, and the features open at once.
 *
 * What is held back is making or changing such a thing, and having
 * OneUptime connect or run it on request (a connection test, a scan or a
 * run started by hand). What a project already has keeps running.
 *
 * A self-hosted server (billing off) holds nothing back. OneUptime's own
 * writes (root) and a master admin's are not asked.
 */

export enum TrialHeldBackFeature {
  DataSources = "data sources",
  DataChecks = "data checks",
  DataAssets = "data assets",
  DataStores = "data stores",
  DataSecurityScans = "data security scans",
  BiConnections = "BI connections",
  CustomCodeMonitors = "custom code and browser monitors",
  DatabaseMonitors = "database and SQL query monitors",
  JavaScriptCriteria = "JavaScript expressions in monitor criteria",
  Workflows = "workflows",
  Runbooks = "runbooks",
  LlmProviders = "custom LLM providers",
  SmsAndCallProviders = "custom SMS and call providers",
}

/*
 * Whether a monitor of this type runs code the project wrote: a custom
 * JavaScript monitor's script, or a synthetic monitor's browser script.
 */
export function monitorTypeRunsProjectCode(
  monitorType: MonitorType | undefined,
): boolean {
  return (
    monitorType === MonitorType.CustomJavaScriptCode ||
    monitorType === MonitorType.SyntheticMonitor
  );
}

/*
 * Whether a runbook's steps run code or call out: any step but a Manual one
 * (a checklist) or an AI one (OneUptime AI's own). A step whose type cannot
 * be read counts as one that does.
 */
export function runbookStepsRunCode(
  steps: JSONArray | null | undefined,
): boolean {
  if (!Array.isArray(steps)) {
    return false;
  }

  return steps.some((step: unknown) => {
    const type: unknown =
      step && typeof step === "object"
        ? (step as JSONObject)["type"]
        : undefined;

    return type !== RunbookStepType.Manual && type !== RunbookStepType.AI;
  });
}

/*
 * The workflow steps that run code or contact a host the project chose: a
 * step that takes JavaScript or a URL, sending email through an SMTP server,
 * and IRC. Triggers are not steps.
 */
const WORKFLOW_COMPONENTS_THAT_CALL_OUT: ReadonlySet<string> = new Set<string>([
  ComponentID.SendEmail,
  ComponentID.IRCSendMessageToChannel,
  ...WorkflowComponents.filter((component: ComponentMetadata) => {
    return (
      component.componentType !== ComponentType.Trigger &&
      (component.arguments || []).some((argument: Argument) => {
        return (
          argument.type === ComponentInputType.JavaScript ||
          argument.type === ComponentInputType.URL
        );
      })
    );
  }).map((component: ComponentMetadata) => {
    return component.id;
  }),
]);

// Whether a workflow's graph has a step that runs code or calls out.
export function workflowGraphCallsOut(graph: unknown): boolean {
  const nodes: unknown =
    graph && typeof graph === "object"
      ? (graph as JSONObject)["nodes"]
      : undefined;

  if (!Array.isArray(nodes)) {
    return false;
  }

  return nodes.some((node: unknown) => {
    const data: unknown =
      node && typeof node === "object"
        ? (node as JSONObject)["data"]
        : undefined;
    const componentId: unknown =
      data && typeof data === "object"
        ? (data as JSONObject)["metadataId"]
        : undefined;

    return (
      typeof componentId === "string" &&
      WORKFLOW_COMPONENTS_THAT_CALL_OUT.has(componentId)
    );
  });
}

// Whether a monitor of this type connects to a database the project names.
export function monitorTypeConnectsToDatabase(
  monitorType: MonitorType | undefined,
): boolean {
  return (
    monitorType === MonitorType.SQLQuery || monitorType === MonitorType.Database
  );
}

/*
 * The feature a monitor of this type is held back as, or null when its type
 * is not held back.
 */
export function getHeldBackMonitorFeature(
  monitorType: MonitorType | undefined,
): TrialHeldBackFeature | null {
  if (monitorTypeRunsProjectCode(monitorType)) {
    return TrialHeldBackFeature.CustomCodeMonitors;
  }

  if (monitorTypeConnectsToDatabase(monitorType)) {
    return TrialHeldBackFeature.DatabaseMonitors;
  }

  return null;
}

/*
 * Whether monitor steps hold a criteria filter that checks a JavaScript
 * expression - code OneUptime's own servers run on the probe's response.
 * Looked for anywhere in the steps, as a filter can sit in any of them.
 */
export function monitorStepsRunJavaScriptExpression(steps: unknown): boolean {
  const seen: Set<unknown> = new Set<unknown>();

  const visit: (value: unknown, depth: number) => boolean = (
    value: unknown,
    depth: number,
  ): boolean => {
    if (!value || typeof value !== "object" || depth > 32 || seen.has(value)) {
      return false;
    }

    seen.add(value);

    if (Array.isArray(value)) {
      return value.some((item: unknown) => {
        return visit(item, depth + 1);
      });
    }

    if ((value as JSONObject)["checkOn"] === CheckOn.JavaScriptExpression) {
      return true;
    }

    return Object.values(value as JSONObject).some((item: unknown) => {
      return visit(item, depth + 1);
    });
  };

  return visit(steps, 0);
}

/*
 * The feature a monitor (or a test of one) is held back as: by its type, or
 * by a JavaScript expression in its steps. Null when it is not held back.
 */
export function getHeldBackMonitorUse(data: {
  monitorType: MonitorType | undefined;
  monitorSteps: unknown;
}): TrialHeldBackFeature | null {
  return (
    getHeldBackMonitorFeature(data.monitorType) ||
    (monitorStepsRunJavaScriptExpression(data.monitorSteps)
      ? TrialHeldBackFeature.JavaScriptCriteria
      : null)
  );
}

// What a project that does not pay is told, for one feature.
export function getTrialHeldBackFeatureMessage(
  feature: TrialHeldBackFeature,
): string {
  return `Add a payment method in Project Settings > Billing and Invoices > Billing to use ${feature}. Projects on a trial or the Free plan need a card on file for this feature.`;
}

export default class TrialFeatureGate {
  /*
   * Whether the project may use the held-back features: always off
   * OneUptime Cloud, otherwise once it pays.
   */
  public static async mayUse(projectId: ObjectID): Promise<boolean> {
    if (!IsBillingEnabled) {
      return true;
    }

    return await PayAsYouGoBillingService.paysForHeldBackFeatures(projectId);
  }

  /*
   * Throws, with getTrialHeldBackFeatureMessage's words, when the project
   * may not use `feature`. Not asked of OneUptime's own writes (root) or a
   * master admin's. A project that cannot be told (none named) is refused.
   */
  public static async assertMayUse(data: {
    projectId: ObjectID | string | null | undefined;
    feature: TrialHeldBackFeature;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<void> {
    if (!IsBillingEnabled) {
      return;
    }

    if (data.props?.isRoot || data.props?.isMasterAdmin) {
      return;
    }

    if (!data.projectId) {
      throw new BadDataException(`A project is needed to use ${data.feature}.`);
    }

    const projectId: ObjectID =
      data.projectId instanceof ObjectID
        ? data.projectId
        : new ObjectID(data.projectId.toString());

    if (!(await TrialFeatureGate.mayUse(projectId))) {
      throw new PaymentRequiredException(
        getTrialHeldBackFeatureMessage(data.feature),
      );
    }
  }
}
