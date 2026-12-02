import { DataTypeNamer, useDataTypeNamer } from "./IssueDataTypes";
import {
  DataTypeInfo,
  getBuiltInDataType,
} from "Common/Types/DataSecurity/DataTypeCatalog";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { joinList } from "Common/UI/Utils/ListSeparator";

/*
 * The data types found in a store, named through useDataTypeNamer (#10458):
 * the catalog's name for built-in types (in the reader's language), the
 * project's own name for custom types when the reader may read them, "A
 * deleted data type" when a custom type was deleted, and "Custom data type"
 * when custom types are not readable. Shows the first few, then how many
 * more, so a row of the Data Stores list stays one line.
 */

const CUSTOM_DATA_TYPE_PREFIX: string = "custom:";

// What a custom data type is called where its own name is not read.
export const CUSTOM_DATA_TYPE_NAME: string = translationKey("Custom data type");

// The catalog's name for a data type, or undefined for one it does not know.
export function getDataTypeName(dataTypeId: string): string | undefined {
  const info: DataTypeInfo | undefined = getBuiltInDataType(dataTypeId);

  if (info) {
    return info.name;
  }

  return dataTypeId.startsWith(CUSTOM_DATA_TYPE_PREFIX)
    ? CUSTOM_DATA_TYPE_NAME
    : undefined;
}

// The names to show for a store's data types: each once, in the store's order.
export function getDataTypeNames(
  dataTypeIds: ReadonlyArray<string> | undefined | null,
  namer?: DataTypeNamer | undefined,
): Array<string> {
  const names: Array<string> = [];

  for (const dataTypeId of dataTypeIds || []) {
    const name: string = namer
      ? namer(dataTypeId)
      : getDataTypeName(dataTypeId) || dataTypeId;

    if (!names.includes(name)) {
      names.push(name);
    }
  }

  return names;
}

export interface ComponentProps {
  dataTypeIds: ReadonlyArray<string> | undefined | null;
  // How many names to show before "+n". Three when left out.
  maxVisible?: number | undefined;
}

const StoreDataTypeList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const namer: DataTypeNamer = useDataTypeNamer();
  const names: Array<string> = getDataTypeNames(props.dataTypeIds, namer);
  const maxVisible: number = props.maxVisible || 3;

  if (names.length === 0) {
    return (
      <TableEmptyValue
        screenReaderText={translationKey("No sensitive data found.")}
      />
    );
  }

  const visible: Array<string> = names.slice(0, maxVisible);
  const hidden: Array<string> = names.slice(maxVisible);

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-1">
      {visible.map((name: string): ReactElement => {
        return (
          <Pill
            key={name}
            text={name}
            /*
             * useDataTypeNamer already translates built-in and fallback names
             * and keeps a project's own custom data type names as written, so
             * Pill must not look them up a second time.
             */
            isUserContent={true}
            tone={PillTone.Neutral}
            isDotHidden={true}
          />
        );
      })}
      {hidden.length > 0 ? (
        <span
          className="text-xs font-medium text-gray-500"
          title={joinList(hidden)}
        >
          {translator.translateTemplate("+{{count}}", {
            count: translator.formatNumber(hidden.length),
          })}
        </span>
      ) : (
        <></>
      )}
    </div>
  );
};

export default StoreDataTypeList;
