import {
  DismissalGates,
  DismissalLockSentences,
  getDismissalGates,
} from "../Recommendations/RecommendationDismissalGate";
import AlertEpisodeOwnerRule from "Common/Models/DatabaseModels/AlertEpisodeOwnerRule";
import AlertGroupingRule from "Common/Models/DatabaseModels/AlertGroupingRule";
import AlertOwnerRule from "Common/Models/DatabaseModels/AlertOwnerRule";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DashboardDomain from "Common/Models/DatabaseModels/DashboardDomain";
import DataBiConnection from "Common/Models/DatabaseModels/DataBiConnection";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import Form from "Common/Models/DatabaseModels/Form";
import FormDomain from "Common/Models/DatabaseModels/FormDomain";
import Host from "Common/Models/DatabaseModels/Host";
import IncidentEpisodeOwnerRule from "Common/Models/DatabaseModels/IncidentEpisodeOwnerRule";
import IncidentGroupingRule from "Common/Models/DatabaseModels/IncidentGroupingRule";
import IncidentOwnerRule from "Common/Models/DatabaseModels/IncidentOwnerRule";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import Probe from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import ProjectSmtpConfig from "Common/Models/DatabaseModels/ProjectSmtpConfig";
import Runner from "Common/Models/DatabaseModels/Runner";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import SecurityEventDestination from "Common/Models/DatabaseModels/SecurityEventDestination";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageDomain from "Common/Models/DatabaseModels/StatusPageDomain";
import Team from "Common/Models/DatabaseModels/Team";
import TelemetryIngestionKey from "Common/Models/DatabaseModels/TelemetryIngestionKey";
import WorkspaceNotificationRule from "Common/Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import {
  SetupHealthFinding,
  SetupHealthRecordKind,
} from "Common/Types/SetupHealth/SetupHealth";
import { ModelAction } from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHO MAY DISMISS A FINDING, AND BRING IT BACK (#22148): whoever may change
 * the record it is about, as its fix does - an On-Call Admin, a policy that
 * nothing runs - and whoever the dismissals' own list lets in
 * (RecommendationDismissalGate). The server's list of the same is
 * Suggested::of_finding (rust/crates/ou-domain-platform/src/
 * recommendation_dismissals.rs), and a test holds the two together.
 */

export const FINDING_LOCK_SENTENCES: DismissalLockSentences = {
  dismiss: translationKey("You do not have permission to dismiss findings."),
  restore: translationKey("You do not have permission to restore findings."),
};

// The kind of record that is changed to put a finding about each right.
export const CHANGED_BY_THE_FIX: Readonly<
  Record<SetupHealthRecordKind, { new (): BaseModel }>
> = {
  [SetupHealthRecordKind.Monitor]: Monitor,
  [SetupHealthRecordKind.OnCallDutyPolicy]: OnCallDutyPolicy,
  [SetupHealthRecordKind.OnCallDutyPolicySchedule]: OnCallDutyPolicySchedule,
  // Somebody on call: the policies say who that is.
  [SetupHealthRecordKind.User]: OnCallDutyPolicy,
  [SetupHealthRecordKind.StatusPage]: StatusPage,
  [SetupHealthRecordKind.StatusPageDomain]: StatusPageDomain,
  [SetupHealthRecordKind.Dashboard]: Dashboard,
  [SetupHealthRecordKind.DashboardDomain]: DashboardDomain,
  [SetupHealthRecordKind.Form]: Form,
  [SetupHealthRecordKind.FormDomain]: FormDomain,
  [SetupHealthRecordKind.TelemetryIngestionKey]: TelemetryIngestionKey,
  [SetupHealthRecordKind.Project]: Project,
  [SetupHealthRecordKind.ProjectCallSMSConfig]: ProjectCallSMSConfig,
  [SetupHealthRecordKind.ProjectSmtpConfig]: ProjectSmtpConfig,
  [SetupHealthRecordKind.WorkspaceProjectAuthToken]: WorkspaceProjectAuthToken,
  [SetupHealthRecordKind.WorkspaceNotificationRule]: WorkspaceNotificationRule,
  [SetupHealthRecordKind.Team]: Team,
  [SetupHealthRecordKind.IncidentOwnerRule]: IncidentOwnerRule,
  [SetupHealthRecordKind.AlertOwnerRule]: AlertOwnerRule,
  [SetupHealthRecordKind.IncidentGroupingRule]: IncidentGroupingRule,
  [SetupHealthRecordKind.AlertGroupingRule]: AlertGroupingRule,
  [SetupHealthRecordKind.IncidentEpisodeOwnerRule]: IncidentEpisodeOwnerRule,
  [SetupHealthRecordKind.AlertEpisodeOwnerRule]: AlertEpisodeOwnerRule,
  [SetupHealthRecordKind.Probe]: Probe,
  [SetupHealthRecordKind.Runner]: Runner,
  [SetupHealthRecordKind.Host]: Host,
  [SetupHealthRecordKind.KubernetesCluster]: KubernetesCluster,
  [SetupHealthRecordKind.DockerHost]: DockerHost,
  [SetupHealthRecordKind.CloudConnection]: CloudConnection,
  [SetupHealthRecordKind.SecurityEventConnection]: SecurityEventConnection,
  [SetupHealthRecordKind.SecurityEventDestination]: SecurityEventDestination,
  [SetupHealthRecordKind.DataBiConnection]: DataBiConnection,
};

export function getFindingDismissalGates(
  finding: Pick<SetupHealthFinding, "record">,
): DismissalGates {
  return getDismissalGates(
    {
      model: new CHANGED_BY_THE_FIX[finding.record.kind](),
      action: ModelAction.Update,
    },
    FINDING_LOCK_SENTENCES,
  );
}
