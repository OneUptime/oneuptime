import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorTemplateSyncFieldUtil, {
  MonitorTemplateSyncField,
} from "Common/Types/Monitor/MonitorTemplateSyncField";
import MonitorType from "Common/Types/Monitor/MonitorType";
import Card from "Common/UI/Components/Card/Card";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  composedValue,
  getGlobalTranslator,
  toLabelTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { joinClauses, joinList } from "Common/UI/Utils/ListSeparator";

export interface ComponentProps {
  monitorType: MonitorType;
  value: MonitorStep;
  isMonitorTemplate?: boolean | undefined;
  onChange?: ((value: MonitorStep) => void) | undefined;
}

export interface SummaryProps {
  monitorType: MonitorType;
  monitorSteps: MonitorSteps | undefined;
  /*
   * Whether each monitor keeps what it watches too, besides the fields the
   * template protects: what a sync does unless its dialog's switch is off.
   */
  keepsTargets: boolean;
}

/*
 * A field's name, as a row of the card and the summary line draw it: a
 * label, so it starts with a capital wherever the language writes one. The
 * name of what an infrastructure monitor watches ("Kubernetes cluster") is a
 * key the sentences that say it share, and five languages word it for the
 * middle of a sentence: "clúster de Kubernetes" reads "Clúster de
 * Kubernetes" here (toLabelTerm).
 */
const getFieldName: (label: string, translator: Translator) => string = (
  label: string,
  translator: Translator,
): string => {
  return toLabelTerm(
    translator.translateText(label) || label,
    translator.language,
  );
};

export const getMonitorTemplateSyncFieldSummary: (
  props: SummaryProps,
  translator?: Translator,
) => string = (
  props: SummaryProps,
  translator: Translator = getGlobalTranslator(),
): string => {
  if (props.monitorType === MonitorType.NetworkDevice) {
    return translator.translateText(
      "Network device bindings are always preserved. Other step settings are copied from the template.",
    ) as string;
  }

  const fields: Array<MonitorTemplateSyncField> =
    MonitorTemplateSyncFieldUtil.getFields(props.monitorType);
  const targets: Array<string> = props.keepsTargets
    ? MonitorTemplateSyncFieldUtil.getTargetFields(props.monitorType).map(
        (field: MonitorTemplateSyncField): string => {
          return field.path;
        },
      )
    : [];
  const steps: Array<MonitorStep> =
    props.monitorSteps?.data?.monitorStepsInstanceArray || [];
  // Each step that protects fields: its number and the fields' English names.
  const protectedSteps: Array<{ number: number; labels: Array<string> }> = [];

  steps.forEach((step: MonitorStep, index: number) => {
    const labels: Array<string> = fields
      .filter((field: MonitorTemplateSyncField): boolean => {
        return (
          targets.includes(field.path) ||
          Boolean(step.data?.doNotSyncFields?.includes(field.path))
        );
      })
      .map((field: MonitorTemplateSyncField) => {
        return field.label;
      });

    if (labels.length > 0) {
      protectedSteps.push({ number: index + 1, labels: labels });
    }
  });

  if (protectedSteps.length === 0) {
    return translator.translateText(
      "No fields are protected. Sync copies all step settings, including destinations and request options when applicable.",
    ) as string;
  }

  /*
   * The fields are named in the sentence's own language: the reader's when
   * it words the sentence, English while it words only the names, so the
   * line never puts translated names in an English sentence. Each step's
   * names are a list, and the steps clauses of one line: both take the
   * punctuation of the script they are written in ("、" and "；" in
   * Chinese, "، " and "؛ " in Persian), and French's " ; " in a French
   * sentence.
   */
  return translator.translateTemplate(
    "These fields keep each monitor's current values during sync: {{fields}}. All other step settings are copied from the template.",
    {
      fields: composedValue((sentence: Translator): string => {
        return joinClauses(
          protectedSteps.map(
            (protectedStep: { number: number; labels: Array<string> }) => {
              const names: string = joinList(
                protectedStep.labels.map((label: string): string => {
                  return getFieldName(label, sentence);
                }),
              );

              return steps.length > 1
                ? sentence.translateTemplate("Step {{number}}: {{fields}}", {
                    number: protectedStep.number,
                    fields: names,
                  })
                : names;
            },
          ),
          sentence.language,
        );
      }),
    },
  );
};

// On the template's page: what a sync leaves each monitor, unless its dialog is told otherwise.
export const MonitorTemplateSyncFieldsSummary: FunctionComponent<
  Omit<SummaryProps, "keepsTargets">
