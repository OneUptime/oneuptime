import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import { LayeredPopoverCloseReason } from "Common/UI/Components/Tooltip/LayeredPopover";
import {
  FILTER_OPERATOR_LABELS,
  FilterOperator,
  NUMBER_FACET_OPERATORS,
  TEXT_FACET_OPERATORS,
  isValuelessOperator,
} from "./FilterChipDropdownTypes";
import FilterChipButton from "./FilterChipButton";
import FilterChipOperatorPicker from "./FilterChipOperatorPicker";
import FilterChipPopover from "./FilterChipPopover";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";

/*
 * The facet bar's chip for a value the user types.
 *
 * Same shell as FilterChipDropdown and FilterChipDateRange — same pill, same
 * operator row, same clear affordance — with a single input where the option
 * list would be. A free-text custom field has no option list to offer: its
 * values are whatever anyone has ever typed into it, and the questions people
 * have of one ("Ticket contains JIRA-", "Impacted Users is over 500") can only
 * be asked by typing.
 *
 * Unlike the other two chips this one keeps a *draft*. Every change to a facet
 * selection re-runs the table's query, and a controlled input would do that per
 * keystroke — eight requests to type "payments", each one superseded. So the
 * input is local until the user commits with Enter, with the Apply button, or
 * by leaving the popover for the page; Escape leaves it without a commit. The
 * committed value is the prop, and it is the only thing the bar, the URL and
 * the query ever see.
 */

export interface ComponentProps {
  label: string;
  /**
   * The committed value, as the bar stores it: a single-element array, or
   * empty when nothing is set. The array shape is the bar's universal
   * selection encoding, shared with the option and date chips.
   */
  values: Array<string>;
  operator: FilterOperator;
  /** "text" renders a text input, "number" a numeric one. */
  valueType: "text" | "number";
  /**
   * Values and operator always travel together, so a render can never show one
   * operator while the query carries another.
   */
  onChange: (values: Array<string>, operator: FilterOperator) => void;
  /** Defaults to TEXT_FACET_OPERATORS / NUMBER_FACET_OPERATORS. */
  supportedOperators?: Array<FilterOperator> | undefined;
  /** Icon shown on the chip while it has no value. */
  emptyIcon?: IconProp | undefined;
  /*
   * In English, which Input looks up - or, said so, in the reader's words
   * already: a custom field's "Enter {{name}}" (#7682).
   */
  placeholder?: string | undefined;
  isPlaceholderTranslated?: boolean | undefined;
}

type ReadCommittedValueFunction = (values: Array<string>) => string;

const readCommittedValue: ReadCommittedValueFunction = (
  values: Array<string>,
): string => {
  return (values || [])[0] || "";
};

