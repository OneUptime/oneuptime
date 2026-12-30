import Link from "../../Types/Link";
import {
  LEFT_TO_RIGHT,
  ReadingDirection,
  getTextReadingDirection,
  setApartInSentence,
} from "../../Types/ReadingDirection";
import {
  getCrumbTitle,
  getRecordCrumbName,
} from "../Components/Page/RecordNameInTrail";
import { isProjectCrumb } from "./PageTrail";
import { getProductName } from "./ProductBranding";

/*
 * WHAT A BROWSER'S TAB SAYS.
 *
 * A row of tabs shows the first word or two of each. Every tab began
 * "OneUptime | Project - ", so six open pages read the same until the
 * pointer was over them, whatever was open in them. A tab begins with what
 * is open, and says after it where that is, the nearest first:
 *
 *   INC-18 Checkout is slow | Owners | Incidents | Payments | OneUptime
 *   Custom Fields | Settings | Monitors | Payments | OneUptime
 *
 * - What is open is the record the page is about, by its name (the last one
 *   its trail names), or the page itself where there is no record.
 * - Then the rest of the trail, from its end back.
 * - Then the project's name. The trail's own word for it, "Project", is the
 *   same in every project, so it is never said.
 * - The installation's name is last (ProductBranding).
 *
 * Page says it for every page from the page's trail, so a page does nothing
 * for it but name its record there (nameRecordInTrail).
 */
export interface DocumentTitle {
  // What is open, then what holds it, the nearest first: in the reader's words.
  words: Array<string>;
  // The page is one of the project's, whose name comes after them.
  isInProject: boolean;
}

type TranslateString = (value: string | undefined) => string | undefined;

const SEPARATOR: string = " | ";

// What a crumb says in a tab: the name of the record it stands for, else its title.
const getCrumbWords: (
  link: Link,
  translateString: TranslateString,
) => string = (link: Link, translateString: TranslateString): string => {
  return getRecordCrumbName(link) || getCrumbTitle(link, translateString);
};

const isRecordCrumb: (link: Link) => boolean = (link: Link): boolean => {
  return Boolean(link.isRecordName || getRecordCrumbName(link));
};

export const getTrailDocumentTitle: (
  links: Array<Link>,
  translateString: TranslateString,
) => DocumentTitle = (
  links: Array<Link>,
  translateString: TranslateString,
): DocumentTitle => {
  const nearestFirst: Array<Link> = links
    .filter((link: Link, index: number): boolean => {
      return !isProjectCrumb(link, index);
    })
    .reverse();

  const record: Link | undefined = nearestFirst.find(isRecordCrumb);

  return {
    words: [
      ...(record ? [record] : []),
      ...nearestFirst.filter((link: Link): boolean => {
        return link !== record;
      }),
    ].map((link: Link): string => {
      return getCrumbWords(link, translateString);
    }),
    isInProject: nearestFirst.length < links.length,
  };
};

/*
 * The title as the tab holds it. A browser reads a title the way its first
 * letter reads - from the right when a Persian page's own name comes first -
 * and cuts it at its end, so what is open stays in sight in every language.
 * Words that read the other way, a project's Latin name after a Persian
 * page's, are set apart (setApartInSentence): otherwise two of them would
 * change places. In a title of one direction nothing is added.
 */
export const getDocumentTitleText: (
  title: DocumentTitle,
  projectName: string | null,
) => string = (title: DocumentTitle, projectName: string | null): string => {
  const parts: Array<string> = [
    ...title.words,
    (title.isInProject && projectName) || "",
    getProductName(),
  ]
    .map((part: string): string => {
      return part.trim();
    })
    .filter((part: string): boolean => {
      return part.length > 0;
    })
    // The same words are said once: a project can be called OneUptime too.
    .filter((part: string, index: number, all: Array<string>): boolean => {
      return part !== all[index - 1];
    });

  const direction: ReadingDirection =
    getTextReadingDirection(parts.join(SEPARATOR)) || LEFT_TO_RIGHT;

  return parts
    .map((part: string, index: number): string => {
      return index === 0 ? part : setApartInSentence(part, direction);
    })
    .join(SEPARATOR);
};

/*
 * A status page is its owner's, and so is its tab: it begins with the status
 * page's name, which is what its visitors look for, then says its trail from
 * the top, and never says OneUptime's name (#7467): "Acme Status | Overview -
 * Incidents". A page of it without words of its own says the name alone.
 */
export const getOwnersDocumentTitleText: (data: {
  ownerName: string;
  links: Array<Link>;
  title: string | undefined;
  translateString: TranslateString;
}) => string = (data: {
  ownerName: string;
  links: Array<Link>;
  title: string | undefined;
  translateString: TranslateString;
}): string => {
  const trail: string = data.links
    .map((link: Link): string => {
      return getCrumbWords(link, data.translateString);
    })
    .filter(Boolean)
    .join(" - ");

  return [data.ownerName, trail || data.title || ""]
    .filter(Boolean)
    .join(SEPARATOR);
};

let shown: DocumentTitle | null = null;
let shownProjectName: string | null = null;

const writeDocumentTitle: () => void = (): void => {
  if (shown) {
    document.title = getDocumentTitleText(shown, shownProjectName);
  }
};

// Titles the tab by the page on screen. A page without words of its own leaves it as it is.
export const showDocumentTitle: (title: DocumentTitle) => void = (
  title: DocumentTitle,
): void => {
  if (!title.isInProject && !title.words.some(Boolean)) {
    return;
  }

  shown = title;
  writeDocumentTitle();
};

/*
 * The project whose pages are on screen, told by the Dashboard's App, which
 * knows it: the first page is often drawn before the projects are read, and
 * a project can be renamed while its page is open.
 */
export const setDocumentTitleProject: (
  projectName: string | null | undefined,
) => void = (projectName: string | null | undefined): void => {
  shownProjectName = projectName || null;
  writeDocumentTitle();
};
