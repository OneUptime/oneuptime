import {
  DictionaryFilterOperator,
  DictionaryFilterOperatorOption,
  detectOperatorFromValue,
  getOperatorOption,
} from "../Dictionary/DictionaryFilterOperator";
import DictionaryFilterSentence from "../Dictionary/DictionaryFilterSentence";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesAll from "../../../Types/BaseDatabase/IncludesAll";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import StartsWith from "../../../Types/BaseDatabase/StartsWith";
import EndsWith from "../../../Types/BaseDatabase/EndsWith";
import NotContains from "../../../Types/BaseDatabase/NotContains";
import EqualTo from "../../../Types/BaseDatabase/EqualTo";
import NotEqual from "../../../Types/BaseDatabase/NotEqual";
import NotEqualOrNull from "../../../Types/BaseDatabase/NotEqualOrNull";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import LessThan from "../../../Types/BaseDatabase/LessThan";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import LessThanOrEqual from "../../../Types/BaseDatabase/LessThanOrEqual";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import { DropdownOption, getDropdownOptionText } from "../Dropdown/Dropdown";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import Modal, { ModalWidth } from "../Modal/Modal";
import FieldType from "../Types/FieldType";
import FilterViewerItem from "./FilterViewerItem";
import AppliedFilters, { AppliedFilterChip } from "./AppliedFilters";
import FiltersForm from "./FiltersForm";
import Filter from "./Types/Filter";
import FilterData from "./Types/FilterData";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Search from "../../../Types/BaseDatabase/Search";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import GenericObject from "../../../Types/GenericObject";
import useTranslateValue from "../../Utils/Translation";
import {
  PluralTemplate,
  translatableTerm,
  translationKey,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import TranslatedSentence from "../TranslatedSentence/TranslatedSentence";
import PhoneNumberText from "../PhoneNumber/PhoneNumberText";
import React, { ReactElement, useEffect, useState } from "react";

/*
 * An attribute filter's chip (`host.name = prod-1`). At least 28px tall and
 * growing with its words; never wider than the line it is on, a long key or
 * value breaking anywhere rather than running past it.
 */
export const FILTER_ATTRIBUTE_CHIP_CLASS_NAME: string =
  "inline-flex min-h-7 max-w-full items-center rounded-full border-2 border-gray-200 bg-gray-100 px-2 py-1 text-xs text-gray-500 [overflow-wrap:anywhere]";

export interface ComponentProps<T extends GenericObject> {
  filters: Array<Filter<T>>;
  singularLabel?: string;
  pluralLabel?: string;
  id: string;
  showFilterModal: boolean;
  onFilterChanged?: undefined | ((filterData: FilterData<T>) => void);
  filterError?: string | undefined;
  onFilterModalClose?: (() => void) | undefined;
  onFilterModalOpen?: (() => void) | undefined;
  isModalLoading?: boolean;
  onFilterRefreshClick?: undefined | (() => void);
  filterData?: FilterData<T> | undefined;
  onAdvancedFiltersToggle?:
    | undefined
    | ((showAdvancedFilters: boolean) => void);
}

type FilterComponentFunction = <T extends GenericObject>(
  props: ComponentProps<T>,
) => ReactElement;

const FilterComponent: FilterComponentFunction = <T extends GenericObject>(
  props: ComponentProps<T>,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const tx: (value: string | undefined) => string = (
    value: string | undefined,
  ): string => {
    return translateString(value) ?? value ?? "";
  };

  /*
   * A chip's sentence - "{{field}} contains {{value}}" - translated whole,
   * with the filter's title and value in bold where the language puts them.
   */
  type RenderChipFunction = (
    template: string | PluralTemplate,
    title: string,
    values?: Record<string, ReactElement | string>,
    count?: number,
  ) => ReactElement;

  const renderChip: RenderChipFunction = (
    template: string | PluralTemplate,
    title: string,
    values?: Record<string, ReactElement | string>,
    count?: number,
  ): ReactElement => {
    const slots: Record<string, ReactElement> = {
      field: <span className="font-medium">{tx(title)}</span>,
    };

    for (const name of Object.keys(values || {})) {
      slots[name] = <span className="font-medium">{(values || {})[name]}</span>;
    }

    return (
      <span>
        <TranslatedSentence template={template} count={count} slots={slots} />
      </span>
    );
  };
  /*
   * A value under a text operator ("contains", "starts with", "equals" ...)
   * as its chip's sentence, with the value drawn by `display`; null for any
   * other value. The text filter's chip, and a dropdown's or an entity
   * filter's for a value kept from before it was one (#8321).
   */
  type RenderTextOperatorChipFunction = (
    title: string,
    value: unknown,
    display: (text: string) => ReactElement | string,
  ) => ReactElement | null;

  const renderTextOperatorChip: RenderTextOperatorChipFunction = (
    title: string,
    value: unknown,
    display: (text: string) => ReactElement | string,
  ): ReactElement | null => {
    type RenderFunction = (template: string, text: string) => ReactElement;
    const render: RenderFunction = (
      template: string,
      text: string,
    ): ReactElement => {
      return renderChip(template, title, { value: display(text) });
    };

    if (value instanceof Search) {
      return render(
        translationKey("{{field}} contains {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof NotContains) {
      return render(
        translationKey("{{field}} does not contain {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof StartsWith) {
      return render(
        translationKey("{{field}} starts with {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof EndsWith) {
      return render(
        translationKey("{{field}} ends with {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof InBetween) {
      return renderChip(
        translationKey("{{field}} is between {{start}} and {{end}}"),
        title,
        {
          start: String(value.startValue),
          end: String(value.endValue),
        },
      );
    }
    if (value instanceof GreaterThanOrEqual) {
      return render(
        translationKey("{{field}} is ≥ {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof LessThanOrEqual) {
      return render(
        translationKey("{{field}} is ≤ {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof GreaterThan) {
      return render(
        translationKey("{{field}} is greater than {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof LessThan) {
      return render(
        translationKey("{{field}} is less than {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof NotEqual || value instanceof NotEqualOrNull) {
      return render(
        translationKey("{{field}} does not equal {{value}}"),
        value.toString(),
      );
    }
    if (value instanceof EqualTo) {
      return render(
        translationKey("{{field}} equals {{value}}"),
        value.toString(),
      );
    }

    return null;
  };

  const [tempFilterDataForModal, setTempFilterDataForModal] = useState<
    FilterData<T>
  >({});

  type ChangeFilterDataFunction = (filterData: FilterData<T>) => void;

  const changeFilterData: ChangeFilterDataFunction = (
    filterData: FilterData<T>,
  ) => {
    setTempFilterDataForModal(filterData);
    props.onFilterChanged?.(filterData);
  };

  useEffect(() => {
    if (props.showFilterModal) {
      setTempFilterDataForModal({ ...props.filterData });
    }
  }, [props.showFilterModal]);

  type FormatJsonFunction = (
    json: Dictionary<string | number | boolean>,
  ) => ReactElement;

  const formatJson: FormatJsonFunction = (
    json: Dictionary<string | number | boolean>,
  ): ReactElement => {
    /*
     * Ignore entries with empty key or empty value, and say each operator
     * wrapper as its sentence in the reader's language, so a chip reads
     * `host.name != prod-1` or `path enthält api` (DictionaryFilterSentence).
     */
    const isMeaningfulEntry: (key: string, value: unknown) => boolean = (
      key: string,
      value: unknown,
    ): boolean => {
      if (key.trim() === "" || value === undefined || value === null) {
        return false;
      }
      const detected: { operator: DictionaryFilterOperator; rawValue: string } =
        detectOperatorFromValue(value);
      const option: DictionaryFilterOperatorOption = getOperatorOption(
        detected.operator,
      );
      if (option.hidesValueInput) {
        return true;
      }
      return detected.rawValue.trim() !== "";
    };

    const visibleKeys: Array<string> = Object.keys(json).filter(
      (key: string) => {
        return isMeaningfulEntry(key, json[key]);
      },
    );

    return (
      /*
       * The chips wrap onto as many lines as they need, and a long key or
       * value breaks inside its chip: in one row that did not wrap, a few
       * chips ran off a 390px phone and their words were out of reach
       * (#9136). Every word stays in sight; nothing is cut short.
       */
      <div
        className="flex min-w-0 max-w-full flex-wrap gap-2"
        data-testid="filter-attribute-chips"
      >
        {visibleKeys.map((key: string, i: number) => {
          return (
            <div key={i} className={FILTER_ATTRIBUTE_CHIP_CLASS_NAME}>
              <DictionaryFilterSentence
                attributeKey={key}
                value={json[key]}
                keyClassName="font-medium"
                valueClassName="font-medium"
                dataTestId="filter-attribute-chip"
              />
            </div>
          );
        })}
      </div>
    );
  };

  interface RenderedFilterChip<TModel extends GenericObject> {
    key: keyof TModel;
    title: string;
    element: ReactElement;
  }

  type TranslateFilterToChipsFunction = <TModel extends GenericObject>(data: {
    filters: Array<Filter<TModel>>;
    filterData: FilterData<TModel>;
  }) => Array<RenderedFilterChip<TModel>>;

  const translateFilterToChips: TranslateFilterToChipsFunction = <
    TModel extends GenericObject,
  >(data: {
    filters: Array<Filter<TModel>>;
    filterData: FilterData<TModel>;
  }): Array<RenderedFilterChip<TModel>> => {
    const chips: Array<RenderedFilterChip<TModel>> = [];

    for (const filter of data.filters) {
      if (!filter.key) {
        continue;
      }

      const element: ReactElement | null = translateFilterItemToText({
        filter: filter,
        filterData: data.filterData,
      });

      if (element !== null) {
        chips.push({
          key: filter.key,
          title: filter.title,
          element: element,
        });
      }
    }

    return chips;
  };

  type TranslateFilterItemToTextFunction = <T extends GenericObject>(data: {
    filter: Filter<T>;
    filterData: FilterData<T>;
  }) => ReactElement | null;

  const translateFilterItemToText: TranslateFilterItemToTextFunction = <
    T extends GenericObject,
  >(data: {
    filter: Filter<T>;
    filterData: FilterData<T>;
  }): ReactElement | null => {
    let filterText: ReactElement = <></>;

    if (!data.filter.key) {
      return null;
    }

    if (
      data.filterData[data.filter.key] === undefined ||
      data.filterData[data.filter.key] === null
    ) {
      return null;
    }

    if (data.filter.type === FieldType.Boolean) {
      filterText = renderChip(
        translationKey("{{field}} is {{value}}"),
        data.filter.title,
        {
          value: data.filterData[data.filter.key] ? tx("Yes") : tx("No"),
        },
      );
      return filterText;
    }

    if (
      data.filter.type === FieldType.Text ||
      data.filter.type === FieldType.Number ||
      data.filter.type === FieldType.Email ||
      data.filter.type === FieldType.Phone ||
      data.filter.type === FieldType.URL ||
      data.filter.type === FieldType.Hostname ||
      data.filter.type === FieldType.LongText ||
      data.filter.type === FieldType.Name ||
      data.filter.type === FieldType.Port ||
      data.filter.type === FieldType.ObjectID
    ) {
      const key: keyof T = data.filter.key;
      const value: unknown = data.filterData[key];

      /*
       * A phone number, or the start of one, reads +4477 on a Persian
       * page too (PhoneNumberText).
       */
      type RenderFunction = (template: string, display: string) => ReactElement;
      const render: RenderFunction = (
        template: string,
        display: string,
      ): ReactElement => {
        return renderChip(template, data.filter.title, {
          value:
            data.filter.type === FieldType.Phone ? (
              <PhoneNumberText phoneNumber={display} />
            ) : (
              display
            ),
        });
      };

      if (value instanceof IsNull) {
        return renderChip(
          translationKey("{{field}} is empty"),
          data.filter.title,
        );
      }
      if (value instanceof NotNull) {
        return renderChip(
          translationKey("{{field}} is not empty"),
          data.filter.title,
        );
      }
      const operatorChip: ReactElement | null = renderTextOperatorChip(
        data.filter.title,
        value,
        (text: string): ReactElement | string => {
          return data.filter.type === FieldType.Phone ? (
            <PhoneNumberText phoneNumber={text} />
          ) : (
            text
          );
        },
      );

      if (operatorChip) {
        return operatorChip;
      }
      if (value !== undefined && value !== null && value !== "") {
        return render(
          translationKey("{{field}} is {{value}}"),
          (value as any).toString(),
        );
      }
      return null;
    }

    if (
      data.filter.type === FieldType.Date ||
      data.filter.type === FieldType.DateTime
    ) {
      const key: keyof T = data.filter.key;
      const value: unknown = data.filterData[key];

      const shouldOnlyShowDate: boolean = data.filter.type === FieldType.Date;

      /*
       * A date and time reads in hours and minutes, as the filter's own
       * field shows and takes it (DateFilter, #7593): "Starts is after
       * Nov 13 2026, 11:15", not "11:15:00", whose seconds were always
       * the :00 of a time picked to the minute.
       */
      type FormatFunction = (d: Date) => string;
      const format: FormatFunction = (d: Date): string => {
        return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          d,
          shouldOnlyShowDate,
        );
      };

      type RenderFunction = (template: string, display: string) => ReactElement;
      const render: RenderFunction = (
        template: string,
        display: string,
      ): ReactElement => {
        return renderChip(template, data.filter.title, { value: display });
      };

      if (value instanceof IsNull) {
        return renderChip(
          translationKey("{{field}} is empty"),
          data.filter.title,
        );
      }
      if (value instanceof NotNull) {
        return renderChip(
          translationKey("{{field}} is not empty"),
          data.filter.title,
        );
      }
      if (value instanceof InBetween) {
        const start: Date = value.startValue as unknown as Date;
        const end: Date = value.endValue as unknown as Date;
        if (format(start) === format(end)) {
          return render(
            translationKey("{{field}} is {{value}}"),
            format(start),
          );
        }

        /*
         * A date and time range within one day of the reader's zone says
         * the day once and the zone once (#7721): "Notification Sent At is
         * between Nov 13, 2026, 9:00 AM and 5:30 PM GMT+08", where both
         * ends in full ran to three lines on a phone. Across midnight, and
         * for a date alone, each end is written whole, as before.
         */
        const ends: { start: string; end: string } = shouldOnlyShowDate
          ? { start: format(start), end: format(end) }
          : OneUptimeDate.getLocalDateTimeRangeEnds({
              start: start,
              end: end,
              style: "long",
            });

        return renderChip(
          translationKey("{{field}} is between {{start}} and {{end}}"),
          data.filter.title,
          { start: ends.start, end: ends.end },
        );
      }
      if (value instanceof GreaterThan) {
        return render(
          translationKey("{{field}} is after {{value}}"),
          format(value.value as unknown as Date),
        );
      }
      if (value instanceof LessThan) {
        return render(
          translationKey("{{field}} is before {{value}}"),
          format(value.value as unknown as Date),
        );
      }
      if (value instanceof EqualTo) {
        return render(
          translationKey("{{field}} is {{value}}"),
          format(value.value as unknown as Date),
        );
      }
      return null;
    }

    if (data.filter.type === FieldType.JSON) {
      const key: keyof T = data.filter.key;

      const json: Dictionary<string | number | boolean> = data.filterData[
        key
      ] as Dictionary<string | number | boolean>;

      /*
       * Count only meaningful entries — empty key/value pairs aren't
       * real filters, and value-less operators (IsEmpty/IsNotEmpty) are
       * valid even with no value.
       */
      const nonEmptyEntryCount: number = Object.keys(json).filter(
        (entryKey: string) => {
          const value: unknown = json[entryKey];
          if (entryKey.trim() === "" || value === undefined || value === null) {
            return false;
          }
          const detected: {
            operator: DictionaryFilterOperator;
            rawValue: string;
          } = detectOperatorFromValue(value);
          const option: DictionaryFilterOperatorOption = getOperatorOption(
            detected.operator,
          );
          if (option.hidesValueInput) {
            return true;
          }
          return detected.rawValue.trim() !== "";
        },
      ).length;

      if (nonEmptyEntryCount === 0) {
        return null;
      }

      // "Labels is env = prod" for one entry, "Labels are ..." for several.
      const jsonTemplate: PluralTemplate = {
        one: "{{field}} is {{value}}",
        other: "{{field}} are {{value}}",
      };

      // The sentence wraps too, its chips onto lines of their own.
      return (
        <span className="inline-flex min-w-0 max-w-full flex-wrap items-center gap-1">
          <TranslatedSentence
            template={jsonTemplate}
            count={nonEmptyEntryCount}
            slots={{
              field: (
                <span className="font-medium">{tx(data.filter.title)}</span>
              ),
              value: (
                <span className="min-w-0 max-w-full font-medium">
                  {formatJson(json)}
                </span>
              ),
            }}
            renderText={(text: string): ReactElement => {
              return <span>{text.trim()}</span>;
            }}
          />
        </span>
      );
    }

    if (
      data.filter.type === FieldType.Dropdown ||
      data.filter.type === FieldType.MultiSelectDropdown ||
      data.filter.type === FieldType.Entity ||
      data.filter.type === FieldType.EntityArray
    ) {
      const key: keyof T = data.filter.key;
      const rawValue: unknown = data.filterData[key];

      if (rawValue instanceof IsNull) {
        return renderChip(
          translationKey("{{field}} is empty"),
          data.filter.title,
        );
      }
      if (rawValue instanceof NotNull) {
        return renderChip(
          translationKey("{{field}} is not empty"),
          data.filter.title,
        );
      }

      /*
       * A value typed while this filter was text, kept by a link or a saved
       * view from before it became a list of values (the audit log's
       * Resource Type, #7580): it still narrows the list, so it is drawn as
       * the text filter drew it ("Resource Type contains Monitor"), the
       * value as it was typed, and Clear Filters clears it. Nothing here
       * drew it, so the list read filtered with no chip saying why and
       * nothing to clear (#8321).
       */
      const typedChip: ReactElement | null = renderTextOperatorChip(
        data.filter.title,
        rawValue,
        (text: string): string => {
          return text;
        },
      );

      if (typedChip) {
        return typedChip;
      }

      let items: Array<string> = [];
      type MatchMode = "any" | "all" | "none";
      let matchMode: MatchMode = "any";

      if (rawValue instanceof IncludesAll) {
        items = rawValue.values as Array<string>;
        matchMode = "all";
      } else if (
        rawValue instanceof IncludesNone ||
        rawValue instanceof IncludesNoneOrNull
      ) {
        items = rawValue.values as Array<string>;
        matchMode = "none";
      } else if (rawValue instanceof Includes) {
        items = rawValue.values as Array<string>;
      } else if (Array.isArray(rawValue)) {
        items = rawValue as Array<string>;
      } else if (
        typeof rawValue === "string" ||
        typeof rawValue === "number" ||
        typeof rawValue === "boolean"
      ) {
        /*
         * Not every dropdown value is a string — enum-backed and boolean
         * dropdowns store their raw value, and those used to match none of
         * the branches above and render no chip at all.
         */
        items = [rawValue.toString()];
      }

      /*
       * Resolve ids to their human label where we can. When we cannot, fall
       * back to the raw value instead of dropping the chip: the options list
       * is fetched lazily, so a filter restored from the URL is live on the
       * query *before* its labels exist. Returning null there left the user
       * looking at a filtered table with nothing to explain it and no
       * "Clear Filters" button to escape it.
       *
       * An option's label reads as its menu reads it, by the one rule on
       * DropdownOption.isUserContent (getDropdownOptionText): the product's
       * words in the reader's language, a name as written. The chip drew
       * every label as written, so a Spanish Health filter read "Con
       * problemas" in its menu and "Unhealthy" in its chip (#7690). A raw
       * value with no option is data, drawn as it is.
       */
      const entityNames: string = items
        .map((item: string) => {
          const entity: DropdownOption | undefined =
            data.filter.filterDropdownOptions?.find(
              (e: DropdownOption | undefined) => {
                return e?.value.toString() === item.toString();
              },
            );
          if (entity) {
            return getDropdownOptionText(entity, translateString).toString();
          }
          return item.toString();
        })
        .filter((name: string) => {
          return name !== "";
        })
        .join(", ");

      if (!entityNames) {
        return null;
      }

      const isMoreItems: boolean = items.length > 1;
      /*
       * A record has several labels, and one template: "Labels has none
       * of: Payments", but "Template is not Web servers".
       */
      const hasOneValue: boolean = data.filter.type !== FieldType.EntityArray;
      let template: string;
      if (matchMode === "all") {
        template = translationKey("{{field}} has all of: {{value}}");
      } else if (matchMode === "none" && hasOneValue) {
        template = isMoreItems
          ? translationKey("{{field}} is none of: {{value}}")
          : translationKey("{{field}} is not {{value}}");
      } else if (matchMode === "none") {
        template = translationKey("{{field}} has none of: {{value}}");
      } else if (isMoreItems) {
        template = translationKey("{{field}} is any of: {{value}}");
      } else {
        template = translationKey("{{field}} is {{value}}");
      }

      return renderChip(template, data.filter.title, { value: entityNames });
    }

    return filterText;
  };

  const filterChips: Array<RenderedFilterChip<T>> = translateFilterToChips({
    filters: props.filters,
    filterData: props.filterData || {},
  });

  if (props.filterError) {
    return <ErrorMessage message={props.filterError} />;
  }

  const showViewer: boolean = filterChips.length > 0;

  return (
    <div>
      {showViewer && (
        <div>
          <AppliedFilters
            title={
              props.pluralLabel
                ? translator.translateTemplate(
                    "Showing {{itemsName}} that match",
                    { itemsName: translatableTerm(props.pluralLabel) },
                  )
                : tx("Showing results that match")
            }
            chips={filterChips.map(
              (entry: RenderedFilterChip<T>): AppliedFilterChip => {
                return {
                  key: String(entry.key),
                  content: <FilterViewerItem text={entry.element} />,
                  removeLabel: translator.translateTemplate(
                    "Remove {{filter}} filter",
                    { filter: translatableTerm(entry.title) },
                  ),
                  onRemove: props.onFilterChanged
                    ? () => {
                        const nextFilterData: FilterData<T> = {
                          ...(props.filterData || {}),
                        };
                        delete nextFilterData[entry.key];
                        changeFilterData(nextFilterData);
                      }
                    : undefined,
                };
              },
            )}
            onEditFilters={props.onFilterModalOpen}
            onClearFilters={() => {
              changeFilterData({});
              props.onFilterModalClose?.();
            }}
          />
        </div>
      )}

      {props.showFilterModal && (
        <Modal
          modalWidth={ModalWidth.Large}
          isLoading={props.isModalLoading}
          title={
            props.pluralLabel || props.singularLabel
              ? translator.translateTemplate("Filter {{itemsName}}", {
                  itemsName: translatableTerm(
                    (props.pluralLabel || props.singularLabel) as string,
                  ),
                })
              : tx("Filter results")
          }
          isTitleTranslated={true}
          description={
            props.pluralLabel
              ? translator.translateTemplate(
                  "Narrow down {{itemsName}} by one or more criteria below.",
                  { itemsName: translatableTerm(props.pluralLabel) },
                )
              : tx("Narrow down results by one or more criteria below.")
          }
          submitButtonText={tx("Apply Filters")}
          onClose={() => {
            props.onFilterModalClose?.();
          }}
          onSubmit={() => {
            setTempFilterDataForModal({});
            if (props.onFilterChanged) {
              props.onFilterChanged({
                ...tempFilterDataForModal,
              });
            }
            props.onFilterModalClose?.();
          }}
        >
          <FiltersForm
            onFilterRefreshClick={props.onFilterRefreshClick}
            filterData={tempFilterDataForModal}
            filters={props.filters}
            id={props.id + "-form"}
            showFilter={true}
            onFilterChanged={(filterData: FilterData<T>) => {
              setTempFilterDataForModal(filterData);
            }}
            onAdvancedFiltersToggle={props.onAdvancedFiltersToggle}
          />
        </Modal>
      )}
    </div>
  );
};

export default FilterComponent;