const FilterChipValueInput: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = React.useState<boolean>(false);
  const chipRef: React.RefObject<HTMLButtonElement> =
    React.useRef<HTMLButtonElement>(null);

  const committedValue: string = readCommittedValue(props.values);
  const operator: FilterOperator = props.operator || "is";
  const valueless: boolean = isValuelessOperator(operator);

  const [draft, setDraft] = React.useState<string>(committedValue);

  /*
   * The committed value can change without this chip doing anything — a saved
   * view loading, a "clear all", a deep link. Re-seed the draft from it so the
   * popover never opens showing a value the list is not filtered by.
   */
  React.useEffect(() => {
    setDraft(committedValue);
  }, [committedValue]);

  const supportedOperators: Array<FilterOperator> =
    props.supportedOperators && props.supportedOperators.length > 0
      ? props.supportedOperators
      : props.valueType === "number"
        ? NUMBER_FACET_OPERATORS
        : TEXT_FACET_OPERATORS;

  const isChipActive: boolean = valueless || committedValue.length > 0;

  type CommitFunction = (nextOperator?: FilterOperator | undefined) => void;

  const commit: CommitFunction = (
    nextOperator?: FilterOperator | undefined,
  ): void => {
    const effectiveOperator: FilterOperator = nextOperator || operator;
    const trimmed: string = draft.trim();

    if (isValuelessOperator(effectiveOperator)) {
      /*
       * "is empty" needs no value, but the draft is kept in local state so it
       * is still there if the user switches back to a value operator.
       */
      props.onChange([], effectiveOperator);
      return;
    }

    props.onChange(trimmed ? [trimmed] : [], effectiveOperator);
  };

  type ChangeOperatorFunction = (next: FilterOperator) => void;

  const changeOperator: ChangeOperatorFunction = (
    next: FilterOperator,
  ): void => {
    /*
     * Commit in the same gesture as the switch. Reporting the operator alone
     * would leave a render where the chip reads "contains" over a list still
     * filtered by "is".
     */
    commit(next);
  };

  const clearChipFully: () => void = (): void => {
    setDraft("");
    // Back to the default operator too, so a cleared chip is fully cleared.
    props.onChange([], "is");
  };

  /*
   * Every way out but Escape commits: Enter, Apply, the chip itself, a press
   * beside the popover and Tab past the last thing in it. Committing only on
   * Enter and Apply would silently discard a value the user can still see in
   * the box they typed it into.
   */
  const commitAndClose: () => void = (): void => {
    /*
     * Only when it actually changed. An unchanged commit would re-run the
     * table's query comparison on every open-and-close of the popover.
     */
    if (!valueless && draft.trim() !== committedValue) {
      commit();
    }

    setIsOpen(false);
  };

  // Pressed in the popover, which goes: the focus is the chip's again.
  const applyFromPopover: () => void = (): void => {
    chipRef.current?.focus({ preventScroll: true });
    commitAndClose();
  };

  const onPopoverClose: (reason: LayeredPopoverCloseReason) => void = (
    reason: LayeredPopoverCloseReason,
  ): void => {
    if (reason !== "escape") {
      commitAndClose();
      return;
    }

    // Never mind: the filter stays as it is, and the box says so when it opens again.
    setDraft(committedValue);
    setIsOpen(false);
  };

  const togglePopover: () => void = (): void => {
    if (isOpen) {
      commitAndClose();
      return;
    }

    setIsOpen(true);
  };

  const summary: string = valueless
    ? translator.translateTemplate(FILTER_OPERATOR_LABELS[operator])
    : translator.translateTemplate("{{operator}} {{value}}", {
        operator: translatableTerm(FILTER_OPERATOR_LABELS[operator]),
        value: committedValue,
      });

  return (
    <div className="inline-block">
      <FilterChipButton
        buttonRef={chipRef}
        isActive={isChipActive}
        isExpanded={isOpen}
        popupKind="dialog"
        onToggle={togglePopover}
        clearLabel={translator.translateTemplate("Clear {{label}} filter", {
          label: translatableTerm(props.label),
        })}
        onClear={isChipActive ? clearChipFully : undefined}
      >
        {isChipActive ? (
          <>
            {props.emptyIcon && (
              <Icon
                icon={props.emptyIcon}
                className="h-3.5 w-3.5 text-indigo-500"
              />
            )}
            <span className="whitespace-nowrap">
              <span className="text-indigo-500/80">
                {translator.translateText(props.label)}
              </span>
              <span className="mx-1 text-indigo-300">
                <InlineSeparator markOnly />
              </span>
              <span className="font-semibold">{summary}</span>
            </span>
          </>
        ) : (
          <>
            {props.emptyIcon && (
              <Icon
                icon={props.emptyIcon}
                className="h-3.5 w-3.5 text-gray-400"
              />
            )}
            <span className="whitespace-nowrap">
              {translator.translateText(props.label)}
            </span>
            <Icon
              icon={IconProp.ChevronDown}
              className="h-3 w-3 text-gray-400 transition-transform group-aria-expanded:rotate-180"
            />
          </>
        )}
      </FilterChipButton>

      {isOpen && (
        <FilterChipPopover
          chipRef={chipRef}
          label={props.label}
          widthClassName="w-72"
          onClose={onPopoverClose}
        >
          {supportedOperators.length > 1 && (
            <FilterChipOperatorPicker
              label={props.label}
              operator={operator}
              operators={supportedOperators}
              onChange={changeOperator}
            />
          )}

          {valueless ? (
            <div className="px-3 py-4 text-center text-xs text-gray-500">
              {translator.translateText("No value needed.")}
            </div>
          ) : (
            <div className="p-2">
              <div
                onKeyDown={(e: React.KeyboardEvent) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    applyFromPopover();
                  }
                }}
              >
                <Input
                  isSearchOrFilter={true}
                  /*
                   * Re-keyed on the operator for the same reason the date chip
                   * is: the shared Input keeps its display string in state, so
                   * a switch has to remount rather than leave the previous
                   * operator's value rendered.
                   */
                  key={`value-${operator}`}
                  type={
                    props.valueType === "number"
                      ? InputType.NUMBER
                      : InputType.TEXT
                  }
                  value={draft}
                  placeholder={
                    props.placeholder ||
                    translator.translateTemplate("Enter {{label}}", {
                      label: translatableTerm(props.label),
                    })
                  }
                  // A sentence around the label is worded here; a given one as said.
                  isPlaceholderTranslated={
                    props.placeholder
                      ? Boolean(props.isPlaceholderTranslated)
                      : true
                  }
                  outerDivClassName="relative rounded-md w-full"
                  onChange={(changed: string) => {
                    setDraft(changed);
                  }}
                />
              </div>
              <div className="mt-2 flex items-center justify-between">
                <p className="px-0.5 text-xs text-gray-500">
                  {translator.translateText("Press Enter to apply.")}
                </p>
                <button
                  type="button"
                  onClick={applyFromPopover}
                  className="rounded border border-gray-200 bg-white px-2 py-0.5 text-xs font-medium text-gray-700 hover:border-gray-300 focus:outline-none focus:ring-1 focus:ring-indigo-400"
                >
                  {translator.translateText("Apply")}
                </button>
              </div>
            </div>
          )}
        </FilterChipPopover>
      )}
    </div>
  );
};

export default FilterChipValueInput;
