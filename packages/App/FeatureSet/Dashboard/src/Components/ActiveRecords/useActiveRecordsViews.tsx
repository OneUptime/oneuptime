import {
  ACTIVE_RECORDS_VIEW_PARAM,
  ACTIVE_RECORDS_VIEWS,
  ActiveRecordsView,
  getActiveRecordsCountUrl,
  getActiveRecordsListUrl,
  getActiveRecordsQuery,
  getActiveRecordsView,
} from "./ActiveRecords";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Query from "Common/Types/BaseDatabase/Query";
import { BellKind } from "Common/Types/Dashboard/DashboardHeaderCounts";
import FilterButtons from "Common/UI/Components/FilterButtons/FilterButtons";
import useRememberedFilters from "Common/UI/Hooks/useRememberedFilters";
import EmptyStateOptions from "Common/UI/Components/ModelTable/EmptyStateOptions";
import ModelAPI, { RequestOptions } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import RememberedFilters from "Common/UI/Utils/RememberedFilters";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import React, {
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * THE VIEWS OF A LIST OF WHAT IS STILL OPEN, IN EVERY PROJECT.
 *
 * The buttons above the list, how many records each view holds, and what the
 * list's table asks the server for on the view picked. Shared by the four
 * pages the bell opens (ActiveRecords.ts), which differ in their columns.
 */
export interface ActiveRecordsViewCopy {
  // The card's description while the view is open.
  description: string;
  emptyState: EmptyStateOptions;
}

// What each page says of its own records, in the views named after no reader.
export type ActiveRecordsPageCopy = Record<
  ActiveRecordsView.All | ActiveRecordsView.NotAcknowledged,
  ActiveRecordsViewCopy
>;

// The same on every page, under a title that names its records.
const WAITING_COPY: Record<
  ActiveRecordsView.WaitingForYou | ActiveRecordsView.WaitingForOthers,
  ActiveRecordsViewCopy
> = {
  [ActiveRecordsView.WaitingForYou]: {
    description:
      "Nobody has acknowledged these yet, and they are yours to pick up: you or one of your teams owns them, you are on call for them, or they have no owner.",
    emptyState: {
      isAllClear: true,
      title: "Nothing is waiting for you",
      description: "Everything that is yours to pick up has been acknowledged.",
    },
  },
  [ActiveRecordsView.WaitingForOthers]: {
    description:
      "Nobody has acknowledged these yet, and somebody else is to pick them up: another person or team owns them, or is on call for them.",
    emptyState: {
      isAllClear: true,
      title: "Nothing is waiting for others",
      description:
        "Everything that is for others to pick up has been acknowledged.",
    },
  },
};

const VIEW_LABELS: Record<ActiveRecordsView, string> = {
  [ActiveRecordsView.All]: translationKey("All"),
  [ActiveRecordsView.NotAcknowledged]: translationKey("Not acknowledged"),
  [ActiveRecordsView.WaitingForYou]: translationKey("Waiting for you"),
  [ActiveRecordsView.WaitingForOthers]: translationKey("Waiting for others"),
};

type ViewCounts = Record<ActiveRecordsView, number>;

export interface ActiveRecordsViews<TModel extends BaseModel>
  extends ActiveRecordsViewCopy {
  // What the view asks for, besides not being resolved yet (the server's).
  query: Query<TModel>;
  // Every project's records, and only those that are not resolved yet.
  requestOptions: RequestOptions;
  // The views, to pick from, above the list.
  buttons: ReactElement;
  /*
   * Counts each view again. Called with every read of the list - a change in
   * any project, Refresh, another view - so the numbers and the rows agree.
   */
  readCounts: () => void;
}

export interface ActiveRecordsPage<TModel extends BaseModel> {
  kind: BellKind;
  modelType: { new (): TModel };
  // The list's saveFilterProps.tableId, which names its filters.
  tableId: string;
  copy: ActiveRecordsPageCopy;
}

const useActiveRecordsViews: <TModel extends BaseModel>(
  data: ActiveRecordsPage<TModel>,
) => ActiveRecordsViews<TModel> = <TModel extends BaseModel>(
  data: ActiveRecordsPage<TModel>,
): ActiveRecordsViews<TModel> => {
  /*
   * Opened with a bare address, the list is as its reader left it: on the
   * view they last picked, with the filters they last set (#16266).
   */
  useRememberedFilters({
    listKey: data.tableId,
    pageParams: [ACTIVE_RECORDS_VIEW_PARAM],
  });

  /*
   * The view the address asks for: a line of the bell opens the one that
   * lists what it counted, and a shared link, or Back from a record, opens
   * the view it was on.
   */
  const viewInAddress: ActiveRecordsView = getActiveRecordsView(
    Navigation.getQueryStringByName(ACTIVE_RECORDS_VIEW_PARAM),
  );
  const [view, setView] = useState<ActiveRecordsView>(viewInAddress);

  // Opened again on another view while it is open (the bell): that view.
  useEffect(() => {
    setView(viewInAddress);
  }, [viewInAddress]);

  const showView: (next: ActiveRecordsView) => void = (
    next: ActiveRecordsView,
  ): void => {
    setView(next);
    Navigation.setQueryString({
      [ACTIVE_RECORDS_VIEW_PARAM]: next === ActiveRecordsView.All ? null : next,
    });
    RememberedFilters.remember(data.tableId);
  };

  /*
   * How many records each view holds, beside its name: counted in every
   * project, as the bell counts, whatever the list's own filters narrow it
   * to. Null before they are known, and when they could not be read.
   */
  const [counts, setCounts] = useState<ViewCounts | null>(null);
  const countReadRef: MutableRefObject<number> = useRef<number>(0);

  const readCounts: () => Promise<void> = async (): Promise<void> => {
    const read: number = countReadRef.current + 1;
    countReadRef.current = read;

    let next: ViewCounts | null = null;

    try {
      const answers: Array<number> = await Promise.all(
        ACTIVE_RECORDS_VIEWS.map((each: ActiveRecordsView): Promise<number> => {
          return ModelAPI.count<TModel>({
            modelType: data.modelType,
            query: getActiveRecordsQuery<TModel>(data.kind, each),
            requestOptions: {
              isMultiTenantRequest: true,
              overrideRequestUrl: getActiveRecordsCountUrl(data.kind),
            },
          });
        }),
      );

      next = Object.fromEntries(
        ACTIVE_RECORDS_VIEWS.map(
          (each: ActiveRecordsView, index: number): [string, number] => {
            return [each, answers[index] || 0];
          },
        ),
      ) as ViewCounts;
    } catch {
      // The views are offered without their numbers.
    }

    // A later read's answer wins over this one.
    if (read === countReadRef.current) {
      setCounts(next);
    }
  };

  const copy: ActiveRecordsViewCopy = { ...data.copy, ...WAITING_COPY }[view];

  return {
    description: copy.description,
    emptyState: copy.emptyState,
    query: getActiveRecordsQuery<TModel>(data.kind, view),
    requestOptions: {
      isMultiTenantRequest: true,
      overrideRequestUrl: getActiveRecordsListUrl(data.kind),
    },
    readCounts: (): void => {
      void readCounts();
    },
    buttons: (
      <div className="mb-3">
        <FilterButtons
          ariaLabel="State"
          className="flex-wrap"
          dataTestId="active-records-view"
          selectedValue={view}
          onSelect={(value: string) => {
            showView(getActiveRecordsView(value));
          }}
          options={ACTIVE_RECORDS_VIEWS.map((each: ActiveRecordsView) => {
            return {
              label: VIEW_LABELS[each],
              value: each,
              badge: counts ? counts[each] : undefined,
            };
          })}
        />
      </div>
    ),
  };
};

export default useActiveRecordsViews;
