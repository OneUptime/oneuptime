import { MutableRefObject, useCallback, useRef, useState } from "react";

/*
 * Keeps what a page says of a run in step with the timeline under it.
 *
 * A run moves on while its page is open - it waits, pages, is acknowledged -
 * so whenever the timeline is read again the summary above it is read again
 * too: a page that listed an acknowledgement under "Executing" would
 * contradict itself. The timeline's first read goes with the summary's own.
 */
export interface TimelineSummary {
  // The summary is read again whenever this changes.
  refresher: boolean;
  // Told each time the timeline was read.
  onTimelineRead: () => void;
}

const useTimelineSummary: () => TimelineSummary = (): TimelineSummary => {
  const [refresher, setRefresher] = useState<boolean>(false);
  const isTimelineRead: MutableRefObject<boolean> = useRef<boolean>(false);

  const onTimelineRead: () => void = useCallback((): void => {
    if (!isTimelineRead.current) {
      isTimelineRead.current = true;
      return;
    }

    setRefresher((current: boolean): boolean => {
      return !current;
    });
  }, []);

  return { refresher, onTimelineRead };
};

export default useTimelineSummary;
