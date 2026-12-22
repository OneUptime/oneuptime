import Project from "Common/Models/DatabaseModels/Project";
import PublicNoteApprovalStep from "Common/Models/DatabaseModels/PublicNoteApprovalStep";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import { PublicNoteApprovalEventType } from "Common/Types/StatusPage/PublicNoteApproval";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import ModelSwitchesCard from "Common/UI/Components/ModelSwitch/ModelSwitchesCard";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { getOwnersFormField } from "Common/UI/Components/PeoplePicker/OwnersFormField";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  PublicNoteApprovalPolicySummary,
  fetchApprovalPolicy,
  getStepsWithoutActiveApprovers,
} from "../EventNotes/PublicNoteApproval/PublicNoteApprovalUtil";
import TeamsElement from "../Team/TeamsElement";
import UsersElement from "../User/Users";
import {
  PUBLIC_NOTE_APPROVAL_READINESS_COPY,
  PUBLIC_NOTE_APPROVAL_SETTINGS_COPY,
  PublicNoteApprovalSettingsCopy,
  getPublicNoteApprovalApiPath,
  getPublicNoteApprovalSwitchColumn,
} from "./PublicNoteApprovalSettingsCopy";

export interface ComponentProps {
  eventType: PublicNoteApprovalEventType;
}

// The data-testids of the switch's card, the switch, its readiness warning and the step badge.
export const PUBLIC_NOTE_APPROVAL_SWITCHES_TEST_ID: string =
  "public-note-approval-switches";
export const PUBLIC_NOTE_APPROVAL_SWITCH_TEST_ID: string =
  "public-note-approval-switch";
export const PUBLIC_NOTE_APPROVAL_NO_ACTIVE_APPROVERS_TEST_ID: string =
  "public-note-approval-no-active-approvers";
export const PUBLIC_NOTE_APPROVAL_STEP_NO_ACTIVE_APPROVERS_TEST_ID: string =
  "public-note-approval-step-no-active-approvers";

/*
 * Settings > Public Note Approval, under Incidents (an incident's and an
 * episode's public notes) and under Scheduled Maintenance: whether public
 * notes wait for approval before they are published, and who approves them
 * (Common/Types/StatusPage/PublicNoteApproval).
 *
 * The switch is off for every project until somebody turns it on, and it
 * saves the moment it is flipped (the shared ModelSwitchesCard), as the
 * other switches of how a project's incidents behave do; Project Owner or
 * Project Admin, as they are. It turns on only once somebody is set up to
 * approve - the server says so if not.
 *
 * Who approves is a list of steps. Most projects need one: the people and
 * teams any one of whom approves a note. A note that needs a second
 * approval - legal after support - gets another step, below the first;
 * steps are gone through in their order, which is dragged into place.
 *
 * When a step currently has no active (accepted) project members - for
 * example an approver team that has not been onboarded yet, or pending
 * invitations - the switch warns while on and the step row carries a quiet
 * Warning pill, so nobody assumes approvers will be notified before they are.
 */
