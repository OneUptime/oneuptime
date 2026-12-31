import DataObservabilityApi from "./DataObservabilityApi";
import { ISSUE_KIND_LABELS } from "./IssuesCopy";
import DataAsset from "Common/Models/DatabaseModels/DataAsset";
import {
  DataIssueOutcome,
  DataObservabilityIssuesChangeResponse,
  MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
} from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { DataAttentionItem } from "Common/Types/DataObservability/DataObservabilityAttention";
import IconProp from "Common/Types/Icon/IconProp";
import {
  BULK_ACTION_CONCURRENCY,
  BULK_ITEM_CHANGED,
  BulkItemOutcome,
  bulkItemUnchanged,
  runBulkAction,
} from "Common/UI/Components/BulkUpdate/BulkActionRunner";
import {
  BulkActionButtonSchema,
  BulkActionOnClickProps,
} from "Common/UI/Components/BulkUpdate/BulkUpdateForm";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import {
  PluralTemplate,
  Translator,
  getGlobalTranslator,
  translatableTerm,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * DISMISS AND RESTORE (#14495): one issue from its row, or the rows a person
 * ticks - and every one that matches - from Bulk Actions, as an exception's
 * moves are (ExceptionRowActions).
 *
 * A dismissed issue is hidden for everyone in the project while the same
 * problem goes on, and listed under Dismissed meanwhile. Each of the two
 * takes the other back, so neither asks first; over rows the page does not
 * show, Bulk Actions asks (BulkSelectAll).
 */

export enum IssuesChange {
  Dismiss = "dismiss",
  Restore = "restore",
}

export interface IssuesChangeCopy {
  title: string;
  icon: IconProp;
  // Said once a row's issue changed.
  done: string;
  // Why an issue was left alone: it is so already.
  alreadyDone: string;
  resultLabels: { succeeded: PluralTemplate; failed: PluralTemplate };
  // Over every issue that matches, what is asked first is titled so.
  titleWithCount: PluralTemplate;
}

export const ISSUES_CHANGE_COPY: Readonly<
  Record<IssuesChange, IssuesChangeCopy>
> = {
  [IssuesChange.Dismiss]: {
    title: translationKey("Dismiss (turn down)"),
    icon: IconProp.EyeSlash,
    done: translationKey("Issue dismissed"),
    alreadyDone: translationKey("Already dismissed."),
    resultLabels: {
      succeeded: {
        one: "{{count}} {{itemName}} dismissed",
        other: "{{count}} {{itemsName}} dismissed",
      },
      failed: {
        one: "{{count}} {{itemName}} not dismissed",
        other: "{{count}} {{itemsName}} not dismissed",
      },
    },
    titleWithCount: {
      one: "Dismiss {{count}} {{itemName}}",
      other: "Dismiss {{count}} {{itemsName}}",
    },
  },
  [IssuesChange.Restore]: {
    title: translationKey("Restore"),
    icon: IconProp.Eye,
    done: translationKey("Issue restored"),
    alreadyDone: translationKey("Not dismissed."),
    resultLabels: {
      succeeded: {
        one: "{{count}} {{itemName}} restored",
        other: "{{count}} {{itemsName}} restored",
      },
      failed: {
        one: "{{count}} {{itemName}} not restored",
        other: "{{count}} {{itemsName}} not restored",
      },
    },
    titleWithCount: {
      one: "Restore {{count}} {{itemName}}",
      other: "Restore {{count}} {{itemsName}}",
    },
  },
};

// What a dismissal does, and for how long.
export const DISMISSED_FOR_EVERYONE: string = translationKey(
  "It is hidden for everyone in this project while the same problem goes on.",
);

// It was put right meanwhile: there is nothing to dismiss, or to bring back.
export const NO_ISSUE_ANY_MORE: string = translationKey("No longer an issue.");

// The reader's role does not reach what this one issue is about.
export const ISSUE_NOT_PERMITTED: string = translationKey(
  "You do not have permission to change this issue.",
);

export const ISSUES_LOCK_SENTENCE: string = translationKey(
  "You do not have permission to dismiss or restore issues.",
);

/*
 * Who may: whoever acts in Data Observability, which is who may edit a table
 * it watches (DataIssueDismissals.test.ts holds the server to the same).
 */
export function getIssuesChangeGate(): PermissionGateResult {
  return PermissionGate.check(new DataAsset(), ModelAction.Update, {
    sentence: ISSUES_LOCK_SENTENCE,
  });
}

export function getIssueId(item: DataAttentionItem): string {
  return item.id || "";
}

/*
 * Whether an issue can be dismissed or restored here: a server from before
 * this names no ids, and a newer one may send a kind the page has no words
 * for.
 */
export function canChangeIssue(item: DataAttentionItem): boolean {
  return Boolean(getIssueId(item) && ISSUE_KIND_LABELS[item.kind]);
}

/*
 * An issue as its box and a result name it: "orders: Table Late", as a table
 * may be late and fail a check at once.
 */
export function getIssueName(
  item: DataAttentionItem,
  translator: Translator,
): string {
  const name: string =
    item.name || translator.translateText("Unnamed") || "Unnamed";
  const kind: string | undefined = ISSUE_KIND_LABELS[item.kind];

  return kind
    ? translator.translateTemplate("{{name}}: {{status}}", {
        name: name,
        status: translatableTerm(kind),
      })
    : name;
}

function toOutcome(
  change: IssuesChange,
  outcome: DataIssueOutcome | undefined,
): BulkItemOutcome {
  const translate: (text: string) => string = (text: string): string => {
    return getGlobalTranslator().translateText(text) || text;
  };

  switch (outcome) {
    case DataIssueOutcome.Changed:
      return BULK_ITEM_CHANGED;
    case DataIssueOutcome.Unchanged:
      return bulkItemUnchanged(
        translate(ISSUES_CHANGE_COPY[change].alreadyDone),
      );
    case DataIssueOutcome.NotPermitted:
      throw new Error(translate(ISSUE_NOT_PERMITTED));
    case DataIssueOutcome.Over:
    default:
      return bulkItemUnchanged(translate(NO_ISSUE_ANY_MORE));
  }
}

async function requestChange(
  change: IssuesChange,
  items: ReadonlyArray<DataAttentionItem>,
): Promise<DataObservabilityIssuesChangeResponse["outcomes"]> {
  return await DataObservabilityApi.changeIssues({
    isDismissed: change === IssuesChange.Dismiss,
    issueIds: items.map(getIssueId),
  });
}

// Dismisses or restores one issue. A refusal throws, in the reader's words.
export async function changeIssue(
  change: IssuesChange,
  item: DataAttentionItem,
): Promise<BulkItemOutcome> {
  return toOutcome(
    change,
    (await requestChange(change, [item]))[getIssueId(item)],
  );
}

/*
 * The same over a selection, for Bulk Actions: one request for as many
 * issues as one takes, so nothing of it is left to stop part-way. Locked,
 * saying why, for a reader who may not, and left out while that is not known.
 */
export function getIssuesBulkActions(
  change: IssuesChange,
): Array<BulkActionButtonSchema<DataAttentionItem>> {
  const copy: IssuesChangeCopy = ISSUES_CHANGE_COPY[change];
  const gate: PermissionGateResult = getIssuesChangeGate();

  if (!gate.isAllowed && !gate.disabledReason) {
    return [];
  }

  return [
    {
      title: copy.title,
      icon: copy.icon,
      buttonStyleType: ButtonStyleType.NORMAL,
      resultLabels: copy.resultLabels,
      titleWithCount: copy.titleWithCount,
      disabled: !gate.isAllowed,
      tooltip: gate.disabledReason,
      onClick: async (
        actionProps: BulkActionOnClickProps<DataAttentionItem>,
      ): Promise<void> => {
        const { items } = actionProps;
        // By the first issue each names.
        const requests: Map<
          number,
          Promise<DataObservabilityIssuesChangeResponse["outcomes"]>
        > = new Map();

        await runBulkAction<DataAttentionItem>({
          actionProps: actionProps,
          concurrency: BULK_ACTION_CONCURRENCY,
          isStoppable: false,
          step: async (
            item: DataAttentionItem,
            index: number,
          ): Promise<BulkItemOutcome> => {
            const first: number =
              index - (index % MAX_DATA_OBSERVABILITY_ISSUES_PAGE);
            const request: Promise<
              DataObservabilityIssuesChangeResponse["outcomes"]
            > =
              requests.get(first) ||
              requestChange(
                change,
                items.slice(first, first + MAX_DATA_OBSERVABILITY_ISSUES_PAGE),
              );

            requests.set(first, request);

            return toOutcome(change, (await request)[getIssueId(item)]);
          },
        });
      },
    },
  ];
}
