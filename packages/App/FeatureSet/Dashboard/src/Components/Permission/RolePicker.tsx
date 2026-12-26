import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import {
  DEFAULT_ROLE_LEVEL,
  ROLE_LEVEL_TITLES,
  ROLE_LEVELS,
  ROLE_REACH_TITLES,
  ROLE_REACHES,
  RoleAreaId,
  RoleLevel,
  RoleReach,
} from "./RoleCatalog";
import {
  getAreaRoleAtLevel,
  getRolePickerAreas,
  getRolePickerRoles,
  getWholeProjectPickerRoles,
  ROLE_PICKER_FIELD_TITLE,
  ROLE_PICKER_LEVEL_LABEL,
  ROLE_PICKER_PICK_AN_AREA,
  ROLE_PICKER_PICK_AN_AREA_HINT,
  ROLE_PICKER_SEARCH_PLACEHOLDER,
  RolePickerArea,
  RolePickerRole,
  searchRolePickerRoles,
} from "./RolePickerOptions";
import IconProp from "Common/Types/Icon/IconProp";
import Permission from "Common/Types/Permission";
import { BUTTON_DISABLED_CLASS_NAME } from "Common/UI/Components/Button/ButtonStates";
import Icon from "Common/UI/Components/Icon/Icon";
import ViewSwitch, {
  ViewSwitchOption,
} from "Common/UI/Components/ViewSwitch/ViewSwitch";
import GrantablePermission from "Common/UI/Utils/GrantablePermission";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  KeyboardEvent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * THE ROLE PICKER OF ADD A ROLE: THE WHOLE PROJECT, OR ONE AREA OF IT.
 *
 * It replaced forty look-alike cards - "This is very confusing. it gives a
 * lot of information to the user" (the maintainer) - with the two questions
 * every built-in role answers (RoleCatalog):
 *
 *   - Whole project | One area, a switch at the top, on Whole project to
 *     start with: Project Owner, Project Admin, Project Member and Viewer,
 *     one row each with what the role is for in one line;
 *   - One area: twelve tiles, one per area, each with its product's icon,
 *     and under them a panel with an Admin | Member | Viewer switch. Before
 *     a tile is picked the panel says what to do (pick an area, then a
 *     level); picking one picks the area's role at the level on the switch
 *     - Member to start with - and the panel names it with its line. The
 *     switch then changes the level in place.
 *
 * What is picked is always on screen, and is what Add Role adds: switching
 * between the two answers keeps each one's own pick, so going back finds
 * it, and an answer with nothing picked yet adds nothing. Like the cards
 * it replaced, it says a role is missing only once Add Role is pressed,
 * not when focus moves on: a line appearing under the picker while a tile
 * is pressed would move the tile from under the pointer.
 *
 * Nothing a pick changes moves the dialog, which is centred on a desktop
 * and rises from the bottom of a phone, so whatever grew under a row or a
 * tile moved it: every row keeps its check's room, the panel under the
 * tiles is as tall as the longest thing it can say in the reader's
 * language, and where the form folds a Scope under More fields for some
 * roles, the picker keeps that line's room until it is drawn.
 *
 * A search box beside the switch finds any role by its name, area, level or
 * line (RolePickerOptions.searchRolePickerRoles): Enter picks the first
 * match, the down arrow moves into the matches, Escape clears it - without
 * closing the dialog. While it lists matches neither answer is pressed, and
 * a pick made there shows where it lives once the search is cleared.
 *
 * Each list is a group of the browser's own radio buttons, kept out of
 * sight but focusable, so Tab reaches each group once, the arrow keys move
 * through it, and a screen reader hears a role's name with its line. On a
 * phone the switch and the search stack, the tiles go two to a row, and
 * the level switch moves under the pick.
 *
 * The roles and what they grant are Common/Types/Permission's; the picker
 * hands back the role's stored value (IncidentMember), as the cards did.
 */

export interface ComponentProps {
  // The role picked, or nothing.
  value?: Permission | string | null | undefined;
  onChange: (value: Permission | null) => void;
  // Multi-select mode (#20360): lets users add or block several roles at once.
  isMultiSelect?: boolean | undefined;
  selectedRoles?: ReadonlyArray<Permission> | undefined;
  onMultiChange?: ((values: Array<Permission>) => void) | undefined;
  // Enforce GrantablePermission ceiling inline (defaults to snapshot presence in multi-select).
  enforceGrantCeiling?: boolean | undefined;
  // Roles not offered: a custom role leaves out Project Owner.
  excludeRoles?: ReadonlyArray<Permission> | undefined;
  /*
   * The answer it opens on when nothing is picked yet: Whole project, or
   * One area where an area's role is what is usually added (a custom
   * role's permissions, a team's block permissions).
   */
  startOn?: RoleReach | undefined;
  error?: string | undefined;
  /*
   * Keeps the room of the form's More fields line under the picker while
   * the form does not draw it. A team's and a custom role's Add Role fold
   * the Scope there, for a role that takes one: without the room, the first
   * pick - and every move between a role that takes a scope and one that
   * does not (Project Admin, Settings, Billing) - grew or shrank the dialog,
   * and moved the rows and tiles from under the pointer.
   */
  keepsMoreFieldsRoom?: boolean | undefined;
  dataTestId?: string | undefined;
}

const ROLE_NOT_GRANTABLE_REASON: string = translationKey(
  "Only someone who holds this role, or a Project Owner, can grant it.",
);

// The switch's test id, and its two buttons': `${id}-${RoleReach}`.
export const ROLE_PICKER_REACH_TEST_ID: string = "role-picker-reach";
export const ROLE_PICKER_LEVEL_TEST_ID: string = "role-picker-level";
export const ROLE_PICKER_SEARCH_TEST_ID: string = "role-picker-search";

