import {
  NETWORK_DEVICE_ROLE_ICONS,
  NetworkDeviceRoleIcon,
  parseNetworkDeviceRoleIcon,
  suggestNetworkDeviceRoleIcon,
} from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";
import { NetworkTopologyNodeShape } from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  ROLE_ICON_GROUPS,
  ROLE_ICON_GROUP_LABELS,
  ROLE_ICON_LABELS,
  RoleIconGroup,
} from "./RoleIconOptions";
import { RoleIconImage, RoleNodeArt } from "./RoleIcon";
import { TOPOLOGY_SHAPES_IN_PICKER_ORDER } from "./TopologyShapeOptions";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useRef,
} from "react";

/*
 * The icon a device role is drawn with inside its shape on the network map
 * (#12555), as the role form asks for it: every icon at once, under four
 * headings, with the role drawn above them as the map will draw it - its
 * shape, its icon and its name - so nobody has to save the form and open
 * the map to see what they picked.
 *
 * A radio group: Tab reaches the chosen icon (or the first), the arrow keys
 * move through the icons and choose as they go, Home and End jump to either
 * end. Remove Icon takes the icon away, and the role is then drawn as its
 * shape alone, as every role was before icons.
 */

export interface RoleIconPickerProps {
  // The form's value: an icon key, or empty for no icon.
  value: string | null | undefined;
  onChange: (value: string) => void;
  // The role's name and shape as the form holds them now, for the preview.
  roleName?: string | undefined;
  shape?: unknown;
  /*
   * A new role starts on the icon its name suggests ("Kiosk", "UPS"), once,
   * when the picker opens with nothing chosen. An existing role keeps what
   * it was saved with, none included.
   */
  suggestsFromName?: boolean | undefined;
  ariaLabelledby?: string | undefined;
  ariaDescribedby?: string | undefined;
}

// The shape the form holds: a key, or a picker's {value, label}.
export function shapeOfFormValue(value: unknown): NetworkTopologyNodeShape {
  const key: unknown =
    value && typeof value === "object" && "value" in value
      ? (value as { value: unknown }).value
      : value;
  return TOPOLOGY_SHAPES_IN_PICKER_ORDER.find(
    (shape: NetworkTopologyNodeShape): boolean => {
      return shape === key;
    },
  )
    ? (key as NetworkTopologyNodeShape)
    : // The shape field's own words: "Empty draws a plain circle."
      "circle";
}

/*
 * The name under the preview, cut to what fits its 120 wide frame. By
 * character, not by UTF-16 unit, so a name ending in an emoji or a CJK
 * character outside the basic plane is never cut in half.
 */
const PREVIEW_NAME_LIMIT: number = 18;
export function previewName(name: string): string {
  const characters: Array<string> = Array.from(name);
  return characters.length > PREVIEW_NAME_LIMIT
    ? `${characters.slice(0, PREVIEW_NAME_LIMIT - 1).join("")}…`
    : name;
}

// Where the map draws a healthy device: the status green, the icon white.
const PREVIEW_FILL: string = "#16a34a";
const PREVIEW_ICON_COLOR: string = "#ffffff";

