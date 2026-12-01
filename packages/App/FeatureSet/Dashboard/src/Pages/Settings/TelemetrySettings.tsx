import ProjectUtil from "Common/UI/Utils/Project";
import PageComponentProps from "../PageComponentProps";
import { getTelemetryRetentionUpsell } from "../../Components/TelemetryResource/TelemetryResourceRetentionSettings";
import RetentionOverrideLeftover from "../../Components/TelemetryResource/RetentionOverrideLeftover";
import { RetentionOverrideLeftoverKind } from "../../Components/TelemetryResource/RetentionOverrideLeftoverCopy";
import useRetentionFold, {
  RetentionFold,
} from "../../Components/TelemetryResource/UseRetentionFold";
import {
  isEnterpriseFeatureEligible,
  TELEMETRY_RETENTION_REQUIRED_PLAN,
} from "../../Enterprise/EnterpriseEligibility";
import EnterprisePluginPage from "../../Enterprise/EnterprisePluginPage";
import RulesPastRetentionNotice from "../../Components/SecurityEvents/Retention/RulesPastRetentionNotice";
import { ProjectTelemetryRetentionByTypeProps } from "../../Enterprise/EnterprisePlugins";
import { getDashboardPlugins } from "../../Enterprise/Plugins";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Project from "Common/Models/DatabaseModels/Project";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ProjectTelemetryRetentionLimitsAnswer,
  TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS,
  TELEMETRY_RETENTION_SERVER_LIMITS_ROUTE,
  TelemetryRetentionLimitSource,
  readProjectTelemetryRetentionLimitsAnswer,
} from "Common/Types/Telemetry/TelemetryRetentionLimits";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Settings > Telemetry. The project's default retention is part of every
 * edition; retention by telemetry type is Enterprise
 * (ee/Dashboard/TelemetryRetention), shown when the project may use it and
 * this build includes it, and as an upsell card otherwise - with, on
 * OneUptime Cloud below the plan, the retention by type a trial left set
 * under it, so it can be removed (RetentionOverrideLeftover).
 *
 * Retention by type is an advanced feature most projects never use, so it
 * waits folded under More settings, below the default everyone sets; the
 * folded header says how many types it overrides while it does
 * (Components/TelemetryResource/TelemetryRetentionFold). A link to
 * #retention-by-telemetry-type (or #retention-overrides, the upsell) opens
 * it there. Open, the fold says nothing of its own: its one card says what
 * it is.
 *
 * The default is also how long Security Events keeps security events, and
 * what its rules, Run on Past Events and hunts can read back to (#10432):
 * the card says so, and under it, when enabled detection rules look back
 * further, which ones and the retention that covers them
 * (RulesPastRetentionNotice).
 */
export const PROJECT_TELEMETRY_MORE_SETTINGS_TEST_ID: string =
  "project-telemetry-more-settings";

export const TELEMETRY_RETENTION_MAX_NOTICE_TEST_ID: string =
  "telemetry-retention-max-notice";

export const fetchProjectTelemetryRetentionLimits: (
  projectId: ObjectID,
) => Promise<ProjectTelemetryRetentionLimitsAnswer | null> = async (
  projectId: ObjectID,
): Promise<ProjectTelemetryRetentionLimitsAnswer | null> => {
  try {
    const crudPath: string =
      new Project().getCrudApiPath()?.toString() || "/project";
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          `${crudPath}/${projectId.toString()}/${TELEMETRY_RETENTION_SERVER_LIMITS_ROUTE}`,
        ),
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse || response.isFailure()) {
      return null;
    }

    return readProjectTelemetryRetentionLimitsAnswer(response.data);
  } catch {
    return null;
  }
};

