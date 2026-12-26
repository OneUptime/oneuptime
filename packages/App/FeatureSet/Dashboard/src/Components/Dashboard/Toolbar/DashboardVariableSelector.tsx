import React, { FunctionComponent, ReactElement, useCallback } from "react";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import MetricUtil from "../../Metrics/Utils/Metrics";

import DashboardVariableControl, {
  VariableValueChange,
} from "Common/UI/Components/Dashboard/DashboardVariableControl";
import useDashboardVariableValues, {
  DashboardVariableValues,
} from "Common/UI/Components/Dashboard/UseDashboardVariableValues";

export type { VariableValueChange } from "Common/UI/Components/Dashboard/DashboardVariableControl";

export interface ComponentProps {
  variables: Array<DashboardVariable>;
  onVariableValueChange: (
    variableId: string,
    change: VariableValueChange,
  ) => void;
}

interface SingleVariableSelectorProps {
  variable: DashboardVariable;
  onVariableValueChange: (
    variableId: string,
    change: VariableValueChange,
  ) => void;
}

const SingleVariableSelector: FunctionComponent<SingleVariableSelectorProps> = (
  props: SingleVariableSelectorProps,
): ReactElement => {
  const { variable } = props;

  const readValues: (searchText: string) => Promise<Array<string>> =
    useCallback(
      (searchText: string): Promise<Array<string>> => {
        return MetricUtil.getTelemetryAttributeValues({
          attributeKey: variable.attributeKey || "",
          // Only the values of the kind it picks among (issue #11258).
          resourceScope: variable.resourceScope,
          searchText: searchText || undefined,
        });
      },
      [variable.attributeKey, variable.resourceScope],
    );
  const offered: DashboardVariableValues = useDashboardVariableValues({
    variable,
    readValues,
  });

  return (
    <DashboardVariableControl
      variable={variable}
      dynamicOptions={offered.values}
      isLoadingOptions={offered.isLoading}
      isSearchingOptions={offered.isSearching}
      onSearchTextChange={offered.onSearchTextChange}
      onVariableValueChange={props.onVariableValueChange}
    />
  );
};

const DashboardVariableSelector: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!props.variables || props.variables.length === 0) {
    return <></>;
  }

  return (
    <div className="flex flex-wrap gap-3 items-center">
      {props.variables.map((variable: DashboardVariable) => {
        return (
          <SingleVariableSelector
            key={variable.id}
            variable={variable}
            onVariableValueChange={props.onVariableValueChange}
          />
        );
      })}
    </div>
  );
};

export default DashboardVariableSelector;
