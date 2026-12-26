import { buildProductAccessLabelRefs } from "./ProductAccessLabelSerializer";
import {
  AppliedUnifiedChange,
  applyUnifiedChange,
  BulkUnifiedPlanResult,
  getUnifiedApplicableScopes,
  getUnifiedEntriesShownFirst,
  getUnifiedProductAccessEntries,
  getUnifiedProductLevelOfPermission,
  getUnifiedProductNotes,
  getUnifiedProductsChangedBetween,
  groupUnifiedEntriesAsTheMenuDoes,
  isUnifiedNoChange,
  ManagedAccessRow,
  OPERATIONAL_PRODUCT_KEYS,
  planBulkUnifiedProductAccessChanges,
  planUnifiedProductAccessChange,
  ProductAccessLabelRef,
  ProductAccessRow,
  StarterTeamPreset,
  UnifiedProductAccessChange,
  UnifiedProductAccessEntry,
  UnifiedProductAccessSelection,
  UnifiedProductGroup,
  UnifiedProductKey,
  UnifiedProductRow,
} from "./UnifiedProductAccess";
import {
  LEVEL_NOT_YOURS_TO_GIVE,
  LEVEL_TITLES,
  NO_ACCESS_TEXT,
  PRODUCT_ACCESS_TITLE,
  SHOW_ALL_PRODUCTS,
  SHOW_FEWER_PRODUCTS,
} from "../Team/TeamProductAccessWords";
import useDashboardNavigationItems, {
  DashboardNavigationItems,
} from "../../Utils/NavigationItems";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import Label from "Common/Models/DatabaseModels/Label";
import Color from "Common/Types/Color";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import Exception from "Common/Types/Exception/Exception";
import IconProp from "Common/Types/Icon/IconProp";
import Permission from "Common/Types/Permission";
import { ProductLevel } from "Common/Types/Product/ProductLevels";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Icon from "Common/UI/Components/Icon/Icon";
import Input from "Common/UI/Components/Input/Input";
import { MoreMenuItem } from "Common/UI/Components/Navbar/NavBar";
import SaveStatus from "Common/UI/Components/SaveStatus/SaveStatus";
import useSaveOnChange, {
  SaveOnChange,
} from "Common/UI/Components/SaveStatus/useSaveOnChange";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import API from "Common/UI/Utils/API/API";
import GrantablePermission from "Common/UI/Utils/GrantablePermission";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * UNIFIED PRODUCT ACCESS MATRIX (#11685).
 *
 * Shared by Teams, API Keys, and Custom Roles: configures every product and
 * legacy area (all 39 rows, 114 built-in product/area roles) in one consistent
 * matrix with honest per-level descriptions, inline GrantablePermission
 * enforcement, optional per-row Scope (All / Owned / Labels) with lazy-loaded
 * label picker, search filtering, and optional 1-click starter team presets.
 */

export const SCOPE_SHORT_TITLES: Readonly<Record<PermissionScope, string>> = {
  [PermissionScope.All]: "All resources",
  [PermissionScope.Owned]: "Owned resources",
  [PermissionScope.Labels]: "Specific labels",
};

export const BULK_CLEAR_LEVEL_VALUE: string = "__clear__";

export interface ProductAccessMatrixProps {
  title?: string | undefined;
  description: string;
  testIdPrefix: string;
  loadRows: () => Promise<Array<ProductAccessRow>>;
  createRow: (data: {
    permission: Permission;
    scope: PermissionScope;
    labelIds: Array<string>;
    labels?: Array<ProductAccessLabelRef> | undefined;
  }) => Promise<ProductAccessRow>;
  updateRow: (data: {
    id: string;
    permission: Permission;
    scope: PermissionScope;
    labelIds: Array<string>;
    labels?: Array<ProductAccessLabelRef> | undefined;
  }) => Promise<ProductAccessRow>;
  deleteRow: (id: string) => Promise<void>;
  supportsOwnedScope: boolean;
  isLocked: boolean;
  lockReason?: string | undefined;
  refreshToggle?: string | undefined;
  onLevelChange?: (() => void) | undefined;
  presets?: ReadonlyArray<StarterTeamPreset> | undefined;
}

export const getUnifiedProductLevelOptions: (data: {
  entry: UnifiedProductAccessEntry;
  mayGive: (permission: Permission) => boolean;
}) => Array<DropdownOption> = (data: {
  entry: UnifiedProductAccessEntry;
  mayGive: (permission: Permission) => boolean;
}): Array<DropdownOption> => {
  return data.entry.levels.map((level: ProductLevel): DropdownOption => {
    const permission: Permission = data.entry.product.permissions[level]!;
    const isOffered: boolean =
      data.entry.level === level || data.mayGive(permission);
    const honestDescription: string =
      data.entry.product.levelDescriptions[level] || "";

    return {
      value: level,
      label: LEVEL_TITLES[level],
      description: isOffered ? honestDescription : LEVEL_NOT_YOURS_TO_GIVE,
      isDisabled: !isOffered,
    };
  });
};

interface MatrixRowProps {
  entry: UnifiedProductAccessEntry;
  testIdPrefix: string;
  menuItem: MoreMenuItem | undefined;
  supportsOwnedScope: boolean;
  isLocked: boolean;
  isBulkMode: boolean;
  isSelected: boolean;
  onToggleSelected: (productKey: UnifiedProductKey) => void;
  projectLabels: Array<ProductAccessLabelRef>;
  onNeedLabels: () => void;
  createRow: (data: {
    permission: Permission;
    scope: PermissionScope;
    labelIds: Array<string>;
    labels?: Array<ProductAccessLabelRef> | undefined;
  }) => Promise<ProductAccessRow>;
  updateRow: (data: {
    id: string;
    permission: Permission;
    scope: PermissionScope;
    labelIds: Array<string>;
    labels?: Array<ProductAccessLabelRef> | undefined;
  }) => Promise<ProductAccessRow>;
  deleteRow: (id: string) => Promise<void>;
  onApplied: (applied: AppliedUnifiedChange) => void;
  onSaved: () => void;
}

const MatrixRow: FunctionComponent<MatrixRowProps> = (
  props: MatrixRowProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const uniqueId: string = useId();
  const nameId: string = `${props.testIdPrefix}-name-${uniqueId}`;
  const notesId: string = `${props.testIdPrefix}-notes-${uniqueId}`;
  const rowTestId: string = `${props.testIdPrefix}-${props.entry.product.key}`;

  const rowsRef: MutableRefObject<Array<ManagedAccessRow>> = useRef<
    Array<ManagedAccessRow>
  >(props.entry.replacedRows);

  const initialSelection: UnifiedProductAccessSelection = {
    level: props.entry.level,
    scope: props.entry.scope,
    labelIds: props.entry.labelIds,
  };

  /*
   * Draft scope/labels when the user picks "Specific labels" before picking
   * any label yet (saving an empty label list would silently widen to All).
   */
  const [draftScope, setDraftScope] = useState<PermissionScope | null>(null);
  const [draftLabelIds, setDraftLabelIds] = useState<Array<string> | null>(
    null,
  );

  // Combine lazily loaded project labels with any labels already attached to this row.
  const allKnownLabels: Array<ProductAccessLabelRef> =
    useMemo((): Array<ProductAccessLabelRef> => {
      const byId: Map<string, ProductAccessLabelRef> = new Map();

      for (const label of props.entry.labels) {
        if (label.id) {
          byId.set(label.id, label);
        }
      }

      for (const label of props.projectLabels) {
        if (label.id) {
          byId.set(label.id, label);
        }
      }

      return Array.from(byId.values());
    }, [props.entry.labels, props.projectLabels]);

  const allKnownLabelsRef: MutableRefObject<Array<ProductAccessLabelRef>> =
    useRef<Array<ProductAccessLabelRef>>(allKnownLabels);
  allKnownLabelsRef.current = allKnownLabels;

  const setting: SaveOnChange<UnifiedProductAccessSelection> =
    useSaveOnChange<UnifiedProductAccessSelection>({
      initialValue: initialSelection,
      isSame: (
        first: UnifiedProductAccessSelection,
        second: UnifiedProductAccessSelection,
      ): boolean => {
        return (
          first.level === second.level &&
          first.scope === second.scope &&
          [...first.labelIds].sort().join(",") ===
            [...second.labelIds].sort().join(",")
        );
      },
      save: async (target: UnifiedProductAccessSelection): Promise<void> => {
        const change: UnifiedProductAccessChange =
          planUnifiedProductAccessChange(
            { ...props.entry, replacedRows: rowsRef.current },
            target,
          );

        if (isUnifiedNoChange(change)) {
          return;
        }

        // Create the new row before deleting old rows so partial failures never reduce access.
        if (change.create) {
          const createLabels: Array<ProductAccessLabelRef> =
            change.create.scope === PermissionScope.Labels
              ? buildProductAccessLabelRefs(
                  change.create.labelIds,
                  allKnownLabelsRef.current,
                )
              : [];
          const created: ProductAccessRow = await props.createRow({
            ...change.create,
            labels: createLabels,
          });

          rowsRef.current = [
            ...rowsRef.current,
            {
              id: created.id,
              permission: change.create.permission,
              scope: change.create.scope,
              labelIds: change.create.labelIds,
            },
          ];
          props.onApplied({ created: created, deletedIds: [] });
        }

        if (change.update) {
          const updateLabels: Array<ProductAccessLabelRef> =
            change.update.scope === PermissionScope.Labels
              ? buildProductAccessLabelRefs(
                  change.update.labelIds,
                  allKnownLabelsRef.current,
                )
              : [];
          const updated: ProductAccessRow = await props.updateRow({
            ...change.update,
            labels: updateLabels,
          });

          rowsRef.current = rowsRef.current.map(
            (row: ManagedAccessRow): ManagedAccessRow => {
              if (row.id === change.update!.id) {
                return {
                  id: row.id,
                  permission: change.update!.permission,
                  scope: change.update!.scope,
                  labelIds: change.update!.labelIds,
                };
              }

              return row;
            },
          );
          props.onApplied({
            created: null,
            updated: updated,
            deletedIds: [],
          });
        }

        for (const id of change.delete) {
          await props.deleteRow(id);

          rowsRef.current = rowsRef.current.filter(
            (row: ManagedAccessRow): boolean => {
              return row.id !== id;
            },
          );
          props.onApplied({ created: null, deletedIds: [id] });
        }
      },
      onSaved: () => {
        props.onSaved();
      },
    });

  const levelOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return getUnifiedProductLevelOptions({
        entry: props.entry,
        mayGive: (permission: Permission): boolean => {
          return GrantablePermission.canCurrentUserGrant(permission);
        },
      });
    }, [props.entry, setting.revision]);

  const committedSelection: UnifiedProductAccessSelection = setting.error
    ? {
        level: props.entry.level,
        scope: props.entry.scope,
        labelIds: props.entry.labelIds,
      }
    : setting.value;

  const shownLevel: ProductLevel | null = committedSelection.level;
  const shownScope: PermissionScope =
    draftScope !== null ? draftScope : committedSelection.scope;
  const shownLabelIds: Array<string> =
    draftLabelIds !== null ? draftLabelIds : committedSelection.labelIds;

  const activePermission: Permission | null = shownLevel
    ? props.entry.product.permissions[shownLevel] || null
    : null;

  const applicableScopes: Array<PermissionScope> =
    useMemo((): Array<PermissionScope> => {
      if (!activePermission) {
        return [PermissionScope.All];
      }

      return getUnifiedApplicableScopes({
        permission: activePermission,
        supportsOwnedScope: props.supportsOwnedScope,
      });
    }, [activePermission, props.supportsOwnedScope]);

  const canChooseScope: boolean =
    Boolean(shownLevel) && applicableScopes.length > 1;

  const scopeOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return applicableScopes.map((scope: PermissionScope): DropdownOption => {
        return {
          value: scope,
          label: SCOPE_SHORT_TITLES[scope],
        };
      });
    }, [applicableScopes]);

  const labelDropdownOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return allKnownLabels.map(
        (label: ProductAccessLabelRef): DropdownOption => {
          return {
            value: label.id,
            label: label.name || label.id,
            isUserContent: true,
            ...(label.color ? { color: new Color(label.color) } : {}),
          };
        },
      );
    }, [allKnownLabels]);

  const selectedLevelOption: DropdownOption | undefined = levelOptions.find(
    (option: DropdownOption): boolean => {
      return option.value === shownLevel;
    },
  );

  const selectedScopeOption: DropdownOption | undefined = scopeOptions.find(
    (option: DropdownOption): boolean => {
      return option.value === shownScope;
    },
  );

  const selectedLabelOptions: Array<DropdownOption> = shownLabelIds.map(
    (id: string): DropdownOption => {
      const existing: DropdownOption | undefined = labelDropdownOptions.find(
        (option: DropdownOption): boolean => {
          return option.value === id;
        },
      );

      if (existing) {
        return existing;
      }

      return {
        value: id,
        label: id,
        isUserContent: true,
      };
    },
  );

  const notes: Array<string> = getUnifiedProductNotes(props.entry);
  const title: string = props.menuItem
    ? props.menuItem.isTitleTranslated
      ? props.menuItem.title
      : translator.translateText(props.menuItem.title) || props.menuItem.title
    : translator.translateText(props.entry.product.title) ||
      props.entry.product.title;

  const levelText: string = shownLevel
    ? LEVEL_TITLES[shownLevel]
    : NO_ACCESS_TEXT;

  const needsLabelSelection: boolean =
    Boolean(shownLevel) &&
    shownScope === PermissionScope.Labels &&
    shownLabelIds.length === 0;

  const lockedScopeSummary: string = useMemo((): string => {
    if (!shownLevel || shownScope === PermissionScope.All) {
      return "";
    }

    if (shownScope === PermissionScope.Owned) {
      return (
        translator.translateText(SCOPE_SHORT_TITLES[PermissionScope.Owned]) ||
        SCOPE_SHORT_TITLES[PermissionScope.Owned]
      );
    }

    const labelNames: Array<string> = selectedLabelOptions.map(
      (option: DropdownOption): string => {
        return option.label;
      },
    );

    const labelsScopeTitle: string =
      translator.translateText(SCOPE_SHORT_TITLES[PermissionScope.Labels]) ||
      SCOPE_SHORT_TITLES[PermissionScope.Labels];

    if (labelNames.length > 0) {
      return translator.translateTemplate("{{label}}: {{value}}", {
        label: labelsScopeTitle,
        value: labelNames.join(", "),
      });
    }

    return labelsScopeTitle;
  }, [shownLevel, shownScope, selectedLabelOptions, translator]);

  return (
    <li
      className="flex min-w-0 flex-col gap-2 px-3 py-2.5 sm:flex-row sm:items-start sm:gap-4"
      data-testid={rowTestId}
    >
      <div className="flex min-w-0 flex-1 items-start gap-3">
        {props.isBulkMode && !props.isLocked ? (
          <div className="flex h-8 flex-none items-center">
            <input
              type="checkbox"
              checked={props.isSelected}
              onChange={() => {
                props.onToggleSelected(props.entry.product.key);
              }}
              aria-label={translator.translateTemplate("Select {{name}}", {
                name: title,
              })}
              data-testid={`${rowTestId}-select`}
              className="h-4 w-4 rounded border-gray-300 text-indigo-600 focus:ring-indigo-500"
            />
          </div>
        ) : (
          <></>
        )}
        <div className="flex h-8 w-8 flex-none items-center justify-center rounded-md bg-gray-100">
          <Icon
            icon={props.menuItem?.icon || props.entry.product.icon}
            className="h-4 w-4 text-gray-600"
          />
        </div>
        <div className="min-w-0 pt-1">
          <div
            id={nameId}
            className="break-words text-sm font-medium text-gray-900"
          >
            {title}
          </div>
          {props.entry.product.subtitle ? (
            <p className="text-xs text-gray-500">
              {translator.translateText(props.entry.product.subtitle)}
            </p>
          ) : (
            <></>
          )}
          {notes.length > 0 ? (
            <div id={notesId} data-testid={`${rowTestId}-notes`}>
              {notes.map((note: string): ReactElement => {
                return (
                  <p key={note} className="text-xs text-gray-500">
                    {translator.translateText(note)}
                  </p>
                );
              })}
            </div>
          ) : (
            <></>
          )}
          {needsLabelSelection ? (
            <p
              className="mt-1 text-xs text-amber-700"
              data-testid={`${rowTestId}-labels-hint`}
            >
              {translator.translateText(
                "Pick at least one label to apply this scope.",
              )}
            </p>
          ) : (
            <></>
          )}
          {setting.error ? (
            <p
              className="mt-1 text-sm text-red-600"
              role="alert"
              data-testid={`${rowTestId}-error`}
            >
              <ErrorInSentence message={setting.error} showWhereToLook={true} />
            </p>
          ) : (
            <></>
          )}
        </div>
      </div>

      <div className="flex flex-col gap-2 pl-11 sm:items-end sm:pl-0">
        <div className="flex flex-wrap items-center gap-2 sm:justify-end">
          {props.isLocked ? (
            <div className="flex flex-wrap items-center gap-2">
              <span
                className="text-sm text-gray-900"
                data-testid={`${rowTestId}-level`}
              >
                {translator.translateText(levelText)}
              </span>
              {lockedScopeSummary ? (
                <span
                  className="text-xs text-gray-500"
                  data-testid={`${rowTestId}-scope`}
                >
                  ({lockedScopeSummary})
                </span>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <>
              <div
                className="w-full sm:w-48"
                data-testid={`${rowTestId}-level`}
              >
                <Dropdown
                  options={levelOptions}
                  value={selectedLevelOption}
                  placeholder={NO_ACCESS_TEXT}
                  isClearable={true}
                  ariaLabelledby={nameId}
                  ariaDescribedby={notes.length > 0 ? notesId : undefined}
                  className="relative w-full overflow-visible rounded-md"
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    if (Array.isArray(value)) {
                      return;
                    }

                    const nextLevel: ProductLevel | null = value
                      ? (value as ProductLevel)
                      : null;

                    if (!nextLevel) {
                      setDraftScope(null);
                      setDraftLabelIds(null);
                      setting.change({
                        level: null,
                        scope: PermissionScope.All,
                        labelIds: [],
                      });
                      return;
                    }

                    const nextPermission: Permission | undefined =
                      props.entry.product.permissions[nextLevel];
                    const nextAllowedScopes: Array<PermissionScope> =
                      nextPermission
                        ? getUnifiedApplicableScopes({
                            permission: nextPermission,
                            supportsOwnedScope: props.supportsOwnedScope,
                          })
                        : [PermissionScope.All];

                    const nextScope: PermissionScope =
                      nextAllowedScopes.includes(shownScope)
                        ? shownScope
                        : PermissionScope.All;

                    if (
                      nextScope === PermissionScope.Labels &&
                      shownLabelIds.length === 0
                    ) {
                      // Fall back to All when picking a level from a draft empty-labels state.
                      setDraftScope(null);
                      setDraftLabelIds(null);
                      setting.change({
                        level: nextLevel,
                        scope: PermissionScope.All,
                        labelIds: [],
                      });
                      return;
                    }

                    setDraftScope(null);
                    setDraftLabelIds(null);
                    setting.change({
                      level: nextLevel,
                      scope: nextScope,
                      labelIds:
                        nextScope === PermissionScope.Labels
                          ? shownLabelIds
                          : [],
                    });
                  }}
                />
              </div>

              {canChooseScope ? (
                <div
                  className="w-full sm:w-44"
                  data-testid={`${rowTestId}-scope`}
                >
                  <Dropdown
                    options={scopeOptions}
                    value={selectedScopeOption}
                    isClearable={false}
                    ariaLabel="Scope"
                    className="relative w-full overflow-visible rounded-md"
                    onChange={(
                      value: DropdownValue | Array<DropdownValue> | null,
                    ) => {
                      if (Array.isArray(value) || !value || !shownLevel) {
                        return;
                      }

                      const nextScope: PermissionScope =
                        value as PermissionScope;

                      if (nextScope === PermissionScope.Labels) {
                        props.onNeedLabels();
                        setDraftScope(PermissionScope.Labels);
                        setDraftLabelIds(shownLabelIds);

                        if (shownLabelIds.length > 0) {
                          setDraftScope(null);
                          setDraftLabelIds(null);
                          setting.change({
                            level: shownLevel,
                            scope: PermissionScope.Labels,
                            labelIds: shownLabelIds,
                          });
                        }

                        return;
                      }

                      setDraftScope(null);
                      setDraftLabelIds(null);
                      setting.change({
                        level: shownLevel,
                        scope: nextScope,
                        labelIds: [],
                      });
                    }}
                  />
                </div>
              ) : (
                <></>
              )}
            </>
          )}

          <SaveStatus
            state={setting.saveState}
            dataTestId={`${rowTestId}-status`}
          />
        </div>

        {!props.isLocked &&
        canChooseScope &&
        shownScope === PermissionScope.Labels ? (
          <div className="w-full sm:w-96" data-testid={`${rowTestId}-labels`}>
            <Dropdown
              options={labelDropdownOptions}
              value={selectedLabelOptions}
              isMultiSelect={true}
              isClearable={true}
              placeholder="Select labels"
              ariaLabel="Labels"
              onFocus={props.onNeedLabels}
              className="relative w-full overflow-visible rounded-md"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                if (!shownLevel) {
                  return;
                }

                const nextLabelIds: Array<string> = Array.isArray(value)
                  ? value.map((item: DropdownValue): string => {
                      return String(item);
                    })
                  : value
                    ? [String(value)]
                    : [];

                if (nextLabelIds.length === 0) {
                  setDraftScope(PermissionScope.Labels);
                  setDraftLabelIds([]);
                  return;
                }

                setDraftScope(null);
                setDraftLabelIds(null);
                setting.change({
                  level: shownLevel,
                  scope: PermissionScope.Labels,
                  labelIds: nextLabelIds,
                });
              }}
            />
          </div>
        ) : (
          <></>
        )}
      </div>
    </li>
  );
};

