import React, { FunctionComponent, ReactElement } from "react";
import Dropdown, { DropdownOption, DropdownValue } from "../Dropdown/Dropdown";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import { ROLLING_TIME_LABELS } from "../../../Types/RollingTime/RollingTimeLabels";

export interface ComponentProps {
  value?: RollingTime | undefined;
  onChange?: undefined | ((value: RollingTime) => void);
}

const RollingTimePicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  // Each window by its name, which the Dropdown looks up.
  const dropdownOptions: Array<DropdownOption> = Object.values(RollingTime).map(
    (rollingTime: RollingTime): DropdownOption => {
      return { value: rollingTime, label: ROLLING_TIME_LABELS[rollingTime] };
    },
  );

  const currentDropdownOption: DropdownOption | undefined =
    dropdownOptions.find((option: DropdownOption) => {
      return option.value === props.value;
    });

  return (
    <Dropdown
      value={currentDropdownOption}
      onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
        let selectedOption: DropdownOption = dropdownOptions.find(
          (option: DropdownOption) => {
            return option.value === value;
          },
        ) as DropdownOption;

        if (!selectedOption) {
          selectedOption = dropdownOptions[0] as DropdownOption;
        }

        if (props.onChange) {
          props.onChange(selectedOption.value as RollingTime);
        }
      }}
      options={dropdownOptions}
    />
  );
};

export default RollingTimePicker;
