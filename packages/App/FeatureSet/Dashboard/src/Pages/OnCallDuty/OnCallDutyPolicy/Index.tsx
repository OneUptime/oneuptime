import LabelsElement from "Common/UI/Components/Label/Labels";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import RecordActivityLine from "Common/UI/Components/Detail/RecordActivityLine";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyCustomField from "Common/Models/DatabaseModels/OnCallDutyPolicyCustomField";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import OverviewCustomFields from "../../../Components/CustomFields/OverviewCustomFields";
import OnCallDutyPolicyFeedElement from "../../../Components/OnCallPolicy/OnCallDutyPolicyFeed";
import OnCallPolicySummary from "../../../Components/OnCallPolicy/OnCallPolicySummary";
import ResponderReadinessCard from "../../../Components/OnCallPolicy/Readiness/ResponderReadinessCard";
import { getTestPolicyGate } from "../../../Components/OnCallTestPage/OnCallTestPageAccess";
import SendTestPageButton from "../../../Components/OnCallTestPage/SendTestPageButton";
import SetupHealthRecordFindings from "../../../Components/SetupHealth/SetupHealthRecordFindings";
import ResourceHeroDescription from "../../../Components/TelemetryResource/ResourceHeroDescription";
import {
  RESOURCE_HERO_CONTROLS_CLASS_NAME,
  RESOURCE_HERO_CONTROLS_TEST_ID,
  RESOURCE_HERO_IDENTITY_CLASS_NAME,
  RESOURCE_HERO_IDENTITY_TEST_ID,
  RESOURCE_HERO_TOP_ROW_CLASS_NAME,
  RESOURCE_HERO_TOP_ROW_TEST_ID,
} from "../../../Components/TelemetryResource/ResourceHeroLayout";
import UsedByCard from "../../../Components/UsedBy/UsedByCard";
import {
  SetupHealthCheck,
  SetupHealthRecordKind,
} from "Common/Types/SetupHealth/SetupHealth";
import { UsedByRecordKind } from "Common/Types/UsedBy/UsedBy";
import { isNameTakenRefusal } from "Common/Types/Database/UniqueName";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

/*
 * What the policy's own cards say already, so Setup Health's line at the
 * top leaves it out: the summary says it has no escalation rules, and which
 * levels reach nobody right now; What runs this policy (#7758) says when
 * nothing runs it, and marks Off a rule that would but is switched off.
 */
export const POLICY_PAGE_SAYS: ReadonlyArray<SetupHealthCheck> = [
  SetupHealthCheck.PolicyHasNoEscalationRules,
  SetupHealthCheck.PolicyReachesNobody,
  SetupHealthCheck.PolicyNotRun,
];