> = (props: Omit<SummaryProps, "keepsTargets">): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <div className="mb-5 rounded-lg border border-indigo-100 bg-indigo-50 px-4 py-3 text-sm text-gray-700">
      <h3 className="font-medium text-gray-900">
        {translator.translateText("Template sync settings")}
      </h3>
      <p className="mt-1">
        {getMonitorTemplateSyncFieldSummary(
          {
            monitorType: props.monitorType,
            monitorSteps: props.monitorSteps,
            keepsTargets: true,
          },
          translator,
        )}
      </p>
      <p className="mt-1">
        {translator.translateText(
          "New monitors still start with the template's values for every field.",
        )}
      </p>
    </div>
  );
};

const MonitorTemplateSyncFields: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement | null => {
  const translator: Translator = useTranslator();
  const id: string = useId();
  const fields: Array<MonitorTemplateSyncField> =
    MonitorTemplateSyncFieldUtil.getFields(props.monitorType);

  useEffect(() => {
    if (!props.isMonitorTemplate || !props.value.data?.doNotSyncFields) {
      return;
    }

    /*
     * The create wizard can remount a step after the monitor type changes.
     * Keep compatible choices and clear fields the new type cannot configure.
     */
    const allowedFields: Set<string> = new Set(
      MonitorTemplateSyncFieldUtil.getFields(props.monitorType).map(
        (field: MonitorTemplateSyncField) => {
          return field.path;
        },
      ),
    );
    const selectedFields: Array<string> = props.value.data.doNotSyncFields;
    const compatibleFields: Array<string> = selectedFields.filter(
      (path: string) => {
        return allowedFields.has(path);
      },
    );

    if (compatibleFields.length !== selectedFields.length) {
      const updatedStep: MonitorStep = MonitorStep.clone(props.value);
      updatedStep.data!.doNotSyncFields = compatibleFields;
      props.onChange?.(updatedStep);
    }
  }, [props.isMonitorTemplate, props.monitorType, props.value, props.onChange]);

  if (!props.isMonitorTemplate || fields.length === 0) {
    return null;
  }

  return (
    <Card title="Template sync settings">
      <div className="space-y-4">
        <p className="text-sm text-gray-500">
          {translator.translateText(
            "Check fields to keep each monitor's current values when syncing this template to one or all linked monitors. The template's values remain the defaults for new monitors. Lists such as request headers are preserved in full.",
          )}
        </p>
        <div className="divide-y divide-gray-100">
          {fields.map((field: MonitorTemplateSyncField, index: number) => {
            const fieldId: string = `${id}-${index}`;

            return (
              <div
                key={field.path}
                className="flex flex-col gap-2 py-3 first:pt-0 last:pb-0 sm:flex-row sm:items-start sm:justify-between sm:gap-6"
              >
                <div>
                  <p
                    id={`${fieldId}-name`}
                    className="text-sm font-medium text-gray-900"
                  >
                    {getFieldName(field.label, translator)}
                  </p>
                  {field.description && (
                    <p
                      id={`${fieldId}-description`}
                      className="mt-1 text-sm text-gray-500"
                    >
                      {translator.translateText(field.description)}
                    </p>
                  )}
                </div>
                <label className="flex shrink-0 cursor-pointer items-center gap-2 text-sm text-gray-700">
                  <input
                    type="checkbox"
                    className="h-4 w-4 rounded border-gray-300 text-indigo-600 accent-indigo-600 focus:ring-indigo-600"
                    aria-labelledby={`${fieldId}-name ${fieldId}-label`}
                    aria-describedby={
                      field.description ? `${fieldId}-description` : undefined
                    }
                    checked={
                      props.value.data?.doNotSyncFields?.includes(field.path) ||
                      false
                    }
                    onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                      const updatedStep: MonitorStep = MonitorStep.clone(
                        props.value,
                      );
                      const selectedFields: Array<string> =
                        updatedStep.data?.doNotSyncFields || [];

                      updatedStep.data!.doNotSyncFields = event.target.checked
                        ? Array.from(new Set([...selectedFields, field.path]))
                        : selectedFields.filter((path: string) => {
                            return path !== field.path;
                          });
                      props.onChange?.(updatedStep);
                    }}
                  />
                  <span id={`${fieldId}-label`}>
                    {translator.translateText("Do not sync this field")}
                  </span>
                </label>
              </div>
            );
          })}
        </div>
      </div>
    </Card>
  );
};

export default MonitorTemplateSyncFields;