// A role's row - in Whole project, or among the search's matches.
export const getRolePickerRoleTestId: (permission: string) => string = (
  permission: string,
): string => {
  return `role-picker-role-${permission}`;
};

// An area's tile in One area.
export const getRolePickerAreaTestId: (areaId: string) => string = (
  areaId: string,
): string => {
  return `role-picker-area-${areaId}`;
};

// What the panel under the tiles says: a role's name and line, or the hint.
interface PanelWords {
  heading: string;
  line: string;
  isRole: boolean;
}

// The keyboard's focus ring, drawn round the row or tile of a focused radio.
const FOCUS_RING: string =
  "has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-indigo-500";

/*
 * A row or tile picked, and one at rest. Under the pointer a resting one
 * only greys a little: an accent border on hover made the tile under the
 * pointer look picked beside the one that was.
 */
const CHOICE_PICKED: string = "border-indigo-500 bg-indigo-50/50";
const CHOICE_AT_REST: string =
  "border-gray-200 bg-white hover:border-gray-300 hover:bg-gray-50";

/*
 * From sm up, the search's matches scroll inside the answers' room: a
 * centred dialog that grew and shrank with each letter typed moved the
 * search box from under the caret. The room's edge leaves the keyboard's
 * focus ring 4 px; its foot fades out, so a list cut there reads as one
 * that goes on, and the last match scrolls clear of the fade. On a phone
 * the sheet's body scrolls them as one.
 */
const SEARCH_RESULTS_IN_ROOM: string =
  "sm:absolute sm:inset-0 sm:-m-1 sm:overflow-y-auto sm:overscroll-contain sm:p-1 sm:pb-6 sm:[mask-image:linear-gradient(to_bottom,black_calc(100%-1.5rem),transparent)]";

/*
 * The room the form's More fields line takes under the picker - its line
 * of text and the gap above it (FoldedSection's line, BasicForm's row gap) -
 * kept while the line is not drawn (keepsMoreFieldsRoom). A flex column, so
 * the margin of the error said inside it stays inside it.
 */
const MORE_FIELDS_ROOM: string = "flex min-h-10 flex-col";

const RolePicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const baseId: string = useId();
  const searchRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const resultsRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  const translate: (english: string) => string = (english: string): string => {
    return translator.translateText(english) || english;
  };

  const roles: Array<RolePickerRole> = useMemo(() => {
    return getRolePickerRoles(props.excludeRoles);
  }, [props.excludeRoles]);

  const wholeProjectRoles: Array<RolePickerRole> = useMemo(() => {
    return getWholeProjectPickerRoles(roles);
  }, [roles]);

  const areas: Array<RolePickerArea> = useMemo(() => {
    return getRolePickerAreas(roles);
  }, [roles]);

  // Every role a tile can pick: what the panel under the tiles can name.
  const areaRoles: Array<RolePickerRole> = useMemo(() => {
    return roles.filter((role: RolePickerRole): boolean => {
      return role.place?.reach === RoleReach.OneArea;
    });
  }, [roles]);

  const findRole: (
    permission: Permission | string | null | undefined,
  ) => RolePickerRole | null = (
    permission: Permission | string | null | undefined,
  ): RolePickerRole | null => {
    return (
      roles.find((role: RolePickerRole): boolean => {
        return role.permission === permission;
      }) || null
    );
  };

  const isWholeProjectRole: (role: RolePickerRole) => boolean = (
    role: RolePickerRole,
  ): boolean => {
    return !role.place || role.place.reach === RoleReach.WholeProject;
  };

  const initialRole: RolePickerRole | null = findRole(props.value);

  const isMultiSelect: boolean = Boolean(props.isMultiSelect);
  const shouldEnforceGrantCeiling: boolean = isMultiSelect
    ? props.enforceGrantCeiling ?? PermissionGate.hasPermissionSnapshot()
    : Boolean(props.enforceGrantCeiling);

  const [selectedList, setSelectedList] = useState<Array<Permission>>(
    (): Array<Permission> => {
      if (props.selectedRoles) {
        return [...props.selectedRoles];
      }

      return initialRole ? [initialRole.permission] : [];
    },
  );

  useEffect(() => {
    if (props.selectedRoles) {
      setSelectedList([...props.selectedRoles]);
    }
  }, [props.selectedRoles]);

  const [reach, setReach] = useState<RoleReach>((): RoleReach => {
    if (initialRole) {
      return isWholeProjectRole(initialRole)
        ? RoleReach.WholeProject
        : RoleReach.OneArea;
    }

    return props.startOn || RoleReach.WholeProject;
  });

  // Each answer keeps its own pick, so switching back finds it.
  const [wholeProjectPick, setWholeProjectPick] = useState<Permission | null>(
    (): Permission | null => {
      return initialRole && isWholeProjectRole(initialRole)
        ? initialRole.permission
        : null;
    },
  );

  const [areaId, setAreaId] = useState<RoleAreaId | null>(
    (): RoleAreaId | null => {
      return initialRole?.place?.area?.id || null;
    },
  );

  const [level, setLevel] = useState<RoleLevel>((): RoleLevel => {
    return initialRole?.place?.level || DEFAULT_ROLE_LEVEL;
  });

  const [search, setSearch] = useState<string>("");

  const isRoleGrantable: (permission: Permission) => boolean = (
    permission: Permission,
  ): boolean => {
    if (!shouldEnforceGrantCeiling) {
      return true;
    }

    if (permission === props.value) {
      return true;
    }

    if (isMultiSelect && selectedList.includes(permission)) {
      return true;
    }

    return GrantablePermission.canCurrentUserGrant(permission);
  };

  const commitMultiSelection: (next: Array<Permission>) => void = (
    next: Array<Permission>,
  ): void => {
    setSelectedList(next);
    props.onMultiChange?.(next);
    props.onChange(next[0] || null);
  };

  const findSelectedRoleForArea: (
    targetAreaId: RoleAreaId,
  ) => RolePickerRole | null = (
    targetAreaId: RoleAreaId,
  ): RolePickerRole | null => {
    for (const permission of selectedList) {
      const match: RolePickerRole | null = findRole(permission);

      if (match?.place?.area?.id === targetAreaId) {
        return match;
      }
    }

    return null;
  };

  /*
   * A value set from outside - Edit opening on a row's role - shows where
   * it lives. An empty value changes nothing: it is what an answer with no
   * pick hands back.
   */
  useEffect(() => {
    if (isMultiSelect) {
      return;
    }

    const role: RolePickerRole | null = findRole(props.value);

    if (!role) {
      return;
    }

    if (isWholeProjectRole(role)) {
      setReach(RoleReach.WholeProject);
      setWholeProjectPick(role.permission);
      return;
    }

    setReach(RoleReach.OneArea);
    setAreaId(role.place?.area?.id || null);
    setLevel(role.place?.level || DEFAULT_ROLE_LEVEL);
  }, [props.value, roles, isMultiSelect]);

  const pickedArea: RolePickerArea | null =
    areas.find((entry: RolePickerArea): boolean => {
      return entry.area.id === areaId;
    }) || null;

  const searchResults: Array<RolePickerRole> = useMemo(() => {
    return searchRolePickerRoles(roles, search, translate);
  }, [roles, search, translator]);

  const isSearching: boolean = search.trim().length > 0;

  // The role an answer adds as it stands: its pick, or nothing.
  const getPickOf: (answer: RoleReach) => Permission | null = (
    answer: RoleReach,
  ): Permission | null => {
    if (answer === RoleReach.WholeProject) {
      return wholeProjectPick;
    }

    if (!pickedArea) {
      return null;
    }

    return getAreaRoleAtLevel(pickedArea, level)?.permission || null;
  };

  const pickReach: (answer: RoleReach) => void = (answer: RoleReach): void => {
    setReach(answer);
    setSearch("");

    if (!isMultiSelect) {
      props.onChange(getPickOf(answer));
    }
  };

  const pickWholeProjectRole: (permission: Permission) => void = (
    permission: Permission,
  ): void => {
    if (!isRoleGrantable(permission)) {
      return;
    }

    setReach(RoleReach.WholeProject);

    if (isMultiSelect) {
      const exists: boolean = selectedList.includes(permission);
      const next: Array<Permission> = exists
        ? selectedList.filter((item: Permission): boolean => {
            return item !== permission;
          })
        : [...selectedList, permission];
      commitMultiSelection(next);
      return;
    }

    setWholeProjectPick(permission);
    props.onChange(permission);
  };

  const pickArea: (entry: RolePickerArea) => void = (
    entry: RolePickerArea,
  ): void => {
    if (isMultiSelect) {
      const existingRole: RolePickerRole | null = findSelectedRoleForArea(
        entry.area.id,
      );

      if (existingRole) {
        if (entry.area.id === areaId) {
          const next: Array<Permission> = selectedList.filter(
            (item: Permission): boolean => {
              return item !== existingRole.permission;
            },
          );
          setAreaId(null);
          commitMultiSelection(next);
          return;
        }

        setReach(RoleReach.OneArea);
        setAreaId(entry.area.id);
        setLevel(existingRole.place?.level || DEFAULT_ROLE_LEVEL);
        return;
      }

      const pick: { permission: Permission; level: RoleLevel } | null =
        getAreaRoleAtLevel(entry, level);

      if (!pick || !isRoleGrantable(pick.permission)) {
        return;
      }

      setReach(RoleReach.OneArea);
      setAreaId(entry.area.id);
      setLevel(pick.level);
      commitMultiSelection([...selectedList, pick.permission]);
      return;
    }

    const pick: { permission: Permission; level: RoleLevel } | null =
      getAreaRoleAtLevel(entry, level);

    if (!pick || !isRoleGrantable(pick.permission)) {
      return;
    }

    setReach(RoleReach.OneArea);
    setAreaId(entry.area.id);
    setLevel(pick.level);
    props.onChange(pick.permission);
  };

  const pickLevel: (newLevel: RoleLevel) => void = (
    newLevel: RoleLevel,
  ): void => {
    if (!pickedArea) {
      setLevel(newLevel);
      return;
    }

    const pick: { permission: Permission; level: RoleLevel } | null =
      getAreaRoleAtLevel(pickedArea, newLevel);

    if (!pick) {
      return;
    }

    if (isMultiSelect) {
      const existingRole: RolePickerRole | null = findSelectedRoleForArea(
        pickedArea.area.id,
      );

      if (existingRole) {
        if (
          existingRole.permission !== pick.permission &&
          !isRoleGrantable(pick.permission)
        ) {
          return;
        }

        const next: Array<Permission> = selectedList.map(
          (item: Permission): Permission => {
            return item === existingRole.permission ? pick.permission : item;
          },
        );
        setLevel(pick.level);
        commitMultiSelection(next);
        return;
      }

      if (!isRoleGrantable(pick.permission)) {
        return;
      }

      setLevel(pick.level);
      commitMultiSelection([...selectedList, pick.permission]);
      return;
    }

    if (!isRoleGrantable(pick.permission)) {
      return;
    }

    setLevel(pick.level);
    props.onChange(pick.permission);
  };

  // A match picked: it is picked where it lives, and the matches stay.
  const pickRole: (role: RolePickerRole) => void = (
    role: RolePickerRole,
  ): void => {
    if (!isRoleGrantable(role.permission)) {
      return;
    }

    if (isWholeProjectRole(role)) {
      pickWholeProjectRole(role.permission);
      return;
    }

    if (isMultiSelect) {
      const exists: boolean = selectedList.includes(role.permission);

      if (exists) {
        const next: Array<Permission> = selectedList.filter(
          (item: Permission): boolean => {
            return item !== role.permission;
          },
        );
        commitMultiSelection(next);
        return;
      }

      const targetAreaId: RoleAreaId | undefined = role.place?.area?.id;
      const existingAreaRole: RolePickerRole | null = targetAreaId
        ? findSelectedRoleForArea(targetAreaId)
        : null;
      const next: Array<Permission> = existingAreaRole
        ? selectedList.map((item: Permission): Permission => {
            return item === existingAreaRole.permission
              ? role.permission
              : item;
          })
        : [...selectedList, role.permission];

      setReach(RoleReach.OneArea);
      setAreaId(targetAreaId || null);
      setLevel(role.place?.level || DEFAULT_ROLE_LEVEL);
      commitMultiSelection(next);
      return;
    }

    setReach(RoleReach.OneArea);
    setAreaId(role.place?.area?.id || null);
    setLevel(role.place?.level || DEFAULT_ROLE_LEVEL);
    props.onChange(role.permission);
  };

  const removeMultiRole: (permission: Permission) => void = (
    permission: Permission,
  ): void => {
    const next: Array<Permission> = selectedList.filter(
      (item: Permission): boolean => {
        return item !== permission;
      },
    );
    commitMultiSelection(next);
  };

  const clearAllMultiRoles: () => void = (): void => {
    setWholeProjectPick(null);
    setAreaId(null);
    commitMultiSelection([]);
  };

  const clearSearch: () => void = (): void => {
    setSearch("");
    searchRef.current?.focus();
  };

  const focusFirstMatch: () => void = (): void => {
    const radios: Array<HTMLInputElement> = Array.from(
      resultsRef.current?.querySelectorAll<HTMLInputElement>(
        "input[type='radio']",
      ) || [],
    );

    (
      radios.find((radio: HTMLInputElement): boolean => {
        return radio.checked;
      }) || radios[0]
    )?.focus();
  };

  const onSearchKeyDown: (event: KeyboardEvent<HTMLInputElement>) => void = (
    event: KeyboardEvent<HTMLInputElement>,
  ): void => {
    if (event.key === "Escape" && search.length > 0) {
      // Clears the search; the dialog stays open.
      event.preventDefault();
      event.stopPropagation();
      setSearch("");
      return;
    }

    if (event.key === "Enter") {
      // Never the form's own Enter: the first match is the answer.
      event.preventDefault();

      if (searchResults[0]) {
        pickRole(searchResults[0]);
      }

      return;
    }

    if (event.key === "ArrowDown" && searchResults.length > 0) {
      event.preventDefault();
      focusFirstMatch();
    }
  };

  const reachOptions: Array<ViewSwitchOption<RoleReach>> = ROLE_REACHES.map(
    (answer: RoleReach): ViewSwitchOption<RoleReach> => {
      return {
        value: answer,
        label: ROLE_REACH_TITLES[answer],
      };
    },
  );

  /*
   * A role as a row: its icon, its name and its line, the radio out of
   * sight. A ghost row keeps the room of an answer that is not on screen
   * (renderGhost): the same box, with no radio, ids or test ids.
   */
  const renderRoleRow: (
    role: RolePickerRole,
    groupName: string,
    onPick: (role: RolePickerRole) => void,
    isGhost?: boolean,
  ) => ReactElement = (
    role: RolePickerRole,
    groupName: string,
    onPick: (role: RolePickerRole) => void,
    isGhost?: boolean,
  ): ReactElement => {
    const isChecked: boolean = !isGhost && props.value === role.permission;
    const titleId: string | undefined = isGhost
      ? undefined
      : `${groupName}-${role.permission}-title`;
    const summaryId: string | undefined = isGhost
      ? undefined
      : `${groupName}-${role.permission}-summary`;

    return (
      <label
        key={role.permission}
        data-testid={
          isGhost ? undefined : getRolePickerRoleTestId(role.permission)
        }
        data-checked={isChecked ? "true" : "false"}
        className={`flex cursor-pointer items-start gap-3 rounded-lg border px-3 py-2.5 transition-colors duration-150 ${FOCUS_RING} ${
          isChecked ? CHOICE_PICKED : CHOICE_AT_REST
        }`}
      >
        {isGhost ? (
          <></>
        ) : (
          <input
            type="radio"
            className="sr-only"
            name={groupName}
            value={role.permission}
            checked={isChecked}
            aria-labelledby={titleId}
            aria-describedby={summaryId}
            onChange={() => {
              onPick(role);
            }}
            onFocus={(event: React.FocusEvent<HTMLInputElement>) => {
              /*
               * The radio is a pixel at the row's top, so the browser
               * scrolls only that into view: the arrow keys left a match
               * half under the foot of the search's list. Its whole row.
               */
              const row: HTMLElement | null =
                event.currentTarget.closest("label");

              if (row && typeof row.scrollIntoView === "function") {
                row.scrollIntoView({ block: "nearest" });
              }
            }}
          />
        )}
        <div
          className={`flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-md ${
            isChecked ? "bg-indigo-100" : "bg-gray-100"
          }`}
        >
          <Icon
            icon={role.icon}
            className={`h-4 w-4 ${
              isChecked ? "text-indigo-600" : "text-gray-600"
            }`}
          />
        </div>
        <div className="min-w-0 flex-1">
          <span
            id={titleId}
            className="block break-words text-sm font-medium text-gray-900"
          >
            {translate(role.title)}
          </span>
          <span
            id={summaryId}
            className="mt-0.5 block break-words text-sm text-gray-500"
          >
            {translate(role.summary)}
          </span>
        </div>
        {/*
         * The check's room is kept on every row, so a row's line wraps the
         * same picked or not: a long one (Project Admin's) wrapped onto a
         * second line once picked, and the dialog grew under the pointer.
         */}
        <div
          className="h-5 w-5 flex-shrink-0"
          data-testid={isGhost ? undefined : "role-picker-role-check"}
        >
          {isChecked ? (
            <Icon
              icon={IconProp.CheckCircle}
              className="h-5 w-5 text-indigo-500"
            />
          ) : (
            <></>
          )}
        </div>
      </label>
    );
  };

  const renderMultiRoleRow: (
    role: RolePickerRole,
    groupName: string,
    onPick: (role: RolePickerRole) => void,
  ) => ReactElement = (
    role: RolePickerRole,
    groupName: string,
    onPick: (role: RolePickerRole) => void,
  ): ReactElement => {
    const isChecked: boolean = selectedList.includes(role.permission);
    const isGrantable: boolean = isRoleGrantable(role.permission);
    const titleId: string = `${groupName}-${role.permission}-title`;
    const summaryId: string = `${groupName}-${role.permission}-summary`;

    return (
      <label
        key={role.permission}
        data-testid={getRolePickerRoleTestId(role.permission)}
        data-checked={isChecked ? "true" : "false"}
        aria-disabled={!isGrantable}
        className={`flex items-start gap-3 rounded-lg border px-3 py-2.5 transition-colors duration-150 ${FOCUS_RING} ${
          !isGrantable
            ? `${BUTTON_DISABLED_CLASS_NAME} border-gray-200 bg-gray-50 text-gray-500`
            : isChecked
              ? `cursor-pointer ${CHOICE_PICKED}`
              : `cursor-pointer ${CHOICE_AT_REST}`
        }`}
      >
        <input
          type="checkbox"
          className="sr-only"
          name={groupName}
          value={role.permission}
          checked={isChecked}
          disabled={!isGrantable}
          aria-labelledby={titleId}
          aria-describedby={summaryId}
          onChange={() => {
            onPick(role);
          }}
          onFocus={(event: React.FocusEvent<HTMLInputElement>) => {
            const row: HTMLElement | null =
              event.currentTarget.closest("label");

            if (row && typeof row.scrollIntoView === "function") {
              row.scrollIntoView({ block: "nearest" });
            }
          }}
        />
        <span
          aria-hidden="true"
          className={`mt-1.5 flex h-4 w-4 flex-shrink-0 items-center justify-center rounded border ${
            isChecked
              ? "border-indigo-600 bg-indigo-600 text-white"
              : !isGrantable
                ? "border-gray-300 bg-gray-100"
                : "border-gray-300 bg-white"
          }`}
        >
          {isChecked ? (
            <Icon icon={IconProp.Check} className="h-3 w-3" />
          ) : (
            <></>
          )}
        </span>
        <div
          className={`flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-md ${
            isChecked ? "bg-indigo-100" : "bg-gray-100"
          }`}
        >
          <Icon
            icon={role.icon}
            className={`h-4 w-4 ${
              isChecked ? "text-indigo-600" : "text-gray-600"
            }`}
          />
        </div>
        <div className="min-w-0 flex-1">
          <span
            id={titleId}
            className={`block break-words text-sm font-medium ${
              !isGrantable ? "text-gray-500" : "text-gray-900"
            }`}
          >
            {translate(role.title)}
          </span>
          <span
            id={summaryId}
            className="mt-0.5 block break-words text-sm text-gray-500"
          >
            {translate(role.summary)}
          </span>
          {!isGrantable ? (
            <span
              className="mt-1 inline-flex items-center gap-1 text-xs text-gray-500"
              data-testid={`role-picker-locked-${role.permission}`}
            >
              <Icon
                icon={IconProp.Lock}
                className="h-3.5 w-3.5 flex-shrink-0 text-gray-500"
              />
              <span>{translate(ROLE_NOT_GRANTABLE_REASON)}</span>
            </span>
          ) : (
            <></>
          )}
        </div>
        <div
          className="h-5 w-5 flex-shrink-0"
          data-testid="role-picker-role-check"
        >
          {isChecked ? (
            <Icon
              icon={IconProp.CheckCircle}
              className="h-5 w-5 text-indigo-500"
            />
          ) : (
            <></>
          )}
        </div>
      </label>
    );
  };

  const renderWholeProject: (isGhost?: boolean) => ReactElement = (
    isGhost?: boolean,
  ): ReactElement => {
    if (isMultiSelect && !isGhost) {
      return (
        <div
          role="group"
          aria-label={translate(ROLE_REACH_TITLES[RoleReach.WholeProject])}
          className="space-y-2"
          data-testid="role-picker-whole-project"
        >
          {wholeProjectRoles.map((role: RolePickerRole): ReactElement => {
            return renderMultiRoleRow(
              role,
              `${baseId}-whole-project`,
              (picked: RolePickerRole): void => {
                pickWholeProjectRole(picked.permission);
              },
            );
          })}
        </div>
      );
    }

    return (
      <div
        role={isGhost ? undefined : "radiogroup"}
        aria-label={
          isGhost
            ? undefined
            : translate(ROLE_REACH_TITLES[RoleReach.WholeProject])
        }
        className="space-y-2"
        data-testid={isGhost ? undefined : "role-picker-whole-project"}
      >
        {wholeProjectRoles.map((role: RolePickerRole): ReactElement => {
          return renderRoleRow(
            role,
            `${baseId}-whole-project`,
            (picked: RolePickerRole): void => {
              pickWholeProjectRole(picked.permission);
            },
            isGhost,
          );
        })}
      </div>
    );
  };

  // The panel's words before an area is picked: what to do.
  const hintWords: PanelWords = {
    heading: translate(ROLE_PICKER_PICK_AN_AREA),
    line: translate(ROLE_PICKER_PICK_AN_AREA_HINT),
    isRole: false,
  };

  // The panel's words for a role: its name and its line.
  const getRoleWords: (role: RolePickerRole) => PanelWords = (
    role: RolePickerRole,
  ): PanelWords => {
    return {
      heading: translate(role.title),
      line: translate(role.summary),
      isRole: true,
    };
  };

  /*
   * What the panel under the tiles says - a role's name and its line, or
   * the hint - with the test ids only where it is said on screen.
   */
  const renderPanelText: (
    words: PanelWords,
    isOnScreen: boolean,
  ) => Array<ReactElement> = (
    words: PanelWords,
    isOnScreen: boolean,
  ): Array<ReactElement> => {
    return [
      <span
        key="heading"
        className={`block break-words text-sm font-medium ${
          words.isRole ? "text-gray-900" : "text-gray-500"
        }`}
        data-testid={isOnScreen ? "role-picker-picked-title" : undefined}
      >
        {words.heading}
      </span>,
      <span
        key="line"
        className="mt-0.5 block break-words text-sm text-gray-500"
        data-testid={isOnScreen ? "role-picker-picked-summary" : undefined}
      >
        {words.line}
      </span>,
    ];
  };

  /*
   * Under the tiles, always: the role an area adds, with the level switch
   * beside it. Before an area is picked it says what to do - pick an area,
   * then a level - and the switch already works, so a level chosen first
   * is the one the area gets. Picking only changes what the panel says:
   * nothing moves, and the dialog does not jump.
   */
  const renderPickedAreaRole: (isGhost?: boolean) => ReactElement = (
    isGhost?: boolean,
  ): ReactElement => {
    const pick: { permission: Permission; level: RoleLevel } | null =
      pickedArea && !isGhost ? getAreaRoleAtLevel(pickedArea, level) : null;
    const role: RolePickerRole | null = pick ? findRole(pick.permission) : null;

    const levelChoices: Array<RoleLevel> = pickedArea
      ? pickedArea.levels
      : ROLE_LEVELS.filter((option: RoleLevel): boolean => {
          return areas.some((entry: RolePickerArea): boolean => {
            return entry.levels.includes(option);
          });
        });

    return (
      <div
        className={`mt-3 flex flex-col gap-3 rounded-lg border p-3 sm:flex-row sm:items-center sm:justify-between ${
          role
            ? "border-indigo-200 bg-indigo-50/50"
            : "border-dashed border-gray-300 bg-white"
        }`}
        data-testid={isGhost ? undefined : "role-picker-picked"}
        data-picked={role ? "true" : "false"}
      >
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <div
            className={`flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-md ${
              role ? "bg-indigo-100" : "bg-gray-100"
            }`}
          >
            <Icon
              icon={pickedArea ? pickedArea.area.icon : IconProp.Squares}
              className={`h-4 w-4 ${role ? "text-indigo-600" : "text-gray-400"}`}
            />
          </div>
          {/*
           * One cell holds what the panel says and, out of sight under it,
           * all it could say - every area role's name and line, and the
           * hint - so the panel is as tall as the longest of them, in the
           * reader's language at this width, and never grows or shrinks as
           * the pick changes. A line of one row and one of four (German, on
           * a phone) each moved the dialog under the pointer.
           */}
          <div
            className="grid min-w-0 flex-1"
            data-testid={isGhost ? undefined : "role-picker-picked-text"}
          >
            {[hintWords, ...areaRoles.map(getRoleWords)].map(
              (words: PanelWords, index: number): ReactElement => {
                return (
                  <div
                    key={index}
                    aria-hidden="true"
                    className="invisible col-start-1 row-start-1 min-w-0"
                    data-testid={
                      isGhost ? undefined : "role-picker-picked-room"
                    }
                  >
                    {renderPanelText(words, false)}
                  </div>
                );
              },
            )}
            {/* Read out as it changes: a new level is a new role. */}
            <div
              className="col-start-1 row-start-1 flex min-w-0 flex-col justify-center"
              aria-live={isGhost ? undefined : "polite"}
            >
              {renderPanelText(role ? getRoleWords(role) : hintWords, !isGhost)}
            </div>
          </div>
        </div>
        {levelChoices.length > 1 ? (
          <ViewSwitch<RoleLevel>
            options={levelChoices.map(
              (option: RoleLevel): ViewSwitchOption<RoleLevel> => {
                return {
                  value: option,
                  label: ROLE_LEVEL_TITLES[option],
                };
              },
            )}
            value={pick ? pick.level : level}
            onChange={pickLevel}
            ariaLabel={ROLE_PICKER_LEVEL_LABEL}
            dataTestId={
              isGhost
                ? `${ROLE_PICKER_LEVEL_TEST_ID}-room`
                : ROLE_PICKER_LEVEL_TEST_ID
            }
            fillWidthOnPhone={true}
          />
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderOneArea: (isGhost?: boolean) => ReactElement = (
    isGhost?: boolean,
  ): ReactElement => {
    const groupName: string = `${baseId}-areas`;
    const useMulti: boolean = isMultiSelect && !isGhost;

    return (
      <div>
        <div
          role={isGhost ? undefined : useMulti ? "group" : "radiogroup"}
          aria-label={
            isGhost
              ? undefined
              : translate(ROLE_REACH_TITLES[RoleReach.OneArea])
          }
          className="grid grid-cols-2 gap-2 sm:grid-cols-3"
          data-testid={isGhost ? undefined : "role-picker-areas"}
        >
          {areas.map((entry: RolePickerArea): ReactElement => {
            if (useMulti) {
              const selectedForArea: RolePickerRole | null =
                findSelectedRoleForArea(entry.area.id);
              const isChecked: boolean = Boolean(selectedForArea);
              const targetPick: {
                permission: Permission;
                level: RoleLevel;
              } | null = getAreaRoleAtLevel(entry, level);
              const isGrantable: boolean =
                isChecked ||
                Boolean(targetPick && isRoleGrantable(targetPick.permission));
              const levelLabel: string | null = selectedForArea?.place?.level
                ? translate(ROLE_LEVEL_TITLES[selectedForArea.place.level])
                : null;

              return (
                <label
                  key={entry.area.id}
                  data-testid={getRolePickerAreaTestId(entry.area.id)}
                  data-checked={isChecked ? "true" : "false"}
                  aria-disabled={!isGrantable}
                  className={`flex min-h-[44px] items-center gap-2.5 rounded-lg border px-3 py-2 transition-colors duration-150 ${FOCUS_RING} ${
                    !isGrantable
                      ? `${BUTTON_DISABLED_CLASS_NAME} border-gray-200 bg-gray-50 text-gray-500`
                      : isChecked
                        ? `cursor-pointer ${CHOICE_PICKED}`
                        : `cursor-pointer ${CHOICE_AT_REST}`
                  }`}
                >
                  <input
                    type="checkbox"
                    className="sr-only"
                    name={groupName}
                    value={entry.area.id}
                    checked={isChecked}
                    disabled={!isGrantable}
                    onChange={() => {
                      pickArea(entry);
                    }}
                  />
                  <Icon
                    icon={entry.area.icon}
                    className={`h-5 w-5 flex-shrink-0 ${
                      isChecked ? "text-indigo-600" : "text-gray-400"
                    }`}
                  />
                  <span className="min-w-0 flex-1 break-words text-sm font-medium text-gray-900">
                    {translate(entry.area.title)}
                    {levelLabel ? (
                      <span className="block text-xs font-normal text-indigo-600">
                        {levelLabel}
                      </span>
                    ) : (
                      <></>
                    )}
                  </span>
                  {isChecked ? (
                    <Icon
                      icon={IconProp.Check}
                      className="h-4 w-4 flex-shrink-0 text-indigo-600"
                    />
                  ) : !isGrantable ? (
                    <Icon
                      icon={IconProp.Lock}
                      className="h-3.5 w-3.5 flex-shrink-0 text-gray-400"
                    />
                  ) : (
                    <></>
                  )}
                </label>
              );
            }

            const isChecked: boolean = !isGhost && entry.area.id === areaId;

            return (
              <label
                key={entry.area.id}
                data-testid={
                  isGhost ? undefined : getRolePickerAreaTestId(entry.area.id)
                }
                data-checked={isChecked ? "true" : "false"}
                className={`flex min-h-[44px] cursor-pointer items-center gap-2.5 rounded-lg border px-3 py-2 transition-colors duration-150 ${FOCUS_RING} ${
                  isChecked ? CHOICE_PICKED : CHOICE_AT_REST
                }`}
              >
                {isGhost ? (
                  <></>
                ) : (
                  <input
                    type="radio"
                    className="sr-only"
                    name={groupName}
                    value={entry.area.id}
                    checked={isChecked}
                    onChange={() => {
                      pickArea(entry);
                    }}
                  />
                )}
                <Icon
                  icon={entry.area.icon}
                  className={`h-5 w-5 flex-shrink-0 ${
                    isChecked ? "text-indigo-600" : "text-gray-400"
                  }`}
                />
                <span className="min-w-0 break-words text-sm font-medium text-gray-900">
                  {translate(entry.area.title)}
                </span>
              </label>
            );
          })}
        </div>
        {renderPickedAreaRole(isGhost)}
      </div>
    );
  };

  /*
   * An answer that is not on screen, drawn out of sight in the body's one
   * cell (and never read out, nor reached by Tab), so the cell keeps its
   * room.
   */
  const renderGhost: (answer: ReactElement) => ReactElement = (
    answer: ReactElement,
  ): ReactElement => {
    return (
      <div
        aria-hidden="true"
        className="invisible col-start-1 row-start-1 min-w-0"
        data-testid="role-picker-body-room"
      >
        {answer}
      </div>
    );
  };

  const renderSearchResults: () => ReactElement = (): ReactElement => {
    if (searchResults.length === 0) {
      return (
        <div
          className="rounded-lg border border-dashed border-gray-300 px-4 py-6 text-center"
          data-testid="role-picker-no-results"
        >
          <p className="text-sm text-gray-500">
            {translate("Nothing matches every word you typed.")}
          </p>
          <button
            type="button"
            className="mt-2 rounded-md text-sm font-medium text-indigo-600 hover:text-indigo-500 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            onClick={clearSearch}
          >
            {translate("Clear search")}
          </button>
        </div>
      );
    }

    if (isMultiSelect) {
      return (
        <div
          ref={resultsRef}
          role="group"
          aria-label={translate(ROLE_PICKER_SEARCH_PLACEHOLDER)}
          className="space-y-2"
          data-testid="role-picker-results"
        >
          {searchResults.map((role: RolePickerRole): ReactElement => {
            return renderMultiRoleRow(role, `${baseId}-results`, pickRole);
          })}
        </div>
      );
    }

    return (
      <div
        ref={resultsRef}
        role="radiogroup"
        aria-label={translate(ROLE_PICKER_SEARCH_PLACEHOLDER)}
        className="space-y-2"
        data-testid="role-picker-results"
      >
        {searchResults.map((role: RolePickerRole): ReactElement => {
          return renderRoleRow(role, `${baseId}-results`, pickRole);
        })}
      </div>
    );
  };

  // What the form says is wrong - "Role is required." - under the picker.
  const renderError: () => ReactElement = (): ReactElement => {
    if (!props.error) {
      return <></>;
    }

    return <FieldError message={props.error} className="mt-2 text-sm" />;
  };

  const renderBody: () => ReactElement = (): ReactElement => {
    if (isSearching) {
      return renderSearchResults();
    }

    return reach === RoleReach.WholeProject
      ? renderWholeProject()
      : renderOneArea();
  };

  return (
    /*
     * On a phone the dialog is a sheet as tall as what it holds, and a
     * search's matches scroll with the sheet's body: the picker asks for the
     * whole sheet (Modal, PHONE_SHEET_FILLED_ATTRIBUTE), so a search that
     * lists more than the picks did never grows it under the caret.
     */
    <div
      data-testid={props.dataTestId || "role-picker"}
      data-fills-phone-sheet="true"
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        {/*
         * While a search lists roles from both answers, neither is pressed:
         * the list under it is the search's, and pressing one goes back to it.
         */}
        <ViewSwitch<RoleReach>
          options={reachOptions}
          value={isSearching ? null : reach}
          onChange={pickReach}
          ariaLabel={ROLE_PICKER_FIELD_TITLE}
          dataTestId={ROLE_PICKER_REACH_TEST_ID}
          fillWidthOnPhone={true}
        />
        <div className="relative w-full sm:w-56">
          <div className="pointer-events-none absolute inset-y-0 left-0 flex items-center pl-3">
            <Icon icon={IconProp.Search} className="h-4 w-4 text-gray-400" />
          </div>
          <input
            ref={searchRef}
            type="text"
            role="searchbox"
            value={search}
            autoComplete="off"
            placeholder={translate(ROLE_PICKER_SEARCH_PLACEHOLDER)}
            aria-label={translate(ROLE_PICKER_SEARCH_PLACEHOLDER)}
            data-testid={ROLE_PICKER_SEARCH_TEST_ID}
            className="block w-full rounded-md border border-gray-300 bg-white py-1.5 pl-9 pr-8 text-sm text-gray-900 placeholder-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500"
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              setSearch(event.target.value);
            }}
            onKeyDown={onSearchKeyDown}
          />
          {search.length > 0 ? (
            <button
              type="button"
              aria-label={translate("Clear search")}
              data-testid="role-picker-search-clear"
              className="absolute inset-y-0 right-0 flex items-center rounded-md pr-2.5 text-gray-400 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              onClick={clearSearch}
            >
              <Icon icon={IconProp.Close} className="h-4 w-4" />
            </button>
          ) : (
            <></>
          )}
        </div>
      </div>

      {isMultiSelect && selectedList.length > 0 ? (
        <div
          className="mt-3 rounded-lg border border-indigo-200 bg-indigo-50/50 p-2.5"
          data-testid="role-picker-selected-bar"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-gray-900">
              {translator.translatePlural(
                {
                  one: "{{count}} role selected",
                  other: "{{count}} roles selected",
                },
                selectedList.length,
              )}
            </span>
            <button
              type="button"
              className="rounded-sm text-xs font-medium text-indigo-600 hover:text-indigo-500 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              data-testid="role-picker-clear-all"
              onClick={clearAllMultiRoles}
            >
              {translate("Clear all")}
            </button>
          </div>
          <div className="mt-2 flex flex-wrap gap-1.5">
            {selectedList.map((permission: Permission): ReactElement => {
              const matched: RolePickerRole | null = findRole(permission);
              const roleTitle: string = translate(matched?.title || permission);

              return (
                <button
                  key={permission}
                  type="button"
                  className="inline-flex items-center gap-1 rounded-md border border-indigo-200 bg-white px-2 py-0.5 text-xs font-medium text-indigo-600 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  aria-label={translator.translateTemplate("Remove {{name}}", {
                    name: roleTitle,
                  })}
                  data-testid={`role-picker-selected-${permission}`}
                  onClick={() => {
                    removeMultiRole(permission);
                  }}
                >
                  <span>{roleTitle}</span>
                  <Icon
                    icon={IconProp.Close}
                    className="h-3 w-3 text-indigo-500"
                  />
                </button>
              );
            })}
          </div>
        </div>
      ) : (
        <></>
      )}

      {/*
       * The body is one cell: the answer on screen - or the search's
       * matches - and, out of sight under it, the answer that is not. The
       * cell is as tall as the taller answer in the reader's language at
       * this width, so switching answers moves nothing (on a phone the
       * sheet grew or shrank by up to a hundred pixels, and took the switch
       * just pressed with it).
       */}
      <div className="relative mt-4 grid" data-testid="role-picker-body">
        {isSearching || reach !== RoleReach.WholeProject ? (
          renderGhost(renderWholeProject(true))
        ) : (
          <></>
        )}
        {isSearching || reach !== RoleReach.OneArea ? (
          renderGhost(renderOneArea(true))
        ) : (
          <></>
        )}
        <div
          className={`col-start-1 row-start-1 min-w-0 ${
            isSearching ? SEARCH_RESULTS_IN_ROOM : ""
          }`}
          data-testid="role-picker-body-on-screen"
        >
          {renderBody()}
        </div>
      </div>

      {props.keepsMoreFieldsRoom ? (
        /*
         * The More fields line's room while the form does not draw it. A
         * missing role is said here, so pressing Add Role with nothing
         * picked does not grow the dialog either.
         */
        <div className={MORE_FIELDS_ROOM} data-testid="role-picker-room">
          {renderError()}
        </div>
      ) : (
        renderError()
      )}
    </div>
  );
};

export default RolePicker;
