import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type MutableRefObject,
} from "react";
import { getFriendlyErrorMessage } from "../utils/error";

export type PasskeySessionProgress = "preparing" | "browser" | "verifying";

export interface UsePasskeyAuthSessionOptions {
  /** Notice shown when the user cancels before the verifying phase. */
  canceledNotice: string;
}

export interface PasskeyRunContext<TProgress extends string> {
  signal: AbortSignal;
  onProgress: (progress: TProgress) => void;
  isActive: () => boolean;
}

export interface UsePasskeyAuthSessionResult<
  TProgress extends string = PasskeySessionProgress,
> {
  progress: TProgress | null;
  notice: string | null;
  error: string | null;
  isBusy: boolean;
  start: (
    run: (ctx: PasskeyRunContext<TProgress>) => Promise<void>,
    options?: {
      blocked?: boolean;
      onBeforeStart?: () => void;
    },
  ) => Promise<void>;
  cancel: () => void;
  abortSilently: () => void;
  setNotice: (notice: string | null) => void;
  setError: (error: string | null) => void;
  clearFeedback: () => void;
}

/**
 * Manages the AbortController, progress stage, cancellation lock during
 * verification, unmount cleanup, and feedback notices for browser-mediated
 * passkey sign-in and passkey enrolment flows.
 */
export function usePasskeyAuthSession<
  TProgress extends string = PasskeySessionProgress,
>(
  options: UsePasskeyAuthSessionOptions,
): UsePasskeyAuthSessionResult<TProgress> {
  const { canceledNotice }: UsePasskeyAuthSessionOptions = options;
  const [progress, setProgress] = useState<TProgress | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const attemptRef: MutableRefObject<AbortController | null> =
    useRef<AbortController | null>(null);
  const progressRef: MutableRefObject<TProgress | null> =
    useRef<TProgress | null>(null);
  progressRef.current = progress;

  useEffect((): (() => void) => {
    return (): void => {
      attemptRef.current?.abort();
      attemptRef.current = null;
    };
  }, []);

  const abortSilently: () => void = useCallback((): void => {
    attemptRef.current?.abort();
    attemptRef.current = null;
    setProgress(null);
  }, []);

  const clearFeedback: () => void = useCallback((): void => {
    setError(null);
    setNotice(null);
  }, []);

  const cancel: () => void = useCallback((): void => {
    if (progressRef.current === "verifying") {
      return;
    }

    attemptRef.current?.abort();
    attemptRef.current = null;
    setProgress(null);
    setNotice(canceledNotice);
  }, [canceledNotice]);

  const start: UsePasskeyAuthSessionResult<TProgress>["start"] = useCallback(
    async (
      run: (ctx: PasskeyRunContext<TProgress>) => Promise<void>,
      runOptions?: {
        blocked?: boolean;
        onBeforeStart?: () => void;
      },
    ): Promise<void> => {
      if (attemptRef.current || runOptions?.blocked) {
        return;
      }

      const attempt: AbortController = new AbortController();
      attemptRef.current = attempt;
      runOptions?.onBeforeStart?.();
      setError(null);
      setNotice(null);
      setProgress("preparing" as TProgress);

      const isActive: () => boolean = (): boolean => {
        return attemptRef.current === attempt && !attempt.signal.aborted;
      };

      try {
        await run({
          signal: attempt.signal,
          onProgress: (nextProgress: TProgress): void => {
            if (isActive()) {
              setProgress(nextProgress);
            }
          },
          isActive,
        });
      } catch (err: unknown) {
        if (isActive()) {
          setError(getFriendlyErrorMessage(err));
        }
      } finally {
        if (attemptRef.current === attempt) {
          attemptRef.current = null;
          setProgress(null);
        }
      }
    },
    [],
  );

  return {
    progress,
    notice,
    error,
    isBusy: progress !== null,
    start,
    cancel,
    abortSilently,
    setNotice,
    setError,
    clearFeedback,
  };
}
