import {
  TableFitInput,
  TableFitState,
  TableFitStep,
  getLeastTableFitStep,
  getTableFitStateAfterCannotFit,
  getTableFitStateFor,
} from "./TableFit";
import { TableCannotFit } from "./useTableScrollState";
import React, { useCallback, useRef, useState } from "react";

/*
 * Where each table was, by its key, while the page is open: a list opened
 * again starts as it was left - as cards beside a side menu at 900px, say -
 * not as rows that turn into cards once its first page is read. Only a
 * starting point: the box is measured, and the rules (TableFit) decide.
 */
const rememberedFits: Map<string, { columnsKey: string; fit: TableFitState }> =
  new Map();

// For the tests: forget every table's place.
export const forgetRememberedTableFits: () => void = (): void => {
  rememberedFits.clear();
};

export interface UseTableFitResult {
  step: TableFitStep;
  // The table's measuring says it did not fit (useTableScrollState).
  onCannotFit: (cannotFit: TableCannotFit) => void;
}

/*
 * How a table fits its box: as rows, folded - the columns that fold first,
 * then every foldable one - or as cards (TableFit). The step a table may be
 * drawn at is worked out as it is drawn, from its box and the window - a
 * phone's first paint is already its cards, a box made wider tries the
 * roomier step again - and a table that is measured and does not fit moves
 * on to the next.
 */
const useTableFit: (data: {
  isPhone: boolean;
  boxWidth: number | null;
  // The window's width, which stands in for a box that is not read.
  windowWidth: number;
  hasFoldableColumns: boolean;
  // Whether some of them fold before the others (Column.foldsFirst).
  hasColumnsFoldingFirst?: boolean | undefined;
  // The columns the measurements are for: other columns are measured afresh.
  columnsKey: string;
  // Where the table's step is remembered while the page is open.
  rememberKey?: string | undefined;
}) => UseTableFitResult = (data: {
  isPhone: boolean;
  boxWidth: number | null;
  windowWidth: number;
  hasFoldableColumns: boolean;
  hasColumnsFoldingFirst?: boolean | undefined;
  columnsKey: string;
  rememberKey?: string | undefined;
}): UseTableFitResult => {
  const input: TableFitInput = {
    isPhone: data.isPhone,
    boxWidth: data.boxWidth,
    windowWidth: data.windowWidth,
    hasFoldableColumns: data.hasFoldableColumns,
    hasColumnsFoldingFirst: data.hasColumnsFoldingFirst,
  };

  const getFreshFit: (fitInput: TableFitInput) => TableFitState = (
    fitInput: TableFitInput,
  ): TableFitState => {
    return { step: getLeastTableFitStep(fitInput), neededWidths: {} };
  };

  const [stored, setStored] = useState<{
    columnsKey: string;
    fit: TableFitState;
  }>(() => {
    const remembered: { columnsKey: string; fit: TableFitState } | undefined =
      data.rememberKey ? rememberedFits.get(data.rememberKey) : undefined;

    if (remembered && remembered.columnsKey === data.columnsKey) {
      return remembered;
    }

    return { columnsKey: data.columnsKey, fit: getFreshFit(input) };
  });

  /*
   * The fit last asked for, which a measurement that cannot fit is read
   * against: one that changes nothing - a table too wide even at its last
   * step, measured again as each page of rows is drawn - asks for nothing
   * (useTableBoxWidth says why).
   */
  const askedStored: React.MutableRefObject<{
    columnsKey: string;
    fit: TableFitState;
  }> = useRef(stored);

  // Other columns than the ones measured: measured afresh.
  const base: TableFitState =
    stored.columnsKey === data.columnsKey ? stored.fit : getFreshFit(input);

  const fit: TableFitState = getTableFitStateFor(base, input);

  /*
   * What the callback reads: the table's measuring calls it after it is
   * drawn, with whatever the table was drawn with then.
   */
  const latestRef: React.MutableRefObject<{
    input: TableFitInput;
    step: TableFitStep;
    columnsKey: string;
    rememberKey: string | undefined;
  }> = useRef({
    input: input,
    step: fit.step,
    columnsKey: data.columnsKey,
    rememberKey: data.rememberKey,
  });

  latestRef.current = {
    input: input,
    step: fit.step,
    columnsKey: data.columnsKey,
    rememberKey: data.rememberKey,
  };

  const onCannotFit: (cannotFit: TableCannotFit) => void = useCallback(
    (cannotFit: TableCannotFit): void => {
      const current: { columnsKey: string; fit: TableFitState } =
        askedStored.current;
      const latest: {
        input: TableFitInput;
        step: TableFitStep;
        columnsKey: string;
        rememberKey: string | undefined;
      } = latestRef.current;
      /*
       * The box as the measuring read it, which is the box the table was
       * just drawn in - the width this hook was last drawn with may not
       * have been read yet (the first draw).
       */
      const measuredInput: TableFitInput = {
        ...latest.input,
        boxWidth:
          cannotFit.boxWidth > 0 ? cannotFit.boxWidth : latest.input.boxWidth,
      };
      const currentBase: TableFitState =
        current.columnsKey === latest.columnsKey
          ? current.fit
          : getFreshFit(latest.input);
      // The step the measured table was drawn at: what it was drawn with.
      const drawn: TableFitState = getTableFitStateFor(
        currentBase,
        latest.input,
      );

      /*
       * Asked for a step the table is not drawn at yet: it is measured on
       * each frame its size changes, and a second frame can come before the
       * drawing the first one asked for. It says once more that the last
       * drawing does not fit - of the step asked for it says nothing. Held
       * against that step, the alerts list went past the step it fits at
       * (its new column folded) to the next, all of them folded, on one
       * visit in four, and stayed there.
       */
      if (drawn.step !== latest.step) {
        return;
      }

      const next: TableFitState = getTableFitStateAfterCannotFit(
        drawn,
        measuredInput,
        cannotFit.tightWidth,
        cannotFit.boxWidth,
      );

      if (next === drawn) {
        return;
      }

      const nextStored: { columnsKey: string; fit: TableFitState } = {
        columnsKey: latest.columnsKey,
        fit: next,
      };

      if (latest.rememberKey) {
        rememberedFits.set(latest.rememberKey, nextStored);
      }

      askedStored.current = nextStored;
      setStored(nextStored);
    },
    [],
  );

  return { step: fit.step, onCannotFit: onCannotFit };
};

export default useTableFit;
