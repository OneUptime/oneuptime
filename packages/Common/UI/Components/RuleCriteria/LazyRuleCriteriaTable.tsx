/*
 * Type-only on purpose: the one place these are loaded is the import()s
 * below, so they stay out of the first load of every page that draws a list.
 */
import type RuleCriteriaSummary from "./RuleCriteriaSummary";
import type {
  getRuleCriteriaSummaryText,
  RuleCriteriaSummaryData,
} from "./RuleCriteriaSummary";
import type { getRuleCriteriaTableHelpContent } from "./RuleCriteriaTableHelp";
import type BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  LazyLibrary,
  LazyLibraryLoad,
  useLazyLibraryLoad,
} from "../../Utils/LazyLibrary";
import Skeleton from "../Skeleton/Skeleton";
import React, { ReactElement } from "react";

/*
 * What a list of rules says of them: each rule's conditions in a sentence
 * (RuleCriteriaSummary), and what its help says of the conditions the page
 * offers (RuleCriteriaTableHelp). Every list reaches ModelTable, and only a
 * list of rules says either. Both came with the engine that reads and
 * matches a condition, some 12 KB as a browser is sent them, in the first
 * load of every page with a list (#22229,
 * packages/Common/Scripts/first-load-budgets.js). So they are files of
 * their own, which ModelTable asks for as it draws a list of rules, beside
 * the rows it reads.
 */
export interface RuleCriteriaTableLibrary {
  RuleCriteriaSummary: typeof RuleCriteriaSummary;
  getRuleCriteriaSummaryText: typeof getRuleCriteriaSummaryText;
  getRuleCriteriaTableHelpContent: typeof getRuleCriteriaTableHelpContent;
}

const ruleCriteriaTable: LazyLibrary<RuleCriteriaTableLibrary> =
  new LazyLibrary<RuleCriteriaTableLibrary>(
    async (): Promise<RuleCriteriaTableLibrary> => {
      const [summary, help]: [
        typeof import("./RuleCriteriaSummary"),
        typeof import("./RuleCriteriaTableHelp"),
      ] = await Promise.all([
        import("./RuleCriteriaSummary"),
        import("./RuleCriteriaTableHelp"),
      ]);

      return {
        RuleCriteriaSummary: summary.default,
        getRuleCriteriaSummaryText: summary.getRuleCriteriaSummaryText,
        getRuleCriteriaTableHelpContent: help.getRuleCriteriaTableHelpContent,
      };
    },
  );

/*
 * A rule's conditions in its row. Should the rows arrive first, a loading
 * line, as high as a line of text, stands in until these do. A file that
 * does not arrive reaches the page's error boundary, which loads the new
 * version in a tab that a deploy left behind (ChunkLoadRecovery).
 */
export const LazyRuleCriteriaSummary: <TEntity extends BaseModel>(
  props: RuleCriteriaSummaryData<TEntity>,
) => ReactElement = <TEntity extends BaseModel>(
  props: RuleCriteriaSummaryData<TEntity>,
): ReactElement => {
  const { library, error }: LazyLibraryLoad<RuleCriteriaTableLibrary> =
    useLazyLibraryLoad(ruleCriteriaTable, true);

  if (error) {
    throw error;
  }

  if (!library) {
    return (
      <Skeleton
        className="my-1 h-4 w-40 max-w-full"
        dataTestId="rule-criteria-loading"
      />
    );
  }

  return <library.RuleCriteriaSummary<TEntity> {...props} />;
};

export default ruleCriteriaTable;
