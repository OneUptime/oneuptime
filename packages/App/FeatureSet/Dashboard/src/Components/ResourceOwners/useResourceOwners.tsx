import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "Common/Models/DatabaseModels/Label";
import {
  ARCHIVED_FACET_SELECT,
  getArchivableValueFacetOptions,
} from "../ArchivableValue/ArchivedValueFacetOptions";
import {
  getSharedNameFacts,
  getSharedNameSelect,
} from "Common/UI/Utils/SharedNameOptions";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import Includes from "Common/Types/BaseDatabase/Includes";
import Query from "Common/Types/BaseDatabase/Query";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import EmptyStateOptions from "Common/UI/Components/ModelTable/EmptyStateOptions";
import { getRecordIdText } from "Common/UI/Components/ObjectID/RecordIdText";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import useLiveRefresh, {
  LiveRefreshChange,
} from "Common/UI/Utils/UseLiveRefresh";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import RememberedFilters from "Common/UI/Utils/RememberedFilters";
import TableFilterUrlState from "Common/UI/Utils/TableFilterUrlState";
import React, {
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import FilterChipDropdown, {
  FilterChipDropdownOption,
  FilterOperator,
} from "./FilterChipDropdown";
import FilterChipDateRange from "./FilterChipDateRange";
import FilterChipValueInput from "./FilterChipValueInput";
import {
  Translator,
  getGlobalTranslator,
  translateText,
} from "Common/UI/Utils/TranslateTemplate";
import UserUtil from "Common/UI/Utils/User";
import { fetchMyTeams } from "../OwnersOnCreate/useMyTeams";
import { MyTeam } from "../OwnersOnCreate/OwnersOnCreateRules";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { CUSTOM_FIELD_FACET_KEY_PREFIX } from "../CustomFields/CustomFieldFacets";
import { ResourceFacet } from "./ResourceFacet";
import { FacetColumnQuery, buildFacetColumnQuery } from "./FacetColumnQuery";
import {
  OPTION_FACET_OPERATORS,
  getPicksNotFound,
  isTypedValueFacetKind,
  markPicksNotFound,
} from "./FilterChipDropdownTypes";
import { ResourceOwnerEntry } from "./OwnerEntry";
import { isOwnerFilterRefused as isOwnerTablesFilterRefused } from "./OwnerFilterPermission";
import FacetFilterBar from "./FacetFilterBar";
import {
  FacetConflictMap,
  FacetSelectionState,
  buildFacetConflictMap,
  isFacetActive,
  normalizeFacetValues,
  parseFacetSelectionState,
  resolveFacetOperator,
  sanitizeFacetSelectionState,
} from "./FacetSelectionState";
import {
  OwnerChipCandidate,
  OwnerChipViewer,
  OwnerPicksRead,
  PickedOwners,
  getOwnerChipKnownOptions,
  getOwnerChipOption,
  getOwnerKey,
  getOwnerPicksNotFound,
  getOwnerQuickPickOptions,
  getPickedOwners,
  getResolvedOwnerChipOptions,
  mergeOwnerFacetIntoQuery,
} from "./OwnerFacetQuery";
import { getPeoplePickerKindDefinition } from "Common/UI/Components/PeoplePicker/PeoplePickerKinds";
import {
  PeoplePickerKind,
  PeoplePickerOption,
} from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";

const PICKER_PAGE_SIZE: number = 50;

/*
 * How long the owners on show are kept through the list's own reads (#12431).
 *
 * A list that keeps itself current - its rows read again as its records
 * change (useLiveRows), and an active queue's every two minutes on top -
 * read its rows' owners again with every read: two more requests, for owners
 * that had not changed. Such a read of the same rows now keeps the owners on
 * show while they are younger than this; a read the reader makes (a page, a
 * search, a filter, Refresh) reads them, and so do new rows. Owners are a
 * table of their own. An incident's and an alert's are heard as they change
 * (#12591), and this bounds how long one changed while the live connection
 * was down - a laptop asleep, a network gone for a while - stays unseen.
 * Other owners announce nothing: a change shows with the first read after
 * this long, or with the reader's next.
 */
export const OWNERS_KEPT_FOR_IN_MS: number = 5 * 60 * 1000;

// What onResourcesFetched is told of the read that brought the rows.
export interface ResourcesFetchedRead {
  // The list keeping itself current, not a read the reader made.
  isBackground?: boolean | undefined;
}

// What the Owner chip offers: people, then teams, as the owners picker does.
const OWNER_PICKER_KINDS: Array<PeoplePickerKind> = [
  PeoplePickerKind.User,
  PeoplePickerKind.Team,
];

/*
 * One detail of the person signed in as the browser keeps it (UserUtil reads
 * cookies and local storage - an email it keeps is checked as it is read),
 * or `fallback` when it cannot be read: every list with owners draws this
 * chip, and a detail of Me never stops one from drawing.
 */
const readViewerDetail: <T>(read: () => T, fallback: T) => T = <T,>(
  read: () => T,
  fallback: T,
): T => {
  try {
    return read();
  } catch {
    return fallback;
  }
};

/*
 * The person signed in, as the Owner chip draws Me (#12702): named and
 * pictured as the Owners column names and pictures them. Null for nobody
 * signed in, or no one it can read.
 */
const getOwnerChipViewer: () => OwnerChipViewer | null =
  (): OwnerChipViewer | null => {
    const userId: string = readViewerDetail((): string => {
      return UserUtil.getUserId()?.toString() || "";
    }, "");

    if (!userId) {
      return null;
    }

    return {
      userId: userId,
      name: readViewerDetail((): string => {
        return (
          UserUtil.getName()?.toString() ||
          UserUtil.getEmail()?.toString() ||
          ""
        );
      }, ""),
      hasProfilePicture: readViewerDetail((): boolean => {
        return Boolean(UserUtil.getProfilePicId());
      }, false),
    };
  };

// A person or a team the owners picker found, as the Owner chip reads it.
const toOwnerChipCandidate: (
  option: PeoplePickerOption,
) => OwnerChipCandidate = (option: PeoplePickerOption): OwnerChipCandidate => {
  return {
    kind: option.kind === PeoplePickerKind.Team ? "team" : "user",
    id: option.id,
    name: option.name,
    hasProfilePicture: option.hasProfilePicture,
    // A team that shares its name is told apart in the chip too (#10064).
    sharedName: option.sharedName,
  };
};

/*
 * The three "what does this chip write" helpers now live in FacetColumnQuery,
 * next to the merge rules they feed, so that a facet vocabulary module — one
 * that only *describes* chips and must stay importable from App/Tests, where
 * there is no React — can reach them. Re-exported here because every page that
 * builds a chip imports them off this hook.
 */
export {
  buildBooleanFacetQuery,
  buildEntityFacetQuery,
  buildEnumFacetQuery,
} from "./FacetColumnQuery";

type OwnerJunctionModel = BaseModel & {
  user?: User;
  team?: Team;
};

// The rows whose owners are read, as one key: their project and their ids.
const getOwnersKey: (projectId: ObjectID, ids: Array<string>) => string = (
  projectId: ObjectID,
  ids: Array<string>,
): string => {
  return `${projectId.toString()}|${[...ids].sort().join(",")}`;
};

// An owner row's id in lower case, as an event names it (#12591).
const getOwnerRowId: (item: OwnerJunctionModel) => string = (
  item: OwnerJunctionModel,
): string => {
  return getRecordIdText(item.id || item._id).toLowerCase();
};

export type { ResourceFacet } from "./ResourceFacet";

export interface UseResourceOwnersOptions {
  /**
   * Owner junction model types and the FK column. Required when
   * `showOwnerFacet !== false`. Safe to omit when the table doesn't
   * have an owner concept (e.g. a TeamMember listing).
   */
  ownerUserModelType?: { new (): OwnerJunctionModel } | undefined;
  ownerTeamModelType?: { new (): OwnerJunctionModel } | undefined;
  resourceIdField?: string | undefined;
  /**
   * Render the Owner chip. Defaults to true. Set false for tables
   * where ownership doesn't apply.
   */
  showOwnerFacet?: boolean | undefined;
  /**
   * Show a Labels chip in the filter bar. When enabled, the merged query
   * includes `labels: Includes([...])` for the selected labels.
   */
  showLabelsFacet?: boolean | undefined;
  /**
   * Additional resource-specific facets (e.g. Monitor Status / Type,
   * Alert Severity, Incident State). Rendered after Owner + Labels.
   */
  extraFacets?: Array<ResourceFacet> | undefined;
  /**
   * When set, the current facet selections are mirrored into the URL query
   * string under this key (typically the table's `saveFilterProps.tableId`).
   * This keeps facets alive when navigating to a detail page and back, and
   * makes the filtered view shareable. Omit to disable URL persistence.
   */
  persistKey?: string | undefined;
  /**
   * True while `extraFacets` is still being assembled from an async source —
   * today, a resource's custom field definitions.
   *
   * While it is true the hook neither writes nor clears the URL snapshot,
   * because a facet that has not arrived yet cannot be told apart from one the
   * user cleared, and the two call for opposite things. When it goes false the
   * hook reconciles once: late facets get their clamp, and selections for
   * facets that never arrived are dropped.
   */
  areFacetsLoading?: boolean | undefined;
  /**
   * Facet-key prefixes the settle-time reconciliation is allowed to drop.
   * Defaults to the custom field prefix. A key outside these prefixes is left
   * alone however long it goes unclaimed — the hook cannot know whether a page
   * puts its own bookkeeping in the snapshot.
   */
  reconcilableFacetKeyPrefixes?: Array<string> | undefined;
}

export interface UseResourceOwnersResult<TResource extends BaseModel> {
  ownersByResourceId: { [resourceId: string]: Array<ResourceOwnerEntry> };
  /**
   * Resource-id-tolerant lookup. Pass the resource row directly; the hook
   * handles the `id`-getter vs raw `_id` discrepancy that bit us before.
   * Prefer this over indexing `ownersByResourceId` from the consumer.
   */
  getOwnersForResource: (
    resource: TResource,
  ) => Array<ResourceOwnerEntry> | undefined;
  isLoadingOwners: boolean;
  onResourcesFetched: (
    resources: Array<TResource>,
    read?: ResourcesFetchedRead,
  ) => void;
  /**
   * Compact row of chip-dropdowns (one per filter type). Render it via the
   * `topContent` prop of ModelTable so it sits inside the table card.
   */
  filterBar: ReactElement;
  /**
   * Merge owner + label filters into the base query. Pass the result to
   * the ModelTable's `query` prop.
   */
  mergeFiltersIntoQuery: (
    base: Query<TResource> | undefined,
  ) => Query<TResource>;
  hasActiveFilters: boolean;
  /**
   * Live selections for the `extraFacets`, keyed by facet key. Read-only — use
   * `setFacetSelection` to change one.
   *
   * Exposed so a page can react to its own chips: light up the summary tile
   * whose rows the bar is currently showing, or label a filter whose meaning
   * depends on when it was applied.
   */
  facetSelections: { [facetKey: string]: Array<string> };
  /**
   * Live per-facet operators, keyed by facet key. A facet with no entry is on
   * "is" — read through `resolveFacetOperator` rather than assuming.
   */
  facetOperators: { [facetKey: string]: FilterOperator };
  /**
   * Set one facet's selection from outside the bar — a summary tile, a deep
   * link, a "show me these rows" affordance elsewhere on the page.
   *
   * Passing an empty `values` with the default operator clears that facet.
   * Other facets are left alone: chips layer, so drilling into a status does
   * not throw away the site the user had already picked.
   */
  setFacetSelection: (
    facetKey: string,
    values: Array<string>,
    operator?: FilterOperator,
  ) => void;
  /** Clear every chip — what the bar's own "Clear all" button does. */
  clearAllFacets: () => void;
  /**
   * Pass to ModelTable's `emptyState`. The chips filter the rows outside
   * the table's own search and filters, so without it a chip that matched
   * nothing left the table saying "No monitors yet" and offering to create
   * one; with it the table says nothing matches and offers to clear them.
   */
  emptyState: EmptyStateOptions;
  /**
   * Serializable snapshot of all facet selections (owner, labels, extras).
   * Pass to ModelTable's `currentFacetState` so saved views capture it.
   */
  facetSaveState: JSONObject;
  /**
   * Restore the hook's selections from a previously saved snapshot. Wire to
   * ModelTable's `onFacetStateRestored` so loading a saved view restores
   * the chips.
   */
  restoreFacetState: (state: JSONObject | null) => void;
}

const useResourceOwners: <TResource extends BaseModel>(
  options: UseResourceOwnersOptions,
) => UseResourceOwnersResult<TResource> = <TResource extends BaseModel>(
  options: UseResourceOwnersOptions,
): UseResourceOwnersResult<TResource> => {
  const translator: Translator = useTranslator();
  const { ownerUserModelType, ownerTeamModelType, resourceIdField } = options;

  /*
   * The Owner chip filters by what the owner tables hold, and the server
   * holds that filter to a read of them: someone who may read the list but
   * not who owns its records - a custom role - is refused it (403). For
   * them the chip is left out, and an owner filter a link carries is not
   * sent, rather than a chip that turns the list into an error. Until the
   * permission snapshot has landed nobody is known to be refused, so the
   * chip stays.
   */
  const hasPermissionSnapshot: boolean = PermissionGate.hasPermissionSnapshot();

  const isOwnerFilterRefused: boolean = useMemo((): boolean => {
    if (
      !hasPermissionSnapshot ||
      !ownerUserModelType ||
      !ownerTeamModelType ||
      !resourceIdField
    ) {
      return false;
    }

    // The same rule every page that offers the chip asks (OwnerFilterPermission).
    return isOwnerTablesFilterRefused({
      ownerUserModelType: ownerUserModelType,
      ownerTeamModelType: ownerTeamModelType,
      resourceIdField: resourceIdField,
    });
  }, [
    hasPermissionSnapshot,
    ownerUserModelType,
    ownerTeamModelType,
    resourceIdField,
  ]);

  const showOwnerFacet: boolean =
    options.showOwnerFacet !== false && !isOwnerFilterRefused;
  const showLabelsFacet: boolean = Boolean(options.showLabelsFacet);
  const extraFacets: Array<ResourceFacet> = options.extraFacets || [];
  const persistKey: string | undefined = options.persistKey;
  const areFacetsLoading: boolean = Boolean(options.areFacetsLoading);
  const reconcilableFacetKeyPrefixes: Array<string> =
    options.reconcilableFacetKeyPrefixes || [CUSTOM_FIELD_FACET_KEY_PREFIX];

  const [ownersByResourceId, setOwnersByResourceId] = useState<{
    [resourceId: string]: Array<ResourceOwnerEntry>;
  }>({});
  const [isLoadingOwners, setIsLoadingOwners] = useState<boolean>(false);
  // The rows whose owners are on show, and when they were read.
  const shownOwnersRef: React.MutableRefObject<{
    key: string;
    readAt: number;
  } | null> = React.useRef<{ key: string; readAt: number } | null>(null);
  // Bumped by each read of owners: only the last one's answer is shown.
  const ownersReadCountRef: React.MutableRefObject<number> =
    React.useRef<number>(0);
  // The read whose owners are on show (ownersReadCountRef's number then).
  const ownersShownReadRef: React.MutableRefObject<number> =
    React.useRef<number>(0);
  /*
   * The rows on show - their project and ids - and their owner rows, by id
   * in lower case: what an owner added or taken off is weighed against
   * (#12591).
   */
  const shownRowsRef: React.MutableRefObject<{
    projectId: ObjectID;
    ids: Array<string>;
  } | null> = React.useRef<{ projectId: ObjectID; ids: Array<string> } | null>(
    null,
  );
  const shownOwnerRowIdsRef: React.MutableRefObject<Set<string>> = React.useRef<
    Set<string>
  >(new Set<string>());
  /*
   * The last read of owners begun when a change of them was first heard
   * since the last live read: null while none waits. A read begun after it
   * shows the change.
   */
  const ownersChangedAfterReadRef: React.MutableRefObject<number | null> =
    React.useRef<number | null>(null);

  /*
   * Selections that were on the URL when this page was opened — a Back
   * navigation from a detail page, or a link a teammate shared. Read once,
   * synchronously, so the very first merged query already carries them and
   * the table never flashes the unfiltered list.
   *
   * Only IDs are restored, so this does not have to wait for the facets'
   * option lists to load; the chips fill in their display names later.
   */
  const initialFacetState: FacetSelectionState = useMemo(() => {
    return sanitizeFacetSelectionState(
      parseFacetSelectionState(TableFilterUrlState.read(persistKey, "facets")),
      extraFacets,
    );
  }, []);

  const [selectedOwnerKeys, setSelectedOwnerKeys] = useState<Array<string>>(
    initialFacetState.selectedOwnerKeys,
  );
  // The Owner chip's picks as they are now, for its list to read (loadOwners).
  const selectedOwnerKeysRef: React.MutableRefObject<Array<string>> =
    React.useRef<Array<string>>(selectedOwnerKeys);
  selectedOwnerKeysRef.current = selectedOwnerKeys;
  const [selectedLabelIds, setSelectedLabelIds] = useState<Array<string>>(
    initialFacetState.selectedLabelIds,
  );

  /*
   * The facets that filtered at some moment since the page was opened. One
   * that is shown only when set (isShownOnlyWhenSet) stays from then on, so
   * its chip does not go away while its last value is being changed.
   */
  const facetsSetOnceRef: React.MutableRefObject<Set<string>> = React.useRef<
    Set<string>
  >(new Set<string>());

  // Per-facet operator (defaults to "is" when missing).
  const [ownerOperator, setOwnerOperator] = useState<FilterOperator>(
    initialFacetState.ownerOperator,
  );
  const [labelOperator, setLabelOperator] = useState<FilterOperator>(
    initialFacetState.labelOperator,
  );
  const [facetOperators, setFacetOperators] = useState<{
    [facetKey: string]: FilterOperator;
  }>(initialFacetState.facetOperators);

  /*
   * An owner filter a link or a saved view brought to someone refused it is
   * dropped, not kept out of sight: it would otherwise still be saved with
   * their views and offered as one to save.
   */
  useEffect(() => {
    if (!isOwnerFilterRefused) {
      return;
    }

    setSelectedOwnerKeys((keys: Array<string>): Array<string> => {
      return keys.length > 0 ? [] : keys;
    });
    setOwnerOperator("is");
  }, [isOwnerFilterRefused, selectedOwnerKeys, ownerOperator]);

  // Per-facet selected values keyed by facet.key.
  const [facetSelections, setFacetSelections] = useState<{
    [facetKey: string]: Array<string>;
  }>(initialFacetState.facetSelections);
  // Per-facet dynamic option lists keyed by facet.key.
  const [facetDynamicOptions, setFacetDynamicOptions] = useState<{
    [facetKey: string]: Array<FilterChipDropdownOption>;
  }>({});
  useEffect(() => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (!projectId) {
      return;
    }

    const facetsToFetch: Array<ResourceFacet> = extraFacets.filter(
      (f: ResourceFacet) => {
        // Skip facets with loadOptions — the chip will lazy-load instead.
        return Boolean(f.fetchOptions) && !f.loadOptions;
      },
    );

    if (facetsToFetch.length === 0) {
      return;
    }

    let cancelled: boolean = false;

    const run: () => Promise<void> = async (): Promise<void> => {
      for (const facet of facetsToFetch) {
        try {
          const opts: Array<FilterChipDropdownOption> =
            await facet.fetchOptions!(projectId);
          if (cancelled) {
            return;
          }
          setFacetDynamicOptions(
            (prev: { [k: string]: Array<FilterChipDropdownOption> }) => {
              return { ...prev, [facet.key]: opts };
            },
          );
        } catch (err) {
          /*
           * Surface the error to the console so the chip's empty state has
           * a debuggable trail; the chip itself still renders gracefully.
           */
          // eslint-disable-next-line no-console
          console.error(
            `[useResourceOwners] Failed to load options for facet "${facet.key}":`,
            err,
          );
        }
      }
    };

    run();

    return () => {
      cancelled = true;
    };
  }, []);

  /*
   * Reads the owners of these rows and shows them, unless a later read
   * has gone out meanwhile: its owners are the ones shown. Resolves once
   * the answer is shown or turned away; never rejects.
   */
  const readOwnersOf: (
    projectId: ObjectID,
    ids: Array<string>,
  ) => Promise<void> = async (
    projectId: ObjectID,
    ids: Array<string>,
  ): Promise<void> => {
    if (!ownerUserModelType || !ownerTeamModelType || !resourceIdField) {
      return;
    }

    const ownersKey: string = getOwnersKey(projectId, ids);

    ownersReadCountRef.current += 1;
    const ownersRead: number = ownersReadCountRef.current;
    const readAt: number = Date.now();

    setIsLoadingOwners(true);

    /*
     * Derive the relation property name from the FK column name (e.g.
     * `monitorId` → `monitor`). When the FK isn't returned in the
     * serialized response (some endpoints strip FK columns and only emit
     * the joined entity), we fall back to `relation._id`.
     */
    const relationField: string = resourceIdField.endsWith("Id")
      ? resourceIdField.slice(0, -2)
      : resourceIdField;

    /**
     * Extract the resource id from a junction record. We try a few accessors
     * to be robust to both raw JSON and BaseModel-deserialized instances —
     * some access paths drop the FK column when only a relation was selected
     * elsewhere, so we fall back through the chain before giving up.
     */
    type WithFlexibleId = Record<string, unknown> & {
      getColumnValue?: (col: string) => unknown;
    };
    /*
     * Coerce a value of unknown shape into the underlying id string.
     * The API serializes ObjectID columns as `{_type:"ObjectID",value:"…"}`,
     * which `String()` flattens to "[object Object]" — so we look for the
     * envelope shape explicitly before falling back to `toString()`.
     */
    const coerceToIdString: (value: unknown) => string | undefined = (
      value: unknown,
    ): string | undefined => {
      if (value === null || value === undefined) {
        return undefined;
      }
      if (typeof value === "string") {
        return value;
      }
      if (typeof value === "object") {
        const envelope: { _type?: unknown; value?: unknown } = value as {
          _type?: unknown;
          value?: unknown;
        };
        if (
          envelope._type === "ObjectID" &&
          typeof envelope.value === "string"
        ) {
          return envelope.value;
        }
        const nested: Record<string, unknown> = value as Record<
          string,
          unknown
        >;
        if (typeof nested["id"] === "string") {
          return nested["id"] as string;
        }
        if (typeof nested["_id"] === "string") {
          return nested["_id"] as string;
        }
      }
      if (
        typeof (value as { toString?: () => string }).toString === "function"
      ) {
        const str: string = (value as { toString: () => string }).toString();
        if (str && str !== "[object Object]") {
          return str;
        }
      }
      return undefined;
    };

    const extractResourceId: (
      item: OwnerJunctionModel,
    ) => string | undefined = (
      item: OwnerJunctionModel,
    ): string | undefined => {
      const raw: WithFlexibleId = item as unknown as WithFlexibleId;
      const relationRaw: WithFlexibleId | undefined =
        (raw[relationField] as WithFlexibleId | undefined) || undefined;
      const candidates: Array<unknown> = [
        raw[resourceIdField],
        raw[`_${resourceIdField}`],
        typeof raw.getColumnValue === "function"
          ? raw.getColumnValue(resourceIdField)
          : undefined,
        // Fallback: nested relation object (e.g. junction.monitor._id).
        relationRaw ? relationRaw["_id"] : undefined,
        relationRaw ? relationRaw["id"] : undefined,
      ];
      for (const c of candidates) {
        const id: string | undefined = coerceToIdString(c);
        if (id) {
          return id;
        }
      }
      return undefined;
    };

    const fetchOwners: () => Promise<void> = async (): Promise<void> => {
      try {
        /*
         * Pass raw string IDs to Includes (the operator accepts both string
         * and ObjectID arrays). Plain strings are the most reliable shape
         * across the JSON serialization boundary.
         */
        const idQuery: Includes = new Includes(ids);

        const [userResult, teamResult]: [
          ListResult<OwnerJunctionModel>,
          ListResult<OwnerJunctionModel>,
        ] = await Promise.all([
          ModelAPI.getList<OwnerJunctionModel>({
            modelType: ownerUserModelType,
            query: {
              [resourceIdField]: idQuery,
              projectId: projectId,
            } as Query<OwnerJunctionModel>,
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              [resourceIdField]: true,
              /*
               * Belt + suspenders: ask for the relation's id too so
               * extractResourceId has a fallback when the FK column is
               * stripped from the response by the API layer.
               */
              [relationField]: { _id: true },
              user: {
                _id: true,
                name: true,
                email: true,
                profilePictureId: true,
              },
            } as Record<string, unknown>,
            sort: {},
          }),
          ModelAPI.getList<OwnerJunctionModel>({
            modelType: ownerTeamModelType,
            query: {
              [resourceIdField]: idQuery,
              projectId: projectId,
            } as Query<OwnerJunctionModel>,
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              [resourceIdField]: true,
              [relationField]: { _id: true },
              team: {
                _id: true,
                name: true,
              },
            } as Record<string, unknown>,
            sort: {},
          }),
        ]);

        // A later read went out meanwhile: its owners are the ones shown.
        if (ownersRead !== ownersReadCountRef.current) {
          return;
        }

        const map: { [k: string]: Array<ResourceOwnerEntry> } = {};

        for (const id of ids) {
          map[id] = [];
        }

        // The owner rows read, whose taking off concerns these rows (#12591).
        const ownerRowIds: Set<string> = new Set<string>();

        for (const item of [...userResult.data, ...teamResult.data]) {
          const ownerRowId: string = getOwnerRowId(item);

          if (ownerRowId) {
            ownerRowIds.add(ownerRowId);
          }
        }

        for (const item of userResult.data) {
          const key: string | undefined = extractResourceId(item);
          if (key && item.user) {
            if (!map[key]) {
              map[key] = [];
            }
            map[key].push({ kind: "user", user: item.user });
          }
        }

        for (const item of teamResult.data) {
          const key: string | undefined = extractResourceId(item);
          if (key && item.team) {
            if (!map[key]) {
              map[key] = [];
            }
            map[key].push({ kind: "team", team: item.team });
          }
        }

        setOwnersByResourceId(map);
        shownOwnersRef.current = { key: ownersKey, readAt: readAt };
        shownOwnerRowIdsRef.current = ownerRowIds;
        ownersShownReadRef.current = ownersRead;
      } catch (err) {
        // Surface the error so the empty state is debuggable.
        // eslint-disable-next-line no-console
        console.error(
          "[useResourceOwners] Failed to load owners for resources:",
          err,
        );
      } finally {
        if (ownersRead === ownersReadCountRef.current) {
          setIsLoadingOwners(false);
        }
      }
    };

    await fetchOwners();
  };

  const onResourcesFetched: (
    resources: Array<TResource>,
    read?: ResourcesFetchedRead,
  ) => void = (
    resources: Array<TResource>,
    read?: ResourcesFetchedRead,
  ): void => {
    if (!showOwnerFacet) {
      return;
    }
    if (!ownerUserModelType || !ownerTeamModelType || !resourceIdField) {
      return;
    }
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    /*
     * Some code paths hand us plain JSON (e.g. when BaseModel isn't fully
     * deserialized). Fall back through `id` → `_id` so we cover both
     * shapes — without this, the entire owners map ends up keyed by
     * undefined and every row shows "No owners".
     */
    const resourceIdOf: (r: TResource) => string | undefined = (
      r: TResource,
    ): string | undefined => {
      const fromGetter: string | undefined = r.id?.toString();
      if (fromGetter) {
        return fromGetter;
      }
      const raw: Record<string, unknown> = r as unknown as Record<
        string,
        unknown
      >;
      const rawId: unknown = raw["_id"];
      if (typeof rawId === "string") {
        return rawId;
      }
      if (rawId && typeof rawId === "object") {
        const envelope: { _type?: unknown; value?: unknown } = rawId as {
          _type?: unknown;
          value?: unknown;
        };
        if (
          envelope._type === "ObjectID" &&
          typeof envelope.value === "string"
        ) {
          return envelope.value;
        }
      }
      if (
        rawId &&
        typeof (rawId as { toString?: () => string }).toString === "function"
      ) {
        const s: string = (rawId as { toString: () => string }).toString();
        if (s && s !== "[object Object]") {
          return s;
        }
      }
      return undefined;
    };

    const ids: Array<string> = resources
      .map(resourceIdOf)
      .filter((id: string | undefined): id is string => {
        return Boolean(id);
      });

    if (ids.length === 0) {
      // A read of owners still out answers for rows no longer on show.
      ownersReadCountRef.current += 1;
      shownOwnersRef.current = null;
      shownRowsRef.current = null;
      shownOwnerRowIdsRef.current = new Set<string>();
      setIsLoadingOwners(false);
      setOwnersByResourceId({});
      return;
    }

    shownRowsRef.current = { projectId: projectId, ids: ids };

    // The owners on show are these rows', and recent (OWNERS_KEPT_FOR_IN_MS).
    const shownOwners: { key: string; readAt: number } | null =
      shownOwnersRef.current;

    if (
      read?.isBackground &&
      shownOwners &&
      shownOwners.key === getOwnersKey(projectId, ids) &&
      Date.now() - shownOwners.readAt < OWNERS_KEPT_FOR_IN_MS
    ) {
      return;
    }

    readOwnersOf(projectId, ids);
  };

  /*
   * An owner added or taken off by anyone shows within seconds (#12591).
   * The owner tables of incidents and alerts announce the rows created and
   * deleted in them, and the owners of the rows on show are read again for
   * such a change - at once, then at most once every few seconds however
   * many follow, and not while the tab is hidden (useLiveRefresh). An owner
   * taken off that is not among those on show reads nothing. One added
   * names only its own new row, not the record it owns, so it reads the
   * owners of the rows on show - unless a read of them that began after it
   * has already shown it. Tables whose owners announce nothing hear none.
   */
  const ownerModelTypes: Array<{ new (): OwnerJunctionModel }> =
    useMemo((): Array<{
      new (): OwnerJunctionModel;
    }> => {
      return showOwnerFacet &&
        ownerUserModelType &&
        ownerTeamModelType &&
        resourceIdField
        ? [ownerUserModelType, ownerTeamModelType]
        : [];
    }, [
      showOwnerFacet,
      ownerUserModelType,
      ownerTeamModelType,
      resourceIdField,
    ]);

  useLiveRefresh({
    modelTypes: ownerModelTypes,
    isEnabled: ownerModelTypes.length > 0,
    getTenantId: (): ObjectID | null => {
      return ProjectUtil.getCurrentProjectId();
    },
    isRelevant: (change: LiveRefreshChange): boolean => {
      if (!shownRowsRef.current) {
        return false;
      }

      const isRelevant: boolean =
        change.eventType === ModelEventType.Create ||
        shownOwnerRowIdsRef.current.has(change.modelId) ||
        // A read still out may answer with the owner taken off.
        ownersReadCountRef.current !== ownersShownReadRef.current;

      if (isRelevant && ownersChangedAfterReadRef.current === null) {
        ownersChangedAfterReadRef.current = ownersReadCountRef.current;
      }

      return isRelevant;
    },
    refresh: async (): Promise<void> => {
      const changedAfterRead: number | null = ownersChangedAfterReadRef.current;
      const shownRows: { projectId: ObjectID; ids: Array<string> } | null =
        shownRowsRef.current;

      ownersChangedAfterReadRef.current = null;

      // A read of these owners begun since the change shows it already.
      if (
        changedAfterRead === null ||
        !shownRows ||
        ownersShownReadRef.current > changedAfterRead
      ) {
        return;
      }

      await readOwnersOf(shownRows.projectId, shownRows.ids);
    },
  });

  const mergeFiltersIntoQuery: (
    base: Query<TResource> | undefined,
  ) => Query<TResource> = (
    base: Query<TResource> | undefined,
  ): Query<TResource> => {
    let merged: Query<TResource> = {
      ...((base || {}) as Query<TResource>),
    } as Query<TResource>;

    /*
     * Owner: one filter under "owners" that the server answers in this very
     * query, through the owner tables' indexes (OwnerFacetQuery, OwnedBy) -
     * people and teams as picked, a team never standing for its members.
     */
    if (showOwnerFacet) {
      merged = mergeOwnerFacetIntoQuery({
        query: merged,
        operator: ownerOperator,
        ownerKeys: selectedOwnerKeys,
      });
    }

    // Labels.
    if (labelOperator === "is_empty") {
      (merged as unknown as Record<string, unknown>)["labels"] = new IsNull();
    } else if (labelOperator === "is_not_empty") {
      (merged as unknown as Record<string, unknown>)["labels"] = new NotNull();
    } else if (selectedLabelIds.length > 0) {
      const labelObjectIds: Array<ObjectID> = selectedLabelIds.map(
        (id: string) => {
          return new ObjectID(id);
        },
      );
      (merged as unknown as Record<string, unknown>)["labels"] =
        labelOperator === "is_not"
          ? new IncludesNone(labelObjectIds)
          : new Includes(labelObjectIds);
    }

    // Extra facets.
    for (const facet of extraFacets) {
      const op: FilterOperator = facetOperators[facet.key] || "is";
      const selected: Array<string> = facetSelections[facet.key] || [];
      const field: string = facet.queryField || facet.key;

      /*
       * Which column this chip writes, and what — including how it combines
       * with a chip that already wrote the same column. See FacetColumnQuery;
       * it lives outside the hook so the two rules that fail invisibly (chips
       * clobbering each other, and "is empty" asking about the wrong thing)
       * can be pinned in tests.
       */
      const columnQuery: FacetColumnQuery | null = buildFacetColumnQuery({
        facet: facet,
        operator: op,
        values: selected,
        existingValue: (merged as unknown as Record<string, unknown>)[field],
      });

      if (!columnQuery) {
        continue;
      }

      (merged as unknown as Record<string, unknown>)[columnQuery.field] =
        columnQuery.value;
    }

    return merged;
  };

  const anyExtraFacetActive: boolean = extraFacets.some((f: ResourceFacet) => {
    return isFacetActive(f, facetSelections[f.key], facetOperators[f.key]);
  });

  const ownerOperatorActive: boolean =
    showOwnerFacet &&
    (ownerOperator === "is_empty" ||
      ownerOperator === "is_not_empty" ||
      selectedOwnerKeys.length > 0);
  const labelOperatorActive: boolean =
    labelOperator === "is_empty" ||
    labelOperator === "is_not_empty" ||
    selectedLabelIds.length > 0;

  const hasActiveFilters: boolean = Boolean(
    ownerOperatorActive || labelOperatorActive || anyExtraFacetActive,
  );

  // Facet key → the keys it cannot be active alongside.
  const facetConflicts: FacetConflictMap = useMemo((): FacetConflictMap => {
    return buildFacetConflictMap(extraFacets);
  }, [extraFacets]);

  const facetByKey: { [facetKey: string]: ResourceFacet } = useMemo((): {
    [facetKey: string]: ResourceFacet;
  } => {
    const map: { [facetKey: string]: ResourceFacet } = {};
    for (const facet of extraFacets) {
      map[facet.key] = facet;
    }
    return map;
  }, [extraFacets]);

  /*
   * Set by a change made by hand, until the change is in the address: a page
   * that remembers its list's filters keeps them then (RememberedFilters).
   * A link's selection, and one put right as it is read, are not.
   */
  const isChangedByHandRef: React.MutableRefObject<boolean> =
    React.useRef<boolean>(false);

  const changedByHand: () => void = useCallback((): void => {
    isChangedByHandRef.current = true;
  }, []);

  /*
   * Whether the chips still hold what the reader left another day (#16266),
   * not what a link or a saved view set. A record they name that is gone
   * since - deleted, or out of the reader's reach - is then taken out of its
   * chip once it is looked up: nobody asked for it today, and it would hide
   * what there is behind a filter nobody can pick any more. A link's and a
   * saved view's stay, drawn "No longer available", to keep or take out.
   */
  const isRememberedRef: React.MutableRefObject<boolean> =
    React.useRef<boolean>(RememberedFilters.isRestored(persistKey));

  const takeOutGonePicks: (
    gone: Array<string>,
    updatePicks: (update: (picks: Array<string>) => Array<string>) => void,
  ) => void = useCallback(
    (
      gone: Array<string>,
      updatePicks: (update: (picks: Array<string>) => Array<string>) => void,
    ): void => {
      if (!isRememberedRef.current || gone.length === 0) {
        return;
      }

      // What is left is what is remembered from now on.
      changedByHand();
      updatePicks((picks: Array<string>): Array<string> => {
        return picks.filter((pick: string): boolean => {
          return !gone.includes(pick);
        });
      });
    },
    [changedByHand],
  );

  /**
   * Set one facet's values and operator together, clearing anything it conflicts
   * with.
   *
   * The single write path for every facet change — the chips, the summary tiles,
   * and deep links all land here — so the conflict rule cannot be enforced in
   * one of them and forgotten in another.
   */
  const applyFacetChange: (
    facetKey: string,
    values: Array<string>,
    operator: FilterOperator,
  ) => void = useCallback(
    (
      facetKey: string,
      values: Array<string>,
      operator: FilterOperator,
    ): void => {
      changedByHand();

      const conflicting: Array<string> = facetConflicts[facetKey] || [];
      const facet: ResourceFacet = facetByKey[facetKey] || {
        key: facetKey,
        label: facetKey,
      };
      /*
       * Only an active chip displaces another. Clearing a chip, or leaving it
       * mid-range, must not wipe the one the user set before it.
       */
      const displaces: boolean =
        conflicting.length > 0 && isFacetActive(facet, values, operator);

      setFacetSelections((prev: { [k: string]: Array<string> }) => {
        const next: { [k: string]: Array<string> } = {
          ...prev,
          [facetKey]: values,
        };
        if (displaces) {
          for (const other of conflicting) {
            next[other] = [];
          }
        }
        return next;
      });
      setFacetOperators((prev: { [k: string]: FilterOperator }) => {
        const next: { [k: string]: FilterOperator } = {
          ...prev,
          [facetKey]: operator,
        };
        if (displaces) {
          for (const other of conflicting) {
            next[other] = "is";
          }
        }
        return next;
      });
    },
    [changedByHand, facetConflicts, facetByKey],
  );

  const setFacetSelection: (
    facetKey: string,
    values: Array<string>,
    operator?: FilterOperator,
  ) => void = useCallback(
    (
      facetKey: string,
      values: Array<string>,
      operator?: FilterOperator,
    ): void => {
      if (!facetKey) {
        return;
      }

      /*
       * Selection and operator are set together, and always both: a caller that
       * moved the values but left a stale "is empty" behind would produce a
       * query that ignores the values it just chose, with a chip that claims
       * otherwise.
       */
      const nextOperator: FilterOperator = resolveFacetOperator(operator);
      /*
       * Date facets keep their two instants inside a single value, so the
       * set-semantics of normalizeFacetValues (dedupe, drop blanks) would be
       * meaningless at best. The range's own encoding is what validates it.
       */
      const nextValues: Array<string> =
        facetByKey[facetKey]?.type === "dateRange"
          ? values.slice(0, 1)
          : normalizeFacetValues(values);

      applyFacetChange(facetKey, nextValues, nextOperator);

      /*
       * Resolver-based facets recompute from the effect keyed on the selections
       * above, so nothing to do for them here.
       */
    },
    [applyFacetChange, facetByKey],
  );

  const clearAllFacets: () => void = useCallback((): void => {
    changedByHand();
    setSelectedOwnerKeys([]);
    setSelectedLabelIds([]);
    setFacetSelections({});
    setOwnerOperator("is");
    setLabelOperator("is");
    setFacetOperators({});
  }, []);

  // The person signed in, as the Owner chip draws Me.
  const ownerChipViewer: OwnerChipViewer | null =
    useMemo((): OwnerChipViewer | null => {
      return getOwnerChipViewer();
    }, []);

  // Me and My teams, which a picked chip names and draws without a read.
  const ownerChipKnownOptions: Array<FilterChipDropdownOption> =
    useMemo((): Array<FilterChipDropdownOption> => {
      return getOwnerChipKnownOptions(ownerChipViewer);
    }, [ownerChipViewer]);

  /*
   * The teams of the person signed in, by name (fetchMyTeams, as "Your
   * teams" under an owners picker reads them): read once while the list is
   * open, the first time the Owner chip lists its options - never with the
   * list's own reads - for My teams, listed when they are in a team, with
   * the teams' names under it. Null when they cannot be read, which is tried
   * again the next time the chip asks.
   */
  const myTeamsReadRef: React.MutableRefObject<Promise<Array<MyTeam>> | null> =
    React.useRef<Promise<Array<MyTeam>> | null>(null);

  const readMyTeams: () => Promise<Array<MyTeam> | null> =
    useCallback(async (): Promise<Array<MyTeam> | null> => {
      if (!myTeamsReadRef.current) {
        myTeamsReadRef.current = fetchMyTeams();
      }

      try {
        return await myTeamsReadRef.current;
      } catch {
        myTeamsReadRef.current = null;
        return null;
      }
    }, []);

  /*
   * The Owner chip's people and teams, as the owners picker finds them
   * (PeoplePickerKinds): people among the project's team members by name or
   * email, listed once each and in name order, teams by name - up to 50 of
   * each - with what their avatars need. Above them Me and, for someone in
   * a team, My teams (#12702), the person reading and their teams, which
   * the server reads for whoever opens the list. A read of the people or
   * teams that fails reaches the chip, which says so and offers to try
   * again, rather than an empty list that read as though the project had
   * nobody in it.
   */
  const loadOwners: (
    searchTerm: string,
  ) => Promise<Array<FilterChipDropdownOption>> = useCallback(
    async (searchTerm: string): Promise<Array<FilterChipDropdownOption>> => {
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      if (!projectId) {
        return [];
      }

      const [found, myTeams]: [
        Array<Array<PeoplePickerOption>>,
        Array<MyTeam> | null,
      ] = await Promise.all([
        Promise.all(
          OWNER_PICKER_KINDS.map(
            (kind: PeoplePickerKind): Promise<Array<PeoplePickerOption>> => {
              return getPeoplePickerKindDefinition(kind).search({
                projectId: projectId,
                searchText: searchTerm,
                limit: PICKER_PAGE_SIZE,
              });
            },
          ),
        ),
        // Nobody signed in has no teams to read.
        ownerChipViewer ? readMyTeams() : Promise.resolve(null),
      ]);

      const quickPicks: Array<FilterChipDropdownOption> =
        getOwnerQuickPickOptions({
          searchText: searchTerm,
          viewer: ownerChipViewer,
          myTeamNames: myTeams
            ? myTeams.map((team: MyTeam): string => {
                return team.name;
              })
            : null,
          pickedKeys: selectedOwnerKeysRef.current,
          translator: getGlobalTranslator(),
        });

      return [
        ...quickPicks,
        ...found
          .flat()
          .map((option: PeoplePickerOption): FilterChipDropdownOption => {
            return getOwnerChipOption(toOwnerChipCandidate(option));
          }),
      ];
    },
    [ownerChipViewer, readMyTeams],
  );

  /*
   * The people and teams a link or a saved view picked, by their keys, for
   * the chip to name them. Keys that name nobody are left out
   * (getPickedOwners), and the chip shows what it cannot name as it was. Me
   * and My teams need no read: the chip knows them (ownerChipKnownOptions).
   */
  const resolveOwners: (
    keys: Array<string>,
  ) => Promise<Array<FilterChipDropdownOption>> = useCallback(
    async (keys: Array<string>): Promise<Array<FilterChipDropdownOption>> => {
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      if (!projectId || keys.length === 0) {
        return [];
      }

      const picked: PickedOwners = getPickedOwners(keys);
      const known: Array<FilterChipDropdownOption> =
        ownerChipKnownOptions.filter(
          (option: FilterChipDropdownOption): boolean => {
            return keys.includes(option.value);
          },
        );

      if (picked.userIds.length === 0 && picked.teamIds.length === 0) {
        return known;
      }

      const found: Array<Array<PeoplePickerOption>> = await Promise.all(
        OWNER_PICKER_KINDS.map(
          (kind: PeoplePickerKind): Promise<Array<PeoplePickerOption>> => {
            const ids: Array<string> =
              kind === PeoplePickerKind.Team ? picked.teamIds : picked.userIds;

            if (ids.length === 0) {
              return Promise.resolve([]);
            }

            return getPeoplePickerKindDefinition(kind).getByIds({
              projectId: projectId,
              ids: ids,
            });
          },
        ),
      );

      const read: OwnerPicksRead = {
        picked: picked,
        found: found.flat().map(toOwnerChipCandidate),
      };

      takeOutGonePicks(
        getOwnerPicksNotFound(read).map(getOwnerKey),
        setSelectedOwnerKeys,
      );

      // Picks no longer in the project are named as the owners picker names them.
      return [
        ...known,
        ...getResolvedOwnerChipOptions({
          ...read,
          unknownNames: {
            user:
              translateText(
                getPeoplePickerKindDefinition(PeoplePickerKind.User)
                  .unknownName,
              ) || "",
            team:
              translateText(
                getPeoplePickerKindDefinition(PeoplePickerKind.Team)
                  .unknownName,
              ) || "",
          },
        }),
      ];
    },
    [ownerChipKnownOptions, takeOutGonePicks],
  );

  /**
   * Server-side search for the Labels chip.
   */
  const loadLabelsForChip: (
    searchTerm: string,
  ) => Promise<Array<FilterChipDropdownOption>> = useCallback(
    async (searchTerm: string): Promise<Array<FilterChipDropdownOption>> => {
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      if (!projectId) {
        return [];
      }

      const trimmed: string = searchTerm.trim();
      const query: Query<Label> = { projectId: projectId } as Query<Label>;
      if (trimmed) {
        (query as unknown as Record<string, unknown>)["name"] = new Search(
          trimmed,
        );
      }

      // A read that fails reaches the chip, which offers to try again.
      const result: ListResult<Label> = await ModelAPI.getList<Label>({
        modelType: Label,
        query: query,
        limit: PICKER_PAGE_SIZE,
        skip: 0,
        select: {
          _id: true,
          name: true,
          color: true,
          ...ARCHIVED_FACET_SELECT,
          ...getSharedNameSelect(Label),
        },
        sort: { name: SortOrder.Ascending },
      });
      /*
       * Archived labels too - records keep them, and stay findable by
       * them - listed last, under Archived.
       */
      return getArchivableValueFacetOptions({
        values: result.data,
        toOption: (l: Label): FilterChipDropdownOption => {
          return {
            value: l._id as string,
            label: l.name?.toString() || "",
            color: l.color?.toString() || "#9ca3af",
            // Labels that share a name are told apart (#10064).
            sharedName: getSharedNameFacts(l),
          };
        },
      });
    },
    [],
  );

  /**
   * Resolve saved label IDs to options.
   */
  const resolveLabelsForChip: (
    ids: Array<string>,
  ) => Promise<Array<FilterChipDropdownOption>> = useCallback(
    async (ids: Array<string>): Promise<Array<FilterChipDropdownOption>> => {
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      if (!projectId || ids.length === 0) {
        return [];
      }

      // A read that fails reaches the chip, which keeps what it holds.
      const result: ListResult<Label> = await ModelAPI.getList<Label>({
        modelType: Label,
        query: {
          projectId: projectId,
          _id: new Includes(ids),
        } as Query<Label>,
        limit: ids.length,
        skip: 0,
        select: {
          _id: true,
          name: true,
          color: true,
          ...getSharedNameSelect(Label),
        },
        sort: {},
      });
      const options: Array<FilterChipDropdownOption> = markPicksNotFound(
        ids,
        result.data.map((l: Label): FilterChipDropdownOption => {
          return {
            value: l._id as string,
            label: l.name?.toString() || "",
            color: l.color?.toString() || "#9ca3af",
            sharedName: getSharedNameFacts(l),
          };
        }),
      );

      takeOutGonePicks(getPicksNotFound(options), setSelectedLabelIds);

      return options;
    },
    [takeOutGonePicks],
  );

  const filterBar: ReactElement = useMemo((): ReactElement => {
    const isOwnerActive: boolean =
      showOwnerFacet &&
      (ownerOperator === "is_empty" ||
        ownerOperator === "is_not_empty" ||
        selectedOwnerKeys.length > 0);
    const isLabelActive: boolean =
      labelOperator === "is_empty" ||
      labelOperator === "is_not_empty" ||
      selectedLabelIds.length > 0;
    const activeCount: number =
      (isOwnerActive ? 1 : 0) +
      (isLabelActive ? 1 : 0) +
      extraFacets.filter((f: ResourceFacet) => {
        return isFacetActive(f, facetSelections[f.key], facetOperators[f.key]);
      }).length;

    // The row every list's chips sit in (FacetFilterBar).
    return (
      <FacetFilterBar
        activeCount={activeCount}
        onClearAll={hasActiveFilters ? clearAllFacets : undefined}
      >
        {showOwnerFacet && (
          <FilterChipDropdown
            label="Owner"
            emptyIcon={IconProp.User}
            loadOptions={loadOwners}
            resolveOptions={resolveOwners}
            knownOptions={ownerChipKnownOptions}
            isMultiSelect={true}
            value={selectedOwnerKeys}
            searchPlaceholder="Search people and teams..."
            popoverWidthClassName="w-72"
            operator={ownerOperator}
            onOperatorChange={(op: FilterOperator) => {
              changedByHand();
              setOwnerOperator(op);
            }}
            supportedOperators={["is", "is_not", "is_empty", "is_not_empty"]}
            onChange={(value: string | Array<string> | null) => {
              changedByHand();

              if (value === null) {
                setSelectedOwnerKeys([]);
                return;
              }
              if (Array.isArray(value)) {
                setSelectedOwnerKeys(value);
                return;
              }
              setSelectedOwnerKeys([value]);
            }}
          />
        )}
        {showLabelsFacet && (
          <FilterChipDropdown
            label="Labels"
            emptyIcon={IconProp.Tag}
            loadOptions={loadLabelsForChip}
            resolveOptions={resolveLabelsForChip}
            isMultiSelect={true}
            value={selectedLabelIds}
            searchPlaceholder="Search labels..."
            operator={labelOperator}
            onOperatorChange={(op: FilterOperator) => {
              changedByHand();
              setLabelOperator(op);
            }}
            supportedOperators={["is", "is_not", "is_empty", "is_not_empty"]}
            onChange={(value: string | Array<string> | null) => {
              changedByHand();

              if (value === null) {
                setSelectedLabelIds([]);
                return;
              }
              if (Array.isArray(value)) {
                setSelectedLabelIds(value);
                return;
              }
              setSelectedLabelIds([value]);
            }}
          />
        )}
        {extraFacets.map((facet: ResourceFacet) => {
          const selected: Array<string> = facetSelections[facet.key] || [];

          if (isFacetActive(facet, selected, facetOperators[facet.key])) {
            facetsSetOnceRef.current.add(facet.key);
          }

          if (
            facet.isShownOnlyWhenSet &&
            !facetsSetOnceRef.current.has(facet.key)
          ) {
            return null;
          }

          if (facet.type === "dateRange") {
            return (
              <FilterChipDateRange
                key={facet.key}
                label={facet.label}
                emptyIcon={facet.icon}
                values={selected}
                operator={facetOperators[facet.key] || "is"}
                supportedOperators={facet.supportedOperators}
                onChange={(
                  nextValues: Array<string>,
                  nextOperator: FilterOperator,
                ) => {
                  applyFacetChange(facet.key, nextValues, nextOperator);
                }}
              />
            );
          }

          if (isTypedValueFacetKind(facet.type)) {
            return (
              <FilterChipValueInput
                key={facet.key}
                label={facet.label}
                emptyIcon={facet.icon}
                values={selected}
                valueType={facet.type === "number" ? "number" : "text"}
                operator={facetOperators[facet.key] || "is"}
                supportedOperators={facet.supportedOperators}
                placeholder={facet.searchPlaceholder}
                isPlaceholderTranslated={facet.isSearchPlaceholderTranslated}
                onChange={(
                  nextValues: Array<string>,
                  nextOperator: FilterOperator,
                ) => {
                  applyFacetChange(facet.key, nextValues, nextOperator);
                }}
              />
            );
          }

          const opts: Array<FilterChipDropdownOption> =
            facet.options || facetDynamicOptions[facet.key] || [];
          const value: string | Array<string> | null = facet.isMultiSelect
            ? selected
            : selected[0] || null;
          const loadOptions:
            | ((searchTerm: string) => Promise<Array<FilterChipDropdownOption>>)
            | undefined = facet.loadOptions
            ? (searchTerm: string) => {
                const projectId: ObjectID | null =
                  ProjectUtil.getCurrentProjectId();
                if (!projectId) {
                  return Promise.resolve([]);
                }
                return facet.loadOptions!(projectId, searchTerm);
              }
            : undefined;
          const resolveOptions:
            | ((
                values: Array<string>,
              ) => Promise<Array<FilterChipDropdownOption>>)
            | undefined = facet.resolveOptions
            ? async (
                values: Array<string>,
              ): Promise<Array<FilterChipDropdownOption>> => {
                const projectId: ObjectID | null =
                  ProjectUtil.getCurrentProjectId();
                if (!projectId) {
                  return [];
                }

                const options: Array<FilterChipDropdownOption> =
                  markPicksNotFound(
                    values,
                    await facet.resolveOptions!(projectId, values),
                  );

                takeOutGonePicks(
                  getPicksNotFound(options),
                  (update: (picks: Array<string>) => Array<string>): void => {
                    setFacetSelections(
                      (all: { [facetKey: string]: Array<string> }) => {
                        return {
                          ...all,
                          [facet.key]: update(all[facet.key] || []),
                        };
                      },
                    );
                  },
                );

                return options;
              }
            : undefined;
          return (
            <FilterChipDropdown
              key={facet.key}
              label={facet.label}
              emptyIcon={facet.icon}
              options={loadOptions ? undefined : opts}
              loadOptions={loadOptions}
              resolveOptions={resolveOptions}
              isMultiSelect={facet.isMultiSelect}
              value={value}
              searchPlaceholder={facet.searchPlaceholder}
              isSearchPlaceholderTranslated={
                facet.isSearchPlaceholderTranslated
              }
              operator={facetOperators[facet.key] || "is"}
              onClear={() => {
                // One update prevents a stale operator callback restoring cleared values.
                applyFacetChange(facet.key, [], "is");
              }}
              onOperatorChange={(op: FilterOperator) => {
                applyFacetChange(facet.key, selected, op);
              }}
              supportedOperators={
                facet.supportedOperators || OPTION_FACET_OPERATORS
              }
              onChange={(next: string | Array<string> | null) => {
                const nextValues: Array<string> =
                  next === null ? [] : Array.isArray(next) ? next : [next];

                applyFacetChange(
                  facet.key,
                  nextValues,
                  facetOperators[facet.key] || "is",
                );
              }}
            />
          );
        })}
      </FacetFilterBar>
    );
  }, [
    loadOwners,
    resolveOwners,
    ownerChipKnownOptions,
    loadLabelsForChip,
    resolveLabelsForChip,
    selectedOwnerKeys,
    selectedLabelIds,
    showOwnerFacet,
    showLabelsFacet,
    hasActiveFilters,
    extraFacets,
    facetSelections,
    facetDynamicOptions,
    ownerOperator,
    labelOperator,
    facetOperators,
    clearAllFacets,
    applyFacetChange,
    translator.language,
  ]);

  const facetSaveState: JSONObject = useMemo((): JSONObject => {
    return {
      selectedOwnerKeys: selectedOwnerKeys,
      selectedLabelIds: selectedLabelIds,
      facetSelections: facetSelections as unknown as JSONObject,
      ownerOperator: ownerOperator,
      labelOperator: labelOperator,
      facetOperators: facetOperators as unknown as JSONObject,
    };
  }, [
    selectedOwnerKeys,
    selectedLabelIds,
    facetSelections,
    ownerOperator,
    labelOperator,
    facetOperators,
  ]);

  const restoreFacetState: (state: JSONObject | null) => void = (
    state: JSONObject | null,
  ): void => {
    changedByHand();
    isRememberedRef.current = false;

    // Same clamp as the URL restore — a saved view is just as old and as editable.
    const parsed: FacetSelectionState = sanitizeFacetSelectionState(
      parseFacetSelectionState(state),
      extraFacets,
    );

    setSelectedOwnerKeys(parsed.selectedOwnerKeys);
    setSelectedLabelIds(parsed.selectedLabelIds);
    setFacetSelections(parsed.facetSelections);
    setOwnerOperator(parsed.ownerOperator);
    setLabelOperator(parsed.labelOperator);
    setFacetOperators(parsed.facetOperators);
  };

  /*
   * Mirror active facet selections into the URL whenever they change, so the
   * chips survive a Back-navigation and the link can be shared.
   *
   * The restore side happens in the `useState` initializers above — reading
   * the URL synchronously on the first render means the merged query is
   * already correct when the table fires its first fetch. Restoring in an
   * effect instead (what this used to do) fetched the unfiltered list first
   * and then threw it away.
   */
  useEffect(() => {
    /*
     * While the facet list is still being assembled from an async source
     * (custom field definitions), a restored selection whose chip has not
     * arrived yet is indistinguishable from one the user cleared — and
     * `hasActiveFilters` reads it as cleared. Writing then would delete the
     * very param the link was opened with, before the chips that justify it
     * exist. So the URL is left exactly as found until the list settles.
     */
    if (areFacetsLoading) {
      return;
    }

    TableFilterUrlState.write(
      persistKey,
      "facets",
      hasActiveFilters ? facetSaveState : null,
    );

    if (isChangedByHandRef.current) {
      isChangedByHandRef.current = false;
      RememberedFilters.remember(persistKey);
    }
  }, [persistKey, hasActiveFilters, facetSaveState, areFacetsLoading]);

  /*
   * Reconcile once the facet list settles.
   *
   * Two things can only be decided here. A late-arriving facet's restored
   * selection has never been clamped against the chip that now owns it, and a
   * selection whose facet never arrives at all — a custom field that was
   * renamed or deleted since the link was made — would otherwise filter the
   * list forever with no chip on screen to explain or clear it.
   *
   * Scoped to `reconcilableFacetKeyPrefixes` so a page carrying keys this hook
   * does not know about (a summary tile's own bookkeeping, say) is untouched.
   */
  const hasReconciledFacets: React.MutableRefObject<boolean> =
    React.useRef<boolean>(false);

  useEffect(() => {
    if (areFacetsLoading) {
      /*
       * A reload — the project changed under the page — deserves the same
       * reconciliation the first load got, so the flag is armed again rather
       * than left set from last time.
       */
      hasReconciledFacets.current = false;
      return;
    }

    if (hasReconciledFacets.current) {
      return;
    }

    hasReconciledFacets.current = true;

    const declaredKeys: Set<string> = new Set<string>(
      extraFacets.map((facet: ResourceFacet) => {
        return facet.key;
      }),
    );

    const isOrphaned: (key: string) => boolean = (key: string): boolean => {
      if (declaredKeys.has(key)) {
        return false;
      }

      return reconcilableFacetKeyPrefixes.some((prefix: string) => {
        return key.startsWith(prefix);
      });
    };

    const clamped: FacetSelectionState = sanitizeFacetSelectionState(
      {
        selectedOwnerKeys: selectedOwnerKeys,
        selectedLabelIds: selectedLabelIds,
        facetSelections: facetSelections,
        ownerOperator: ownerOperator,
        labelOperator: labelOperator,
        facetOperators: facetOperators,
      },
      extraFacets,
    );

    const nextSelections: { [facetKey: string]: Array<string> } = {};
    const nextOperators: { [facetKey: string]: FilterOperator } = {};

    for (const key of Object.keys(clamped.facetSelections)) {
      if (!isOrphaned(key)) {
        nextSelections[key] = clamped.facetSelections[key]!;
      }
    }

    for (const key of Object.keys(clamped.facetOperators)) {
      if (!isOrphaned(key)) {
        nextOperators[key] = clamped.facetOperators[key]!;
      }
    }

    /*
     * Both setters run through the same equality check so a settled list with
     * nothing to fix does not schedule a re-render — and, through
     * `facetSaveState`, a redundant URL write.
     */
    if (
      JSON.stringify(nextSelections) !== JSON.stringify(facetSelections) ||
      JSON.stringify(nextOperators) !== JSON.stringify(facetOperators)
    ) {
      setFacetSelections(nextSelections);
      setFacetOperators(nextOperators);
    }
  }, [areFacetsLoading, extraFacets]);

  const getOwnersForResource: (
    resource: TResource,
  ) => Array<ResourceOwnerEntry> | undefined = (
    resource: TResource,
  ): Array<ResourceOwnerEntry> | undefined => {
    if (!resource) {
      return undefined;
    }
    const fromGetter: string | undefined = resource.id?.toString();
    if (fromGetter && ownersByResourceId[fromGetter]) {
      return ownersByResourceId[fromGetter];
    }
    const raw: Record<string, unknown> = resource as unknown as Record<
      string,
      unknown
    >;
    const rawId: unknown = raw["_id"];
    let fallbackKey: string | undefined;
    if (typeof rawId === "string") {
      fallbackKey = rawId;
    } else if (rawId && typeof rawId === "object") {
      // Handle the API's `{_type:"ObjectID", value:"..."}` envelope.
      const envelope: { _type?: unknown; value?: unknown } = rawId as {
        _type?: unknown;
        value?: unknown;
      };
      if (envelope._type === "ObjectID" && typeof envelope.value === "string") {
        fallbackKey = envelope.value;
      } else if (
        typeof (rawId as { toString?: () => string }).toString === "function"
      ) {
        const s: string = (rawId as { toString: () => string }).toString();
        if (s && s !== "[object Object]") {
          fallbackKey = s;
        }
      }
    }
    if (fallbackKey && ownersByResourceId[fallbackKey]) {
      return ownersByResourceId[fallbackKey];
    }
    return fromGetter ? ownersByResourceId[fromGetter] : undefined;
  };

  const emptyState: EmptyStateOptions = useMemo((): EmptyStateOptions => {
    return {
      isFiltered: hasActiveFilters,
      onClearFilters: clearAllFacets,
      /*
       * No chips over a list with nothing in it - an empty archive, a
       * project's own probes before it has one: there is nothing to filter,
       * and the empty state's way forward is the one thing to see. They
       * come back with the first record, and stay while a chip, search or
       * filter is in force (BaseModelTable).
       */
      hideTopContentWhileEmpty: true,
    };
  }, [hasActiveFilters, clearAllFacets]);

  return {
    ownersByResourceId,
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    mergeFiltersIntoQuery,
    hasActiveFilters,
    facetSelections,
    facetOperators,
    setFacetSelection,
    clearAllFacets,
    emptyState,
    facetSaveState,
    restoreFacetState,
  };
};

export default useResourceOwners;
