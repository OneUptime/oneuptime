import FieldError from "../Forms/Fields/FieldError";
import IconProp from "../../../Types/Icon/IconProp";
import useAnchoredFieldPopup, {
  AnchoredFieldPopup,
} from "../../Types/UseAnchoredFieldPopup";
import useTranslateValue from "../../Utils/Translation";
import joinAriaIds from "../../Utils/AriaIds";
import Icon from "../Icon/Icon";
import { PeopleChip } from "./PeopleList";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import PeopleSearchPopup, {
  PEOPLE_SEARCH_POPUP_IN_FORM_WIDTH_PX,
  PEOPLE_SEARCH_POPUP_MAX_HEIGHT_PX,
  PEOPLE_SEARCH_POPUP_MAX_WIDTH_PX,
  PEOPLE_SEARCH_POPUP_WIDTH_PX,
} from "./PeopleSearchPopup";
import {
  addToPeoplePickerValue,
  getPeoplePickerNamedOptions,
  getPeoplePickerOptionKey,
  getPeoplePickerValueKeySet,
  PEOPLE_PICKER_ADD_BUTTON_TEXT,
  PEOPLE_PICKER_CHANGE_BUTTON_TEXT,
  PEOPLE_PICKER_NONE_TEXT,
  PeoplePickerChange,
  PeoplePickerKind,
  PeoplePickerNobodyPicked,
  PeoplePickerOption,
  PeoplePickerValue,
  removeFromPeoplePickerValue,
  replacePeoplePickerValue,
} from "./PeoplePickerTypes";
import usePeopleOptions, {
  getPeoplePickerValueSignature,
  PeopleOptionsLookup,
} from "./usePeopleOptions";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { ErrorInSentence } from "../ErrorMessage/ErrorSentence";

/*
 * One field for several kinds of pick - owners are people and teams - in
 * place of a dropdown for each: what is picked shows as chips, each with a
 * remove button, and "Add owner" opens one search list of every kind, the
 * same list the Owners page opens. Picking is one click, several in a row.
 *
 * The button comes first and the chips after it, so the button - and the
 * list hanging from it - stays where it is while picks are added: the next
 * row to click never moves out from under the pointer. The list is narrow,
 * so the button of a small dialog can be pressed beside it, and as wide as
 * the field when a name needs that (#14304). In a phone's dialog, whose
 * buttons are as wide as the dialog, it opens above its button instead and
 * goes up with it, so the picks and the dialog's buttons stay free (#22203).
 *
 * Controlled: the value is the picks as ids per kind, and every change is
 * the whole new value. Used as a form field (FormFieldSchemaType.PeoplePicker,
 * which writes each kind to its own form value) and on its own.
 *
 * A picker for one pick (isSinglePick) - an incoming call rule calls one
 * on-call schedule or one person - works as a single choice does: a pick
 * replaces the last one, of whatever kind, and closes the list. Its pick
 * comes first and the button after it, reading "Change" once something is
 * picked.
 *
 * Whoever `excluded` names is left out of the search list - a user
 * override's "Who covers?" does not offer the person who is away.
 */

