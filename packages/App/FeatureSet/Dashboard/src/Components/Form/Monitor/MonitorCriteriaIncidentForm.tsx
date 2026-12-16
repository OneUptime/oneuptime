import CriteriaRecordPicker from "./CriteriaRecordPicker";
import Label from "Common/Models/DatabaseModels/Label";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import { CriteriaIncident } from "Common/Types/Monitor/CriteriaIncident";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";
import OwnersPicker, {
  OwnersPickerValue,
} from "Common/UI/Components/PeoplePicker/OwnersPicker";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import { FoldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import {
  getIncidentMoreFieldsItems,
  MonitorMoreFieldsTitles,
} from "./MonitorMoreFields";
import { getLinkedIncidentActionOptions } from "./MonitorCriteriaIncidentLinks";
import Checkbox from "Common/UI/Components/Checkbox/Checkbox";
import MarkdownEditor from "Common/UI/Components/Markdown.tsx/MarkdownEditor";
import ObjectID from "Common/Types/ObjectID";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import TemplateVariablesModal from "Common/UI/Components/MonitorTemplateVariables/TemplateVariablesModal";
import TemplateVariablesCatalog from "Common/UI/Components/MonitorTemplateVariables/TemplateVariablesCatalog";
import { TemplateVariableGroups } from "Common/Types/Template/TemplateVariable";
import MonitorCriteriaTemplateCopy from "./MonitorCriteriaTemplateCopy";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import IncidentRoleFormField from "../../Incident/IncidentRoleFormField";
import {
  assignmentsToCriteriaRoles,
  criteriaRolesToAssignments,
  IncidentRoleChoice,
  keepKnownRoles,
  RoleAssignment,
} from "../../IncidentRole/IncidentRoleAssignments";

/*
 * A project's incident role, as the monitor form reads it once for every
 * rule (MonitorSteps) and hands it to the role picker.
 */
export type IncidentRoleOption = IncidentRoleChoice;

export interface ComponentProps {
  initialValue?: undefined | CriteriaIncident;
  onChange?: undefined | ((value: CriteriaIncident) => void);
  incidentSeverityDropdownOptions: Array<DropdownOption>;
  // The project's people, for the incident roles.
  userDropdownOptions: Array<DropdownOption>;
  incidentRoleOptions?: Array<IncidentRoleOption> | undefined;
  /**
   * Monitor type that drives which template variables are shown in
   * the "Dynamic Template Variables" modal. Optional for callers that
   * don't have it, in which case a generic variable list is shown.
   */
  monitorType?: MonitorType | undefined;
  /**
   * Per-series group-by attribute keys from the metric query config
   * (e.g. ["host.name", "resource.k8s.container.name"]). When set,
   * the template variables modal exposes them as per-series labels.
   */
  seriesAttributeKeys?: Array<string> | undefined;
  /** Only standard monitor criteria support time-based incident escalation. */
  allowSeverityEscalation?: boolean | undefined;
  criteriaInstances?: Array<MonitorCriteriaInstance> | undefined;
  currentCriteriaId?: string | undefined;
}

const MonitorCriteriaIncidentForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [criteriaIncident, setCriteriaIncident] =
    React.useState<CriteriaIncident>(
      props.initialValue || {
        title: "",
        description: "",
        incidentSeverityId: undefined,
        id: ObjectID.generate().toString(),
      },
    );

  /*
   * Hands back what changes, never the incident it was drawn with: that is
   * the caller's own already. Handed back on mount, it told the caller of a
   * change nobody made, and a telemetry rule (TelemetryRuleEditor) rewrites
   * the step's criteria from the rule it was drawn with on each change. So
   * when an infrastructure monitor's form set its template's criteria in
   * the same commit as this mounted - the second monitor of a visit, its
   * form's code already loaded - the template was replaced with what was
   * there before. An incident this form makes up itself, with no initial
   * value, is handed back once, as it always was.
   */
  const drawnWith: React.MutableRefObject<CriteriaIncident | undefined> =
    React.useRef<CriteriaIncident | undefined>(props.initialValue);

  useEffect(() => {
    if (criteriaIncident === drawnWith.current) {
      return;
    }

    props.onChange?.(criteriaIncident);
  }, [criteriaIncident]);

  const ownersLabelId: string = `${useId()}-owners-label`;
  const escalationSeverityInputId: string = useId();
  const linkedActionInputId: string = useId();

  const updateField: <K extends keyof CriteriaIncident>(
    field: K,
    value: CriteriaIncident[K],
  ) => void = <K extends keyof CriteriaIncident>(
    field: K,
    value: CriteriaIncident[K],
  ): void => {
    setCriteriaIncident({
      ...criteriaIncident,
      [field]: value,
    });
  };

  // Check if optional sections have content
  const hasDescription: boolean = Boolean(criteriaIncident.description);
  const hasOwnershipOrLabels: boolean = Boolean(
    criteriaIncident.labelIds?.length ||
      criteriaIncident.ownerTeamIds?.length ||
      criteriaIncident.ownerUserIds?.length,
  );
  const hasNotifications: boolean = Boolean(
    criteriaIncident.onCallPolicyIds?.length,
  );
  const hasSeverityEscalation: boolean = Boolean(
    criteriaIncident.escalationAfterMinutes &&
      criteriaIncident.escalationSeverityId,
  );
  const hasIncidentLifecycleKey: boolean = Boolean(
    criteriaIncident.incidentLifecycleKey?.trim(),
  );
  const linkedIncidentActionOptions: Array<DropdownOption> = useMemo(() => {
    return getLinkedIncidentActionOptions({
      criteriaInstances: props.criteriaInstances || [],
      currentCriteriaId: props.currentCriteriaId,
      currentIncident: criteriaIncident,
      severityOptions: props.incidentSeverityDropdownOptions,
      translator,
    });
  }, [
    translator,
    props.criteriaInstances,
    props.currentCriteriaId,
    criteriaIncident,
    props.incidentSeverityDropdownOptions,
  ]);
  const isLinkedIncidentActionAnchor: boolean = Boolean(
    props.criteriaInstances?.some((criteria: MonitorCriteriaInstance) => {
      return (
        criteria.data?.id !== props.currentCriteriaId &&
        criteria.data?.incidents?.some((action: CriteriaIncident) => {
          return action.linkedIncidentActionId === criteriaIncident.id;
        })
      );
    }),
  );
  const escalationSeverityOptions: Array<DropdownOption> = useMemo(() => {
    const startingSeverityIndex: number =
      props.incidentSeverityDropdownOptions.findIndex(
        (option: DropdownOption) => {
          return (
            option.value === criteriaIncident.incidentSeverityId?.toString()
          );
        },
      );

    /*
     * MonitorSteps supplies severities in their configured rank order:
     * lower order numbers are more severe. Offer only higher severities.
     */
    return startingSeverityIndex < 0
      ? []
      : props.incidentSeverityDropdownOptions.slice(0, startingSeverityIndex);
  }, [
    props.incidentSeverityDropdownOptions,
    criteriaIncident.incidentSeverityId,
  ]);
  /*
   * The More fields section's options, by name, the ones the user chose
   * as chips: a default rule's auto-resolve does not count.
   */
  const moreFieldsItems: Array<FoldedSectionItem> = getIncidentMoreFieldsItems(
    criteriaIncident,
    props.allowSeverityEscalation,
  );
  /*
   * Who the rule names for each role, as the role picker holds it. Set only
   * for roles the project still has: a row for a deleted role names nobody
   * who can be assigned, and no card shows it.
   */
  const roleAssignments: Array<RoleAssignment> = useMemo(() => {
    return criteriaRolesToAssignments(criteriaIncident.incidentMemberRoles);
  }, [criteriaIncident.incidentMemberRoles]);
  const hasIncidentTeam: boolean =
    keepKnownRoles(roleAssignments, props.incidentRoleOptions || []).length > 0;

  /*
   * The variables this monitor's incident description and remediation notes
   * can use, offered by their editors: collapsed under each, behind its
   * Insert variable button, and when "{{" is typed.
   */
  const templateVariableGroups: TemplateVariableGroups = useMemo(() => {
    return TemplateVariablesCatalog.getTemplateVariableGroups({
      monitorType: props.monitorType ?? MonitorType.API,
      seriesAttributeKeys: props.seriesAttributeKeys,
    });
  }, [props.monitorType, props.seriesAttributeKeys]);

  const [isTemplateModalOpen, setIsTemplateModalOpen] =
    useState<boolean>(false);

  const templateDocsLink: ReactElement = (
    <button
      type="button"
      onClick={(): void => {
        setIsTemplateModalOpen(true);
      }}
      /*
       * Read as the words of the sentence it ends: a button centres a
       * label that wraps, and on a phone this one wraps.
       */
      className="text-start underline text-blue-600 hover:text-blue-800"
    >
      {translator.translateText("Learn about dynamic templates")}
    </button>
  );

  const templateVariablesModal: ReactElement | null = isTemplateModalOpen ? (
    <TemplateVariablesModal
      monitorType={props.monitorType ?? MonitorType.API}
      seriesAttributeKeys={props.seriesAttributeKeys}
      onClose={(): void => {
        setIsTemplateModalOpen(false);
      }}
    />
  ) : null;

  return (
    <div className="mt-4 space-y-4">
      {templateVariablesModal}
      {/* Required Fields - Always Visible */}
      <div className="space-y-4">
        <div>
          <FieldLabelElement
            title="Incident Title"
            description={
              <span>
                {translator.translateText("Title for the incident.")}{" "}
                {templateDocsLink}
              </span>
            }
            required={true}
          />
          <Input
            value={criteriaIncident.title}
            placeholder="e.g., {{monitorName}} is down"
            onChange={(value: string) => {
              updateField("title", value);
            }}
          />
        </div>

        <div>
          <FieldLabelElement title="Severity" required={true} />
          <Dropdown
            value={props.incidentSeverityDropdownOptions.find(
              (i: DropdownOption) => {
                return (
                  i.value === criteriaIncident.incidentSeverityId?.toString()
                );
              },
            )}
            options={props.incidentSeverityDropdownOptions}
            /*
             * Required: an incident always has a severity, so there is no
             * clear button to empty it (as a form's required pick has none).
             */
            isClearable={false}
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              const severityId: ObjectID | undefined = value
                ? new ObjectID(value.toString())
                : undefined;
              const startingSeverityIndex: number =
                props.incidentSeverityDropdownOptions.findIndex(
                  (option: DropdownOption) => {
                    return option.value === severityId?.toString();
                  },
                );
              const escalationSeverityIndex: number =
                props.incidentSeverityDropdownOptions.findIndex(
                  (option: DropdownOption) => {
                    return (
                      option.value ===
                      criteriaIncident.escalationSeverityId?.toString()
                    );
                  },
                );

              setCriteriaIncident({
                ...criteriaIncident,
                incidentSeverityId: severityId,
                escalationSeverityId:
                  startingSeverityIndex >= 0 &&
                  escalationSeverityIndex >= 0 &&
                  escalationSeverityIndex < startingSeverityIndex
                    ? criteriaIncident.escalationSeverityId
                    : undefined,
              });
            }}
            placeholder="Select Severity"
          />
        </div>
      </div>

      {/* Description - Collapsible */}
      <FoldedSection
        title="Description"
        description="Optional incident description"
        badge={hasDescription ? "Set" : undefined}
        defaultCollapsed={!hasDescription}
      >
        <div>
          <FieldLabelElement
            title="Incident Description"
            description={MonitorCriteriaTemplateCopy.incidentDescriptionHelp}
          />
          <MarkdownEditor
            initialValue={criteriaIncident.description || ""}
            templateVariables={templateVariableGroups}
            templateVariablesDescription={
              MonitorCriteriaTemplateCopy.incidentVariablesDescription
            }
            placeholder="Describe the incident..."
            onChange={(value: string) => {
              updateField("description", value);
            }}
          />
        </div>
      </FoldedSection>

      {/* On-Call - Collapsible */}
      <FoldedSection
        title="On-Call"
        description="Configure on-call policy escalation"
        badge={hasNotifications ? "Configured" : undefined}
        defaultCollapsed={!hasNotifications}
      >
        <div>
          <FieldLabelElement
            title="On-Call Policies"
            description="Execute these on-call policies when this incident is created"
          />
          <CriteriaRecordPicker
            modelType={OnCallDutyPolicy}
            ids={criteriaIncident.onCallPolicyIds}
            placeholder="Select On-Call Policies"
            dataTestId="monitor-criteria-incident-onCallPolicyIds"
            onChange={(ids: Array<ObjectID>) => {
              updateField("onCallPolicyIds", ids);
            }}
          />
        </div>
      </FoldedSection>

      {props.allowSeverityEscalation &&
        !hasIncidentLifecycleKey &&
        !criteriaIncident.linkedIncidentActionId && (
          <FoldedSection
            title="Severity escalation"
            description="Raise this incident if the monitor stays offline continuously. The monitor must remain offline and this criterion must still match."
            badge={hasSeverityEscalation ? "Configured" : undefined}
            defaultCollapsed={!hasSeverityEscalation}
            dataTestId="monitor-criteria-severity-escalation"
          >
            <div className="space-y-4">
              <div>
                <FieldLabelElement
                  title="Escalate after (minutes)"
                  description="Time the monitor must stay offline before the incident severity changes."
                />
                <Input
                  type={InputType.NUMBER}
                  inputMode="numeric"
                  value={
                    criteriaIncident.escalationAfterMinutes?.toString() || ""
                  }
                  placeholder="5"
                  ariaLabel="Escalate after (minutes)"
                  dataTestId="monitor-criteria-escalation-after-minutes"
                  onChange={(value: string) => {
                    if (!value) {
                      setCriteriaIncident({
                        ...criteriaIncident,
                        escalationAfterMinutes: undefined,
                        escalationSeverityId: undefined,
                      });
                      return;
                    }

                    const minutes: number = Number(value);
                    updateField(
                      "escalationAfterMinutes",
                      Number.isSafeInteger(minutes) && minutes > 0
                        ? minutes
                        : undefined,
                    );
                  }}
                />
              </div>
              <div>
                <FieldLabelElement
                  htmlFor={escalationSeverityInputId}
                  title="Escalate to severity"
                  description="Choose the severity to apply when the offline period reaches this time."
                />
                <Dropdown
                  inputId={escalationSeverityInputId}
                  value={props.incidentSeverityDropdownOptions.find(
                    (option: DropdownOption) => {
                      return (
                        option.value ===
                        criteriaIncident.escalationSeverityId?.toString()
                      );
                    },
                  )}
                  options={escalationSeverityOptions}
                  isClearable={true}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    updateField(
                      "escalationSeverityId",
                      value ? new ObjectID(value.toString()) : undefined,
                    );
                  }}
                  placeholder="Escalate to severity"
                />
              </div>
            </div>
          </FoldedSection>
        )}

      {/*
       * Incident Roles - collapsible. The declare form's role picker, with
       * the roles and people this form read once for every rule; the rule
       * keeps one { roleId, userId } row per person, as it always has.
       */}
      {props.incidentRoleOptions && props.incidentRoleOptions.length > 0 && (
        <FoldedSection
          title="Incident Roles"
          description="Pre-assign team members to incident roles"
          badge={hasIncidentTeam ? "Configured" : undefined}
          defaultCollapsed={!hasIncidentTeam}
          dataTestId="criteria-incident-roles"
        >
          <div className="space-y-4">
            <p className="text-sm text-gray-500">
              {translator.translateText(
                "Optionally assign users to incident roles. These users will be automatically assigned when the incident is created.",
              )}
            </p>
            <IncidentRoleFormField
              roles={props.incidentRoleOptions}
              users={props.userDropdownOptions}
              initialValue={roleAssignments}
              onChange={(assignments: Array<RoleAssignment>) => {
                updateField(
                  "incidentMemberRoles",
                  assignmentsToCriteriaRoles(assignments),
                );
              }}
            />
          </div>
        </FoldedSection>
      )}

      {/* Ownership & Labels - Collapsible */}
      <FoldedSection
        title="Ownership & Labels"
        description="Assign owners and labels to the incident"
        badge={hasOwnershipOrLabels ? "Configured" : undefined}
        defaultCollapsed={!hasOwnershipOrLabels}
      >
        <div className="space-y-4">
          <div>
            <FieldLabelElement
              id={ownersLabelId}
              title="Owners"
              description="People and teams who will own this incident and be notified about it"
            />
            <div className="mt-2">
              <OwnersPicker
                ariaLabelledby={ownersLabelId}
                userIds={criteriaIncident.ownerUserIds}
                teamIds={criteriaIncident.ownerTeamIds}
                onChange={(owners: OwnersPickerValue) => {
                  setCriteriaIncident({
                    ...criteriaIncident,
                    ownerUserIds: owners.userIds,
                    ownerTeamIds: owners.teamIds,
                  });
                }}
              />
            </div>
          </div>

          <div>
            <FieldLabelElement
              title="Labels"
              description="Labels to categorize the incident"
            />
            <CriteriaRecordPicker
              modelType={Label}
              ids={criteriaIncident.labelIds}
              placeholder="Select Labels"
              dataTestId="monitor-criteria-incident-labelIds"
              onChange={(ids: Array<ObjectID>) => {
                updateField("labelIds", ids);
              }}
            />
          </div>
        </div>
      </FoldedSection>

      {/*
       * More fields - folded, like every form's: what most rules never
       * change. Its header names the options and shows the ones chosen.
       */}
      <FoldedSection
        title={MORE_FIELDS_SECTION_TITLE}
        description="Auto-resolve and remediation settings"
        items={moreFieldsItems}
        dataTestId="criteria-incident-more-fields"
      >
        <div className="space-y-4">
          {props.allowSeverityEscalation && (
            <div>
              <FieldLabelElement
                htmlFor={linkedActionInputId}
                title={MonitorMoreFieldsTitles.linkedIncidentAction}
                description="The matching criterion sets the shared incident’s severity. Link an Offline action to a Degraded action."
              />
              {hasIncidentLifecycleKey && (
                <p
                  className="mt-1 text-xs text-gray-500"
                  data-testid="monitor-criteria-legacy-lifecycle-key"
                >
                  {translator.translateText(
                    "This action uses saved lifecycle grouping. Selecting an action replaces it.",
                  )}
                </p>
              )}
              {hasIncidentLifecycleKey &&
                !criteriaIncident.linkedIncidentActionId && (
                  <Button
                    title="Clear legacy lifecycle grouping"
                    buttonStyle={ButtonStyleType.LINK}
                    buttonSize={ButtonSize.Small}
                    onClick={() => {
                      setCriteriaIncident({
                        ...criteriaIncident,
                        incidentLifecycleKey: undefined,
                      });
                    }}
                  />
                )}
              {isLinkedIncidentActionAnchor && (
                <p
                  className="mt-1 text-xs text-gray-500"
                  data-testid="monitor-criteria-incident-anchor-note"
                >
                  {translator.translateText(
                    "Other criteria link to this action. Clear those links before linking it to another action.",
                  )}
                </p>
              )}
              <Dropdown
                inputId={linkedActionInputId}
                value={linkedIncidentActionOptions.find(
                  (option: DropdownOption) => {
                    return (
                      option.value === criteriaIncident.linkedIncidentActionId
                    );
                  },
                )}
                options={linkedIncidentActionOptions}
                isClearable={true}
                dataTestId="monitor-criteria-linked-incident-action"
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  setCriteriaIncident({
                    ...criteriaIncident,
                    linkedIncidentActionId: value
                      ? value.toString()
                      : undefined,
                    incidentLifecycleKey: undefined,
                  });
                }}
                placeholder="Select an incident action"
              />
            </div>
          )}

          <div>
            <Checkbox
              value={criteriaIncident.autoResolveIncident || false}
              title="Auto Resolve Incident"
              description={
                criteriaIncident.linkedIncidentActionId ||
                isLinkedIncidentActionAnchor
                  ? "If this action opens the incident, resolve it when none of the linked criteria match."
                  : "Automatically resolve this incident when this criteria is no longer met"
              }
              onChange={(value: boolean) => {
                updateField("autoResolveIncident", value);
              }}
            />
          </div>

          <div>
            <Checkbox
              value={criteriaIncident.showIncidentOnStatusPage !== false}
              title="Show Incident on Status Page"
              description="Show it on the public status pages that list its monitors."
              onChange={(value: boolean) => {
                updateField("showIncidentOnStatusPage", value);
              }}
            />
          </div>

          <div>
            <Checkbox
              value={criteriaIncident.isPrivate === true}
              title="Private Incident"
              description="Only the incident's owners, Project Admins and Project Owners can see it. It never shows on status pages and takes no public notes."
              onChange={(value: boolean) => {
                updateField("isPrivate", value);
              }}
            />
          </div>

          <div>
            <FieldLabelElement
              title="Remediation Notes"
              description={MonitorCriteriaTemplateCopy.incidentRemediationHelp}
            />
            <MarkdownEditor
              initialValue={criteriaIncident.remediationNotes || ""}
              templateVariables={templateVariableGroups}
              templateVariablesDescription={
                MonitorCriteriaTemplateCopy.incidentVariablesDescription
              }
              placeholder="Steps to resolve this incident..."
              onChange={(value: string) => {
                updateField("remediationNotes", value);
              }}
            />
          </div>
        </div>
      </FoldedSection>
    </div>
  );
};

export default MonitorCriteriaIncidentForm;