const OnCallDutyPolicyView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  const [policy, setPolicy] = useState<OnCallDutyPolicy | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [showEditModal, setShowEditModal] = useState<boolean>(false);
  const [refreshCount, setRefreshCount] = useState<number>(0);

  const editGate: PermissionGateResult = PermissionGate.check(
    new OnCallDutyPolicy(),
    ModelAction.Update,
  );
  const testPolicyGate: PermissionGateResult = getTestPolicyGate();

  useEffect(() => {
    let isCurrent: boolean = true;

    const loadPolicy: () => Promise<void> = async (): Promise<void> => {
      setIsLoading(true);
      setError("");

      try {
        const item: OnCallDutyPolicy | null =
          await ModelAPI.getItem<OnCallDutyPolicy>({
            modelType: OnCallDutyPolicy,
            id: modelId,
            select: {
              _id: true,
              name: true,
              description: true,
              isArchived: true,
              labels: {
                _id: true,
                name: true,
                color: true,
              },
            },
          });

        if (!isCurrent) {
          return;
        }

        setPolicy(item);
      } catch (err) {
        if (!isCurrent) {
          return;
        }
        setError(API.getFriendlyMessage(err));
      } finally {
        if (isCurrent) {
          setIsLoading(false);
        }
      }
    };

    void loadPolicy();

    return () => {
      isCurrent = false;
    };
  }, [modelId.toString(), refreshCount]);

  const escalationRulesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION] as Route,
    { modelId: modelId },
  );

  const renderHero: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return <PageSkeleton />;
    }

    if (error) {
      return <ErrorMessage message={error} />;
    }

    if (!policy) {
      return <ErrorMessage message="On-Call Policy not found." />;
    }

    const displayName: string =
      policy.name?.toString() ||
      translator.translateText("Untitled On-Call Policy") ||
      "Untitled On-Call Policy";
    const isArchived: boolean = Boolean(policy.isArchived);

    return (
      <div
        data-testid="on-call-policy-hero"
        className="relative mb-6 rounded-xl border border-gray-200 bg-white shadow-sm"
      >
        <div className="pointer-events-none absolute inset-0 overflow-hidden rounded-xl">
          <div
            className="absolute inset-x-0 top-0 h-24 bg-gradient-to-br from-indigo-50 via-white to-white"
            aria-hidden="true"
          />
        </div>
        <div className="relative">
          <div className="relative px-6 py-5">
            <div
              data-testid={RESOURCE_HERO_TOP_ROW_TEST_ID}
              className={RESOURCE_HERO_TOP_ROW_CLASS_NAME}
            >
              <div
                data-testid={RESOURCE_HERO_IDENTITY_TEST_ID}
                className={RESOURCE_HERO_IDENTITY_CLASS_NAME}
              >
                <div className="flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-lg bg-white shadow-sm ring-1 ring-inset ring-indigo-200">
                  <Icon
                    icon={IconProp.Call}
                    className="h-6 w-6 text-indigo-600"
                  />
                </div>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h1 className="truncate text-xl font-semibold text-gray-900">
                      {displayName}
                    </h1>
                    <Pill
                      text={isArchived ? "Archived" : "Active"}
                      tone={isArchived ? PillTone.Warning : PillTone.Success}
                      dataTestId="on-call-policy-status-pill"
                    />
                  </div>
                  <ResourceHeroDescription text={policy.description} />
                  {policy.labels && policy.labels.length > 0 && (
                    <div className="mt-2.5">
                      <LabelsElement labels={policy.labels} />
                    </div>
                  )}
                </div>
              </div>

              <div
                data-testid={RESOURCE_HERO_CONTROLS_TEST_ID}
                className={RESOURCE_HERO_CONTROLS_CLASS_NAME}
              >
                <div className="flex flex-wrap items-center gap-2">
                  {!isArchived &&
                    (testPolicyGate.isAllowed ||
                      testPolicyGate.disabledReason) && (
                      <SendTestPageButton
                        target={{
                          kind: "policy",
                          policyId: modelId.toString(),
                        }}
                        buttonStyle={ButtonStyleType.NORMAL}
                        disabled={!testPolicyGate.isAllowed}
                        tooltip={
                          testPolicyGate.isAllowed
                            ? undefined
                            : testPolicyGate.disabledReason
                        }
                        dataTestId="on-call-policy-hero-test-policy"
                      />
                    )}
                  <Button
                    title="Escalation Rules"
                    icon={IconProp.BarsArrowDown}
                    buttonStyle={ButtonStyleType.OUTLINE}
                    dataTestId="on-call-policy-hero-escalation-rules"
                    onClick={() => {
                      Navigation.navigate(escalationRulesRoute);
                    }}
                  />
                  {(editGate.isAllowed || editGate.disabledReason) && (
                    <Button
                      title="Edit"
                      icon={IconProp.Edit}
                      buttonStyle={ButtonStyleType.OUTLINE}
                      disabled={!editGate.isAllowed}
                      tooltip={
                        editGate.isAllowed ? undefined : editGate.disabledReason
                      }
                      dataTestId="on-call-policy-hero-edit"
                      onClick={() => {
                        setShowEditModal(true);
                      }}
                    />
                  )}
                </div>
              </div>
            </div>
          </div>

          <div className="border-t border-gray-100 px-6 py-3">
            <RecordActivityLine
              modelType={OnCallDutyPolicy}
              recordId={modelId}
            />
          </div>
        </div>
      </div>
    );
  };

  return (
    <Fragment>
      {/*
       * Setup Health's findings about this policy (#7297), less what this
       * page's own cards say (POLICY_PAGE_SAYS): that nothing runs it is
       * What runs this policy's to say, below.
       */}
      <SetupHealthRecordFindings
        recordKind={SetupHealthRecordKind.OnCallDutyPolicy}
        recordId={modelId}
        saidByThisPage={POLICY_PAGE_SAYS}
      />

      {renderHero()}

      <OverviewCustomFields
        modelId={modelId}
        modelType={OnCallDutyPolicy}
        customFieldType={OnCallDutyPolicyCustomField}
        resourceName="On-Call Policy"
      />

      {/* At-a-glance overview of how this policy escalates. */}
      <OnCallPolicySummary
        onCallDutyPolicyId={modelId}
        projectId={ProjectUtil.getCurrentProjectId()!}
      />

      {/*
       * Whether the people this policy pages can actually be reached. It sits
       * directly under the escalation summary because the two answer halves of
       * the same question: the summary says who gets paged, this says whether
       * that page lands.
       */}
      <ResponderReadinessCard onCallDutyPolicyId={modelId} />

      {/*
       * What runs it (#7758): the summary says who is paged, this says
       * when - the on-call rules, monitors and templates that page the
       * policy - and says so plainly when nothing does yet.
       */}
      <UsedByCard
        recordKind={UsedByRecordKind.OnCallPolicy}
        recordId={modelId}
      />

      <OnCallDutyPolicyFeedElement onCallDutyPolicyId={modelId} />

      {showEditModal && (
        <ModelFormModal<OnCallDutyPolicy>
          title="Edit On-Call Policy"
          name="On-Call Policy > Edit On-Call Policy"
          modelType={OnCallDutyPolicy}
          modelIdToEdit={modelId}
          submitButtonText="Save Changes"
          onClose={() => {
            setShowEditModal(false);
          }}
          onSuccess={() => {
            setShowEditModal(false);
            setRefreshCount((count: number): number => {
              return count + 1;
            });
          }}
          formProps={{
            name: "On-Call Policy > Edit On-Call Policy",
            modelType: OnCallDutyPolicy,
            id: "edit-on-call-policy-form",
            formType: FormType.Update,
            fields: [
              {
                field: {
                  name: true,
                },
                title: "Name",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "e.g., Platform on-call",
                hideColumnDescription: true,
                validation: {
                  minLength: 2,
                },
                // Another policy's name, said under the field (#9742).
                ownsServerError: isNameTakenRefusal,
              },
              {
                field: {
                  description: true,
                },
                title: "Description",
                fieldType: FormFieldSchemaType.LongText,
                required: false,
                placeholder: "Description",
                hideColumnDescription: true,
              },
              getLabelsFormField<OnCallDutyPolicy>(),
            ],
          }}
        />
      )}
    </Fragment>
  );
};

export default OnCallDutyPolicyView;