const ProductAccessMatrix: FunctionComponent<ProductAccessMatrixProps> = (
  props: ProductAccessMatrixProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const navigation: DashboardNavigationItems = useDashboardNavigationItems();
  const products: ProjectProductsState = useProjectProducts();
  const [rows, setRows] = useState<Array<ProductAccessRow> | null>(null);
  const [loadError, setLoadError] = useState<string>("");
  const [isShowingAll, setIsShowingAll] = useState<boolean>(false);
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [generations, setGenerations] = useState<Record<string, number>>({});
  const [projectLabels, setProjectLabels] = useState<
    Array<ProductAccessLabelRef>
  >([]);
  const [applyingPresetId, setApplyingPresetId] = useState<string | null>(null);
  const [presetError, setPresetError] = useState<string>("");
  const [isBulkMode, setIsBulkMode] = useState<boolean>(false);
  const [selectedProductKeys, setSelectedProductKeys] = useState<
    Set<UnifiedProductKey>
  >(new Set<UnifiedProductKey>());
  const [bulkLevel, setBulkLevel] = useState<string>(ProductLevel.Member);
  const [bulkScope, setBulkScope] = useState<PermissionScope>(
    PermissionScope.All,
  );
  const [bulkLabelIds, setBulkLabelIds] = useState<Array<string>>([]);
  const [isApplyingBulk, setIsApplyingBulk] = useState<boolean>(false);
  const [bulkError, setBulkError] = useState<string>("");
  const [bulkSkippedCount, setBulkSkippedCount] = useState<number>(0);

  const hasRequestedLabelsRef: MutableRefObject<boolean> =
    useRef<boolean>(false);
  const rowsRef: MutableRefObject<Array<ProductAccessRow> | null> =
    useRef<Array<ProductAccessRow> | null>(null);

  const ensureLabelsLoaded: () => void = useCallback((): void => {
    if (hasRequestedLabelsRef.current) {
      return;
    }

    const projectId: ReturnType<typeof ProjectUtil.getCurrentProjectId> =
      ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    hasRequestedLabelsRef.current = true;

    ModelAPI.getList<Label>({
      modelType: Label,
      query: { projectId: projectId, isArchived: false },
      select: { _id: true, name: true, color: true },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      sort: {},
    })
      .then((result: ListResult<Label>): void => {
        setProjectLabels(
          result.data.map((label: Label): ProductAccessLabelRef => {
            return {
              id: label.id?.toString() || "",
              name: label.name || undefined,
              color: label.color?.toString() || undefined,
            };
          }),
        );
      })
      .catch(() => {
        // Fall back to labels already present on permission rows if Label list is unavailable.
      });
  }, []);

  const load: () => Promise<void> = useCallback(async (): Promise<void> => {
    const loadedRows: Array<ProductAccessRow> = await props.loadRows();

    const changed: Array<UnifiedProductKey> = rowsRef.current
      ? getUnifiedProductsChangedBetween(rowsRef.current, loadedRows)
      : [];

    rowsRef.current = loadedRows;
    setRows(loadedRows);
    setLoadError("");

    if (changed.length > 0) {
      setGenerations(
        (current: Record<string, number>): Record<string, number> => {
          const next: Record<string, number> = { ...current };

          for (const product of changed) {
            next[product] = (next[product] || 0) + 1;
          }

          return next;
        },
      );
    }
  }, [props.loadRows]);

  const loadOrSay: () => void = useCallback((): void => {
    load().catch((error: unknown) => {
      setLoadError(API.getFriendlyMessage(error as Exception));
    });
  }, [load]);

  useEffect(() => {
    loadOrSay();
  }, [loadOrSay, props.refreshToggle]);

  const onApplied: (applied: AppliedUnifiedChange) => void = (
    applied: AppliedUnifiedChange,
  ): void => {
    const next: Array<ProductAccessRow> = applyUnifiedChange(
      rowsRef.current || [],
      applied,
    );

    rowsRef.current = next;
    setRows(next);
  };

  const heldWholeProjectPermissions: Set<string> = useMemo((): Set<string> => {
    const held: Set<string> = new Set<string>();

    for (const row of rows || []) {
      if (
        !row.isBlockPermission &&
        !row.isFromCustomRole &&
        row.labelIds.length === 0 &&
        (!row.scope || row.scope === PermissionScope.All)
      ) {
        held.add(String(row.permission));
      }
    }

    return held;
  }, [rows]);

  const executeUnifiedChange: (
    change: UnifiedProductAccessChange,
    labelRefs: Array<ProductAccessLabelRef>,
  ) => Promise<void> = async (
    change: UnifiedProductAccessChange,
    labelRefs: Array<ProductAccessLabelRef>,
  ): Promise<void> => {
    if (change.create) {
      const created: ProductAccessRow = await props.createRow({
        ...change.create,
        labels:
          change.create.scope === PermissionScope.Labels
            ? buildProductAccessLabelRefs(change.create.labelIds, labelRefs)
            : [],
      });

      onApplied({ created: created, deletedIds: [] });
    }

    if (change.update) {
      const updated: ProductAccessRow = await props.updateRow({
        ...change.update,
        labels:
          change.update.scope === PermissionScope.Labels
            ? buildProductAccessLabelRefs(change.update.labelIds, labelRefs)
            : [],
      });

      onApplied({ created: null, updated: updated, deletedIds: [] });
    }

    for (const id of change.delete) {
      await props.deleteRow(id);
      onApplied({ created: null, deletedIds: [id] });
    }
  };

  const bumpGenerationsForKeys: (
    keys: ReadonlyArray<UnifiedProductKey>,
  ) => void = (keys: ReadonlyArray<UnifiedProductKey>): void => {
    if (keys.length === 0) {
      return;
    }

    setGenerations(
      (current: Record<string, number>): Record<string, number> => {
        const next: Record<string, number> = { ...current };

        for (const key of keys) {
          next[key] = (next[key] || 0) + 1;
        }

        return next;
      },
    );
  };

  const handleApplyPreset: (
    preset: StarterTeamPreset,
  ) => Promise<void> = async (preset: StarterTeamPreset): Promise<void> => {
    setApplyingPresetId(preset.id);
    setPresetError("");

    try {
      const missing: Array<Permission> = preset.permissions.filter(
        (permission: Permission): boolean => {
          return !heldWholeProjectPermissions.has(permission);
        },
      );
      const currentEntries: Array<UnifiedProductAccessEntry> =
        getUnifiedProductAccessEntries(rowsRef.current || []);
      const entryByKey: Map<UnifiedProductKey, UnifiedProductAccessEntry> =
        new Map();

      for (const entry of currentEntries) {
        entryByKey.set(entry.product.key, entry);
      }

      const touchedKeys: Array<UnifiedProductKey> = [];

      for (const permission of missing) {
        const productMatch: {
          product: { key: UnifiedProductKey };
          level: ProductLevel;
        } | null = getUnifiedProductLevelOfPermission(permission);

        if (productMatch) {
          const entry: UnifiedProductAccessEntry | undefined = entryByKey.get(
            productMatch.product.key,
          );

          if (entry && entry.replacedRows.length > 0) {
            const change: UnifiedProductAccessChange =
              planUnifiedProductAccessChange(entry, {
                level: productMatch.level,
                scope: PermissionScope.All,
                labelIds: [],
              });

            if (!isUnifiedNoChange(change)) {
              await executeUnifiedChange(change, []);
              touchedKeys.push(productMatch.product.key);
            }

            continue;
          }

          touchedKeys.push(productMatch.product.key);
        }

        const created: ProductAccessRow = await props.createRow({
          permission: permission,
          scope: PermissionScope.All,
          labelIds: [],
          labels: [],
        });

        onApplied({ created: created, deletedIds: [] });
      }

      bumpGenerationsForKeys(
        touchedKeys.length > 0
          ? touchedKeys
          : getUnifiedProductAccessEntries(rowsRef.current || []).map(
              (entry: UnifiedProductAccessEntry): UnifiedProductKey => {
                return entry.product.key;
              },
            ),
      );

      props.onLevelChange?.();
    } catch (error: unknown) {
      setPresetError(API.getFriendlyMessage(error as Exception));
    } finally {
      setApplyingPresetId(null);
    }
  };

  const toggleProductSelected: (key: UnifiedProductKey) => void = (
    key: UnifiedProductKey,
  ): void => {
    setSelectedProductKeys(
      (current: Set<UnifiedProductKey>): Set<UnifiedProductKey> => {
        const next: Set<UnifiedProductKey> = new Set(current);

        if (next.has(key)) {
          next.delete(key);
        } else {
          next.add(key);
        }

        return next;
      },
    );
  };

  const handleApplyBulk: () => Promise<void> = async (): Promise<void> => {
    if (selectedProductKeys.size === 0) {
      return;
    }

    setIsApplyingBulk(true);
    setBulkError("");
    setBulkSkippedCount(0);

    try {
      const targetLevel: ProductLevel | null =
        bulkLevel === BULK_CLEAR_LEVEL_VALUE
          ? null
          : (bulkLevel as ProductLevel);
      const currentEntries: Array<UnifiedProductAccessEntry> =
        getUnifiedProductAccessEntries(rowsRef.current || []);
      const plan: BulkUnifiedPlanResult = planBulkUnifiedProductAccessChanges({
        entries: currentEntries,
        selectedProductKeys: selectedProductKeys,
        targetLevel: targetLevel,
        targetScope: bulkScope,
        targetLabelIds: bulkLabelIds,
        supportsOwnedScope: props.supportsOwnedScope,
        mayGive: (permission: Permission): boolean => {
          return GrantablePermission.canCurrentUserGrant(permission);
        },
      });

      const resolvedLabels: Array<ProductAccessLabelRef> =
        bulkScope === PermissionScope.Labels
          ? buildProductAccessLabelRefs(bulkLabelIds, projectLabels)
          : [];
      const touchedKeys: Array<UnifiedProductKey> = [];

      for (const action of plan.actions) {
        await executeUnifiedChange(action.change, resolvedLabels);
        touchedKeys.push(action.productKey);
      }

      bumpGenerationsForKeys(touchedKeys);
      setBulkSkippedCount(plan.skippedUngrantable.length);
      setSelectedProductKeys(new Set<UnifiedProductKey>());
      props.onLevelChange?.();
    } catch (error: unknown) {
      setBulkError(API.getFriendlyMessage(error as Exception));
    } finally {
      setIsApplyingBulk(false);
    }
  };

  const entries: Array<UnifiedProductAccessEntry> = rows
    ? getUnifiedProductAccessEntries(rows)
    : [];
  const shownFirst: Array<UnifiedProductAccessEntry> =
    getUnifiedEntriesShownFirst(entries, products.answer.hidden);
  const hasMore: boolean = shownFirst.length < entries.length;
  const trimmedSearch: string = searchQuery.trim().toLowerCase();

  // When searching, search across all products (even hidden ones) so nothing is missed.
  const baseShown: Array<UnifiedProductAccessEntry> =
    isShowingAll || trimmedSearch.length > 0 ? entries : shownFirst;

  const groups: Array<UnifiedProductGroup<MoreMenuItem>> = useMemo(() => {
    const grouped: Array<UnifiedProductGroup<MoreMenuItem>> =
      groupUnifiedEntriesAsTheMenuDoes(baseShown, navigation.moreMenuItems);

    if (!trimmedSearch) {
      return grouped;
    }

    return grouped
      .map(
        (
          group: UnifiedProductGroup<MoreMenuItem>,
        ): UnifiedProductGroup<MoreMenuItem> => {
          const categoryLabel: string = group.isCategoryTranslated
            ? group.category
            : translator.translateText(group.category) || group.category;

          const matchingRows: Array<UnifiedProductRow<MoreMenuItem>> =
            group.rows.filter(
              (row: UnifiedProductRow<MoreMenuItem>): boolean => {
                const displayTitle: string = row.menuItem
                  ? row.menuItem.isTitleTranslated
                    ? row.menuItem.title
                    : translator.translateText(row.menuItem.title) ||
                      row.menuItem.title
                  : translator.translateText(row.entry.product.title) ||
                    row.entry.product.title;

                const subtitle: string = row.entry.product.subtitle
                  ? translator.translateText(row.entry.product.subtitle) ||
                    row.entry.product.subtitle
                  : "";

                const haystack: string = [
                  row.entry.product.key,
                  row.entry.product.title,
                  displayTitle,
                  subtitle,
                  group.category,
                  categoryLabel,
                ]
                  .join(" ")
                  .toLowerCase();

                return haystack.includes(trimmedSearch);
              },
            );

          return {
            ...group,
            rows: matchingRows,
          };
        },
      )
      .filter((group: UnifiedProductGroup<MoreMenuItem>): boolean => {
        return group.rows.length > 0;
      });
  }, [baseShown, navigation.moreMenuItems, trimmedSearch, translator]);

  const getPresetsSection: () => ReactElement = (): ReactElement => {
    if (!props.presets || props.presets.length === 0 || props.isLocked) {
      return <></>;
    }

    return (
      <section
        className="space-y-2.5"
        data-testid={`${props.testIdPrefix}-presets`}
      >
        <div>
          <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
            {translator.translateText("Starter Team Presets")}
          </h3>
          <p className="mt-0.5 text-xs text-gray-500">
            {translator.translateText(
              "Apply a common role bundle in one click. Existing permissions are kept.",
            )}
          </p>
        </div>

        {presetError ? (
          <p
            className="text-sm text-red-600"
            role="alert"
            data-testid={`${props.testIdPrefix}-presets-error`}
          >
            <ErrorInSentence message={presetError} showWhereToLook={true} />
          </p>
        ) : (
          <></>
        )}

        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          {props.presets.map((preset: StarterTeamPreset): ReactElement => {
            const isAlreadyApplied: boolean = preset.permissions.every(
              (permission: Permission): boolean => {
                return heldWholeProjectPermissions.has(permission);
              },
            );
            const canGrantAll: boolean = preset.permissions.every(
              (permission: Permission): boolean => {
                return (
                  heldWholeProjectPermissions.has(permission) ||
                  GrantablePermission.canCurrentUserGrant(permission)
                );
              },
            );
            const isApplying: boolean = applyingPresetId === preset.id;

            return (
              <div
                key={preset.id}
                className="flex items-start justify-between gap-3 rounded-lg border border-gray-200 p-3"
                data-testid={`${props.testIdPrefix}-preset-${preset.id}`}
              >
                <div className="flex min-w-0 items-start gap-2.5">
                  <div className="flex h-8 w-8 flex-none items-center justify-center rounded-md bg-gray-100">
                    <Icon
                      icon={preset.icon}
                      className="h-4 w-4 text-gray-600"
                    />
                  </div>
                  <div className="min-w-0">
                    <div className="text-sm font-medium text-gray-900">
                      {translator.translateText(preset.title)}
                    </div>
                    <p className="mt-0.5 text-xs text-gray-500">
                      {translator.translateText(preset.description)}
                    </p>
                  </div>
                </div>
                <div className="flex-none">
                  <Button
                    title={
                      isAlreadyApplied
                        ? "Applied"
                        : isApplying
                          ? "Applying..."
                          : "Apply Preset"
                    }
                    icon={isAlreadyApplied ? IconProp.Check : undefined}
                    buttonSize={ButtonSize.Small}
                    buttonStyle={ButtonStyleType.OUTLINE}
                    isLoading={isApplying}
                    disabled={
                      isAlreadyApplied ||
                      !canGrantAll ||
                      applyingPresetId !== null
                    }
                    tooltip={
                      !canGrantAll
                        ? translator.translateText(
                            "Some roles in this preset are above your permissions to grant.",
                          )
                        : undefined
                    }
                    dataTestId={`${props.testIdPrefix}-preset-${preset.id}-button`}
                    onClick={() => {
                      void handleApplyPreset(preset);
                    }}
                  />
                </div>
              </div>
            );
          })}
        </div>
      </section>
    );
  };

  const bulkLevelOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return [
        {
          value: ProductLevel.Viewer,
          label: LEVEL_TITLES[ProductLevel.Viewer],
        },
        {
          value: ProductLevel.Member,
          label: LEVEL_TITLES[ProductLevel.Member],
        },
        {
          value: ProductLevel.Admin,
          label: LEVEL_TITLES[ProductLevel.Admin],
        },
        {
          value: BULK_CLEAR_LEVEL_VALUE,
          label: NO_ACCESS_TEXT,
        },
      ];
    }, []);

  const bulkScopeOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      const scopes: Array<PermissionScope> = props.supportsOwnedScope
        ? [PermissionScope.All, PermissionScope.Owned, PermissionScope.Labels]
        : [PermissionScope.All, PermissionScope.Labels];

      return scopes.map((scope: PermissionScope): DropdownOption => {
        return {
          value: scope,
          label: SCOPE_SHORT_TITLES[scope],
        };
      });
    }, [props.supportsOwnedScope]);

  const bulkLabelOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return projectLabels.map(
        (label: ProductAccessLabelRef): DropdownOption => {
          return {
            value: label.id,
            label: label.name || label.id,
            isUserContent: true,
            ...(label.color ? { color: new Color(label.color) } : {}),
          };
        },
      );
    }, [projectLabels]);

  const selectedBulkLabelOptions: Array<DropdownOption> = bulkLabelIds.map(
    (id: string): DropdownOption => {
      const existing: DropdownOption | undefined = bulkLabelOptions.find(
        (option: DropdownOption): boolean => {
          return option.value === id;
        },
      );

      if (existing) {
        return existing;
      }

      return {
        value: id,
        label: id,
        isUserContent: true,
      };
    },
  );

  const isBulkClear: boolean = bulkLevel === BULK_CLEAR_LEVEL_VALUE;
  const bulkNeedsLabels: boolean =
    !isBulkClear &&
    bulkScope === PermissionScope.Labels &&
    bulkLabelIds.length === 0;

  const getBulkBar: () => ReactElement = (): ReactElement => {
    if (!isBulkMode || props.isLocked) {
      return <></>;
    }

    const visibleKeys: Array<UnifiedProductKey> = groups.flatMap(
      (group: UnifiedProductGroup<MoreMenuItem>): Array<UnifiedProductKey> => {
        return group.rows.map(
          (row: UnifiedProductRow<MoreMenuItem>): UnifiedProductKey => {
            return row.entry.product.key;
          },
        );
      },
    );

    return (
      <div
        className="space-y-3 rounded-lg border border-gray-200 bg-gray-50 p-3"
        data-testid={`${props.testIdPrefix}-bulk-bar`}
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span
              className="text-xs font-medium text-gray-900"
              data-testid={`${props.testIdPrefix}-bulk-count`}
            >
              {translator.translatePlural(
                {
                  one: "{{count}} product selected",
                  other: "{{count}} products selected",
                },
                selectedProductKeys.size,
              )}
            </span>
            <Button
              title="Operational products"
              buttonSize={ButtonSize.Small}
              buttonStyle={ButtonStyleType.OUTLINE}
              dataTestId={`${props.testIdPrefix}-bulk-select-operational`}
              onClick={() => {
                setIsShowingAll(true);
                setSelectedProductKeys(
                  new Set<UnifiedProductKey>(OPERATIONAL_PRODUCT_KEYS),
                );
              }}
            />
            <Button
              title="All visible"
              buttonSize={ButtonSize.Small}
              buttonStyle={ButtonStyleType.OUTLINE}
              dataTestId={`${props.testIdPrefix}-bulk-select-visible`}
              onClick={() => {
                setSelectedProductKeys(new Set<UnifiedProductKey>(visibleKeys));
              }}
            />
            {selectedProductKeys.size > 0 ? (
              <Button
                title="Clear selection"
                buttonSize={ButtonSize.Small}
                buttonStyle={ButtonStyleType.SECONDARY_LINK}
                dataTestId={`${props.testIdPrefix}-bulk-clear-selection`}
                onClick={() => {
                  setSelectedProductKeys(new Set<UnifiedProductKey>());
                }}
              />
            ) : (
              <></>
            )}
          </div>
          <Button
            title="Done"
            buttonSize={ButtonSize.Small}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId={`${props.testIdPrefix}-bulk-done`}
            onClick={() => {
              setIsBulkMode(false);
              setSelectedProductKeys(new Set<UnifiedProductKey>());
              setBulkError("");
              setBulkSkippedCount(0);
            }}
          />
        </div>

        <div className="flex flex-wrap items-end gap-2">
          <div
            className="w-full sm:w-44"
            data-testid={`${props.testIdPrefix}-bulk-level`}
          >
            <label className="mb-1 block text-xs font-medium text-gray-700">
              {translator.translateText("Level")}
            </label>
            <Dropdown
              options={bulkLevelOptions}
              value={bulkLevelOptions.find(
                (option: DropdownOption): boolean => {
                  return option.value === bulkLevel;
                },
              )}
              isClearable={false}
              ariaLabel="Level"
              className="relative w-full overflow-visible rounded-md"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                if (Array.isArray(value) || !value) {
                  return;
                }

                setBulkLevel(String(value));
              }}
            />
          </div>

          {!isBulkClear ? (
            <div
              className="w-full sm:w-44"
              data-testid={`${props.testIdPrefix}-bulk-scope`}
            >
              <label className="mb-1 block text-xs font-medium text-gray-700">
                {translator.translateText("Scope")}
              </label>
              <Dropdown
                options={bulkScopeOptions}
                value={bulkScopeOptions.find(
                  (option: DropdownOption): boolean => {
                    return option.value === bulkScope;
                  },
                )}
                isClearable={false}
                ariaLabel="Scope"
                className="relative w-full overflow-visible rounded-md"
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  if (Array.isArray(value) || !value) {
                    return;
                  }

                  const nextScope: PermissionScope = value as PermissionScope;
                  setBulkScope(nextScope);

                  if (nextScope === PermissionScope.Labels) {
                    ensureLabelsLoaded();
                  } else {
                    setBulkLabelIds([]);
                  }
                }}
              />
            </div>
          ) : (
            <></>
          )}

          {!isBulkClear && bulkScope === PermissionScope.Labels ? (
            <div
              className="w-full sm:w-72"
              data-testid={`${props.testIdPrefix}-bulk-labels`}
            >
              <label className="mb-1 block text-xs font-medium text-gray-700">
                {translator.translateText("Labels")}
              </label>
              <Dropdown
                options={bulkLabelOptions}
                value={selectedBulkLabelOptions}
                isMultiSelect={true}
                isClearable={true}
                placeholder="Select labels"
                ariaLabel="Labels"
                onFocus={ensureLabelsLoaded}
                className="relative w-full overflow-visible rounded-md"
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  const nextLabelIds: Array<string> = Array.isArray(value)
                    ? value.map((item: DropdownValue): string => {
                        return String(item);
                      })
                    : value
                      ? [String(value)]
                      : [];

                  setBulkLabelIds(nextLabelIds);
                }}
              />
            </div>
          ) : (
            <></>
          )}

          <div className="flex-none">
            <Button
              title="Apply"
              buttonSize={ButtonSize.Small}
              buttonStyle={ButtonStyleType.PRIMARY}
              isLoading={isApplyingBulk}
              disabled={
                selectedProductKeys.size === 0 ||
                isApplyingBulk ||
                bulkNeedsLabels
              }
              dataTestId={`${props.testIdPrefix}-bulk-apply`}
              onClick={() => {
                void handleApplyBulk();
              }}
            />
          </div>
        </div>

        {bulkNeedsLabels ? (
          <p
            className="text-xs text-amber-700"
            data-testid={`${props.testIdPrefix}-bulk-labels-hint`}
          >
            {translator.translateText(
              "Pick at least one label to apply this scope.",
            )}
          </p>
        ) : (
          <></>
        )}

        {bulkSkippedCount > 0 ? (
          <p
            className="text-xs text-amber-700"
            data-testid={`${props.testIdPrefix}-bulk-skipped`}
          >
            {translator.translatePlural(
              {
                one: "Skipped {{count}} product you cannot grant.",
                other: "Skipped {{count}} products you cannot grant.",
              },
              bulkSkippedCount,
            )}
          </p>
        ) : (
          <></>
        )}

        {bulkError ? (
          <p
            className="text-sm text-red-600"
            role="alert"
            data-testid={`${props.testIdPrefix}-bulk-error`}
          >
            <ErrorInSentence message={bulkError} showWhereToLook={true} />
          </p>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const getContent: () => ReactElement = (): ReactElement => {
    if (loadError) {
      return <ErrorMessage message={loadError} onRefreshClick={loadOrSay} />;
    }

    if (!rows) {
      return <DetailListSkeleton fields={6} />;
    }

    return (
      <div className="space-y-6">
        {props.isLocked && props.lockReason ? (
          <p
            className="text-sm text-gray-600"
            data-testid={`${props.testIdPrefix}-locked`}
          >
            {props.lockReason}
          </p>
        ) : (
          <></>
        )}

        {getPresetsSection()}

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="w-full max-w-sm">
            <Input
              placeholder="Filter products..."
              isSearchOrFilter={true}
              value={searchQuery}
              onChange={(value: string): void => {
                setSearchQuery(value);
              }}
              dataTestId={`${props.testIdPrefix}-search`}
            />
          </div>
          {!props.isLocked && !isBulkMode ? (
            <Button
              title="Bulk edit"
              icon={IconProp.CheckCircle}
              buttonSize={ButtonSize.Small}
              buttonStyle={ButtonStyleType.OUTLINE}
              dataTestId={`${props.testIdPrefix}-bulk-toggle`}
              onClick={() => {
                setIsBulkMode(true);
                setBulkError("");
                setBulkSkippedCount(0);
              }}
            />
          ) : (
            <></>
          )}
        </div>

        {getBulkBar()}

        {groups.length === 0 ? (
          <p className="py-4 text-sm text-gray-500">
            {translator.translateText("No products match your filter.")}
          </p>
        ) : (
          groups.map(
            (group: UnifiedProductGroup<MoreMenuItem>): ReactElement => {
              const category: string = group.isCategoryTranslated
                ? group.category
                : translator.translateText(group.category) || group.category;
              const categoryKeys: Array<UnifiedProductKey> = group.rows.map(
                (row: UnifiedProductRow<MoreMenuItem>): UnifiedProductKey => {
                  return row.entry.product.key;
                },
              );
              const allCategorySelected: boolean =
                categoryKeys.length > 0 &&
                categoryKeys.every((key: UnifiedProductKey): boolean => {
                  return selectedProductKeys.has(key);
                });

              return (
                <section key={group.category || "other"}>
                  {category || (isBulkMode && !props.isLocked) ? (
                    <div className="flex items-center justify-between gap-2">
                      {category ? (
                        <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                          {category}
                        </h3>
                      ) : (
                        <span />
                      )}
                      {isBulkMode && !props.isLocked ? (
                        <Button
                          title={
                            allCategorySelected
                              ? "Deselect category"
                              : "Select category"
                          }
                          buttonSize={ButtonSize.Small}
                          buttonStyle={ButtonStyleType.SECONDARY_LINK}
                          dataTestId={`${props.testIdPrefix}-bulk-category-${group.category || "other"}`}
                          onClick={() => {
                            setSelectedProductKeys(
                              (
                                current: Set<UnifiedProductKey>,
                              ): Set<UnifiedProductKey> => {
                                const next: Set<UnifiedProductKey> = new Set(
                                  current,
                                );

                                for (const key of categoryKeys) {
                                  if (allCategorySelected) {
                                    next.delete(key);
                                  } else {
                                    next.add(key);
                                  }
                                }

                                return next;
                              },
                            );
                          }}
                        />
                      ) : (
                        <></>
                      )}
                    </div>
                  ) : (
                    <></>
                  )}
                  <ul className="mt-2 divide-y divide-gray-200 rounded-lg border border-gray-200">
                    {group.rows.map(
                      (row: UnifiedProductRow<MoreMenuItem>): ReactElement => {
                        return (
                          <MatrixRow
                            key={`${row.entry.product.key}-${
                              generations[row.entry.product.key] || 0
                            }`}
                            entry={row.entry}
                            testIdPrefix={props.testIdPrefix}
                            menuItem={row.menuItem}
                            supportsOwnedScope={props.supportsOwnedScope}
                            isLocked={props.isLocked}
                            isBulkMode={isBulkMode}
                            isSelected={selectedProductKeys.has(
                              row.entry.product.key,
                            )}
                            onToggleSelected={toggleProductSelected}
                            projectLabels={projectLabels}
                            onNeedLabels={ensureLabelsLoaded}
                            createRow={props.createRow}
                            updateRow={props.updateRow}
                            deleteRow={props.deleteRow}
                            onApplied={onApplied}
                            onSaved={() => {
                              props.onLevelChange?.();
                            }}
                          />
                        );
                      },
                    )}
                  </ul>
                </section>
              );
            },
          )
        )}
      </div>
    );
  };

  return (
    <Card
      title={props.title || PRODUCT_ACCESS_TITLE}
      description={props.description}
      buttons={
        rows && hasMore && !trimmedSearch
          ? [
              {
                title: isShowingAll ? SHOW_FEWER_PRODUCTS : SHOW_ALL_PRODUCTS,
                icon: isShowingAll ? IconProp.ChevronUp : IconProp.ChevronDown,
                buttonStyle: ButtonStyleType.OUTLINE,
                onClick: () => {
                  setIsShowingAll(!isShowingAll);
                },
              },
            ]
          : []
      }
    >
      <div data-testid={props.testIdPrefix}>{getContent()}</div>
    </Card>
  );
};

export default ProductAccessMatrix;
