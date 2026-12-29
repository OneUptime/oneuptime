import AppLink from "../../AppLink/AppLink";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorTemplate from "Common/Models/DatabaseModels/MonitorTemplate";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import AlertBanner, {
  AlertBannerType,
} from "Common/UI/Components/AlertBanner/AlertBanner";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import API from "Common/UI/Utils/API/API";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import Toast from "Common/UI/Utils/Toast";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import {
  getMonitorDifferences,
  MonitorDifferences,
  syncOneMonitor,
} from "./MonitorTemplateChangeApi";
import {
  FIELDS_OF_PART,
  MonitorTemplatePart,
} from "./MonitorTemplateSyncDialog";

/*
 * A MONITOR THAT DIFFERS FROM ITS TEMPLATE SAYS SO (#16490).
 *
 * Above the criteria of a monitor, and above its interval: which template it
 * is linked to, that the two differ, and one button to take what the template
 * says. Whether the template was edited since or the monitor was makes no
 * difference to what it does, so the banner does not guess. A monitor may
 * well have criteria of its own, so it is a note and no warning.
 *
 * A failed read draws nothing.
 */

export type PartOfMonitor =
  | MonitorTemplatePart.Criteria
  | MonitorTemplatePart.Interval;

export const DIFFERS_TITLES: Record<PartOfMonitor, string> = {
  [MonitorTemplatePart.Criteria]: translationKey(
    "These criteria differ from the template's",
  ),
  [MonitorTemplatePart.Interval]: translationKey(
    "This interval or probe agreement differs from the template's",
  ),
};

export const DIFFERS_TEXT: string = translationKey(
  "This monitor is linked to {{templateName}}, and takes what the template says when you sync it.",
);

export const SYNC_THIS_MONITOR: Record<PartOfMonitor, string> = {
  [MonitorTemplatePart.Criteria]: translationKey(
    "Replaces this monitor's criteria and step settings with those of {{templateName}}. It keeps what it watches. This cannot be undone.",
  ),
  [MonitorTemplatePart.Interval]: translationKey(
    "Replaces this monitor's interval and probe agreement with those of {{templateName}}. This cannot be undone.",
  ),
};

export const SYNCED_THIS_MONITOR: string = translationKey(
  "Synced from {{templateName}}.",
);

export const DIFFERS_NOTICE_TEST_ID: string = "monitor-differs-from-template";

/*
 * Whether the reader may see which template a monitor is linked to: asked
 * before the page reads its name, as a relation the reader cannot read fails
 * the whole read of the monitor.
 */
export function canReadTemplateOfMonitor(): boolean {
  return (
    PermissionGate.canReadColumn(new Monitor(), "monitorTemplate") &&
    PermissionGate.check(new MonitorTemplate(), ModelAction.Read).isAllowed
  );
}

export interface ComponentProps {
  monitorId: ObjectID;
  part: PartOfMonitor;
  // The template the monitor is linked to, if any: its id and its name.
  monitorTemplate: MonitorTemplate | undefined;
  // Changes when what the notice compares was saved on the page.
  refreshToggle?: string | undefined;
  // The monitor has what the template says now.
  onSynced: () => void;
}

const DiffersFromTemplateNotice: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [differences, setDifferences] = useState<MonitorDifferences | null>(
    null,
  );
  const [isConfirming, setIsConfirming] = useState<boolean>(false);
  const [isSyncing, setIsSyncing] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  const monitorId: string = props.monitorId.toString();
  const templateId: string = props.monitorTemplate?._id?.toString() || "";

  useEffect(() => {
    let isCancelled: boolean = false;
    setDifferences(null);

    if (templateId) {
      getMonitorDifferences({
        monitorTemplateId: templateId,
        monitorId: monitorId,
      })
        .then((read: MonitorDifferences) => {
          if (!isCancelled) {
            setDifferences(read);
          }
        })
        .catch(() => {
          // Advisory only: a failed read draws nothing.
        });
    }

    return () => {
      isCancelled = true;
    };
  }, [templateId, monitorId, props.refreshToggle]);

  if (!differences?.[props.part]) {
    return <></>;
  }

  const gate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    new Monitor(),
    props.part === MonitorTemplatePart.Criteria
      ? "monitorSteps"
      : "monitoringInterval",
  );

  const templateName: string = props.monitorTemplate?.templateName || "";

  const sync: () => Promise<void> = async (): Promise<void> => {
    setIsSyncing(true);
    setError("");

    try {
      await syncOneMonitor({
        monitorTemplateId: templateId,
        monitorId: monitorId,
        fields: FIELDS_OF_PART[props.part],
        keepOwnTargets: true,
      });
      setIsConfirming(false);
      Toast.success(
        translator.translateTemplate(SYNCED_THIS_MONITOR, {
          templateName: templateName || translatableTerm("the template"),
        }),
      );
      props.onSynced();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsSyncing(false);
    }
  };

  return (
    <>
      <AlertBanner
        type={AlertBannerType.Info}
        title={DIFFERS_TITLES[props.part]}
        dataTestId={DIFFERS_NOTICE_TEST_ID}
        rightElement={
          gate.isAllowed || gate.disabledReason ? (
            <Button
              title="Sync from Template"
              icon={IconProp.Refresh}
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Small}
              disabled={!gate.isAllowed}
              tooltip={gate.disabledReason}
              onClick={() => {
                setError("");
                setIsConfirming(true);
              }}
            />
          ) : undefined
        }
      >
        <p>
          <TranslatedSentence
            template={DIFFERS_TEXT}
            slots={{
              templateName: (
                <AppLink
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW] as Route,
                    { modelId: new ObjectID(templateId) },
                  )}
                  className="font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
                >
                  <IsolatedText text={templateName} />
                </AppLink>
              ),
            }}
          />
        </p>
      </AlertBanner>

      {isConfirming && (
        <ConfirmModal
          title="Sync from Template"
          description={
            <span>
              {translator.translateTemplate(SYNC_THIS_MONITOR[props.part], {
                templateName: templateName || translatableTerm("the template"),
              })}
            </span>
          }
          submitButtonText="Sync Now"
          isLoading={isSyncing}
          error={error || undefined}
          onClose={() => {
            setIsConfirming(false);
          }}
          onSubmit={() => {
            void sync();
          }}
        />
      )}
    </>
  );
};

export default DiffersFromTemplateNotice;
