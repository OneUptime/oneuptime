import FieldError from "../Forms/Fields/FieldError";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

export interface ComponentProps {
  length?: number | undefined;
  value?: string | undefined;
  initialValue?: string | undefined;
  onChange?: ((value: string) => void) | undefined;
  onComplete?: ((value: string) => void) | undefined;
  onEnterPress?: (() => void) | undefined;
  onBlur?: (() => void) | undefined;
  autoFocus?: boolean | undefined;
  disabled?: boolean | undefined;
  error?: string | undefined;
  dataTestId?: string | undefined;
  ariaLabelledby?: string | undefined;
  ariaDescribedby?: string | undefined;
  ariaLabel?: string | undefined;
  name?: string | undefined;
  id?: string | undefined;
  tabIndex?: number | undefined;
}

const DEFAULT_OTP_LENGTH: number = 6;

export const sanitizeOtpDigits: (raw: string, length: number) => string = (
  raw: string,
  length: number,
): string => {
  return raw.replace(/\D/g, "").slice(0, length);
};

/*
 * Accessible 6-digit OTP / TOTP input backed by a single real <input> layered
 * over segmented digit slots. Using one backing <input> keeps native
 * autoComplete="one-time-code" (iOS/Android/macOS/password-manager autofill),
 * full paste support (stripping spaces/hyphens), standard keyboard navigation
 * (ArrowLeft, ArrowRight, Home, End, Backspace, Delete, Select All), and a
 * single coherent screen-reader announcement.
 */
