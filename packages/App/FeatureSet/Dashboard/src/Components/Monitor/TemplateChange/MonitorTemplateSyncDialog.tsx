import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import {
  MonitorTemplateChangeKind,
  MonitorTemplateChangeView,
} from "Common/Types/Monitor/MonitorTemplateChange";
import MonitorTemplateSyncFieldUtil, {
  MonitorTemplateSyncField,
} from "Common/Types/Monitor/MonitorTemplateSyncField";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import API from "Common/UI/Utils/API/API";
import {
  ComposedValue,
  composedValue,
  PluralTemplate,
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { getMonitorTemplateSyncFieldSummary } from "../../Form/Monitor/MonitorTemplateSyncFields";
import {
  startMonitorTemplateChange,
  syncOneMonitor,
} from "./MonitorTemplateChangeApi";

/*
 * ASKS BEFORE A TEMPLATE IS SYNCED.
 *
 * To every monitor linked to it, one part of the template at a time: a change
 * the server runs, as a move is. A template may have tens of thousands of
 * monitors, and the request that used to wait for them all ended in a
 * gateway's timeout. Or to one monitor, all of it, at once.
 *
 * Each monitor keeps what it watches unless the switch says otherwise
 * (#16490): a template of a thousand Ping monitors names one address.
 */

// What of a template is synced to its linked monitors: one card of its page each.
export enum MonitorTemplatePart {
  Criteria = "criteria",
  Interval = "interval",
  Labels = "labels",
  CustomFields = "customFields",
}

// The template's fields each part is, as the sync routes name them.
export const FIELDS_OF_PART: Record<
  MonitorTemplatePart,
  ReadonlyArray<string>
> = {
  [MonitorTemplatePart.Criteria]: ["monitorSteps"],
  [MonitorTemplatePart.Interval]: [
    "monitoringInterval",
    "minimumProbeAgreement",
  ],
  [MonitorTemplatePart.Labels]: ["labels"],
  [MonitorTemplatePart.CustomFields]: ["customFields"],
};

const TITLES: Record<MonitorTemplatePart, string> = {
  [MonitorTemplatePart.Criteria]: translationKey(
    "Sync Criteria to Linked Monitors",
  ),
  [MonitorTemplatePart.Interval]: translationKey(
    "Sync Interval to Linked Monitors",
  ),
  [MonitorTemplatePart.Labels]: translationKey(
    "Sync Labels to Linked Monitors",
  ),
  [MonitorTemplatePart.CustomFields]: translationKey(
    "Sync Custom Fields to Linked Monitors",
  ),
};

const BUTTONS: Record<MonitorTemplatePart, string> = {
  [MonitorTemplatePart.Criteria]: translationKey("Sync Criteria"),
  [MonitorTemplatePart.Interval]: translationKey("Sync Interval"),
  [MonitorTemplatePart.Labels]: translationKey("Sync Labels"),
  [MonitorTemplatePart.CustomFields]: translationKey("Sync Custom Fields"),
};

const DESCRIPTIONS: Record<MonitorTemplatePart, PluralTemplate> = {
  [MonitorTemplatePart.Criteria]: {
    one: "Copies the template's criteria and step settings to {{count}} linked monitor. {{protectedFields}} Everything else is kept. This cannot be undone.",
    other:
      "Copies the template's criteria and step settings to {{count}} linked monitors. {{protectedFields}} Everything else is kept. This cannot be undone.",
  },
  [MonitorTemplatePart.Interval]: {
    one: "Copies the template's monitoring interval and minimum probe agreement to {{count}} linked monitor. Everything else is kept. This cannot be undone.",
    other:
      "Copies the template's monitoring interval and minimum probe agreement to {{count}} linked monitors. Everything else is kept. This cannot be undone.",
  },
  [MonitorTemplatePart.Labels]: {
    one: "Copies the template's labels to {{count}} linked monitor. Everything else is kept. This cannot be undone.",
    other:
      "Copies the template's labels to {{count}} linked monitors. Everything else is kept. This cannot be undone.",
  },
  [MonitorTemplatePart.CustomFields]: {
    one: "Copies the template's {{customFields}} ({{fieldNames}}) to {{count}} linked monitor, replacing its values. This cannot be undone.",
    other:
      "Copies the template's {{customFields}} ({{fieldNames}}) to {{count}} linked monitors, replacing their values. This cannot be undone.",
  },
};

export const KEEP_TARGETS_TITLE: string = translationKey(
  "Keep what each monitor watches",
);

export const KEEP_TARGETS_TEST_ID: string =
  "monitor-template-sync-keep-targets";

export interface ComponentProps {
  monitorTemplateId: string;
  // The template's type and steps: which fields a sync leaves each monitor.
  monitorType: MonitorType;
  monitorSteps: MonitorSteps | undefined;
  // The custom fields the template gives a default.
  customFieldNames: ReadonlyArray<string>;
  // What is synced: a part to every linked monitor, or all of it to one.
  sync:
    | { part: MonitorTemplatePart; linkedMonitorCount: number }
    | { monitor: Monitor };
  onClose: () => void;
  // The change that syncs the linked monitors was asked for.
  onStarted: (change: MonitorTemplateChangeView) => void;
  // The one monitor is synced: how many open incidents and alerts it resolved.
  onSynced: (monitor: Monitor, resolvedCount: number) => void;
}

const MonitorTemplateSyncDialog: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [keepOwnTargets, setKeepOwnTargets] = useState<boolean>(true);
  const [isSyncing, setIsSyncing] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  const monitor: Monitor | null =
    "monitor" in props.sync ? props.sync.monitor : null;
  const part: MonitorTemplatePart =
    "part" in props.sync ? props.sync.part : MonitorTemplatePart.Criteria;

  /*
   * The switch is there when it decides something: the steps are synced, and
   * the template does not keep all that its type watches out of a sync itself.
   */
  const targets: Array<MonitorTemplateSyncField> =
    MonitorTemplateSyncFieldUtil.getTargetFields(props.monitorType);
  const canReplaceTargets: boolean =
    part === MonitorTemplatePart.Criteria &&
    (props.monitorSteps?.data?.monitorStepsInstanceArray || []).some(
      (step: MonitorStep): boolean => {
        return targets.some((target: MonitorTemplateSyncField): boolean => {
          return !step.data?.doNotSyncFields?.includes(target.path);
        });
      },
    );

  /*
   * What a sync leaves each monitor, in the language its sentence is filled
   * in, so the dialog never says the summary in one language and the rest in
   * another.
   */
  const protectedFields: ComposedValue = composedValue(
    (sentence: Translator): string => {
      return getMonitorTemplateSyncFieldSummary(
        {
          monitorType: props.monitorType,
          monitorSteps: props.monitorSteps,
          keepsTargets: keepOwnTargets,
        },
        sentence,
      );
    },
  );

  const description: string =
    "monitor" in props.sync
      ? translator.translateTemplate(
          'Copies the template\'s criteria, step settings, interval, probe agreement and labels to "{{monitorName}}". {{protectedFields}} This cannot be undone.',
          {
            monitorName:
              props.sync.monitor.name || translatableTerm("this monitor"),
            protectedFields: protectedFields,
          },
        )
      : translator.translatePlural(
          DESCRIPTIONS[props.sync.part],
          props.sync.linkedMonitorCount,
          {
            protectedFields: protectedFields,
            customFields: translator.translatePlural(
              {
                one: "{{count}} custom field",
                other: "{{count}} custom fields",
              },
              props.customFieldNames.length,
            ),
            fieldNames: props.customFieldNames.join(", "),
          },
        );

  const sync: () => Promise<void> = async (): Promise<void> => {
    setIsSyncing(true);
    setError("");

    try {
      if (monitor) {
        props.onSynced(
          monitor,
          await syncOneMonitor({
            monitorTemplateId: props.monitorTemplateId,
            monitorId: monitor.id!.toString(),
            keepOwnTargets: keepOwnTargets,
          }),
        );
        return;
      }

      props.onStarted(
        await startMonitorTemplateChange({
          monitorTemplateId: props.monitorTemplateId,
          settings: {
            kind: MonitorTemplateChangeKind.Link,
            applyTemplateSettings: true,
            clearTemplateSettings: false,
            deleteTemplateWhenDone: false,
            sync: {
              fields: [...FIELDS_OF_PART[part]],
              keepOwnTargets: keepOwnTargets,
            },
          },
          allLinkedToTemplate: true,
        }),
      );
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsSyncing(false);
    }
  };

  return (
    <ConfirmModal
      title={monitor ? "Sync Monitor from Template" : TITLES[part]}
      description={<span>{description}</span>}
      submitButtonText={monitor ? "Sync Now" : BUTTONS[part]}
      submitButtonType={ButtonStyleType.PRIMARY}
      isLoading={isSyncing}
      error={error}
      onSubmit={() => {
        void sync();
      }}
      onClose={props.onClose}
    >
      {canReplaceTargets ? (
        <Toggle
          title={translator.translateText(KEEP_TARGETS_TITLE) as string}
          value={keepOwnTargets}
          disabled={isSyncing}
          dataTestId={KEEP_TARGETS_TEST_ID}
          onChange={setKeepOwnTargets}
        />
      ) : undefined}
    </ConfirmModal>
  );
};

export default MonitorTemplateSyncDialog;
