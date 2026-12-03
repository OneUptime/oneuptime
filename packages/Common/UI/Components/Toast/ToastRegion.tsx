import Icon from "../Icon/Icon";
import IconProp from "../../../Types/Icon/IconProp";
import Toast, { ToastItem, ToastType } from "../../Utils/Toast";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, {
  FunctionComponent,
  KeyboardEvent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * Where the app's toasts are drawn (Common/UI/Utils/Toast, #9120): mounted
 * once, at the root of every app, beside NewVersionNotice.
 *
 * - Two live regions that are always on the page, empty or not, so a
 *   screen reader hears what is put in them: a polite one (role="status")
 *   for a success or a note, read when the reader is free, and an
 *   assertive one (role="alert") for an error, read at once.
 * - Each toast has its close button, and Escape closes the toast the focus
 *   is in. A success goes by itself; the pointer or the focus on it holds
 *   it there until they leave, pausing the bottom countdown progress bar.
 *   An error stays until it is closed and carries a subtle red border.
 * - It rises in from the bottom corner (ou-animate-toast-in) and fades/slides
 *   out smoothly when dismissed (ou-animate-toast-out), both gated strictly on
 *   prefers-reduced-motion: no-preference in Theme.css.
 * - The bottom corner at the end of the reading direction (the right, or
 *   the left in Arabic and Persian), away from NewVersionNotice at the
 *   start; the width of a phone's screen less its margins on a phone.
 *   Over dialogs (z-[60]): a dialog that saved and closed, or one still open
 *   when something failed, does not hide what is said about it.
 * - Drawn with colour classes Theme.css re-colours under html.dark
 *   (ToastDarkMode guards them), so it reads the same in the dark theme.
 */

export const TOAST_EXIT_DURATION_IN_MS: number = 160;

const shouldAnimateToastExit: () => boolean = (): boolean => {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: no-preference)").matches
  );
};

interface ToastLook {
  icon: IconProp;
  iconClassName: string;
  borderClassName: string;
  progressClassName: string;
}

const LOOK_BY_TYPE: Record<ToastType, ToastLook> = {
  [ToastType.Success]: {
    icon: IconProp.CheckCircle,
    iconClassName: "h-5 w-5 text-green-600",
    borderClassName: "border-gray-200",
    progressClassName: "bg-green-500",
  },
  [ToastType.Error]: {
    icon: IconProp.ExclaimationCircle,
    iconClassName: "h-5 w-5 text-red-600",
    borderClassName: "border-red-200",
    progressClassName: "bg-red-500",
  },
  [ToastType.Info]: {
    icon: IconProp.InformationCircle,
    iconClassName: "h-5 w-5 text-indigo-600",
    borderClassName: "border-gray-200",
    progressClassName: "bg-indigo-500",
  },
};

interface ToastCardProps {
  toast: ToastItem;
  translator: Translator;
  isExiting?: boolean | undefined;
  onExitComplete?: ((id: string) => void) | undefined;
}

