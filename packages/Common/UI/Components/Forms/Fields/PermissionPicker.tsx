import IconProp from "../../../../Types/Icon/IconProp";
import Permission, { PermissionGroup } from "../../../../Types/Permission";
import PermissionDescriptions, {
  DescribedPermissionProps,
} from "../../../../Types/PermissionDescriptions";
import { getHandDrawnButtonStateClassName } from "../../Button/ButtonStates";
import Icon from "../../Icon/Icon";
import GrantablePermission from "../../../Utils/GrantablePermission";
import PermissionGate from "../../../Utils/PermissionGate";
import { translationKey, Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import FieldError from "./FieldError";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { formatReaderNumber } from "../../../../Types/DateLanguage";

export const PERMISSION_NOT_GRANTABLE_REASON: string = translationKey(
  "Only someone who holds this permission, or a Project Owner, can grant it.",
);

export interface ComponentProps {
  onChange: (value: Permission | null) => void;
  initialValue?: Permission | undefined;
  placeholder?: string | undefined;
  onFocus?: (() => void) | undefined;
  tabIndex?: number | undefined;
  onBlur?: (() => void) | undefined;
  error?: string | undefined;
  /*
   * Permissions not offered: a custom role's Add Permission leaves out
   * Project Owner, which no custom role holds.
   */
  excludePermissions?: ReadonlyArray<Permission> | undefined;
  /*
   * Multi-select mode (#11685): lets users check several permissions in one
   * dialog instead of repeating the open/search/save loop. Preserves
   * single-select mode when unset or false.
   */
  isMultiSelect?: boolean | undefined;
  selectedPermissions?: ReadonlyArray<Permission> | undefined;
  onMultiChange?: ((values: Array<Permission>) => void) | undefined;
  /*
   * Enforce GrantablePermission ceiling inline before submit. Defaults to
   * true whenever the signed-in user's permission snapshot has loaded.
   */
  enforceGrantCeiling?: boolean | undefined;
}

const PermissionPicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const excludePermissions: ReadonlyArray<Permission> | undefined =
    props.excludePermissions;
  const isMultiSelect: boolean = Boolean(props.isMultiSelect);

  const [selectedPermission, setSelectedPermission] =
    useState<Permission | null>(props.initialValue || null);
  const [selectedList, setSelectedList] = useState<Array<Permission>>(() => {
    if (props.selectedPermissions) {
      return [...props.selectedPermissions];
    }

    return props.initialValue ? [props.initialValue] : [];
  });
  const [activeGroup, setActiveGroup] = useState<PermissionGroup | null>(null);
  const [searchQuery, setSearchQuery] = useState<string>("");

  useEffect(() => {
    if (props.selectedPermissions) {
      setSelectedList([...props.selectedPermissions]);
    }
  }, [props.selectedPermissions]);

  const shouldEnforceGrantCeiling: boolean =
    props.enforceGrantCeiling ?? PermissionGate.hasPermissionSnapshot();

  const allPermissions: Array<DescribedPermissionProps> = useMemo(() => {
    return PermissionDescriptions.getTenantPermissionProps().filter(
      (item: DescribedPermissionProps): boolean => {
        return !excludePermissions?.includes(item.permission);
      },
    );
  }, [excludePermissions]);

  const permissionPropsByEnum: Map<Permission, DescribedPermissionProps> =
    useMemo(() => {
      const map: Map<Permission, DescribedPermissionProps> = new Map();

      for (const perm of allPermissions) {
        map.set(perm.permission, perm);
      }

      return map;
    }, [allPermissions]);

  const groupedPermissions: Map<
    PermissionGroup,
    Array<DescribedPermissionProps>
  > = useMemo(() => {
    const map: Map<
      PermissionGroup,
      Array<DescribedPermissionProps>
    > = new Map();

    for (const perm of allPermissions) {
      if (!map.has(perm.group)) {
        map.set(perm.group, []);
      }

      map.get(perm.group)!.push(perm);
    }

    return map;
  }, [allPermissions]);

  const groups: Array<PermissionGroup> = useMemo(() => {
    return Array.from(groupedPermissions.keys());
  }, [groupedPermissions]);

  // Auto-select the group for the initial value
  useEffect(() => {
    if (props.initialValue && !activeGroup) {
      const match: DescribedPermissionProps | undefined = allPermissions.find(
        (p: DescribedPermissionProps) => {
          return p.permission === props.initialValue;
        },
      );

      if (match) {
        setActiveGroup(match.group);
      }
    }
  }, [props.initialValue, allPermissions, activeGroup]);

  // Default to first group if none selected
  useEffect(() => {
    if (!activeGroup && groups.length > 0 && !props.initialValue) {
      setActiveGroup(groups[0]!);
    }
  }, [activeGroup, groups, props.initialValue]);

  /*
   * Opened on a permission already picked (an Edit), its group is shown and
   * the list scrolls to it once, so the pick is in view and not some
   * hundred rows down. Only the list scrolls: the dialog stays put.
   */
  const permissionListRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const hasShownInitialValue: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    const list: HTMLDivElement | null = permissionListRef.current;

    if (hasShownInitialValue.current || !props.initialValue || !list) {
      return;
    }

    const picked: HTMLElement | null = list.querySelector<HTMLElement>(
      '[aria-pressed="true"]',
    );

    if (!picked) {
      return;
    }

    hasShownInitialValue.current = true;
    list.scrollTop = Math.max(
      0,
      picked.offsetTop - (list.clientHeight - picked.offsetHeight) / 2,
    );
  }, [activeGroup, props.initialValue]);

  const isSearching: boolean = searchQuery.trim().length > 0;
  const lowerQuery: string = searchQuery.trim().toLowerCase();

  const translateOrKeep: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const filteredPermissions: Array<DescribedPermissionProps> = useMemo(() => {
    if (!isSearching) {
      return [];
    }

    return allPermissions.filter((p: DescribedPermissionProps) => {
      const translatedTitle: string =
        translator.translateText(p.title) || p.title;
      const translatedDescription: string =
        translator.translateText(p.description) || p.description;
      const translatedGroup: string =
        translator.translateText(p.group) || p.group;

      return (
        p.title.toLowerCase().includes(lowerQuery) ||
        p.description.toLowerCase().includes(lowerQuery) ||
        p.group.toLowerCase().includes(lowerQuery) ||
        translatedTitle.toLowerCase().includes(lowerQuery) ||
        translatedDescription.toLowerCase().includes(lowerQuery) ||
        translatedGroup.toLowerCase().includes(lowerQuery)
      );
    });
  }, [allPermissions, isSearching, lowerQuery, translator]);

  const searchMatchCountByGroup: Map<PermissionGroup, number> = useMemo(() => {
    const counts: Map<PermissionGroup, number> = new Map();

    if (!isSearching) {
      return counts;
    }

    for (const perm of filteredPermissions) {
      counts.set(perm.group, (counts.get(perm.group) || 0) + 1);
    }

    return counts;
  }, [filteredPermissions, isSearching]);

  const visiblePermissions: Array<DescribedPermissionProps> = useMemo(() => {
    if (isSearching) {
      if (activeGroup) {
        return filteredPermissions.filter((p: DescribedPermissionProps) => {
          return p.group === activeGroup;
        });
      }

      return filteredPermissions;
    }

    if (!activeGroup) {
      return [];
    }

    return groupedPermissions.get(activeGroup) || [];
  }, [isSearching, activeGroup, filteredPermissions, groupedPermissions]);

  const isPermissionGrantable: (permission: Permission) => boolean = (
    permission: Permission,
  ): boolean => {
    if (!shouldEnforceGrantCeiling) {
      return true;
    }

    if (permission === props.initialValue) {
      return true;
    }

    if (isMultiSelect && selectedList.includes(permission)) {
      return true;
    }

    return GrantablePermission.canCurrentUserGrant(permission);
  };

  type HandlePermissionClickFunction = (perm: DescribedPermissionProps) => void;

  const handlePermissionClick: HandlePermissionClickFunction = (
    perm: DescribedPermissionProps,
  ): void => {
    if (!isPermissionGrantable(perm.permission)) {
      return;
    }

    if (isMultiSelect) {
      const exists: boolean = selectedList.includes(perm.permission);
      const next: Array<Permission> = exists
        ? selectedList.filter((item: Permission): boolean => {
            return item !== perm.permission;
          })
        : [...selectedList, perm.permission];

      setSelectedList(next);
      setSelectedPermission(next[0] || null);
      props.onMultiChange?.(next);
      props.onChange(next[0] || null);
      return;
    }

    setSelectedPermission(perm.permission);
    props.onChange(perm.permission);
  };

  const handleRemoveMultiPermission: (permission: Permission) => void = (
    permission: Permission,
  ): void => {
    const next: Array<Permission> = selectedList.filter(
      (item: Permission): boolean => {
        return item !== permission;
      },
    );

    setSelectedList(next);
    setSelectedPermission(next[0] || null);
    props.onMultiChange?.(next);
    props.onChange(next[0] || null);
  };

  const handleClearAll: () => void = (): void => {
    setSelectedList([]);
    setSelectedPermission(null);
    props.onMultiChange?.([]);
    props.onChange(null);
  };

  type GetGroupCountFunction = (group: PermissionGroup) => number;

  const getGroupCount: GetGroupCountFunction = (
    group: PermissionGroup,
  ): number => {
    if (isSearching) {
      return searchMatchCountByGroup.get(group) || 0;
    }

    return groupedPermissions.get(group)?.length || 0;
  };

  const notGrantableText: string = translateOrKeep(
    PERMISSION_NOT_GRANTABLE_REASON,
  );

  return (
    <div
      tabIndex={props.tabIndex}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
    >
      {isMultiSelect && selectedList.length > 0 && (
        <div
          className="mb-2 rounded-md border border-indigo-200 bg-indigo-50/60 p-2.5"
          data-testid="permission-picker-selected-bar"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-indigo-900">
              {translator.translatePlural(
                {
                  one: "{{count}} permission selected",
                  other: "{{count}} permissions selected",
                },
                selectedList.length,
              )}
            </span>
            <button
              type="button"
              className="text-xs font-medium text-indigo-700 hover:text-indigo-900 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 rounded-sm"
              data-testid="permission-picker-clear-all"
              onClick={handleClearAll}
            >
              {translateOrKeep("Clear all")}
            </button>
          </div>
          <div className="mt-2 flex flex-wrap gap-1.5">
            {selectedList.map((permission: Permission): ReactElement => {
              const title: string = translateOrKeep(
                permissionPropsByEnum.get(permission)?.title || permission,
              );

              return (
                <button
                  key={permission}
                  type="button"
                  className="inline-flex items-center gap-1 rounded-md border border-indigo-200 bg-white px-2 py-0.5 text-xs font-medium text-indigo-800 hover:bg-indigo-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  aria-label={translator.translateTemplate("Remove {{name}}", {
                    name: title,
                  })}
                  data-testid={`permission-picker-selected-${permission}`}
                  onClick={() => {
                    handleRemoveMultiPermission(permission);
                  }}
                >
                  <span>{title}</span>
                  <Icon
                    icon={IconProp.Close}
                    className="h-3 w-3 text-indigo-500"
                  />
                </button>
              );
            })}
          </div>
        </div>
      )}

      <div
        className={`border rounded-md overflow-hidden ${
          props.error ? "border-red-400" : "border-gray-300"
        }`}
        style={{ height: "400px" }}
      >
        {/* Search bar */}
        <div className="border-b border-gray-200 p-2">
          <input
            data-unsaved-changes-ignore
            type="text"
            className="w-full rounded-md border border-gray-300 px-3 py-1.5 text-sm focus:border-indigo-500 focus:ring-1 focus:ring-indigo-500 focus:outline-none"
            placeholder={translateOrKeep(
              props.placeholder || "Search permissions...",
            )}
            value={searchQuery}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              setSearchQuery(e.target.value);
            }}
          />
        </div>

        <div className="flex" style={{ height: "calc(100% - 45px)" }}>
          {/* Left sidebar - groups */}
          <div
            className="border-r border-gray-200 overflow-y-auto bg-gray-50 flex-shrink-0"
            style={{ width: "200px" }}
          >
            {groups.map((group: PermissionGroup) => {
              const count: number = getGroupCount(group);
              const isActive: boolean = activeGroup === group;
              const isDimmed: boolean = isSearching && count === 0;
              const groupLabel: string = translateOrKeep(group);

              return (
                <button
                  key={group}
                  type="button"
                  className={`w-full text-left px-3 py-2 text-sm flex items-center justify-between border-b border-gray-100 transition-colors ${
                    isActive
                      ? "bg-indigo-50 text-indigo-700 font-medium"
                      : isDimmed
                        ? "text-gray-300 cursor-default"
                        : "text-gray-700 hover:bg-gray-100"
                  }`}
                  onClick={() => {
                    if (!isDimmed) {
                      setActiveGroup(group);
                    }
                  }}
                >
                  <span className="truncate">{groupLabel}</span>
                  <span
                    className={`ml-1 text-xs flex-shrink-0 ${
                      isActive ? "text-indigo-500" : "text-gray-500"
                    }`}
                  >
                    {formatReaderNumber(count)}
                  </span>
                </button>
              );
            })}
          </div>

          {/* Right panel - permissions */}
          <div
            ref={permissionListRef}
            className="relative flex-1 overflow-y-auto"
            data-testid="permission-picker-list"
          >
            {visiblePermissions.length === 0 && (
              <div className="flex items-center justify-center h-full text-gray-500 text-sm">
                {translateOrKeep(
                  isSearching
                    ? "No permissions match your search."
                    : "Select a group to view permissions.",
                )}
              </div>
            )}

            {visiblePermissions.map((perm: DescribedPermissionProps) => {
              const isSelected: boolean = isMultiSelect
                ? selectedList.includes(perm.permission)
                : selectedPermission === perm.permission;
              const isGrantable: boolean = isPermissionGrantable(
                perm.permission,
              );
              const titleText: string = translateOrKeep(perm.title);
              const descriptionText: string = translateOrKeep(perm.description);
              const groupBadgeText: string = translateOrKeep(perm.group);

              return (
                <button
                  key={perm.permission}
                  type="button"
                  disabled={!isGrantable}
                  aria-disabled={!isGrantable}
                  // Which one is picked, for a screen reader as for the eye.
                  aria-pressed={isSelected}
                  className={`w-full text-left px-4 py-2.5 border-b border-gray-100 transition-colors ${
                    !isGrantable
                      ? "bg-gray-50 text-gray-500"
                      : isSelected
                        ? "bg-indigo-50 border-l-2 border-l-indigo-500"
                        : ""
                  } ${getHandDrawnButtonStateClassName({
                    isLocked: !isGrantable,
                    holdsItsReason: true,
                    hoverClassName: isSelected ? "" : "hover:bg-gray-50",
                  })}`}
                  onClick={() => {
                    handlePermissionClick(perm);
                  }}
                >
                  <div className="flex items-start gap-2.5">
                    {isMultiSelect && (
                      <span
                        aria-hidden="true"
                        className={`mt-0.5 flex h-4 w-4 flex-shrink-0 items-center justify-center rounded border ${
                          isSelected
                            ? "border-indigo-600 bg-indigo-600 text-white"
                            : !isGrantable
                              ? "border-gray-300 bg-gray-100"
                              : "border-gray-300 bg-white"
                        }`}
                      >
                        {isSelected ? (
                          <Icon icon={IconProp.Check} className="h-3 w-3" />
                        ) : (
                          <></>
                        )}
                      </span>
                    )}
                    <div className="flex-1 min-w-0">
                      <div
                        className={`text-sm font-medium ${
                          !isGrantable
                            ? "text-gray-500"
                            : isSelected
                              ? "text-indigo-700"
                              : "text-gray-900"
                        }`}
                      >
                        {titleText}
                      </div>
                      <div className="text-xs text-gray-500 mt-0.5">
                        {descriptionText}
                      </div>
                      {!isGrantable && (
                        <div
                          className="mt-1 inline-flex items-center gap-1 text-xs text-gray-500"
                          data-testid={`permission-picker-locked-${perm.permission}`}
                        >
                          <Icon
                            icon={IconProp.Lock}
                            className="h-3.5 w-3.5 flex-shrink-0 text-gray-500"
                          />
                          <span>{notGrantableText}</span>
                        </div>
                      )}
                    </div>
                    {isSearching && (
                      <span className="inline-flex items-center rounded bg-gray-100 px-1.5 py-0.5 text-xs text-gray-600 flex-shrink-0">
                        {groupBadgeText}
                      </span>
                    )}
                  </div>
                </button>
              );
            })}
          </div>
        </div>
      </div>

      {props.error && <FieldError message={props.error} announce="none" />}
    </div>
  );
};

export default PermissionPicker;