const PublicNoteApprovalSettings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const projectIdString: string = projectId?.toString() || "";
  const copy: PublicNoteApprovalSettingsCopy =
    PUBLIC_NOTE_APPROVAL_SETTINGS_COPY[props.eventType];
  const apiPath: string = getPublicNoteApprovalApiPath(props.eventType);

  const [policy, setPolicy] = useState<PublicNoteApprovalPolicySummary | null>(
    null,
  );
  const readNumberRef: MutableRefObject<number> = useRef<number>(0);

  const refreshPolicy: () => void = useCallback((): void => {
    if (!projectIdString) {
      setPolicy(null);
      return;
    }

    readNumberRef.current += 1;
    const thisRead: number = readNumberRef.current;

    void fetchApprovalPolicy(apiPath)
      .then((next: PublicNoteApprovalPolicySummary): void => {
        if (thisRead === readNumberRef.current) {
          setPolicy(next);
        }
      })
      .catch((): void => {
        if (thisRead === readNumberRef.current) {
          setPolicy(null);
        }
      });
  }, [apiPath, projectIdString]);

  useEffect(() => {
    refreshPolicy();

    return () => {
      readNumberRef.current += 1;
    };
  }, [refreshPolicy]);

  if (!projectId) {
    return <></>;
  }

  const stepActiveCountById: Record<string, number> = {};

  for (const step of policy?.steps || []) {
    if (typeof step.activeApproverCount === "number") {
      stepActiveCountById[step.id.toLowerCase()] = step.activeApproverCount;
    }
  }

  const emptyStepCount: number = getStepsWithoutActiveApprovers(policy).length;

  return (
    <Fragment>
      <ModelSwitchesCard<Project>
        modelType={Project}
        modelId={projectId}
        cardTitle={translationKey("Public Note Approval")}
        cardDescription={copy.cardDescription}
        switches={[
          {
            column: getPublicNoteApprovalSwitchColumn(props.eventType),
            title: "Require approval before public notes are published",
            getDescription: (): string => {
              return copy.switchDescription;
            },
            getWarning: (isOn: boolean): ReactNode => {
              if (!isOn || emptyStepCount === 0) {
                return undefined;
              }

              return (
                <span
                  data-testid={PUBLIC_NOTE_APPROVAL_NO_ACTIVE_APPROVERS_TEST_ID}
                >
                  {emptyStepCount === 1
                    ? translator.translateText(
                        PUBLIC_NOTE_APPROVAL_READINESS_COPY.oneStepNoActiveApprovers,
                      )
                    : translator.translateTemplate(
                        PUBLIC_NOTE_APPROVAL_READINESS_COPY.manyStepsNoActiveApprovers,
                        { count: String(emptyStepCount) },
                      )}
                </span>
              );
            },
            dataTestId: PUBLIC_NOTE_APPROVAL_SWITCH_TEST_ID,
          },
        ]}
        onSaved={(): void => {
          refreshPolicy();
        }}
        dataTestId={PUBLIC_NOTE_APPROVAL_SWITCHES_TEST_ID}
      />

      <ModelTable<PublicNoteApprovalStep>
        modelType={PublicNoteApprovalStep}
        id={`public-note-approval-steps-${props.eventType}`}
        name={copy.tableName}
        userPreferencesKey={`public-note-approval-steps-${props.eventType}`}
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        isViewable={false}
        query={{
          projectId: projectId,
          eventType: props.eventType,
        }}
        onBeforeCreate={async (
          item: PublicNoteApprovalStep,
        ): Promise<PublicNoteApprovalStep> => {
          item.eventType = props.eventType;
          return item;
        }}
        onFetchSuccess={(): void => {
          refreshPolicy();
        }}
        singularName="Approval Step"
        pluralName="Approval Steps"
        createVerb="Add"
        cardProps={{
          title: translationKey("Who Approves"),
          description: translationKey(
            "Anyone listed in a step can approve a note for that step. Add another step when a note needs a second approval, such as legal after support. Steps are approved in order; drag them to reorder.",
          ),
        }}
        noItemsMessage={translationKey(
          "Nobody approves public notes yet. Add the people or teams who approve them, then turn on approval above.",
        )}
        // A handful of steps at most: nothing to filter.
        filters={[]}
        sortBy="order"
        sortOrder={SortOrder.Ascending}
        enableDragAndDrop={true}
        dragDropIndexField="order"
        selectMoreFields={{
          approverUsers: {
            _id: true,
            name: true,
            email: true,
          },
          approverTeams: {
            _id: true,
            name: true,
          },
        }}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
            // Draws the step's name beside an optional warning pill: each reads its own way.
            getLineText: drawsItsOwnLines,
            getElement: (item: PublicNoteApprovalStep): ReactElement => {
              const stepId: string = (item.id || item._id || "")
                .toString()
                .toLowerCase();
              const hasNone: boolean = Boolean(
                stepId && stepActiveCountById[stepId] === 0,
              );
              const name: string = item.name?.trim() || "";

              if (!hasNone) {
                return name ? (
                  <IsolatedText text={name} />
                ) : (
                  <TableEmptyValue />
                );
              }

              return (
                <div className="flex flex-wrap items-center gap-2">
                  {name ? <IsolatedText text={name} /> : <TableEmptyValue />}
                  <span
                    data-testid={
                      PUBLIC_NOTE_APPROVAL_STEP_NO_ACTIVE_APPROVERS_TEST_ID
                    }
                  >
                    <Pill
                      text={
                        PUBLIC_NOTE_APPROVAL_READINESS_COPY.stepNoActiveApproversBadge
                      }
                      tone={PillTone.Warning}
                      tooltip={
                        PUBLIC_NOTE_APPROVAL_READINESS_COPY.stepNoActiveApproversTooltip
                      }
                    />
                  </span>
                </div>
              );
            },
          },
          {
            field: {
              approverUsers: {
                _id: true,
                name: true,
                email: true,
              },
            },
            title: "People",
            type: FieldType.EntityArray,
            getElement: (item: PublicNoteApprovalStep): ReactElement => {
              return (
                <UsersElement
                  users={(item.approverUsers || []) as Array<User>}
                  showProjectMembershipStatus={true}
                />
              );
            },
          },
          {
            field: {
              approverTeams: {
                _id: true,
                name: true,
              },
            },
            title: "Teams",
            type: FieldType.EntityArray,
            getElement: (item: PublicNoteApprovalStep): ReactElement => {
              return (
                <TeamsElement
                  teams={(item.approverTeams || []) as Array<Team>}
                />
              );
            },
          },
        ]}
        formFields={[
          getOwnersFormField<PublicNoteApprovalStep>({
            fieldKey: "approvers",
            usersKey: "approverUsers",
            teamsKey: "approverTeams",
            title: "Approvers",
            description: translationKey(
              "Any one of these people, or of the members of these teams, can approve a note for this step. Nobody approves a note they sent for approval.",
            ),
            required: true,
          }),
          {
            field: {
              name: true,
            },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "e.g. Legal",
            description: translationKey(
              "Optional. Shown to approvers and authors when a note waits for this step.",
            ),
          },
        ]}
        viewPageRoute={Navigation.getCurrentRoute()}
      />
    </Fragment>
  );
};

export default PublicNoteApprovalSettings;
