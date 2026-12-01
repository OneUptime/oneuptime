import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import OriginAllowList from "Common/Utils/Telemetry/OriginAllowList";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

export interface ComponentProps {
  value?: Array<string> | string | undefined;
  onChange?: ((value: Array<string>) => void) | undefined;
  onBlur?: (() => void) | undefined;
  error?: string | undefined;
  placeholder?: string | undefined;
}

/*
 * Normalizes any stored or draft value (string[], JSON string, or blank) into
 * a clean list of origin strings.
 */
export function parseAllowedOriginsValue(value: unknown): Array<string> {
  if (Array.isArray(value)) {
    return value
      .filter((entry: unknown): entry is string => {
        return typeof entry === "string" && entry.trim().length > 0;
      })
      .map((entry: string): string => {
        return entry.trim();
      });
  }

  if (typeof value === "string" && value.trim()) {
    try {
      const parsed: unknown = JSON.parse(value);
      if (Array.isArray(parsed)) {
        return parseAllowedOriginsValue(parsed);
      }
    } catch {
      return value
        .split(/[\n,]/)
        .map((entry: string): string => {
          return entry.trim();
        })
        .filter((entry: string): boolean => {
          return entry.length > 0;
        });
    }
  }

  return [];
}

/*
 * Structured origin list editor (#11686): replaces the raw JSON array textarea
 * on Telemetry Ingestion Keys with a clean URL/app:// list that validates each
 * entry via OriginAllowList before adding it.
 */
const AllowedOriginsInput: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [origins, setOrigins] = useState<Array<string>>(() => {
    return parseAllowedOriginsValue(props.value);
  });
  const [draft, setDraft] = useState<string>("");
  const [draftError, setDraftError] = useState<string>("");

  useEffect(() => {
    setOrigins(parseAllowedOriginsValue(props.value));
  }, [props.value]);

  const emitOrigins: (next: Array<string>) => void = (
    next: Array<string>,
  ): void => {
    setOrigins(next);
    props.onChange?.(next);
    props.onBlur?.();
  };

  const addDraftEntries: (raw: string) => void = (raw: string): void => {
    const candidates: Array<string> = raw
      .split(/[\n,]/)
      .map((entry: string): string => {
        return entry.trim();
      })
      .filter((entry: string): boolean => {
        return entry.length > 0;
      });

    if (candidates.length === 0) {
      return;
    }

    for (const candidate of candidates) {
      const validationError: string | null =
        OriginAllowList.validateOriginPattern(candidate);

      if (validationError) {
        setDraftError(validationError);
        return;
      }
    }

    const existingNormalized: Set<string> = new Set(
      origins.map((entry: string): string => {
        return OriginAllowList.normalizeOrigin(entry);
      }),
    );

    const next: Array<string> = [...origins];

    for (const candidate of candidates) {
      const normalized: string = OriginAllowList.normalizeOrigin(candidate);
      if (normalized && !existingNormalized.has(normalized)) {
        existingNormalized.add(normalized);
        next.push(candidate);
      }
    }

    setDraft("");
    setDraftError("");
    emitOrigins(next);
  };

  const removeOriginAt: (index: number) => void = (index: number): void => {
    const next: Array<string> = origins.filter(
      (_entry: string, i: number): boolean => {
        return i !== index;
      },
    );
    emitOrigins(next);
  };

  return (
    <div className="space-y-2.5" data-testid="allowed-origins-input">
      {origins.length > 0 ? (
        <ul className="divide-y divide-gray-100 rounded-md border border-gray-200 bg-white dark:divide-gray-800 dark:border-gray-700 dark:bg-gray-900">
          {origins.map((origin: string, index: number): ReactElement => {
            return (
              <li
                key={`${origin}-${index}`}
                className="flex items-center justify-between gap-2 px-3 py-2"
              >
                <span className="min-w-0 break-all font-mono text-xs text-gray-800 dark:text-gray-200">
                  {origin}
                </span>
                <Button
                  icon={IconProp.Trash}
                  buttonStyle={ButtonStyleType.ICON}
                  buttonSize={ButtonSize.ExtraSmall}
                  ariaLabel={translator.translateTemplate("Remove {{origin}}", {
                    origin,
                  })}
                  isAriaLabelTranslated={true}
                  dataTestId={`remove-allowed-origin-${index}`}
                  onClick={() => {
                    removeOriginAt(index);
                  }}
                />
              </li>
            );
          })}
        </ul>
      ) : (
        <p className="text-xs text-gray-500 dark:text-gray-400">
          {translator.translateText("No allowed origins added yet.")}
        </p>
      )}

      <div className="flex flex-wrap items-start gap-2">
        <div className="min-w-[14rem] flex-1">
          <Input
            type={InputType.TEXT}
            value={draft}
            ariaLabel={translator.translateText("Allowed Origins")}
            placeholder={
              props.placeholder ||
              "https://app.example.com or app://com.example.mobile"
            }
            dataTestId="allowed-origins-draft-input"
            disableSpellCheck={true}
            onChange={(value: string) => {
              setDraft(value);
              if (draftError) {
                setDraftError("");
              }
            }}
            onEnterPress={() => {
              addDraftEntries(draft);
            }}
            onBlur={() => {
              if (draft.trim()) {
                addDraftEntries(draft);
              }
            }}
          />
        </div>
        <Button
          title="Add Origin"
          icon={IconProp.Add}
          buttonStyle={ButtonStyleType.OUTLINE}
          dataTestId="add-allowed-origin-button"
          onClick={() => {
            addDraftEntries(draft);
          }}
        />
      </div>

      {draftError ? (
        <FieldError message={draftError} />
      ) : props.error ? (
        <FieldError message={props.error} />
      ) : (
        <></>
      )}
    </div>
  );
};

export default AllowedOriginsInput;
