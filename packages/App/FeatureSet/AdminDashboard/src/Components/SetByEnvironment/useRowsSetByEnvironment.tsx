import {
  markSetByEnvironment,
  saySetByEnvironment,
  SetByEnvironment,
} from "../../Utils/SetByEnvironment";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import PartialEditForm from "Common/UI/Components/ModelTable/PartialEditForm";
import ExplainedPill from "Common/UI/Components/Pill/ExplainedPill";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import React, { ReactElement, useState } from "react";

/*
 * A LIST WITH ROWS THAT THE SERVER'S ENVIRONMENT SETS IN PART (#20673): the
 * global LLM provider of GLOBAL_LLM_PROVIDER_*, the global probes that
 * register themselves. The server says which rows, and which of their columns
 * (rust/crates/ou-domain-core/src/set_by_environment.rs), and is asked again
 * each time the list is read. Such a row has a mark, and its Edit form leaves
 * these columns out. Without an answer nothing is marked, and the server
 * still refuses a change of them.
 */
export interface RowsSetByEnvironment {
  // Asks the server: the list's onFetchSuccess.
  read: () => void;
  // Another one with another answer: the list's rowLocksKey.
  key: string;
  // Why a row is not changed here, or nothing for one that is.
  getReason: (row: BaseModel) => string | undefined;
  getPartialEditForm: (row: BaseModel) => PartialEditForm | undefined;
  // A row's name as the list draws it, with the mark of such a row beside it.
  withMark: (row: BaseModel, name: ReactElement) => ReactElement;
}

export const SET_BY_ENVIRONMENT_MARK_TEST_ID: string = "set-by-environment";

const useRowsSetByEnvironment: (data: {
  by: SetByEnvironment;
  route: string;
}) => RowsSetByEnvironment = (data: {
  by: SetByEnvironment;
  route: string;
}): RowsSetByEnvironment => {
  const translator: Translator = useTranslator();
  const [columnsByRow, setColumnsByRow] = useState<Dictionary<Array<string>>>(
    {},
  );

  const read: () => void = (): void => {
    API.get<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(data.route),
    })
      .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse): void => {
        if (!(response instanceof HTTPErrorResponse)) {
          setColumnsByRow(response.data as Dictionary<Array<string>>);
        }
      })
      .catch((): void => {
        // The list is as good without the marks: the server refuses the rest.
      });
  };

  const getPartialEditForm: (row: BaseModel) => PartialEditForm | undefined = (
    row: BaseModel,
  ): PartialEditForm | undefined => {
    const columns: Array<string> | undefined =
      columnsByRow[row._id?.toString() || ""];

    return columns
      ? {
          columnsLeftOut: columns,
          description: saySetByEnvironment(translator, data.by),
        }
      : undefined;
  };

  const getReason: (row: BaseModel) => string | undefined = (
    row: BaseModel,
  ): string | undefined => {
    return getPartialEditForm(row)?.description;
  };

  const withMark: (row: BaseModel, name: ReactElement) => ReactElement = (
    row: BaseModel,
    name: ReactElement,
  ): ReactElement => {
    const reason: string | undefined = getReason(row);

    return (
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        {name}
        {reason ? (
          <ExplainedPill
            text={markSetByEnvironment(translator, data.by)}
            isUserContent={true}
            explanation={reason}
            isExplanationTranslated={true}
            dataTestId={SET_BY_ENVIRONMENT_MARK_TEST_ID}
          />
        ) : (
          <></>
        )}
      </div>
    );
  };

  return {
    read,
    key: JSON.stringify(columnsByRow),
    getReason,
    getPartialEditForm,
    withMark,
  };
};

export default useRowsSetByEnvironment;