const RoleIconPicker: FunctionComponent<RoleIconPickerProps> = (
  props: RoleIconPickerProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const selected: NetworkDeviceRoleIcon | undefined =
    parseNetworkDeviceRoleIcon(props.value);
  const shape: NetworkTopologyNodeShape = shapeOfFormValue(props.shape);
  const roleName: string = (props.roleName || "").trim();
  const tileRefs: React.MutableRefObject<
    Map<NetworkDeviceRoleIcon, HTMLButtonElement>
  > = useRef<Map<NetworkDeviceRoleIcon, HTMLButtonElement>>(new Map());
  const gridPatternId: string = `role-icon-preview-dots-${useId().replace(/:/g, "")}`;

  /*
   * Once per opening, never again: the person may clear the suggestion, and
   * a picker that put it back would be arguing with them.
   */
  const hasSuggestedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  useEffect(() => {
    if (hasSuggestedRef.current || !props.suggestsFromName) {
      return;
    }
    hasSuggestedRef.current = true;
    if (selected) {
      return;
    }
    const suggestion: NetworkDeviceRoleIcon | undefined =
      suggestNetworkDeviceRoleIcon(roleName);
    if (suggestion) {
      props.onChange(suggestion);
    }
  }, []);

  const choose: (icon: NetworkDeviceRoleIcon) => void = (
    icon: NetworkDeviceRoleIcon,
  ): void => {
    props.onChange(icon);
  };

  const moveTo: (icon: NetworkDeviceRoleIcon) => void = (
    icon: NetworkDeviceRoleIcon,
  ): void => {
    choose(icon);
    tileRefs.current.get(icon)?.focus();
  };

  const onTileKeyDown: (
    event: React.KeyboardEvent<HTMLButtonElement>,
    icon: NetworkDeviceRoleIcon,
  ) => void = (
    event: React.KeyboardEvent<HTMLButtonElement>,
    icon: NetworkDeviceRoleIcon,
  ): void => {
    const index: number = NETWORK_DEVICE_ROLE_ICONS.indexOf(icon);
    const last: number = NETWORK_DEVICE_ROLE_ICONS.length - 1;
    // On a page read from the right, the next icon is to the left.
    const isRightToLeft: boolean =
      typeof window !== "undefined" &&
      window.getComputedStyle(event.currentTarget).direction === "rtl";
    let next: number | null = null;

    if (event.key === "ArrowDown") {
      next = index === last ? 0 : index + 1;
    } else if (event.key === "ArrowUp") {
      next = index === 0 ? last : index - 1;
    } else if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
      const forward: boolean = (event.key === "ArrowRight") !== isRightToLeft;
      if (forward) {
        next = index === last ? 0 : index + 1;
      } else {
        next = index === 0 ? last : index - 1;
      }
    } else if (event.key === "Home") {
      next = 0;
    } else if (event.key === "End") {
      next = last;
    }

    if (next === null) {
      return;
    }
    event.preventDefault();
    moveTo(NETWORK_DEVICE_ROLE_ICONS[next]!);
  };

  // The one tile Tab stops on: the chosen icon, or the first.
  const tabStop: NetworkDeviceRoleIcon =
    selected || NETWORK_DEVICE_ROLE_ICONS[0]!;

  // A name in the reader's words, or in English until those have loaded.
  const nameOf: (english: string) => string = (english: string): string => {
    return translator.translateText(english) || english;
  };

  const selectedLabel: string = selected
    ? nameOf(ROLE_ICON_LABELS[selected])
    : nameOf(translationKey("No icon"));

  return (
    <div className="space-y-4" data-testid="role-icon-picker">
      <div className="flex items-center gap-4">
        {/* A picture of the choice the words beside it name, so hidden from a screen reader. */}
        <svg
          viewBox="0 0 120 92"
          width={120}
          height={92}
          className="shrink-0 rounded-lg border border-gray-200"
          aria-hidden={true}
          focusable="false"
          data-testid="role-icon-preview"
        >
          <defs>
            <pattern
              id={gridPatternId}
              width={16}
              height={16}
              patternUnits="userSpaceOnUse"
            >
              <circle
                cx={1}
                cy={1}
                r={1}
                fill="var(--ou-chart-grid, #e2e8f0)"
              />
            </pattern>
          </defs>
          <rect width={120} height={92} fill={`url(#${gridPatternId})`} />
          <RoleNodeArt
            shape={shape}
            icon={selected}
            cx={60}
            cy={38}
            baseRadius={20}
            paint={{
              fill: PREVIEW_FILL,
              fillOpacity: 0.9,
              stroke: PREVIEW_FILL,
              strokeWidth: 2,
              iconColor: PREVIEW_ICON_COLOR,
            }}
          />
          {roleName ? (
            <text
              x={60}
              y={80}
              textAnchor="middle"
              fontSize={12}
              fill="var(--ou-text-secondary, #374151)"
            >
              {previewName(roleName)}
            </text>
          ) : (
            <></>
          )}
        </svg>
        <div className="min-w-0 space-y-1">
          <p className="text-xs font-medium text-gray-500">
            {translator.translateText("On the Map")}
          </p>
          <p
            className="text-sm font-semibold text-gray-900"
            data-testid="role-icon-picker-selected"
          >
            {selectedLabel}
          </p>
          {selected ? (
            <Button
              title="Remove Icon"
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              buttonSize={ButtonSize.ExtraSmall}
              onClick={() => {
                props.onChange("");
              }}
              dataTestId="role-icon-picker-clear"
            />
          ) : (
            <p className="text-xs text-gray-500">
              {translator.translateText("Drawn as its shape alone.")}
            </p>
          )}
        </div>
      </div>

      <div
        role="radiogroup"
        aria-labelledby={props.ariaLabelledby}
        aria-describedby={props.ariaDescribedby}
        className="space-y-3"
      >
        {ROLE_ICON_GROUPS.map((group: RoleIconGroup): ReactElement => {
          return (
            <div key={group.group}>
              <p className="mb-1.5 text-xs font-medium text-gray-500">
                {translator.translateText(ROLE_ICON_GROUP_LABELS[group.group])}
              </p>
              <div className="flex flex-wrap gap-1.5">
                {group.icons.map(
                  (icon: NetworkDeviceRoleIcon): ReactElement => {
                    const isSelected: boolean = icon === selected;
                    const label: string = nameOf(ROLE_ICON_LABELS[icon]);
                    return (
                      <button
                        key={icon}
                        ref={(element: HTMLButtonElement | null) => {
                          if (element) {
                            tileRefs.current.set(icon, element);
                          } else {
                            tileRefs.current.delete(icon);
                          }
                        }}
                        type="button"
                        role="radio"
                        aria-checked={isSelected}
                        aria-label={label}
                        title={label}
                        tabIndex={icon === tabStop ? 0 : -1}
                        data-role-icon-option={icon}
                        onClick={() => {
                          choose(icon);
                        }}
                        onKeyDown={(
                          event: React.KeyboardEvent<HTMLButtonElement>,
                        ) => {
                          onTileKeyDown(event, icon);
                        }}
                        className={`flex h-10 w-10 items-center justify-center rounded-md border transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11 ${
                          isSelected
                            ? "border-indigo-500 bg-indigo-50 text-indigo-700 ring-1 ring-indigo-500"
                            : "border-gray-200 bg-white text-gray-600 hover:border-gray-300 hover:bg-gray-50 hover:text-gray-900"
                        }`}
                      >
                        <RoleIconImage icon={icon} size={22} />
                      </button>
                    );
                  },
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
};

export default RoleIconPicker;