export interface ComponentProps {
  kinds: Array<PeoplePickerKind>;
  value: PeoplePickerValue;
  /*
   * Every change, as the whole new value - and, by name, what is picked now
   * and what was before (PeoplePickerChange), for a form that names
   * something after the picks.
   */
  onChange: (value: PeoplePickerValue, change?: PeoplePickerChange) => void;
  // The button that opens the search list. Default: "Add".
  addButtonText?: string | undefined;
  searchPlaceholder?: string | undefined;
  // What the search list says when there is nothing to pick at all.
  emptyText?: string | undefined;
  disabled?: boolean | undefined;
  /*
   * The picks shown to be read, not changed - a workflow step opened by
   * someone who may not change it: the chips alone, as a read-only list of
   * people is drawn (PeopleList), with no Add button and no remove on a
   * chip. With nothing picked, "None" stands where the chips would be.
   * Disabled, by contrast, keeps the Add button, locked.
   */
  readOnly?: boolean | undefined;
  error?: string | undefined;
  // The id of the label that names the field.
  ariaLabelledby?: string | undefined;
  // What describes the field besides its error, read first: its help.
  ariaDescribedby?: string | undefined;
  dataTestId?: string | undefined;
  // The search list closed: the field has been visited.
  onBlur?: (() => void) | undefined;
  // One pick at most: a pick replaces the last one and closes the list.
  isSinglePick?: boolean | undefined;
  /*
   * Records the search list leaves out, as ids per kind: someone another
   * field of the form already holds (the person who is away, in a "Who
   * covers?" picker). A pick already made still shows as a chip.
   */
  excluded?: PeoplePickerValue | undefined;
  /*
   * What nothing picked means, said in a pill where the pick would be while
   * nothing is: "Next person in the rotation".
   */
  whenNobodyPicked?: PeoplePickerNobodyPicked | undefined;
  /*
   * The search list offers only these teams' people, and says why above
   * the list in `searchHint` (PeoplePickerFieldConfig.onlyMembersOfTeamIds
   * and searchHint).
   */
  onlyMembersOfTeamIds?: Array<string> | undefined;
  searchHint?: string | undefined;
  /*
   * More chips, drawn after the picks in the same row: what the field holds
   * that is not a pick - in a workflow step, a value from an earlier step.
   * They count as something picked: whenNobodyPicked is not said beside
   * them.
   */
  extraChips?: Array<ReactElement> | undefined;
  /*
   * A control of the caller's own at the end of the row, after every chip:
   * a workflow step's { } button.
   */
  trailing?: ReactElement | undefined;
  /*
   * Focus the button that opens the list as the field is drawn: on a
   * dialog step that asks for nothing else, as a form's first input is.
   */
  autoFocus?: boolean | undefined;
  /*
   * What a pick that can no longer be found is called, in English to look
   * up, in place of its kind's own name for it ("Unknown user", "Deleted
   * team"): a workspace rule's owner condition says "No longer in this
   * project", as the rule's card does (#7807). Other pickers - an on-call
   * schedule's layer - keep their kind's words.
   */
  unknownName?: string | undefined;
}

// Its words, kept in PeoplePickerTypes, for what reads them from the picker.
export { PEOPLE_PICKER_CHANGE_BUTTON_TEXT, PEOPLE_PICKER_NONE_TEXT };

const PeoplePicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const errorId: string = `${useId()}-people-picker-error`;

  const fieldRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);

  /*
   * Wide once a name needs it, and until the list closes: it never gets
   * narrower under somebody who is typing.
   */
  const [isListWide, setIsListWide] = useState<boolean>(false);

  const widenList: () => void = useCallback((): void => {
    setIsListWide(true);
  }, []);

  const popup: AnchoredFieldPopup = useAnchoredFieldPopup({
    popupMaxHeight: PEOPLE_SEARCH_POPUP_MAX_HEIGHT_PX,
    popupWidth: isListWide
      ? PEOPLE_SEARCH_POPUP_WIDTH_PX
      : PEOPLE_SEARCH_POPUP_IN_FORM_WIDTH_PX,
    popupMaxWidth: isListWide
      ? PEOPLE_SEARCH_POPUP_MAX_WIDTH_PX
      : PEOPLE_SEARCH_POPUP_IN_FORM_WIDTH_PX,
    fieldRef: fieldRef,
    opensAboveInPhoneDialog: true,
  });

  const lookup: PeopleOptionsLookup = usePeopleOptions({
    kinds: props.kinds,
    value: props.value,
  });

  /*
   * The value the latest change was made from. Picks made in a row, before
   * the form has handed the last change back, must not undo each other.
   */
  const latestValueRef: React.MutableRefObject<PeoplePickerValue> =
    useRef<PeoplePickerValue>(props.value);

  useEffect(() => {
    latestValueRef.current = props.value;
  }, [props.value]);

  const wasOpenRef: React.MutableRefObject<boolean> = useRef<boolean>(false);

  useEffect(() => {
    if (wasOpenRef.current && !popup.isPopupOpen) {
      props.onBlur?.();
      setIsListWide(false);
    }

    wasOpenRef.current = popup.isPopupOpen;
  }, [popup.isPopupOpen]);

  const picks: Array<{ kind: PeoplePickerKind; id: string }> = useMemo(() => {
    const result: Array<{ kind: PeoplePickerKind; id: string }> = [];

    for (const kind of props.kinds) {
      for (const id of props.value[kind] || []) {
        result.push({ kind, id });
      }
    }

    return result;
  }, [props.kinds.join(","), props.value]);

  const selectedKeys: Set<string> = useMemo((): Set<string> => {
    return new Set<string>(
      picks.map((pick: { kind: PeoplePickerKind; id: string }): string => {
        return getPeoplePickerOptionKey(pick.kind, pick.id);
      }),
    );
  }, [picks]);

  /*
   * Left out of the search list: what another field of the form holds.
   * Kept while the excluded picks stay the same, whatever their kinds.
   */
  const excluded: PeoplePickerValue = props.excluded || {};

  const excludedKeys: Set<string> = useMemo((): Set<string> => {
    return getPeoplePickerValueKeySet(excluded);
  }, [
    getPeoplePickerValueSignature(
      Object.keys(excluded) as Array<PeoplePickerKind>,
      excluded,
    ),
  ]);

  // The picks of a value, by name, as the chips show them.
  const namedOptionsOf: (
    value: PeoplePickerValue,
  ) => Array<PeoplePickerOption> = (
    value: PeoplePickerValue,
  ): Array<PeoplePickerOption> => {
    return getPeoplePickerNamedOptions({
      kinds: props.kinds,
      value: value,
      getOption: lookup.getOption,
    });
  };

  const change: (next: PeoplePickerValue) => void = (
    next: PeoplePickerValue,
  ): void => {
    const previous: PeoplePickerValue = latestValueRef.current;
    latestValueRef.current = next;
    props.onChange(next, {
      selectedOptions: namedOptionsOf(next),
      previousOptions: namedOptionsOf(previous),
    });
  };

  const remove: (kind: PeoplePickerKind, id: string) => void = (
    kind: PeoplePickerKind,
    id: string,
  ): void => {
    const existing: string | undefined = (
      latestValueRef.current[kind] || []
    ).find((candidate: string): boolean => {
      return candidate.toLowerCase() === id.toLowerCase();
    });

    change(
      removeFromPeoplePickerValue(latestValueRef.current, kind, existing || id),
    );
  };

  const onPick: (option: PeoplePickerOption, isPicked: boolean) => void = (
    option: PeoplePickerOption,
    isPicked: boolean,
  ): void => {
    lookup.remember([option]);

    /*
     * One pick at most: the pick replaces whatever was picked, of any kind,
     * and that is the choice made - the list closes and hands focus back to
     * the button. Picking the one already picked keeps it.
     */
    if (props.isSinglePick) {
      if (!isPicked) {
        change(replacePeoplePickerValue(option.kind, option.id));
      }

      popup.closePopup(true);
      return;
    }

    if (isPicked) {
      remove(option.kind, option.id);
      return;
    }

    change(
      addToPeoplePickerValue(latestValueRef.current, option.kind, option.id),
    );
  };

  const addButtonText: string =
    props.addButtonText || PEOPLE_PICKER_ADD_BUTTON_TEXT;
  const isReadOnly: boolean = Boolean(props.readOnly);
  const isInteractive: boolean = !props.disabled && !isReadOnly;

  // A single pick is changed, not added to.
  const isChangingSinglePick: boolean = Boolean(
    props.isSinglePick && picks.length > 0,
  );

  const buttonText: string = isChangingSinglePick
    ? PEOPLE_PICKER_CHANGE_BUTTON_TEXT
    : addButtonText;

  const button: ReactElement = (
    <div
      key="people-picker-button"
      ref={popup.anchorRef}
      className="inline-flex"
    >
      <button
        type="button"
        data-testid="people-picker-add-button"
        autoFocus={props.autoFocus}
        disabled={!isInteractive}
        aria-haspopup="dialog"
        aria-expanded={popup.isPopupOpen}
        aria-controls={popup.isPopupOpen ? popup.popupId : undefined}
        onClick={() => {
          if (isInteractive) {
            popup.togglePopup();
          }
        }}
        onKeyDown={isInteractive ? popup.onTriggerKeyDown : undefined}
        className={`inline-flex items-center gap-1.5 rounded-full border border-dashed border-gray-300 bg-white px-3 py-1 text-sm font-medium text-gray-600 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1 ${getHandDrawnButtonStateClassName(
          {
            isLocked: !isInteractive,
            hoverClassName:
              "hover:border-gray-400 hover:bg-gray-50 hover:text-gray-900",
          },
        )}`}
      >
        <Icon
          icon={isChangingSinglePick ? IconProp.Pencil : IconProp.Add}
          className="h-4 w-4"
        />
        <span>{translateString(buttonText) || buttonText}</span>
      </button>
    </div>
  );

  // A pick no longer found, called what this picker calls it (unknownName).
  const getChipOption: (
    kind: PeoplePickerKind,
    id: string,
  ) => PeoplePickerOption | undefined = (
    kind: PeoplePickerKind,
    id: string,
  ): PeoplePickerOption | undefined => {
    const option: PeoplePickerOption | undefined = lookup.getOption(kind, id);

    if (option?.isUnknown && props.unknownName) {
      return { ...option, name: props.unknownName };
    }

    return option;
  };

  const chips: Array<ReactElement> = picks.map(
    (pick: { kind: PeoplePickerKind; id: string }): ReactElement => {
      return (
        <PeopleChip
          key={getPeoplePickerOptionKey(pick.kind, pick.id)}
          kind={pick.kind}
          id={pick.id}
          option={getChipOption(pick.kind, pick.id)}
          disabled={!isInteractive}
          onRemove={
            isInteractive
              ? () => {
                  remove(pick.kind, pick.id);
                }
              : undefined
          }
        />
      );
    },
  );

  /*
   * Nothing picked, and that means something: say what, where the pick
   * would be - "Next person in the rotation" - so an empty field reads as
   * the choice it is rather than as something left to fill in.
   */
  const nobodyPicked: PeoplePickerNobodyPicked | undefined =
    props.whenNobodyPicked;

  const extraChips: Array<ReactElement> = props.extraChips || [];

  chips.push(...extraChips);

  // Read only, with nothing picked: said as a read-only list says it.
  const isReadOnlyAndEmpty: boolean =
    isReadOnly && !nobodyPicked && chips.length === 0;

  if (isReadOnlyAndEmpty) {
    chips.push(
      <span
        key="people-picker-none"
        data-testid="people-picker-none"
        className="text-sm text-gray-500"
      >
        {translateString(PEOPLE_PICKER_NONE_TEXT) || PEOPLE_PICKER_NONE_TEXT}
      </span>,
    );
  }

  if (nobodyPicked && picks.length === 0 && extraChips.length === 0) {
    const nobodyPickedText: string =
      translateString(nobodyPicked.text) || nobodyPicked.text;

    chips.push(
      <span
        key="people-picker-nobody-picked"
        data-testid="people-picker-nobody-picked"
        className="inline-flex max-w-full items-center gap-1.5 rounded-full bg-gray-50 px-3 py-1 text-sm font-medium text-gray-700 ring-1 ring-inset ring-gray-200"
      >
        {nobodyPicked.icon ? (
          <Icon
            icon={nobodyPicked.icon}
            className="h-4 w-4 flex-shrink-0 text-gray-500"
          />
        ) : null}
        <span className="min-w-0 truncate">{nobodyPickedText}</span>
      </span>,
    );
  }

  return (
    <div ref={fieldRef} data-testid={props.dataTestId || "people-picker"}>
      <div
        role="group"
        aria-labelledby={props.ariaLabelledby}
        aria-describedby={joinAriaIds(
          props.ariaDescribedby,
          props.error ? errorId : undefined,
        )}
        className="flex flex-wrap items-center gap-2"
      >
        {/*
         * Several picks: the button first, so it stays put while picks are
         * added after it. One pick: what is picked first, then "Change".
         */}
        {isReadOnly
          ? chips
          : props.isSinglePick
            ? [...chips, button]
            : [button, ...chips]}
        {props.trailing}
      </div>

      {lookup.error && (
        <p className="mt-1 text-sm text-gray-500">
          <ErrorInSentence message={lookup.error} showWhereToLook={true} />
        </p>
      )}

      {props.error && <FieldError id={errorId} message={props.error} />}

      <PeopleSearchPopup
        popup={popup}
        kinds={props.kinds}
        selectedKeys={selectedKeys}
        excludedKeys={excludedKeys}
        selectionMode={props.isSinglePick ? "single" : "toggle"}
        onPick={onPick}
        onOptionsLoaded={lookup.remember}
        searchPlaceholder={props.searchPlaceholder}
        emptyText={props.emptyText}
        onlyMembersOfTeamIds={props.onlyMembersOfTeamIds}
        searchHint={props.searchHint}
        onNameNeedsRoom={widenList}
        ariaLabel={addButtonText}
      />
    </div>
  );
};

export default PeoplePicker;
