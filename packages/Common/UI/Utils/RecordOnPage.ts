import { useSyncExternalStore } from "react";

/*
 * WHOSE PAGE IS ON THE SCREEN, FOR THE BAR ABOVE IT (#16337).
 *
 * A record is named by its page's title. Scrolled down on an on-call
 * schedule, that title was gone, and nothing left on the screen said which
 * schedule it was. So a record's page (Components/Page) says here what its
 * title reads and where that title is, and the top bar, the one part that
 * never scrolls away, says it once the title has gone
 * (Navbar/NavBarRecordName).
 */
export interface RecordOnPage {
  // What the record is, in the reader's words: "On-Call Schedule".
  kind?: string | undefined;
  // The number of a record its project numbers: "INC-18".
  number?: string | undefined;
  // Its name, as typed.
  name: string;
  // The page's title: while it is on the screen, nothing else names the page.
  title: HTMLElement;
}

let recordOnPage: RecordOnPage | null = null;

const listeners: Set<() => void> = new Set<() => void>();

const tellListeners: () => void = (): void => {
  for (const listener of [...listeners]) {
    listener();
  }
};

const subscribe: (listener: () => void) => () => void = (
  listener: () => void,
): (() => void) => {
  listeners.add(listener);

  return (): void => {
    listeners.delete(listener);
  };
};

const getRecordOnPage: () => RecordOnPage | null = (): RecordOnPage | null => {
  return recordOnPage;
};

/*
 * Says whose page is on the screen. Returns what takes it back, which leaves
 * a page that has said so since alone: one page going away after the next is
 * drawn must not take the next one's name with it.
 */
export const setRecordOnPage: (record: RecordOnPage) => () => void = (
  record: RecordOnPage,
): (() => void) => {
  recordOnPage = record;
  tellListeners();

  return (): void => {
    if (recordOnPage === record) {
      recordOnPage = null;
      tellListeners();
    }
  };
};

// The record whose page is on the screen; null on any other page.
const useRecordOnPage: () => RecordOnPage | null = (): RecordOnPage | null => {
  return useSyncExternalStore(subscribe, getRecordOnPage, getRecordOnPage);
};

export default useRecordOnPage;
