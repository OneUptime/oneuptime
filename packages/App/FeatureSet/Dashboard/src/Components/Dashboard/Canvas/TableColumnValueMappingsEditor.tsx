import React, { FunctionComponent, ReactElement } from "react";
import { DashboardValueMappings } from "Common/Types/Dashboard/DashboardValueMapping";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import ValueMappingsEditor from "./ValueMappingsEditor";

export interface ComponentProps {
  // An id of the column, for the test ids of its fields.
  columnId: string;
  valueMappings: DashboardValueMappings | undefined;
  // Undefined once the last one is taken away.
  onChange: (valueMappings: DashboardValueMappings | undefined) => void;
  unit?: string | undefined;
  isTextValue?: boolean | undefined;
}

/*
 * A column's value mappings (issue #22006), in its card in a table's
 * settings, under its thresholds: the same look for a metric table's columns
 * and a Data Source table's.
 */
const TableColumnValueMappingsEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div
      className="mt-3 border-t border-gray-200 pt-3"
      data-testid={`table-column-value-mappings-${props.columnId}`}
    >
      <p className="text-xs font-medium text-gray-600">
        {translator.translateText("Value Mappings")}
      </p>
      <p className="mb-3 mt-0.5 text-xs text-gray-500">
        {translator.translateText(
          "Show words and a color for a value, a range, or no data",
        )}
      </p>
      <ValueMappingsEditor
        value={props.valueMappings}
        unit={props.unit}
        isTextValue={props.isTextValue}
        testIdSuffix={props.columnId}
        onChange={props.onChange}
      />
    </div>
  );
};

export default TableColumnValueMappingsEditor;
