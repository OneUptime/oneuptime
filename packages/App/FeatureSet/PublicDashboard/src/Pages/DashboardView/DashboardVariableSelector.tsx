import React, { FunctionComponent, ReactElement, useCallback } from "react";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import API from "../../Utils/API";
import { PUBLIC_DASHBOARD_API_URL } from "../../Utils/Config";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import DashboardVariableControl, {
  VariableValueChange,
} from "Common/UI/Components/Dashboard/DashboardVariableControl";
import useDashboardVariableValues, {
  DashboardVariableValues,
} from "Common/UI/Components/Dashboard/UseDashboardVariableValues";

export interface ComponentProps {
  variables: Array<DashboardVariable>;
  onVariableValueChange: (
    variableId: string,
    change: VariableValueChange,
  ) => void;
  dashboardId: ObjectID;
}

interface SingleVariableSelectorProps {
  variable: DashboardVariable;
  onVariableValueChange: (
    variableId: string,
    change: VariableValueChange,
  ) => void;
  dashboardId: ObjectID;
}

const SingleVariableSelector: FunctionComponent<SingleVariableSelectorProps> = (
  props: SingleVariableSelectorProps,
): ReactElement => {
  const { variable } = props;
  const dashboardId: string = props.dashboardId.toString();
  const readValues: (searchText: string) => Promise<Array<string>> =
    useCallback(
      async (searchText: string): Promise<Array<string>> => {
        const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
          url: URL.fromString(PUBLIC_DASHBOARD_API_URL.toString()).addRoute(
            `/attribute-values/${dashboardId}`,
          ),
          data: {
            attributeKey: variable.attributeKey || "",
            // Only the values of the kind it picks among (issue #11258).
            ...(variable.resourceScope
              ? { resourceScope: variable.resourceScope }
              : {}),
            ...(searchText ? { searchText } : {}),
          },
        });

        return ((response.data || {})["values"] || []) as Array<string>;
      },
      [variable.attributeKey, variable.resourceScope, dashboardId],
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
  return (
    <div className="flex items-center gap-2 flex-wrap">
      {props.variables.map((variable: DashboardVariable) => {
        return (
          <SingleVariableSelector
            key={variable.id}
            variable={variable}
            onVariableValueChange={props.onVariableValueChange}
            dashboardId={props.dashboardId}
          />
        );
      })}
    </div>
  );
};

export default DashboardVariableSelector;
