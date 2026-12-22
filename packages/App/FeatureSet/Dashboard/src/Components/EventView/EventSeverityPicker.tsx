import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import LayeredPopover from "Common/UI/Components/Tooltip/LayeredPopover";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  isRecordNameAsWritten,
  recordNameInSentence,
} from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

export interface EventSeverityOption {
  id: string;
  name: string;
  color: Color;
  order?: number | undefined;
}

export interface EventSeverityPickerConfig {
  currentSeverityId?: string | undefined;
  severityList: StateListType.IncidentSeverity | StateListType.AlertSeverity;
  loadSeverities: () => Promise<Array<EventSeverityOption>>;
  onSelect: (severity: EventSeverityOption) => Promise<void>;
  isDisabled?: boolean | undefined;
}

export interface EventSeverityPickerProps {
  severity: { name: string; color: Color };
  config: EventSeverityPickerConfig;
}

const EventSeverityPicker: FunctionComponent<EventSeverityPickerProps> = (
  props: EventSeverityPickerProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const translateLabel: (label: string) => string = (label: string): string => {
    return translateString(label) || label;
  };

  const anchorRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const requestIdRef: MutableRefObject<number> = useRef<number>(0);

  const [isOpen, setIsOpen] = useState<boolean>(false);
  const [options, setOptions] = useState<Array<EventSeverityOption>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [loadError, setLoadError] = useState<string>("");
  const [updateError, setUpdateError] = useState<string>("");
  const [isUpdating, setIsUpdating] = useState<boolean>(false);

  const isSeverityNameAsWritten: boolean = isRecordNameAsWritten(
    props.config.severityList,
    props.severity.name,
  );

  const loadOptions: () => Promise<void> = async (): Promise<void> => {
    const requestId: number = requestIdRef.current + 1;
    requestIdRef.current = requestId;

    setIsLoading(true);
    setLoadError("");

    try {
      const loaded: Array<EventSeverityOption> =
        await props.config.loadSeverities();

      if (requestId !== requestIdRef.current) {
        return;
      }

      const sorted: Array<EventSeverityOption> = [...loaded].sort(
        (a: EventSeverityOption, b: EventSeverityOption): number => {
          return (a.order ?? 0) - (b.order ?? 0);
        },
      );

      setOptions(sorted);
    } catch (err: unknown) {
      if (requestId !== requestIdRef.current) {
        return;
      }

      setLoadError(API.getFriendlyMessage(err));
    } finally {
      if (requestId === requestIdRef.current) {
        setIsLoading(false);
      }
    }
  };

  useEffect(() => {
    if (!isOpen) {
      return undefined;
    }

    setUpdateError("");
    void loadOptions();

    return () => {
      requestIdRef.current += 1;
    };
  }, [isOpen]);

  const isSelectedOption: (option: EventSeverityOption) => boolean = (
    option: EventSeverityOption,
  ): boolean => {
    if (props.config.currentSeverityId) {
      return option.id === props.config.currentSeverityId;
    }

    return option.name === props.severity.name;
  };

  const handleSelect: (option: EventSeverityOption) => Promise<void> = async (
    option: EventSeverityOption,
  ): Promise<void> => {
    if (isUpdating) {
      return;
    }

    if (isSelectedOption(option)) {
      setIsOpen(false);
      return;
    }

    setIsUpdating(true);
    setUpdateError("");

    try {
      await props.config.onSelect(option);
      setIsOpen(false);
    } catch (err: unknown) {
      setUpdateError(API.getFriendlyMessage(err));
    } finally {
      setIsUpdating(false);
    }
  };

  const isDisabled: boolean = Boolean(props.config.isDisabled || isUpdating);

  return (
    <>
      <button
        ref={anchorRef}
        type="button"
        data-testid="event-severity-picker-trigger"
        aria-haspopup="listbox"
        aria-expanded={isOpen}
        /*
         * One sentence with the severity in it, so each language puts the
         * name where it reads, with its own punctuation, not after
         * English's colon (#12092).
         */
        aria-label={translator.translateTemplate(
          "Change severity: {{severity}}",
          {
            severity: recordNameInSentence(
              props.config.severityList,
              props.severity.name,
            ),
          },
        )}
        title={translateLabel("Change severity")}
        disabled={isDisabled}
        onClick={() => {
          if (isDisabled) {
            return;
          }

          setIsOpen((open: boolean): boolean => {
            return !open;
          });
        }}
        className={`group inline-flex items-center gap-1 rounded-full pe-1 transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2 ${getHandDrawnButtonStateClassName(
          {
            isBusy: isUpdating,
            isLocked: Boolean(props.config.isDisabled),
            hoverClassName: "cursor-pointer hover:bg-gray-100",
          },
        )}`}
      >
        <Pill
          color={props.severity.color || Black}
          text={props.severity.name}
          isUserContent={isSeverityNameAsWritten}
        />
        <Icon
          icon={IconProp.ChevronDown}
          className="h-3.5 w-3.5 shrink-0 text-gray-500 transition-colors group-hover:text-gray-700"
        />
      </button>

      {isOpen && (
        <LayeredPopover
          anchorRef={anchorRef}
          onClose={() => {
            if (!isUpdating) {
              setIsOpen(false);
            }
          }}
          align="start"
          side="bottom"
          dataTestId="event-severity-picker-popover"
        >
          <div className="w-56 max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white py-1 shadow-lg">
            <div className="border-b border-gray-100 px-3 py-1.5 text-xs font-medium text-gray-500">
              {translateLabel("Change severity")}
            </div>

            {isLoading && (
              <div
                className="px-3 py-2 text-xs text-gray-500"
                data-testid="event-severity-picker-loading"
              >
                {translateLabel("Loading severities...")}
              </div>
            )}

            {!isLoading && loadError && (
              <div
                className="space-y-1.5 px-3 py-2 text-xs text-red-700"
                data-testid="event-severity-picker-error"
              >
                <p className="break-words">
                  <ErrorInSentence message={loadError} showWhereToLook={true} />
                </p>
                <button
                  type="button"
                  onClick={() => {
                    void loadOptions();
                  }}
                  className="font-medium text-indigo-600 underline-offset-2 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                >
                  {translateLabel("Try again")}
                </button>
              </div>
            )}

            {!isLoading && !loadError && options.length === 0 && (
              <div className="px-3 py-2 text-xs text-gray-500">
                {translateLabel("No severities available.")}
              </div>
            )}

            {!isLoading && !loadError && options.length > 0 && (
              <div
                role="listbox"
                aria-label={translateLabel("Change severity")}
                className="max-h-60 overflow-y-auto py-1"
              >
                {options.map((option: EventSeverityOption) => {
                  const isSelected: boolean = isSelectedOption(option);
                  const isNameAsWritten: boolean = isRecordNameAsWritten(
                    props.config.severityList,
                    option.name,
                  );
                  const label: string = isNameAsWritten
                    ? option.name
                    : translateLabel(option.name);

                  return (
                    <button
                      key={option.id}
                      type="button"
                      role="option"
                      aria-selected={isSelected}
                      disabled={isUpdating}
                      data-testid={`event-severity-option-${option.id}`}
                      onClick={() => {
                        void handleSelect(option);
                      }}
                      className={`flex w-full items-center justify-between gap-2 px-3 py-1.5 text-start text-sm transition focus:bg-gray-50 focus:outline-none ${getHandDrawnButtonStateClassName(
                        {
                          isBusy: isUpdating,
                          hoverClassName: "cursor-pointer hover:bg-gray-50",
                        },
                      )} ${
                        isSelected
                          ? "bg-indigo-50 font-medium text-indigo-700"
                          : "text-gray-700"
                      }`}
                    >
                      <span className="flex min-w-0 items-center gap-2">
                        <span
                          aria-hidden="true"
                          className="h-2.5 w-2.5 shrink-0 rounded-full"
                          style={{
                            backgroundColor: (option.color || Black).toString(),
                          }}
                        />
                        <span className="truncate">{label}</span>
                      </span>
                      {isSelected && (
                        <Icon
                          icon={IconProp.Check}
                          className="h-4 w-4 shrink-0 text-indigo-600"
                        />
                      )}
                    </button>
                  );
                })}
              </div>
            )}

            {updateError && (
              <div
                role="alert"
                className="border-t border-red-100 bg-red-50 px-3 py-2 text-xs text-red-700"
                data-testid="event-severity-picker-update-error"
              >
                <ErrorInSentence message={updateError} showWhereToLook={true} />
              </div>
            )}
          </div>
        </LayeredPopover>
      )}
    </>
  );
};

export default EventSeverityPicker;
