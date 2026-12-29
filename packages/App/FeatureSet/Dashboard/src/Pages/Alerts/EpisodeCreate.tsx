import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Route from "Common/Types/API/Route";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import ModelForm, { FormType } from "Common/UI/Components/Forms/ModelForm";
import Navigation from "Common/UI/Utils/Navigation";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Card from "Common/UI/Components/Card/Card";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Label from "Common/Models/DatabaseModels/Label";
import getLabelsFormField from "../../Utils/Form/LabelsFormField";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import ObjectID from "Common/Types/ObjectID";
import FetchLabels from "../../Components/Label/FetchLabels";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  IsStateOffered,
  useStatesForFormLabels,
} from "../../Components/EventView/useOfferedStates";
import { StateListType } from "Common/Utils/StateListType";
import FetchOnCallDutyPolicies from "../../Components/OnCallPolicy/FetchOnCallPolicies";
import FetchAlertState from "../../Components/AlertState/FetchAlertState";
import FetchAlertSeverity from "../../Components/AlertSeverity/FetchAlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import getOwnersFormField from "Common/UI/Components/PeoplePicker/OwnersFormField";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { getOwnersOnCreateFieldOptions } from "../../Components/OwnersOnCreate/OwnersOnCreateField";
import { OwnerRulePreviewEvent } from "Common/Types/Rules/OwnerRulePreview";

/*
 * Creating an episode asks for its title, severity and description. The
 * state it starts in and its labels are folded under one "Advanced" header
 * at the end of Episode Details: it says "Configured" when one of them holds
 * something, and opens by itself when one fails validation.
 */
const advancedSection: FormFieldCollapsibleSection<AlertEpisode> =
  getAdvancedFormSection<AlertEpisode>();

