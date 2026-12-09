import React, { FunctionComponent, ReactElement } from "react";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import {
  FoldedSectionItem,
  foldedSectionItem,
} from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import MonitorStepCronJobMonitor, {
  CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES,
} from "Common/Types/Monitor/MonitorStepCronJobMonitor";
import Timezone from "Common/Types/Timezone";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import CronScheduleField from "Common/UI/Components/Workflow/CronScheduleField";

export interface ComponentProps {
  monitorStepCronJobMonitor: MonitorStepCronJobMonitor;
  onChange: (value: MonitorStepCronJobMonitor) => void;
}

/*
 * Reads a minutes field: the number typed, or undefined when it is empty or
 * not a number (so a typed 0 is kept, and "abc" is not). Whether it is in
 * range is the step's validation's to say (MonitorStepCronJobMonitorUtil).
 */
const parseMinutes: (value: string) => number | undefined = (
  value: string,
): number | undefined => {
  const trimmed: string = value.trim();

  if (!trimmed) {
    return undefined;
  }

  const minutes: number = Number(trimmed);

  return Number.isFinite(minutes) ? minutes : undefined;
};

const CronJobMonitorStepForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const config: MonitorStepCronJobMonitor = props.monitorStepCronJobMonitor;

  const timezoneOptions: Array<DropdownOption> =
    DropdownUtil.getDropdownOptionsFromEnum(Timezone);

  const moreFieldsItems: Array<FoldedSectionItem> = [
    foldedSectionItem("Timezone", {
      key: "timezone",
      isSet: config.timezone !== Timezone.UTC,
      value: config.timezone,
    }),
    foldedSectionItem("Grace Period (minutes)", {
      key: "gracePeriodInMinutes",
      isSet:
        config.gracePeriodInMinutes !==
        CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES,
      value: String(config.gracePeriodInMinutes),
    }),
    foldedSectionItem("Max Duration (minutes)", {
      key: "maxDurationInMinutes",
      isSet: config.maxDurationInMinutes !== undefined,
      value: String(config.maxDurationInMinutes),
    }),
  ];

  return (
    <div className="space-y-5">
      <div>
        <FieldLabelElement
          title="Schedule"
          description="When the job should run. A run that does not report in after its scheduled time and the grace period is missed."
          required={true}
        />
        <CronScheduleField
          initialValue={config.schedule}
          timezone={config.timezone}
          allowVariables={false}
          onChange={(value: string) => {
            props.onChange({ ...config, schedule: value });
          }}
        />
      </div>

      <FoldedSection
        title={MORE_FIELDS_SECTION_TITLE}
        items={moreFieldsItems}
        dataTestId="cron-job-monitor-more-fields"
      >
        <div className="space-y-4">
          <div>
            <FieldLabelElement
              title="Timezone"
              description="The timezone the schedule is read in. Defaults to UTC."
              required={false}
            />
            <Dropdown
              options={timezoneOptions}
              initialValue={timezoneOptions.find((option: DropdownOption) => {
                return option.value === config.timezone;
              })}
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                props.onChange({
                  ...config,
                  timezone: (value as Timezone) || Timezone.UTC,
                });
              }}
            />
          </div>

          <div>
            <FieldLabelElement
              title="Grace Period (minutes)"
              description="How long after its scheduled time a run may still report in before it counts as missed."
              required={false}
            />
            <Input
              initialValue={config.gracePeriodInMinutes.toString()}
              placeholder={CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES.toString()}
              type={InputType.NUMBER}
              onChange={(value: string) => {
                props.onChange({
                  ...config,
                  gracePeriodInMinutes:
                    parseMinutes(value) ??
                    CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES,
                });
              }}
            />
          </div>

          <div>
            <FieldLabelElement
              title="Max Duration (minutes)"
              description="How long a run may take, from its start ping to its finish. Leave empty for no limit."
              required={false}
            />
            <Input
              initialValue={config.maxDurationInMinutes?.toString() || ""}
              placeholder="30"
              type={InputType.NUMBER}
              onChange={(value: string) => {
                props.onChange({
                  ...config,
                  maxDurationInMinutes: parseMinutes(value),
                });
              }}
            />
          </div>
        </div>
      </FoldedSection>
    </div>
  );
};

export default CronJobMonitorStepForm;