const TelemetrySettings: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const [retentionLimits, setRetentionLimits] =
    useState<ProjectTelemetryRetentionLimitsAnswer | null>(null);
  const [savedDefaultDays, setSavedDefaultDays] = useState<number | null>(null);

  useEffect(() => {
    let isCurrent: boolean = true;

    if (!projectId) {
      return;
    }

    void fetchProjectTelemetryRetentionLimits(projectId).then(
      (loaded: ProjectTelemetryRetentionLimitsAnswer | null) => {
        if (isCurrent) {
          setRetentionLimits(loaded);
        }
      },
    );

    return () => {
      isCurrent = false;
    };
  }, [projectId?.toString()]);

  const retentionFold: RetentionFold = useRetentionFold({
    isEnterpriseCardDrawn:
      isEnterpriseFeatureEligible(TELEMETRY_RETENTION_REQUIRED_PLAN) &&
      Boolean(getDashboardPlugins().SettingsTelemetryRetentionByType),
    hasOwnRetention: false,
  });

  const effectiveMaxInDays: number | null =
    retentionLimits?.effectiveMaxInDays ?? null;
  const maxDaysText: string =
    effectiveMaxInDays !== null
      ? translator.translatePlural(
          { one: "{{count}} day", other: "{{count}} days" },
          effectiveMaxInDays,
        )
      : "";
  const isSavedAboveMax: boolean =
    effectiveMaxInDays !== null &&
    savedDefaultDays !== null &&
    savedDefaultDays > effectiveMaxInDays;

  return (
    <Fragment>
      <CardModelDetail
        name="Telemetry Data Retention"
        cardProps={{
          title: "Telemetry Data Retention",
          description:
            "How long telemetry is kept when no override applies, security events included: Security Events' rules, Run on Past Events and hunts read back only this far.",
        }}
        isEditable={true}
        editButtonText="Edit Retention Settings"
        formFields={[
          {
            field: { defaultTelemetryRetentionInDays: true },
            title: "Default Retention (Days)",
            fieldType: FormFieldSchemaType.Number,
            required: true,
            description:
              effectiveMaxInDays !== null
                ? translator.translateTemplate(
                    "Days to keep telemetry, security events included, up to {{max}}.",
                    { max: maxDaysText },
                  )
                : "Days to keep telemetry, security events included, when no more specific retention is configured.",
            placeholder: "15",
            validation: {
              minValue: 1,
              maxValue:
                effectiveMaxInDays ?? TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS,
            },
          },
        ]}
        onSaveSuccess={() => {
          Toast.success(translator.translateText("Saved") || "Saved");
        }}
        modelDetailProps={{
          modelType: Project,
          id: "model-detail-project-telemetry-retention",
          onItemLoaded: (item: Project) => {
            if (typeof item.defaultTelemetryRetentionInDays === "number") {
              setSavedDefaultDays(item.defaultTelemetryRetentionInDays);
            }
          },
          fields: [
            {
              field: { defaultTelemetryRetentionInDays: true },
              fieldType: FieldType.Number,
              title: "Default Retention (Days)",
              placeholder: "15",
            },
          ],
          modelId: projectId!,
        }}
      />
      {effectiveMaxInDays !== null ? (
        <div
          className="mb-5"
          data-testid={TELEMETRY_RETENTION_MAX_NOTICE_TEST_ID}
        >
          <Alert
            type={AlertType.INFO}
            title={
              retentionLimits?.source === TelemetryRetentionLimitSource.Project
                ? translator.translateTemplate(
                    "This project's telemetry retention is capped at {{max}} by an instance admin. New telemetry is kept for at most {{max}}.",
                    { max: maxDaysText },
                  )
                : translator.translateTemplate(
                    "This server caps telemetry retention at {{max}}. New telemetry is kept for at most {{max}}.",
                    { max: maxDaysText },
                  )
            }
            {...(isSavedAboveMax
              ? {
                  strongTitle: translator.translateTemplate(
                    "Saved setting ({{saved}}) is capped for new records.",
                    {
                      saved: translator.translatePlural(
                        { one: "{{count}} day", other: "{{count}} days" },
                        savedDefaultDays!,
                      ),
                    },
                  ),
                }
              : {})}
          />
        </div>
      ) : (
        <></>
      )}
      {/*
       * Enabled detection rules that look back further than security
       * events are kept: shown only when some do.
       */}
      <RulesPastRetentionNotice className="mb-5" />
      <AdvancedPageSection
        items={retentionFold.items}
        dataTestId={PROJECT_TELEMETRY_MORE_SETTINGS_TEST_ID}
      >
        <EnterprisePluginPage<ProjectTelemetryRetentionByTypeProps>
          plugin={getDashboardPlugins().SettingsTelemetryRetentionByType}
          pluginProps={{
            ...props,
            onRetentionChange: retentionFold.onRetentionChange,
          }}
          requiredPlan={TELEMETRY_RETENTION_REQUIRED_PLAN}
          upsell={getTelemetryRetentionUpsell(
            translationKey(
              "Keep telemetry of each type for longer or shorter than the project's default retention.",
            ),
          )}
          belowPlan={
            <RetentionOverrideLeftover<Project>
              modelType={Project}
              modelId={ProjectUtil.getCurrentProjectId()!}
              kind={RetentionOverrideLeftoverKind.Project}
              onOverrideChange={(isSet: boolean) => {
                retentionFold.onRetentionChange({
                  isLeftoverOverrideSet: isSet,
                });
              }}
            />
          }
        />
      </AdvancedPageSection>
    </Fragment>
  );
};

export default TelemetrySettings;
