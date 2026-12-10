import "./PostmortemPrintout.css";
import {
  buildPostmortemPrintout,
  getPrintedPictures,
  POSTMORTEM_PRINTING_CLASS_NAME,
  PostmortemPrintout,
} from "./PostmortemPrintout";
import React, { useCallback, useEffect, useRef } from "react";

/*
 * PRINTING AN INCIDENT'S POSTMORTEM (#13585): while its page is open, what
 * the browser prints is the postmortem alone (PostmortemPrintout) - from
 * the ⋯'s Print or Save as PDF, and from the browser's own Print (⌘P, Ctrl+P)
 * alike, as an editor's page prints its document.
 *
 * The browser says before it prints and after (beforeprint, afterprint):
 * the printout goes into the page then, built from the postmortem as it
 * reads at that moment, and the page is named after it - the name the
 * print dialog gives a PDF it saves - and both are taken away once the
 * dialog is closed, printed or not.
 *
 * A picture is printed only once it is here, and the editor fetches one only
 * as it comes into view: Print or Save as PDF fetches the postmortem's
 * pictures first, and opens the dialog once they are in - at once when they
 * are already, as they are once read - or once it has waited long enough.
 */

export interface PostmortemPrinting {
  // Opens the browser's print dialog, which prints the postmortem or saves it as a PDF.
  print: () => void;
}

// The longest Print or Save as PDF waits for the postmortem's pictures.
export const PICTURES_WAIT_MS: number = 3000;

/*
 * Calls `then` once the pictures at `addresses` are here, so the printout's
 * own - at the same addresses - are drawn the moment it goes in: at once
 * when every one is here already, else when the last has come or failed,
 * or after `waitMs` whatever has come.
 */
export const afterPicturesCome: (data: {
  addresses: Array<string>;
  page: Document;
  waitMs: number;
  then: () => void;
}) => void = (data: {
  addresses: Array<string>;
  page: Document;
  waitMs: number;
  then: () => void;
}): void => {
  const coming: Array<HTMLImageElement> = [];

  for (const address of data.addresses) {
    const picture: HTMLImageElement = data.page.createElement("img");
    picture.src = address;

    if (!picture.complete) {
      coming.push(picture);
    }
  }

  if (coming.length === 0) {
    data.then();
    return;
  }

  let left: number = coming.length;
  let timer: number | undefined = undefined;

  const done: () => void = (): void => {
    if (timer === undefined) {
      return;
    }

    window.clearTimeout(timer);
    timer = undefined;
    // The pictures held until here, so none is let go of on its way.
    coming.length = 0;
    data.then();
  };

  const came: () => void = (): void => {
    left -= 1;

    if (left === 0) {
      done();
    }
  };

  timer = window.setTimeout(done, data.waitMs);

  for (const picture of coming) {
    picture.addEventListener("load", came, { once: true });
    picture.addEventListener("error", came, { once: true });
  }
};

interface PrintedNow {
  root: HTMLElement;
  // The page's own title, and the one it took to print.
  pageTitle: string;
  printTitle: string;
}

export const usePostmortemPrinting: (
  getPrintout: () => PostmortemPrintout,
) => PostmortemPrinting = (
  getPrintout: () => PostmortemPrintout,
): PostmortemPrinting => {
  // The postmortem as it reads when it prints, not as it read when the page opened.
  const getPrintoutRef: React.MutableRefObject<() => PostmortemPrintout> =
    useRef<() => PostmortemPrintout>(getPrintout);
  getPrintoutRef.current = getPrintout;
  // While the page is open, and while Print or Save as PDF waits for pictures.
  const isOpenRef: React.MutableRefObject<boolean> = useRef<boolean>(false);
  const isWaitingRef: React.MutableRefObject<boolean> = useRef<boolean>(false);

  useEffect(() => {
    let printed: PrintedNow | null = null;

    isOpenRef.current = true;

    const takeAway: () => void = (): void => {
      if (!printed) {
        return;
      }

      printed.root.remove();
      document.documentElement.classList.remove(POSTMORTEM_PRINTING_CLASS_NAME);

      // Unless the page was named something else meanwhile.
      if (document.title === printed.printTitle) {
        document.title = printed.pageTitle;
      }

      printed = null;
    };

    const putIn: () => void = (): void => {
      const printout: PostmortemPrintout = getPrintoutRef.current();
      const root: HTMLElement = buildPostmortemPrintout(printout, document);

      if (printed) {
        printed.root.replaceWith(root);
        printed.root = root;
      } else {
        document.body.appendChild(root);
        document.documentElement.classList.add(POSTMORTEM_PRINTING_CLASS_NAME);
        printed = {
          root: root,
          pageTitle: document.title,
          printTitle: printout.documentTitle,
        };
      }

      printed.printTitle = printout.documentTitle;
      document.title = printout.documentTitle;
    };

    window.addEventListener("beforeprint", putIn);
    window.addEventListener("afterprint", takeAway);

    return () => {
      isOpenRef.current = false;
      window.removeEventListener("beforeprint", putIn);
      window.removeEventListener("afterprint", takeAway);
      takeAway();
    };
  }, []);

  const print: () => void = useCallback((): void => {
    // One dialog for a second press while the first waits.
    if (isWaitingRef.current) {
      return;
    }

    isWaitingRef.current = true;

    afterPicturesCome({
      addresses: getPrintedPictures(getPrintoutRef.current().document),
      page: document,
      waitMs: PICTURES_WAIT_MS,
      then: (): void => {
        isWaitingRef.current = false;

        // Not for a page left meanwhile: its printout went with it.
        if (isOpenRef.current) {
          window.print();
        }
      },
    });
  }, []);

  return { print: print };
};

export default usePostmortemPrinting;