const EpisodeCreate: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();

  // Initial State offers what the labels picked beside it allow (#13775).
  const isStateOffered: IsStateOffered<AlertEpisode> =
    useStatesForFormLabels<AlertEpisode>(StateListType.AlertState);

  return (
    <Fragment>
      <Card
        title="Create New Alert Episode"
        description={
          "Create a new alert episode to group related alerts together and manage them as a single unit."
        }
        className="mb-10"
      >
        <div>
          <ModelForm<AlertEpisode>
            modelType={AlertEpisode}
            name="Create New Alert Episode"
            id="create-alert-episode-form"
            fields={[
              {
                field: {
                  title: true,
                },
                title: "Title",
                fieldType: FormFieldSchemaType.Text,
                stepId: "episode-details",
                required: true,
                placeholder: "Episode Title",
                // Its column's description only says the title again.
                hideColumnDescription: true,
                validation: {
                  minLength: 2,
                },
              },
              {
                field: {
                  alertSeverity: true,
                },
                title: "Alert Severity",
                stepId: "episode-details",
                description: "How serious is it?",
                fieldType: FormFieldSchemaType.Dropdown,
                dropdownModal: {
                  type: AlertSeverity,
                  labelField: "name",
                  valueField: "_id",
                  sort: {
                    order: SortOrder.Ascending,
                  },
                },
                required: false,
                placeholder: "Alert Severity",
                getSummaryElement: (item: FormValues<AlertEpisode>) => {
                  if (!item.alertSeverity) {
                    return (
                      <p>
                        {translator.translateText(
                          "No alert severity selected.",
                        )}
                      </p>
                    );
                  }

                  return (
                    <FetchAlertSeverity
                      alertSeverityId={
                        new ObjectID(item.alertSeverity.toString())
                      }
                    />
                  );
                },
              },
              {
                field: {
                  description: true,
                },
                title: "Description",
                stepId: "episode-details",
                fieldType: FormFieldSchemaType.Markdown,
                required: false,
                description: "Describe the episode details here.",
              },
              /*
               * Left empty, the episode starts in the project's starting
               * state, which is what the server picks when it is not sent.
               */
              {
                field: {
                  currentAlertState: true,
                },
                title: "Initial State",
                stepId: "episode-details",
                description:
                  "Leave empty for the usual starting state. Pick a later state to record an episode that is already acknowledged or resolved. No one is paged for it.",
                fieldType: FormFieldSchemaType.Dropdown,
                dropdownModal: {
                  type: AlertState,
                  labelField: "name",
                  valueField: "_id",
                  sort: {
                    order: SortOrder.Ascending,
                  },
                  isOptionOffered: isStateOffered,
                },
                required: false,
                placeholder: "Select Initial State",
                collapsibleSection: advancedSection,
                getSummaryElement: (item: FormValues<AlertEpisode>) => {
                  if (!item.currentAlertState) {
                    return (
                      <p>
                        {translator.translateText("The usual starting state.")}
                      </p>
                    );
                  }

                  return (
                    <FetchAlertState
                      alertStateId={
                        new ObjectID(item.currentAlertState.toString())
                      }
                    />
                  );
                },
              },
              getLabelsFormField<AlertEpisode>({
                stepId: "episode-details",
                collapsibleSection: advancedSection,
                getSummaryElement: (item: FormValues<AlertEpisode>) => {
                  if (!item.labels || !Array.isArray(item.labels)) {
                    return (
                      <p>{translator.translateText("No labels assigned.")}</p>
                    );
                  }

                  const labelIds: Array<ObjectID> = [];

                  for (const label of item.labels) {
                    if (typeof label === "string") {
                      labelIds.push(new ObjectID(label));
                      continue;
                    }

                    if (label instanceof ObjectID) {
                      labelIds.push(label);
                      continue;
                    }

                    if (label instanceof Label) {
                      labelIds.push(new ObjectID(label._id?.toString() || ""));
                      continue;
                    }
                  }

                  return (
                    <div>
                      <FetchLabels labelIds={labelIds} />
                    </div>
                  );
                },
              }),
              {
                field: {
                  onCallDutyPolicies: true,
                },
                title: "On-Call Policy",
                stepId: "on-call",
                description:
                  "The on-call policies to page as soon as the episode is created.",
                fieldType: FormFieldSchemaType.MultiSelectDropdown,
                dropdownModal: {
                  type: OnCallDutyPolicy,
                  labelField: "name",
                  valueField: "_id",
                },
                required: false,
                placeholder: "Select on-call policies",
                getSummaryElement: (item: FormValues<AlertEpisode>) => {
                  if (
                    !item.onCallDutyPolicies ||
                    !Array.isArray(item.onCallDutyPolicies)
                  ) {
                    return (
                      <p>
                        {translator.translateText(
                          "No on-call policies will be executed when this episode is created.",
                        )}
                      </p>
                    );
                  }

                  const onCallDutyPolicyIds: Array<ObjectID> = [];

                  for (const onCallDutyPolicy of item.onCallDutyPolicies) {
                    if (typeof onCallDutyPolicy === "string") {
                      onCallDutyPolicyIds.push(new ObjectID(onCallDutyPolicy));
                      continue;
                    }

                    if (onCallDutyPolicy instanceof ObjectID) {
                      onCallDutyPolicyIds.push(onCallDutyPolicy);
                      continue;
                    }

                    if (onCallDutyPolicy instanceof OnCallDutyPolicy) {
                      onCallDutyPolicyIds.push(
                        new ObjectID(onCallDutyPolicy._id?.toString() || ""),
                      );
                      continue;
                    }
                  }

                  return (
                    <div>
                      <FetchOnCallDutyPolicies
                        onCallDutyPolicyIds={onCallDutyPolicyIds}
                      />
                    </div>
                  );
                },
              },
              /*
               * People and teams in one picker, kept in ownerUsers /
               * ownerTeams: AlertEpisodeService asks whether the creator may
               * add them before the episode is saved, and adds them as its
               * owners once it exists. The creator's own teams are one click
               * away under it, and the summary step lists the owners by name
               * with the owner rules that will add more (OwnersOnCreate).
               */
              getOwnersFormField<AlertEpisode>({
                stepId: "on-call",
                ...getOwnersOnCreateFieldOptions<AlertEpisode>(
                  OwnerRulePreviewEvent.AlertEpisode,
                ),
              }),
            ]}
            steps={[
              {
                title: "Episode Details",
                id: "episode-details",
              },
              // Who is paged and who owns the episode, on one step.
              {
                title: "On-Call & Owners",
                id: "on-call",
              },
            ]}
            onSuccess={(createdItem: AlertEpisode) => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteUtil.populateRouteParams(
                    RouteMap[PageMap.ALERT_EPISODE_VIEW] as Route,
                    {
                      modelId: createdItem._id,
                    },
                  ),
                ),
              );
            }}
            submitButtonText={"Create Episode"}
            formType={FormType.Create}
            summary={{
              enabled: true,
            }}
          />
        </div>
      </Card>
    </Fragment>
  );
};

export default EpisodeCreate;
