import {
  DISMISSED_FOR_EVERYONE,
  ISSUES_CHANGE_COPY,
  IssuesChange,
  changeIssue,
  getIssueId,
} from "./IssueActions";
import { DataAttentionItem } from "Common/Types/DataObservability/DataObservabilityAttention";
import {
  BulkItemOutcome,
  BulkItemStatus,
} from "Common/UI/Components/BulkUpdate/BulkActionRunner";
import { refreshSideMenuCounts } from "Common/UI/Components/SideMenu/SideMenuCountRefresh";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { useEffect, useState } from "react";

/*
 * ONE ISSUE DISMISSED OR RESTORED FROM ITS ROW (#14495): the row goes at
 * once, a toast says what happened with the way back, and the counts beside
 * the menu and in the header are read again.
 */

export interface IssueChange {
  // A request is out for it.
  isBusy: (item: DataAttentionItem) => boolean;
  // It changed, and is in the list only until that is read again.
  isGone: (item: DataAttentionItem) => boolean;
  run: (change: IssuesChange, item: DataAttentionItem) => void;
}

export default function useIssueChange(data: {
  // The list's issues: the same array until they are read again.
  items: Array<DataAttentionItem>;
  // Told once one changed: the list is read again.
  onChanged: () => void;
}): IssueChange {
  const translator: Translator = useTranslator();
  const [busyIds, setBusyIds] = useState<Array<string>>([]);
  const [goneIds, setGoneIds] = useState<Array<string>>([]);

  useEffect(() => {
    setGoneIds([]);
  }, [data.items]);

  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const run: (
    change: IssuesChange,
    item: DataAttentionItem,
    isUndo: boolean,
  ) => Promise<void> = async (
    change: IssuesChange,
    item: DataAttentionItem,
    isUndo: boolean,
  ): Promise<void> => {
    const id: string = getIssueId(item);

    setBusyIds((before: Array<string>): Array<string> => {
      return [...before, id];
    });

    try {
      const outcome: BulkItemOutcome = await changeIssue(change, item);

      setGoneIds((before: Array<string>): Array<string> => {
        return [...before, id];
      });

      if (outcome.status === BulkItemStatus.Unchanged) {
        Toast.info(outcome.reason);
      } else if (!isUndo) {
        Toast.success(translate(ISSUES_CHANGE_COPY[change].done), {
          description:
            change === IssuesChange.Dismiss
              ? translate(DISMISSED_FOR_EVERYONE)
              : undefined,
          dataTestId: "data-observability-issue-toast",
          action: {
            title: translate("Undo"),
            onClick: () => {
              void run(
                change === IssuesChange.Dismiss
                  ? IssuesChange.Restore
                  : IssuesChange.Dismiss,
                item,
                true,
              );
            },
          },
        });
      }

      refreshSideMenuCounts();
      data.onChanged();
    } catch (err) {
      Toast.error(API.getFriendlyMessage(err));
    }

    setBusyIds((before: Array<string>): Array<string> => {
      return before.filter((busy: string): boolean => {
        return busy !== id;
      });
    });
  };

  return {
    isBusy: (item: DataAttentionItem): boolean => {
      return busyIds.includes(getIssueId(item));
    },
    isGone: (item: DataAttentionItem): boolean => {
      return goneIds.includes(getIssueId(item));
    },
    run: (change: IssuesChange, item: DataAttentionItem): void => {
      void run(change, item, false);
    },
  };
}
