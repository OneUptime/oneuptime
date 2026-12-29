import React, { FunctionComponent, ReactElement } from "react";
import {
  TableColumnThresholds,
  TableThresholdLevel,
  TableThresholdStyle,
} from "Common/Types/Dashboard/DashboardComponents/DashboardTableComponent";
import {
  DashboardValueMapping,
  DashboardValueMappings,
} from "Common/Types/Dashboard/DashboardValueMapping";
import {
  formatTableValue,
  getTableThresholdLevel,
  roundTableValue,
} from "Common/Utils/Dashboard/TableThresholds";
import { findValueMapping } from "Common/Utils/Dashboard/ValueMappings";
import Icon, { ThickProp } from "Common/UI/Components/Icon/Icon";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  TABLE_THRESHOLD_CELL_CLASS_NAMES,
  TABLE_THRESHOLD_ICONS,
  TABLE_VALUE_CELL_CLASS_NAME,
  getTableThresholdOfLevel,
  getTableThresholdRule,
} from "./DashboardTableThresholdCopy";
import DashboardMappedValue from "./DashboardMappedValue";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

// What a table knows about a column of numbers, to draw one of its cells.
export interface DashboardTableValueCellColumn {
  decimals: number | undefined;
  // The unit after each value; undefined for none.
  unit: string | undefined;
  // What a stored value is multiplied by first: 100 for a fraction shown as a percent.
  factor: number;
  // Read with readTableColumnThresholds; null when the column has none.
  thresholds: TableColumnThresholds | null;
  // Read with readValueMappings; null when the column has none.
  valueMappings: DashboardValueMappings | null;
}

export interface ComponentProps {
  // The stored value, before the column's factor; undefined or NaN for none.
  value: number | undefined;
  column: DashboardTableValueCellColumn;
  /*
   * The table's decimals, for a column that sets none. Left out, a number
   * has as many as it needs (MOST_UNSET_TABLE_DECIMALS), as a Data Source
   * table writes it.
   */
  defaultDecimals: number | undefined;
  thresholdStyle: TableThresholdStyle;
  // The cell's box, and the look of a value that nothing colors.
  cellClassName?: string | undefined;
  valueClassName?: string | undefined;
}

const CELL_CLASS_NAME: string = "px-3 py-2 text-right tabular-nums text-xs";

/*
 * One number of a table: in the column's unit, and
 *
 *   - said by the column's mapping for it, when one speaks for it (issue
 *     #22006): a pill with its words;
 *   - else colored amber or red when it has reached one of the column's
 *     thresholds (issue #5231), with the level's shape before it and the
 *     threshold it reached said to the pointer and to a screen reader. The
 *     shape goes BEFORE the number, so the numbers of a column still line up
 *     at their end.
 */
const DashboardTableValueCell: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const cellClassName: string = props.cellClassName || CELL_CLASS_NAME;
  const plainClassName: string = `${cellClassName} ${
    props.valueClassName || TABLE_VALUE_CELL_CLASS_NAME
  }`;
  const { thresholds, valueMappings }: DashboardTableValueCellColumn =
    props.column;

  if (props.value === undefined || !Number.isFinite(props.value)) {
    const noData: DashboardValueMapping | null = findValueMapping({
      value: null,
      mappings: valueMappings,
    });

    return (
      <td className={plainClassName}>
        {noData ? (
          <DashboardMappedValue
            mapping={noData}
            valueText={undefined}
            isValueShown={false}
          />
        ) : (
          <TableEmptyValue isSmall={true} />
        )}
      </td>
    );
  }

  /*
   * The number on screen, rounded to the column's decimals, is what the
   * thresholds and the mappings read: a cell that says 80% is at a warning
   * of 80.
   */
  const decimals: number | undefined =
    props.column.decimals ?? props.defaultDecimals;
  const shown: number = roundTableValue(
    props.value * props.column.factor,
    decimals,
  );
  const text: string = formatTableValue({
    value: shown,
    decimals,
    unit: props.column.unit,
  });

  const level: TableThresholdLevel | null = getTableThresholdLevel({
    value: shown,
    thresholds,
  });
  const mapping: DashboardValueMapping | null = findValueMapping({
    value: shown,
    mappings: valueMappings,
  });

  if (mapping) {
    return (
      <td
        className={plainClassName}
        title={text}
        data-threshold-level={mapping.color ? undefined : level || undefined}
      >
        <DashboardMappedValue
          mapping={mapping}
          valueText={text}
          isValueShown={valueMappings?.isValueShown === true}
          level={level}
        />
      </td>
    );
  }

  const threshold: number | undefined =
    level && thresholds
      ? getTableThresholdOfLevel(thresholds, level)
      : undefined;

  if (!level || threshold === undefined || !thresholds) {
    return <td className={plainClassName}>{text}</td>;
  }

  const rule: string = getTableThresholdRule({
    translator,
    level,
    threshold,
    direction: thresholds.direction,
    unit: props.column.unit,
  });

  return (
    <td
      className={`${cellClassName} ${TABLE_THRESHOLD_CELL_CLASS_NAMES[props.thresholdStyle][level]}`}
      title={rule}
      data-threshold-level={level}
    >
      <div className="inline-flex items-center gap-1 align-middle">
        <Icon
          icon={TABLE_THRESHOLD_ICONS[level]}
          className="h-3.5 w-3.5 flex-none"
          thick={ThickProp.Thick}
          ariaLabel={rule}
        />
        <span>{text}</span>
      </div>
    </td>
  );
};

export default DashboardTableValueCell;
