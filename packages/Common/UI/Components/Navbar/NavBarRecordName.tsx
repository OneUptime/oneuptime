import { ReadingDirection } from "../../../Types/ReadingDirection";
import { getNumberedRecordName } from "../../../Utils/Project/RecordNumber";
import useRecordOnPage, { RecordOnPage } from "../../Utils/RecordOnPage";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { getIsolatedLine } from "../IsolatedText/IsolatedLine";
import IsolatedText from "../IsolatedText/IsolatedText";
import { PAGE_RECORD_TITLE_SENTENCE } from "../Page/PageRecordTitle";
import NavBarItem, { ComponentProps as NavBarItemProps } from "./NavBarItem";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * WHOSE PAGE IT IS, IN THE BAR THAT NEVER SCROLLS AWAY (#16337).
 *
 * Scrolled down on an on-call schedule, nothing on the screen said which
 * schedule it was, and two of them can differ by their last word. So once
 * the page's title has scrolled away, the top bar says it, in room it has to
 * spare: after Home and the product, or on a phone in the product's place.
 *
 * Not in a bar of its own under this one: that would cover the page, and
 * move everything that sticks under the top bar - a table's header, the side
 * menu, the place a link lands on - each time it came and went.
 */
export const NAV_BAR_RECORD_NAME_TEST_ID: string = "navbar-record-name";

/*
 * Two lines are as tall as the buttons beside them: a long name shows whole,
 * and the bar keeps its height.
 */
const RECORD_NAME_CLASS_NAME: string =
  "ou-animate-fade-in line-clamp-2 min-w-0 break-words text-start text-sm font-semibold leading-[1.125rem] text-gray-900 [overflow-wrap:anywhere]";

/*
 * The record whose page is on the screen, once the page's title has scrolled
 * away; null until then. The title is gone when it is under the top section,
 * which stays at the top of the window, so it is watched against the height
 * that section has now: that changes with the window's width.
 */
const useRecordScrolledAway: (
  bar: RefObject<HTMLElement>,
) => RecordOnPage | null = (
  bar: RefObject<HTMLElement>,
): RecordOnPage | null => {
  const record: RecordOnPage | null = useRecordOnPage();
  const title: HTMLElement | null = record ? record.title : null;
  const [titleAway, setTitleAway] = useState<HTMLElement | null>(null);

  useEffect(() => {
    const topSection: HTMLElement | null | undefined =
      bar.current?.closest("header");

    if (!title || !topSection || typeof IntersectionObserver === "undefined") {
      return undefined;
    }

    let titleObserver: IntersectionObserver | null = null;
    let height: number = -1;

    const watchTitle: () => void = (): void => {
      if (topSection.offsetHeight === height) {
        return;
      }

      height = topSection.offsetHeight;
      titleObserver?.disconnect();
      titleObserver = new IntersectionObserver(
        (entries: Array<IntersectionObserverEntry>): void => {
          const entry: IntersectionObserverEntry | undefined =
            entries[entries.length - 1];

          if (entry) {
            setTitleAway(
              !entry.isIntersecting && entry.boundingClientRect.top < height
                ? title
                : null,
            );
          }
        },
        { rootMargin: `-${height}px 0px 0px 0px` },
      );
      titleObserver.observe(title);
    };

    watchTitle();

    // Missing in jsdom and in older browsers, as MasterPage says.
    const sizeObserver: ResizeObserver | null =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(watchTitle);

    sizeObserver?.observe(topSection);

    return (): void => {
      titleObserver?.disconnect();
      sizeObserver?.disconnect();
    };
  }, [title]);

  return title !== null && titleAway === title ? record : null;
};

interface RecordNameProps {
  record: RecordOnPage;
  // What it is before what it is called, where there is room for both.
  isKindShown: boolean;
  className: string;
}

/*
 * The record as its page's title reads it, the whole of it under the
 * pointer. A screen reader has that title wherever the page is scrolled to,
 * so it is not told a second time.
 */
const RecordName: FunctionComponent<RecordNameProps> = (
  props: RecordNameProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { kind, number, name }: RecordOnPage = props.record;
  const isKindDrawn: boolean = Boolean(kind && !number && props.isKindShown);
  /*
   * Cut short, a name ends at its own end: on a Persian page an English
   * one's second line lost its start ("...ndefined (reading 'id')", #22183).
   * After its kind, a word of the page's, it stays in the page's line.
   */
  const line: { dir: ReadingDirection | undefined; className: string } =
    getIsolatedLine({
      text: isKindDrawn ? null : name,
      pageLanguage: translator.language,
      className: `${RECORD_NAME_CLASS_NAME} ${props.className}`,
    });

  return (
    <span
      aria-hidden="true"
      dir={line.dir}
      className={line.className}
      title={
        kind && !number
          ? translator.translateTemplate(PAGE_RECORD_TITLE_SENTENCE, {
              title: kind,
              name: name,
            })
          : getNumberedRecordName({ number: number, name: name })
      }
      data-testid={NAV_BAR_RECORD_NAME_TEST_ID}
    >
      {number && (
        <bdi className="whitespace-nowrap font-medium text-gray-500">
          {number}{" "}
        </bdi>
      )}
      {isKindDrawn && (
        <span className="font-normal text-gray-500 [@container(max-width:36rem)]:hidden">
          {kind}{" "}
        </span>
      )}
      <IsolatedText text={name} />
    </span>
  );
};

/*
 * On a wide screen, after Home, the product and the pinned products, in the
 * room they leave: it takes none of theirs, so nothing in the bar moves as
 * the name comes and goes. Where they leave too little to read a name in, it
 * says nothing.
 */
const NavBarRecordName: FunctionComponent = (): ReactElement => {
  const bar: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const record: RecordOnPage | null = useRecordScrolledAway(bar);

  return (
    <div ref={bar} className="min-w-0 flex-1 [container-type:inline-size]">
      {record && (
        <div className="flex items-center [@container(max-width:6rem)]:hidden">
          <span
            aria-hidden="true"
            className="mx-2 h-4 w-px flex-shrink-0 bg-gray-200"
          />
          <RecordName
            record={record}
            isKindShown={true}
            className="[@container(max-width:15rem)]:text-xs [@container(max-width:15rem)]:leading-4"
          />
        </div>
      )}
    </div>
  );
};

/*
 * A phone's bar has room for one name. It is the product's, which opens the
 * menu, until the title of a record's page has scrolled away: then it is the
 * record's, beside the product's icon. To a screen reader the button is
 * still the product's.
 */
export const NavBarPhoneItem: FunctionComponent<NavBarItemProps> = (
  props: NavBarItemProps,
): ReactElement => {
  const bar: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const record: RecordOnPage | null = useRecordScrolledAway(bar);

  return (
    <div ref={bar} className="flex min-w-0">
      <NavBarItem
        {...props}
        isRenderedOnMobile={true}
        labelClassName={record ? "sr-only" : undefined}
        trailing={
          record ? (
            <RecordName
              record={record}
              isKindShown={false}
              className="-my-1.5"
            />
          ) : undefined
        }
      />
    </div>
  );
};

export default NavBarRecordName;
