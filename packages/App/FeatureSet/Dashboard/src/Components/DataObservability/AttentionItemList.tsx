import AppLink from "../AppLink/AppLink";
import { ResourceOwnerEntry } from "../ResourceOwners/OwnerEntry";
import { formatOverdue } from "./DataObservabilityFormat";
import {
  ISSUES_CHANGE_COPY,
  IssuesChange,
  canChangeIssue,
  getIssuesChangeGate,
} from "./IssueActions";
import {
  AttentionKindCopy,
  AttentionTone,
  DATA_ATTENTION_COPY,
  getAlertRoute,
  getAttentionOwnersRoute,
  getAttentionRoute,
  getStoreAlertsRoute,
  isLateKind,
} from "./OverviewAttention";
import useAttentionOwners, {
  AttentionOwners,
  getAttentionOwnerKey,
} from "./useAttentionOwners";
import useIssueChange, { IssueChange } from "./useIssueChange";
import OneUptimeDate from "Common/Types/Date";
import {
  DataAttentionDismissal,
  DataAttentionItem,
} from "Common/Types/DataObservability/DataObservabilityAttention";
import { DataObservabilityStoreSummary } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { ListRowBox } from "Common/UI/Components/BulkUpdate/ListBulkHeader";
import {
  ListBulkActions,
  ListSelectionState,
} from "Common/UI/Components/BulkUpdate/useListSelection";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import IsolatedTextList from "Common/UI/Components/IsolatedText/IsolatedTextList";
import { TABLE_SELECTED_ROW_CLASS_NAME } from "Common/UI/Components/Table/TableLayout";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import {
  Translator,
  getInlineSeparator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * THE ROWS OF WHAT NEEDS SOMEONE: the Overview's Needs Attention and the
 * Issues page draw the same rows (#6549).
 *
 * Each says what is wrong and since when, what that means for the data in a
 * sentence, the error its run gave, who owns it - or No owner with Add one -
 * whether anyone has been told (its open alert), or that nobody will be as
 * its database's alerts are off, and the one page where it is put right.
 * One nobody needs to act on is dismissed from its row (#14495); a dismissed
 * one is drawn in grey, says who dismissed it and when, and is restored from
 * its own.
 */

export const ATTENTION_ITEM_TEST_ID: string =
  "data-observability-attention-item";
export const ATTENTION_OWNERS_TEST_ID: string =
  "data-observability-attention-owners";
export const ATTENTION_SELECT_TEST_ID: string =
  "data-observability-attention-select";
export const ATTENTION_CHANGE_TEST_ID: string =
  "data-observability-attention-change";
export const ATTENTION_DISMISSED_BY_TEST_ID: string =
  "data-observability-attention-dismissed-by";

// The most owners named on one item: the rest are counted.
export const MAX_OWNER_NAMES: number = 3;

// An owner as a person reads them: a name, written out - who to ask, at a glance.
function getOwnerName(
  entry: ResourceOwnerEntry,
  translator: Translator,
): string {
  if (entry.kind === "user") {
    return (
      entry.user.name?.toString() ||
      entry.user.email?.toString() ||
      translator.translateText("User") ||
      "User"
    );
  }

  return (
    entry.team.name?.toString() || translator.translateText("Team") || "Team"
  );
}

function toneClasses(
  tone: AttentionTone,
  isDismissed: boolean,
): { icon: string; pill: string } {
  if (isDismissed) {
    return {
      icon: "bg-gray-100 text-gray-500",
      pill: "bg-gray-50 text-gray-600 ring-gray-200",
    };
  }

  return tone === AttentionTone.Danger
    ? {
        icon: "bg-red-50 text-red-600",
        pill: "bg-red-50 text-red-700 ring-red-600/20",
      }
    : {
        icon: "bg-amber-50 text-amber-600",
        pill: "bg-amber-50 text-amber-800 ring-amber-600/20",
      };
}

export interface ComponentProps {
  // The same array until the items are read again.
  items: Array<DataAttentionItem>;
  stores: Array<DataObservabilityStoreSummary>;
  // Told once an item was dismissed or restored: they are read again.
  onChanged: () => void;
  // The rows can be ticked, to dismiss or restore many at once.
  bulk?:
    | {
        actions: ListBulkActions<DataAttentionItem>;
        selection: ListSelectionState<DataAttentionItem>;
      }
    | undefined;
}

const AttentionItemList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  // What sets one fact off from the next in the reader's language: "·", or "•" in Persian.
  const separator: string = getInlineSeparator(translator.language).trim();
  const owners: AttentionOwners = useAttentionOwners(props.items);
  const issueChange: IssueChange = useIssueChange({
    items: props.items,
    onChanged: props.onChanged,
  });
  const gate: PermissionGateResult = getIssuesChangeGate();
  const storeById: Map<string, DataObservabilityStoreSummary> = new Map(
    props.stores.map(
      (
        store: DataObservabilityStoreSummary,
      ): [string, DataObservabilityStoreSummary] => {
        return [store.dataStoreId, store];
      },
    ),
  );

  const renderOwners: (item: DataAttentionItem) => ReactElement = (
    item: DataAttentionItem,
  ): ReactElement => {
    const key: string | null = getAttentionOwnerKey(item);

    if (!key || !owners.isKnown) {
      return <></>;
    }

    const list: Array<ResourceOwnerEntry> = owners.byKey.get(key) || [];

    if (list.length > 0) {
      const names: Array<string> = list.map(
        (entry: ResourceOwnerEntry): string => {
          return getOwnerName(entry, translator);
        },
      );
      const moreCount: number = names.length - MAX_OWNER_NAMES;

      return (
        <span
          className="inline-flex min-w-0 flex-wrap items-center gap-x-1"
          data-testid={ATTENTION_OWNERS_TEST_ID}
        >
          <span className="text-gray-500">
            {translator.translateText("Owners")}
          </span>
          <IsolatedTextList
            texts={names.slice(0, MAX_OWNER_NAMES)}
            className="font-medium text-gray-700 [overflow-wrap:anywhere]"
          />
          {moreCount > 0 ? (
            <span className="text-gray-500">
              {translator.translatePlural(
                { one: "and {{count}} more", other: "and {{count}} more" },
                moreCount,
              )}
            </span>
          ) : (
            <></>
          )}
        </span>
      );
    }

    const ownersRoute: ReturnType<typeof getAttentionOwnersRoute> =
      getAttentionOwnersRoute(item);

    return (
      <span
        className="inline-flex items-center gap-1 text-gray-500"
        data-testid={ATTENTION_OWNERS_TEST_ID}
      >
        <span>{translator.translateText("No owner")}</span>
        {ownersRoute ? (
          <>
            <span aria-hidden="true">{separator}</span>
            <AppLink
              to={ownersRoute}
              className="font-medium text-indigo-600 hover:text-indigo-700"
            >
              <span>{translator.translateText("Add one")}</span>
            </AppLink>
          </>
        ) : (
          <></>
        )}
      </span>
    );
  };

  const renderAlert: (item: DataAttentionItem) => ReactElement = (
    item: DataAttentionItem,
  ): ReactElement => {
    if (item.alert) {
      return (
        <AppLink
          to={getAlertRoute(item.alert.alertId)}
          className="inline-flex min-w-0 items-center gap-1 font-medium text-gray-700 hover:underline"
        >
          <>
            <Icon icon={IconProp.Alert} className="h-3.5 w-3.5 text-red-500" />
            <span className="truncate">
              {item.alert.number
                ? translator.translateTemplate("Alert {{number}} is open", {
                    number: item.alert.number,
                  })
                : translator.translateText("An alert is open")}
            </span>
          </>
        </AppLink>
      );
    }

    // Nobody is told of it: its database has no alert on.
    const store: DataObservabilityStoreSummary | undefined = item.dataStoreId
      ? storeById.get(item.dataStoreId)
      : undefined;

    if (store && store.alertMonitorCount === 0) {
      return (
        <span className="inline-flex flex-wrap items-center gap-1 text-gray-500">
          <span>
            {translator.translateText("Nobody is told: its alerts are off")}
          </span>
          <span aria-hidden="true">{separator}</span>
          <AppLink
            to={getStoreAlertsRoute(store.dataStoreId)}
            className="font-medium text-indigo-600 hover:text-indigo-700"
          >
            <span>{translator.translateText("Set Up Alerts")}</span>
          </AppLink>
        </span>
      );
    }

    return <></>;
  };

  const renderChange: (item: DataAttentionItem) => ReactElement = (
    item: DataAttentionItem,
  ): ReactElement => {
    if (!canChangeIssue(item) || !(gate.isAllowed || gate.disabledReason)) {
      return <></>;
    }

    const change: IssuesChange = item.dismissal
      ? IssuesChange.Restore
      : IssuesChange.Dismiss;

    return (
      <Button
        title={ISSUES_CHANGE_COPY[change].title}
        buttonStyle={ButtonStyleType.SECONDARY_LINK}
        buttonSize={ButtonSize.ExtraSmall}
        className="font-medium"
        isLoading={issueChange.isBusy(item)}
        disabled={!gate.isAllowed}
        tooltip={gate.disabledReason}
        onClick={() => {
          issueChange.run(change, item);
        }}
        dataTestId={ATTENTION_CHANGE_TEST_ID}
      />
    );
  };

  const getDismissedWords: (dismissal: DataAttentionDismissal) => string = (
    dismissal: DataAttentionDismissal,
  ): string => {
    const time: string = OneUptimeDate.fromNow(
      OneUptimeDate.fromString(dismissal.at),
    );

    return dismissal.by
      ? translator.translateTemplate("Dismissed by {{name}} {{time}}", {
          name: dismissal.by,
          time: time,
        })
      : translator.translateTemplate("Dismissed {{time}}", { time: time });
  };

  return (
    // A ticked row's wash reaches past its words, into the card's padding.
    <ul className={`divide-y divide-gray-100 ${props.bulk ? "-mx-3" : ""}`}>
      {props.items.map(
        (item: DataAttentionItem, index: number): ReactElement => {
          const copy: AttentionKindCopy = DATA_ATTENTION_COPY[item.kind];

          // A kind a newer server sends: not told of until the page knows its words.
          if (!copy || issueChange.isGone(item)) {
            return <React.Fragment key={index}></React.Fragment>;
          }

          const isSelected: boolean = Boolean(
            props.bulk?.selection.isSelected(item),
          );
          const tone: { icon: string; pill: string } = toneClasses(
            copy.tone,
            Boolean(item.dismissal),
          );
          const route: ReturnType<typeof getAttentionRoute> =
            getAttentionRoute(item);
          const since: string = item.since
            ? translator.translateTemplate(copy.caption, {
                time: OneUptimeDate.fromNow(
                  OneUptimeDate.fromString(item.since),
                ),
              })
            : "";
          return (
            <li
              key={`${item.kind}-${item.dataStoreId || ""}-${item.dataAssetId || ""}-${item.dataPipelineId || ""}-${item.dataCheckId || ""}-${item.dataProductId || ""}-${item.dataReconciliationId || ""}-${index}`}
              data-testid={ATTENTION_ITEM_TEST_ID}
              data-kind={item.kind}
              data-selected={isSelected ? "true" : undefined}
              className={`flex gap-3 py-3 ${props.bulk ? "px-3" : ""} ${
                isSelected ? TABLE_SELECTED_ROW_CLASS_NAME : ""
              }`}
            >
              {props.bulk && canChangeIssue(item) ? (
                <div className="mt-0.5 flex h-8 flex-none items-center">
                  <ListRowBox<DataAttentionItem>
                    item={item}
                    bulk={props.bulk.actions}
                    selection={props.bulk.selection}
                    dataTestId={ATTENTION_SELECT_TEST_ID}
                  />
                </div>
              ) : (
                <></>
              )}
              <div
                className={`mt-0.5 flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-lg ${tone.icon}`}
                aria-hidden="true"
              >
                <Icon icon={copy.icon} className="h-4 w-4" />
              </div>
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                  <AppLink
                    to={route}
                    className="min-w-0 max-w-full font-medium text-gray-900 [overflow-wrap:anywhere] hover:underline"
                  >
                    <span>
                      {item.name ? (
                        <IsolatedText text={item.name} breaksLikeAName={true} />
                      ) : (
                        translator.translateText("Unnamed")
                      )}
                    </span>
                  </AppLink>
                  <span
                    className={`inline-flex flex-shrink-0 items-center rounded-full px-2 py-0.5 text-xs font-medium ring-1 ring-inset ${tone.pill}`}
                  >
                    {isLateKind(item.kind) && item.overdueBySeconds > 0
                      ? formatOverdue(translator, item.overdueBySeconds)
                      : translator.translateText(copy.label)}
                  </span>
                </div>
                {item.where || since ? (
                  <p className="mt-0.5 text-xs text-gray-500 [overflow-wrap:anywhere]">
                    {item.where ? (
                      <IsolatedText text={item.where} breaksLikeAName={true} />
                    ) : (
                      <></>
                    )}
                    {item.where && since ? ` ${separator} ` : ""}
                    {since}
                  </p>
                ) : (
                  <></>
                )}
                {item.dismissal ? (
                  <p
                    className="mt-0.5 text-xs font-medium text-gray-600 [overflow-wrap:anywhere]"
                    data-testid={ATTENTION_DISMISSED_BY_TEST_ID}
                  >
                    {getDismissedWords(item.dismissal)}
                  </p>
                ) : (
                  <></>
                )}
                <p className="mt-1 text-sm text-gray-700">
                  {translator.translateText(copy.sentence)}
                </p>
                {item.message ? (
                  <p className="mt-1 line-clamp-3 whitespace-pre-line font-mono text-xs text-red-700 [overflow-wrap:anywhere]">
                    <IsolatedText text={item.message} />
                  </p>
                ) : (
                  <></>
                )}
                <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-2 text-sm">
                  {renderOwners(item)}
                  {renderAlert(item)}
                  <AppLink
                    to={route}
                    className="inline-flex items-center gap-1 font-medium text-indigo-600 hover:text-indigo-700"
                  >
                    <>
                      <span>{translator.translateText(copy.actionTitle)}</span>
                      <Icon
                        icon={IconProp.ChevronRight}
                        className="h-3.5 w-3.5"
                      />
                    </>
                  </AppLink>
                  {renderChange(item)}
                </div>
              </div>
            </li>
          );
        },
      )}
    </ul>
  );
};

export default AttentionItemList;