const ToastCard: FunctionComponent<ToastCardProps> = (
  props: ToastCardProps,
): ReactElement => {
  const { toast } = props;
  const isExiting: boolean = Boolean(props.isExiting);
  const [isHeld, setIsHeld] = useState<boolean>(false);
  const remainingInMsRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(toast.durationInMs);

  /*
   * Shown again (the same words twice), or given another time: its time
   * starts again. Before the timer below, so the timer reads it.
   */
  useEffect(() => {
    remainingInMsRef.current = toast.durationInMs;
  }, [toast.revision, toast.durationInMs]);

  useEffect(() => {
    const remainingInMs: number | null = remainingInMsRef.current;

    if (remainingInMs === null || isHeld || isExiting) {
      return;
    }

    const startedAt: number = Date.now();
    const timer: ReturnType<typeof setTimeout> = setTimeout(
      () => {
        Toast.dismiss(toast.id);
      },
      Math.max(0, remainingInMs),
    );

    return () => {
      clearTimeout(timer);

      // Held, or shown again: what is left of its time.
      if (remainingInMsRef.current !== null) {
        remainingInMsRef.current = Math.max(
          0,
          remainingInMsRef.current - (Date.now() - startedAt),
        );
      }
    };
  }, [isHeld, isExiting, toast.id, toast.revision, toast.durationInMs]);

  const look: ToastLook = LOOK_BY_TYPE[toast.type];

  const onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void = (
    event: KeyboardEvent<HTMLDivElement>,
  ): void => {
    if (event.key === "Escape") {
      // The toast, not the dialog under it.
      event.stopPropagation();
      Toast.dismiss(toast.id);
    }
  };

  const hasProgressBar: boolean =
    toast.durationInMs !== null && toast.durationInMs > 0 && !isExiting;

  return (
    <div
      className={`${
        isExiting
          ? "ou-animate-toast-out pointer-events-none"
          : "ou-animate-toast-in pointer-events-auto"
      } relative flex w-full items-start gap-3 overflow-hidden rounded-xl border ${
        look.borderClassName
      } bg-white p-4 text-start shadow-lg`}
      data-testid={toast.dataTestId || "toast"}
      data-toast-type={toast.type}
      data-toast-exiting={isExiting ? "true" : undefined}
      aria-hidden={isExiting ? true : undefined}
      onAnimationEnd={
        isExiting
          ? () => {
              props.onExitComplete?.(toast.id);
            }
          : undefined
      }
      onMouseEnter={() => {
        setIsHeld(true);
      }}
      onMouseLeave={() => {
        setIsHeld(false);
      }}
      onFocus={() => {
        setIsHeld(true);
      }}
      onBlur={(event: React.FocusEvent<HTMLDivElement>) => {
        // Still in the toast: from its action to its close button.
        if (
          event.relatedTarget instanceof Node &&
          event.currentTarget.contains(event.relatedTarget)
        ) {
          return;
        }

        setIsHeld(false);
      }}
      onKeyDown={onKeyDown}
    >
      <div className="flex-none pt-0.5" aria-hidden="true">
        <Icon icon={look.icon} className={look.iconClassName} />
      </div>
      <div className="min-w-0 flex-1 pt-0.5">
        <p
          className="break-words text-sm font-medium text-gray-900 text-pretty"
          data-testid="toast-title"
        >
          {toast.title}
        </p>
        {toast.description ? (
          <div
            className="mt-1 break-words text-sm text-gray-500 text-pretty"
            data-testid="toast-description"
          >
            {toast.description}
          </div>
        ) : (
          <></>
        )}
        {toast.action ? (
          <button
            type="button"
            className="mt-2 rounded-md text-sm font-semibold text-indigo-600 transition-colors duration-150 ease-out hover:text-indigo-500 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            data-testid="toast-action"
            onClick={() => {
              Toast.dismiss(toast.id);
              toast.action?.onClick();
            }}
          >
            {toast.action.title}
          </button>
        ) : (
          <></>
        )}
      </div>
      <button
        type="button"
        className="-m-1.5 inline-flex h-7 w-7 flex-none items-center justify-center rounded-md text-gray-400 transition-colors duration-150 ease-out hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:-m-2 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11"
        aria-label={props.translator.translateText("Dismiss")}
        data-testid="toast-dismiss"
        onClick={() => {
          Toast.dismiss(toast.id);
        }}
      >
        <Icon icon={IconProp.Close} className="h-4 w-4" />
      </button>
      {hasProgressBar ? (
        <div
          key={`progress-${toast.revision}`}
          aria-hidden="true"
          data-testid="toast-progress"
          className={`ou-toast-progress pointer-events-none absolute inset-x-0 bottom-0 h-0.5 ${look.progressClassName}`}
          style={{
            animationDuration: `${toast.durationInMs}ms`,
            animationPlayState: isHeld ? "paused" : "running",
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

interface RenderedToast {
  toast: ToastItem;
  isExiting: boolean;
}

const ToastRegion: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [toasts, setToasts] = useState<ReadonlyArray<ToastItem>>(
    Toast.getToasts(),
  );
  const [exitingToasts, setExitingToasts] = useState<Array<ToastItem>>([]);
  const activeToastsRef: React.MutableRefObject<ReadonlyArray<ToastItem>> =
    useRef<ReadonlyArray<ToastItem>>(toasts);
  activeToastsRef.current = toasts;
  const exitTimersRef: React.MutableRefObject<
    Map<string, ReturnType<typeof setTimeout>>
  > = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());

  const finishExitingToast: (id: string) => void = useCallback(
    (id: string): void => {
      const existingTimer: ReturnType<typeof setTimeout> | undefined =
        exitTimersRef.current.get(id);

      if (existingTimer) {
        clearTimeout(existingTimer);
        exitTimersRef.current.delete(id);
      }

      setExitingToasts((previous: Array<ToastItem>): Array<ToastItem> => {
        if (
          !previous.some((item: ToastItem): boolean => {
            return item.id === id;
          })
        ) {
          return previous;
        }

        return previous.filter((item: ToastItem): boolean => {
          return item.id !== id;
        });
      });
    },
    [],
  );

  useEffect(() => {
    // Whatever was shown before this subscribed.
    const initial: ReadonlyArray<ToastItem> = Toast.getToasts();
    activeToastsRef.current = initial;
    setToasts(initial);

    const unsubscribe: () => void = Toast.subscribe(
      (next: ReadonlyArray<ToastItem>): void => {
        const previous: ReadonlyArray<ToastItem> = activeToastsRef.current;
        const nextIds: Set<string> = new Set(
          next.map((item: ToastItem): string => {
            return item.id;
          }),
        );

        // Cancel exiting if a toast with the same id re-enters.
        for (const id of nextIds) {
          if (exitTimersRef.current.has(id)) {
            finishExitingToast(id);
          }
        }

        const removed: Array<ToastItem> = previous.filter(
          (item: ToastItem): boolean => {
            return !nextIds.has(item.id);
          },
        );

        if (removed.length > 0 && shouldAnimateToastExit()) {
          setExitingToasts(
            (currentExiting: Array<ToastItem>): Array<ToastItem> => {
              const existingIds: Set<string> = new Set(
                currentExiting.map((item: ToastItem): string => {
                  return item.id;
                }),
              );
              const additions: Array<ToastItem> = removed.filter(
                (item: ToastItem): boolean => {
                  return !existingIds.has(item.id);
                },
              );

              if (additions.length === 0) {
                return currentExiting;
              }

              return [...currentExiting, ...additions];
            },
          );

          for (const item of removed) {
            if (!exitTimersRef.current.has(item.id)) {
              const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
                finishExitingToast(item.id);
              }, TOAST_EXIT_DURATION_IN_MS);

              exitTimersRef.current.set(item.id, timer);
            }
          }
        }

        activeToastsRef.current = next;
        setToasts(next);
      },
    );

    return () => {
      unsubscribe();

      for (const timer of exitTimersRef.current.values()) {
        clearTimeout(timer);
      }

      exitTimersRef.current.clear();
    };
  }, [finishExitingToast]);

  const renderedToasts: Array<RenderedToast> = [
    ...toasts.map((toast: ToastItem): RenderedToast => {
      return { toast, isExiting: false };
    }),
    ...exitingToasts
      .filter((exiting: ToastItem): boolean => {
        return !toasts.some((active: ToastItem): boolean => {
          return active.id === exiting.id;
        });
      })
      .map((toast: ToastItem): RenderedToast => {
        return { toast, isExiting: true };
      }),
  ];

  const errors: Array<RenderedToast> = renderedToasts.filter(
    (entry: RenderedToast): boolean => {
      return entry.toast.type === ToastType.Error;
    },
  );

  const others: Array<RenderedToast> = renderedToasts.filter(
    (entry: RenderedToast): boolean => {
      return entry.toast.type !== ToastType.Error;
    },
  );

  const drawToast: (entry: RenderedToast) => ReactElement = (
    entry: RenderedToast,
  ): ReactElement => {
    return (
      <ToastCard
        key={entry.toast.id}
        toast={entry.toast}
        translator={translator}
        isExiting={entry.isExiting}
        onExitComplete={finishExitingToast}
      />
    );
  };

  return (
    <div
      data-testid="toast-region"
      className="pointer-events-none fixed inset-x-4 bottom-[max(1rem,env(safe-area-inset-bottom))] z-[60] flex flex-col gap-2 print:hidden sm:inset-x-auto sm:bottom-6 sm:end-6 sm:w-[24rem]"
    >
      <div
        role="alert"
        aria-live="assertive"
        data-testid="toast-region-errors"
        className="flex flex-col gap-2"
      >
        {errors.map(drawToast)}
      </div>
      <div
        role="status"
        aria-live="polite"
        data-testid="toast-region-status"
        className="flex flex-col gap-2"
      >
        {others.map(drawToast)}
      </div>
    </div>
  );
};

export default ToastRegion;
