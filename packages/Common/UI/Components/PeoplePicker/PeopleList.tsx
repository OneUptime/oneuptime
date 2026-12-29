import IconProp from "../../../Types/Icon/IconProp";
import { translateTemplate } from "../../Utils/TranslateTemplate";
import useTranslateValue from "../../Utils/Translation";
import Icon from "../Icon/Icon";
import IsolatedLine from "../IsolatedText/IsolatedLine";
import PeopleAvatar from "./PeopleAvatar";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import {
  getPeoplePickerKindDefinition,
  PeoplePickerKindDefinition,
} from "./PeoplePickerKinds";
import {
  getPeoplePickerOptionKey,
  PeoplePickerKind,
  PeoplePickerOption,
  PeoplePickerValue,
} from "./PeoplePickerTypes";
import usePeopleOptions, { PeopleOptionsLookup } from "./usePeopleOptions";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Picks drawn as chips - an avatar and a name - in the picker itself (with a
 * remove button), and read-only wherever a record shows who it names: a
 * rule's view page, a form's summary step, a monitor's criteria.
 */

export const REMOVE_PICK_TEMPLATE: string = "Remove {{name}}";

export interface PeopleChipProps {
  kind: PeoplePickerKind;
  id: string;
  // Undefined while the pick's name is still being looked up.
  option: PeoplePickerOption | undefined;
  onRemove?: (() => void) | undefined;
  disabled?: boolean | undefined;
}

export const PeopleChip: FunctionComponent<PeopleChipProps> = (
  props: PeopleChipProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const option: PeoplePickerOption | undefined = props.option;
  const definition: PeoplePickerKindDefinition = getPeoplePickerKindDefinition(
    props.kind,
  );
  const tag: string | undefined = definition.tag;
  const translatedTag: string | undefined = tag
    ? translateString(tag) || tag
    : undefined;

  const name: string = option
    ? option.isUnknown
      ? translateString(option.name) || option.name
      : option.name
    : translateString("Loading...") || "Loading...";

  // What the remove button calls the pick (isTagPartOfPick).
  const removeName: string =
    definition.isTagPartOfPick && translatedTag
      ? `${name} (${translatedTag})`
      : name;

  return (
    <span
      data-testid="people-chip"
      data-kind={props.kind}
      data-id={props.id}
      className={`inline-flex max-w-full items-center gap-1.5 rounded-2xl bg-white py-0.5 pl-0.5 text-sm text-gray-900 ring-1 ring-inset ring-gray-200 ${
        props.onRemove ? "pr-1" : "pr-2.5"
      }`}
    >
      <PeopleAvatar
        size="chip"
        item={{
          kind: props.kind,
          name: option && !option.isUnknown ? option.name : "?",
          userId: option?.userId,
          hasProfilePicture: option?.hasProfilePicture,
        }}
      />
      {/* Whole, on more lines if it needs them: "... - Primary" (#14304). */}
      <IsolatedLine
        as="span"
        text={name}
        className={`min-w-0 whitespace-normal [overflow-wrap:anywhere] ${
          !option || option.isUnknown ? "italic text-gray-500" : ""
        }`}
      />
      {translatedTag && (
        <span className="flex-shrink-0 text-xs text-gray-500">
          {translatedTag}
        </span>
      )}
      {props.onRemove && (
        <button
          type="button"
          onClick={props.onRemove}
          disabled={props.disabled}
          aria-label={translateTemplate(REMOVE_PICK_TEMPLATE, {
            name: removeName,
          })}
          title={translateTemplate(REMOVE_PICK_TEMPLATE, { name: removeName })}
          className={`flex flex-shrink-0 items-center justify-center rounded-full p-0.5 text-gray-400 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
            {
              isLocked: props.disabled,
              hoverClassName: "hover:bg-gray-100 hover:text-gray-700",
            },
          )}`}
        >
          <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
        </button>
      )}
    </span>
  );
};

export interface PeopleListProps {
  options: Array<PeoplePickerOption>;
  // Shown when there are none. Default: "None".
  noneText?: string | undefined;
  dataTestId?: string | undefined;
}

// Picks already known by name, read-only.
export const PeopleList: FunctionComponent<PeopleListProps> = (
  props: PeopleListProps,
): ReactElement => {
  const { translateString } = useTranslateValue();

  if (props.options.length === 0) {
    const noneText: string = props.noneText || "None";

    return (
      <span
        data-testid={props.dataTestId || "people-list"}
        className="text-sm text-gray-500"
      >
        {translateString(noneText) || noneText}
      </span>
    );
  }

  return (
    <div
      data-testid={props.dataTestId || "people-list"}
      className="flex flex-wrap items-center gap-1.5"
    >
      {props.options.map((option: PeoplePickerOption): ReactElement => {
        return (
          <PeopleChip
            key={getPeoplePickerOptionKey(option.kind, option.id)}
            kind={option.kind}
            id={option.id}
            option={option}
          />
        );
      })}
    </div>
  );
};

export interface PeopleListFromIdsProps {
  kinds: Array<PeoplePickerKind>;
  value: PeoplePickerValue;
  noneText?: string | undefined;
  dataTestId?: string | undefined;
}

// Picks known only by id - a form's summary step - looked up, read-only.
export const PeopleListFromIds: FunctionComponent<PeopleListFromIdsProps> = (
  props: PeopleListFromIdsProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const lookup: PeopleOptionsLookup = usePeopleOptions({
    kinds: props.kinds,
    value: props.value,
  });

  const picks: Array<{ kind: PeoplePickerKind; id: string }> = [];

  for (const kind of props.kinds) {
    for (const id of props.value[kind] || []) {
      picks.push({ kind, id });
    }
  }

  if (picks.length === 0) {
    const noneText: string = props.noneText || "None";

    return (
      <span
        data-testid={props.dataTestId || "people-list"}
        className="text-sm text-gray-500"
      >
        {translateString(noneText) || noneText}
      </span>
    );
  }

  return (
    <div
      data-testid={props.dataTestId || "people-list"}
      className="flex flex-wrap items-center gap-1.5"
    >
      {picks.map(
        (pick: { kind: PeoplePickerKind; id: string }): ReactElement => {
          return (
            <PeopleChip
              key={getPeoplePickerOptionKey(pick.kind, pick.id)}
              kind={pick.kind}
              id={pick.id}
              option={lookup.getOption(pick.kind, pick.id)}
            />
          );
        },
      )}
    </div>
  );
};

export default PeopleList;