const OtpCodeInput: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const length: number = props.length ?? DEFAULT_OTP_LENGTH;
  const isControlled: boolean = props.value !== undefined;

  const [uncontrolledValue, setUncontrolledValue] = useState<string>(() => {
    return sanitizeOtpDigits(props.initialValue || "", length);
  });
  const [isFocused, setIsFocused] = useState<boolean>(false);
  const [caretIndex, setCaretIndex] = useState<number>(0);

  const inputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const lastCompletedCodeRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  const currentValue: string = isControlled
    ? sanitizeOtpDigits(props.value || "", length)
    : uncontrolledValue;

  const prevValueRef: React.MutableRefObject<string> =
    useRef<string>(currentValue);

  useEffect(() => {
    prevValueRef.current = currentValue;
    if (currentValue.length < length) {
      lastCompletedCodeRef.current = null;
    }
  }, [currentValue, length]);

  useEffect(() => {
    if (props.autoFocus && !props.disabled && inputRef.current) {
      inputRef.current.focus();
    }
  }, [props.autoFocus, props.disabled]);

  const syncCaretFromInput: (
    element?: HTMLInputElement | null,
    valueLengthOverride?: number,
  ) => void = (
    element?: HTMLInputElement | null,
    valueLengthOverride?: number,
  ): void => {
    const target: HTMLInputElement | null = element ?? inputRef.current;
    const valLen: number = valueLengthOverride ?? currentValue.length;

    if (!target) {
      setCaretIndex(Math.min(valLen, length - 1));
      return;
    }

    const pos: number =
      typeof target.selectionStart === "number"
        ? target.selectionStart
        : valLen;
    setCaretIndex(Math.min(Math.max(pos, 0), length - 1));
  };

  const applyValue: (
    nextRaw: string,
    target?: HTMLInputElement | null,
  ) => void = (nextRaw: string, target?: HTMLInputElement | null): void => {
    const previousValue: string = prevValueRef.current;
    const sanitized: string = sanitizeOtpDigits(nextRaw, length);

    if (!isControlled) {
      setUncontrolledValue(sanitized);
    }

    prevValueRef.current = sanitized;

    if (sanitized !== previousValue) {
      props.onChange?.(sanitized);
    }

    syncCaretFromInput(target, sanitized.length);

    if (sanitized.length < length) {
      lastCompletedCodeRef.current = null;
      return;
    }

    if (
      !props.disabled &&
      sanitized.length === length &&
      sanitized !== lastCompletedCodeRef.current
    ) {
      lastCompletedCodeRef.current = sanitized;
      props.onComplete?.(sanitized);
    }
  };

  const handleChange: (event: React.ChangeEvent<HTMLInputElement>) => void = (
    event: React.ChangeEvent<HTMLInputElement>,
  ): void => {
    applyValue(event.target.value, event.target);
  };

  const handlePaste: (event: React.ClipboardEvent<HTMLInputElement>) => void = (
    event: React.ClipboardEvent<HTMLInputElement>,
  ): void => {
    const pastedText: string = event.clipboardData.getData("text");
    if (!pastedText) {
      return;
    }

    event.preventDefault();
    const target: HTMLInputElement = event.currentTarget;
    const selStart: number = target.selectionStart ?? currentValue.length;
    const selEnd: number = target.selectionEnd ?? currentValue.length;
    const cleanedPasted: string = pastedText.replace(/\D/g, "");

    /*
     * When pasting a full code (e.g. "123 456" or "123-456") replace the whole
     * input so users can re-paste a fresh code without manually clearing first;
     * for partial pastes, splice into the current selection.
     */
    const nextValue: string =
      cleanedPasted.length >= length
        ? cleanedPasted.slice(0, length)
        : (
            currentValue.slice(0, selStart) +
            cleanedPasted +
            currentValue.slice(selEnd)
          ).slice(0, length);

    applyValue(nextValue, target);

    const nextCaret: number = Math.min(nextValue.length, length);
    requestAnimationFrame(() => {
      if (inputRef.current) {
        inputRef.current.setSelectionRange(nextCaret, nextCaret);
        syncCaretFromInput(inputRef.current, nextValue.length);
      }
    });
  };

  const handleKeyDown: (
    event: React.KeyboardEvent<HTMLInputElement>,
  ) => void = (event: React.KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === "Enter") {
      event.preventDefault();
      if (!props.disabled) {
        props.onEnterPress?.();
      }
      return;
    }

    if (
      event.key === "ArrowLeft" ||
      event.key === "ArrowRight" ||
      event.key === "Home" ||
      event.key === "End" ||
      event.key === "Backspace" ||
      event.key === "Delete"
    ) {
      const target: HTMLInputElement = event.currentTarget;
      requestAnimationFrame(() => {
        syncCaretFromInput(target);
      });
    }
  };

  const slots: Array<number> = Array.from(
    { length },
    (_: unknown, index: number): number => {
      return index;
    },
  );

  return (
    <div className="w-full" dir="ltr">
      <div className="relative w-full">
        <div
          aria-hidden="true"
          className="grid grid-cols-6 gap-2 sm:gap-2.5"
          data-testid={
            props.dataTestId ? `${props.dataTestId}-slots` : undefined
          }
        >
          {slots.map((index: number): ReactElement => {
            const digit: string = currentValue[index] || "";
            const isActiveSlot: boolean =
              isFocused && !props.disabled && index === caretIndex;
            const hasError: boolean = Boolean(props.error);

            let slotClassName: string =
              "flex h-12 items-center justify-center rounded-lg border font-mono text-lg font-semibold tabular-nums transition-all select-none ";

            if (props.disabled) {
              slotClassName += "border-gray-200 bg-gray-100 text-gray-500";
            } else if (hasError) {
              slotClassName += isActiveSlot
                ? "border-red-500 bg-white text-red-900 ring-2 ring-red-500"
                : "border-red-300 bg-white text-red-900";
            } else if (isActiveSlot) {
              slotClassName +=
                "border-indigo-500 bg-white text-gray-900 ring-2 ring-indigo-500";
            } else if (digit) {
              slotClassName += "border-gray-400 bg-white text-gray-900";
            } else {
              slotClassName += "border-gray-300 bg-white text-gray-900";
            }

            return (
              <div
                key={index}
                data-active={isActiveSlot ? "true" : "false"}
                className={slotClassName}
              >
                {digit ? (
                  <span>{digit}</span>
                ) : isActiveSlot ? (
                  <span className="h-5 w-0.5 animate-pulse bg-indigo-500" />
                ) : (
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 rounded-full bg-gray-300"
                  />
                )}
              </div>
            );
          })}
        </div>

        <input
          ref={inputRef}
          id={props.id}
          name={props.name}
          type="text"
          inputMode="numeric"
          pattern="[0-9]*"
          autoComplete="one-time-code"
          autoFocus={props.autoFocus}
          disabled={props.disabled}
          tabIndex={props.tabIndex ?? 0}
          value={currentValue}
          data-testid={props.dataTestId}
          aria-label={props.ariaLabel}
          aria-labelledby={props.ariaLabelledby}
          aria-describedby={props.ariaDescribedby}
          aria-invalid={props.error ? "true" : undefined}
          onChange={handleChange}
          onPaste={handlePaste}
          onKeyDown={handleKeyDown}
          onKeyUp={(event: React.KeyboardEvent<HTMLInputElement>) => {
            syncCaretFromInput(event.currentTarget);
          }}
          onSelect={(event: React.SyntheticEvent<HTMLInputElement>) => {
            syncCaretFromInput(event.currentTarget);
          }}
          onClick={(event: React.MouseEvent<HTMLInputElement>) => {
            syncCaretFromInput(event.currentTarget);
          }}
          onFocus={(event: React.FocusEvent<HTMLInputElement>) => {
            setIsFocused(true);
            syncCaretFromInput(event.currentTarget);
          }}
          onBlur={() => {
            setIsFocused(false);
            props.onBlur?.();
          }}
          className={`absolute inset-0 h-full w-full opacity-0 ${
            props.disabled ? "cursor-not-allowed" : "cursor-text"
          }`}
        />
      </div>

      {props.error && <FieldError message={props.error} />}
    </div>
  );
};

export default OtpCodeInput;
