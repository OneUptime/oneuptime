import Analytics from "../../Utils/Analytics";
import Breadcrumbs from "../Breadcrumbs/Breadcrumbs";
import { PRODUCT_TEXT_CLASS_NAME } from "../../Utils/ProductText";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import IsolatedText from "../IsolatedText/IsolatedText";
import PageSkeleton from "./PageSkeleton";
import LabelElement from "../Label/Label";
import TranslatedSentence from "../TranslatedSentence/TranslatedSentence";
import { translatableTerm } from "../../Utils/TranslateTemplate";
import Link from "../../../Types/Link";
import LabelModel from "../../../Models/DatabaseModels/Label";
import { sortLabels } from "../../../Utils/LabelOrder";
import { getNumberedRecordName } from "../../../Utils/Project/RecordNumber";
import useTranslateValue from "../../Utils/Translation";
import GlossaryTerm from "../../../Types/Docs/GlossaryTerm";
import DefinedTerm from "../Glossary/LazyDefinedTerm";
import {
  getOwnersDocumentTitleText,
  getTrailDocumentTitle,
  showDocumentTitle,
} from "../../Utils/DocumentTitle";
import { publishPageTrail } from "../../Utils/PageTrail";
import { setRecordOnPage } from "../../Utils/RecordOnPage";
import PageTrailEndContext from "./PageTrailEnd";
import { getRecordOfTrail } from "./RecordNameInTrail";
import { PAGE_RECORD_TITLE_SENTENCE } from "./PageRecordTitle";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * A page drawn inside a Page can put its own trail where the Page's
 * breadcrumbs are. A layout's Page knows only the address: Project >
 * Incidents > Declare New Incident. The create page inside it knows it was
 * opened from a monitor's Incidents tab, once it has looked the monitor up,
 * and its trail goes back through that tab (Dashboard
 * Components/CreateFromRecord). usePageBreadcrumbLinks hands that trail up
 * to the nearest Page, and takes it back when the page inside goes; null
 * leaves the Page's own breadcrumbs.
 */
export type SetPageBreadcrumbLinks = (links: Array<Link> | null) => void;

export const PageBreadcrumbsContext: React.Context<SetPageBreadcrumbLinks | null> =
  React.createContext<SetPageBreadcrumbLinks | null>(null);

export const usePageBreadcrumbLinks: (links: Array<Link> | null) => void = (
  links: Array<Link> | null,
): void => {
  const setLinks: SetPageBreadcrumbLinks | null = useContext(
    PageBreadcrumbsContext,
  );

  useEffect(() => {
    // Outside a Page there is nowhere to draw it.
    if (!setLinks) {
      return;
    }

    setLinks(links);

    return () => {
      setLinks(null);
    };
  }, [setLinks, links]);
};

export interface ComponentProps {
  // In English, looked up here - unless isTitleTranslated says otherwise.
  title?: string | undefined;
  /** Optional Glossary term to wrap the page heading in a DefinedTerm popover. */
  titleGlossaryTerm?: GlossaryTerm | undefined;
  /*
   * The title is in the reader's words already: a front end's own keyed
   * text (the Admin Dashboard's "pages.settings.title" key, a status page's
   * "incidents.title" key), a sentence the page built around a value, or a
   * word another control put in the reader's language (the products menu's
   * name for a product). Drawn as given - the heading, the browser tab's
   * fallback title and a record page's title term - never looked up again:
   * looked up again, a translation that is itself an English key reads as
   * another word, as the Spanish "Red" (Network) read "Rojo" (#8224).
   * Left out, the title is English, looked up here.
   */
  isTitleTranslated?: boolean | undefined;
  /*
   * Optional one-line subtitle rendered under the title. Use it to say what the
   * page is for when the title alone is not self-explanatory. Kept optional so
   * existing pages that carry their description in a content card are unchanged.
   */
  description?: string | undefined;
  breadcrumbLinks?: Array<Link> | undefined;
  children: Array<ReactElement> | ReactElement;
  sideMenu?: undefined | ReactElement;
  className?: string | undefined;
  isLoading?: boolean | undefined;
  error?: string | undefined;
  labels?: Array<LabelModel> | undefined;
  headerRight?: ReactElement | undefined;
  /*
   * Beside the title, on its line: a product page's "About" (the product's
   * explanation, in a dialog). Drawn with a plain title only.
   */
  titleRight?: ReactElement | undefined;
  /*
   * The page is one numbered record's - an incident's, an alert's, a
   * scheduled maintenance event's, an episode's - and is headed by its
   * number and its name, "INC-18 Manually declared", in place of the title:
   * two incidents can share a title, never a number
   * (Utils/Project/RecordNumber). The name is drawn as typed.
   */
  recordHeading?: PageRecordHeading | undefined;
  /*
   * The page is one record's, headed by what the record is and its name,
   * "Cloud Environment - prod-eu" (ModelPage): the title in the reader's
   * language, the name as typed, set apart. `title` still holds the whole
   * heading, for the browser tab and anything else that reads it as text.
   */
  recordTitle?: PageRecordTitle | undefined;
  /*
   * Whose page this is, where it is not the installation's own. A status
   * page is its owner's: its tab begins with its name, "Acme Status |
   * Incidents", and never says OneUptime's, and a page of it with no title
   * of its own (its Overview) reads "Acme Status" alone (#7467). Every
   * other page's tab begins with what is open (Utils/DocumentTitle).
   */
  documentTitleName?: string | undefined;
}

export interface PageRecordTitle {
  // What the record is, in English: "Cloud Environment", drawn in the reader's language.
  title: string;
  /*
   * The title is in the reader's words already (ModelPage's own
   * isTitleTranslated): drawn as given, never looked up again (#8224).
   */
  isTitleTranslated?: boolean | undefined;
  // The record's name as typed: "prod-eu-1".
  name: string;
}

export interface PageRecordHeading {
  // "INC-18", as the record carries it.
  number: string;
  // The record's name as typed: "Manually declared".
  name: string;
}

/*
 * The title and what sits beside it (titleRight) on one line, which wraps
 * under the title where the two do not fit.
 */
export const PAGE_TITLE_ROW_CLASS_NAME: string =
  "flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1";
export const PAGE_TITLE_ROW_TEST_ID: string = "page-title-row";

// The header's right side (headerRight): its classes, for the tests.
export const PAGE_HEADER_RIGHT_CLASS_NAME: string =
  "flex min-w-0 max-w-full flex-wrap items-center sm:justify-end gap-3";

export const PAGE_HEADER_RIGHT_TEST_ID: string = "page-header-right";

/*
 * A numbered record's heading (recordHeading): the number, then the name,
 * both whole. It is the one place on the page that names the record: an
 * event's header under it says where the event stands, not what it is called
 * (#22021). So a long name takes the lines it needs. Cut short, the rest of
 * it was under the pointer, which a phone does not have.
 *
 * The number is never cut or wrapped, and keeps its place at the start of
 * the first line - on the right on a right-to-left page.
 *
 * On a phone the two run on as one sentence, the name's first word beside
 * the number. Only when the number and that word are together wider than
 * the screen does the name start on the next line, whole: a no-break space
 * between them made the line break inside the word instead
 * ("CHECKOUT-INC-1042 Che" / "ckout API ..." at 320px). From 640px up the
 * name is a column of its own beside the number, each of its lines from its
 * own start, so an English name on a Persian page reads from its start on
 * every line. There the heading is a flex row, which draws no space between
 * its items, so its gap is that space: a quarter of an em, a word space of
 * the heading's font.
 */
export const PAGE_RECORD_HEADING_CLASS_NAME: string =
  "break-words [overflow-wrap:anywhere] text-xl font-semibold leading-7 text-gray-900 sm:flex sm:min-w-0 sm:items-baseline sm:gap-x-[0.25em] sm:tracking-tight";

export const PAGE_RECORD_NUMBER_CLASS_NAME: string =
  "whitespace-nowrap text-gray-500 sm:shrink-0";

export const PAGE_RECORD_NAME_CLASS_NAME: string = "sm:min-w-0";

/*
 * Between the number and the name: a plain space, the one place a phone's
 * line may break before the name - never inside one of its words.
 */
export const PAGE_RECORD_HEADING_SEPARATOR: string = " ";

export const PAGE_RECORD_HEADING_TEST_IDS: {
  heading: string;
  number: string;
  name: string;
} = {
  heading: "page-record-heading",
  number: "page-record-number",
  name: "page-record-name",
};

/*
 * The name is set apart (IsolatedText): in a Persian heading a name's
 * digits and dashes joined the words around it and moved ("prod-eu-1" read
 * "1-prod-eu" beside "محیط ابری -"), as they did in every Persian record
 * heading. Set apart, it reads the way its own letters do, where the
 * heading puts it.
 *
 * On a phone the heading wraps, a long name breaking where it must. From
 * 640px up it is one line, as before: the title and its dash keep their
 * width, and the name alone is cut short with an ellipsis at its own end -
 * so an English name on a Persian page still reads from its start, where a
 * cut across the whole line took the start away. The whole heading on
 * hover. The text between title and name is drawn as written (pre), so the
 * row keeps its space before the name.
 */
export const PAGE_RECORD_TITLE_HEADING_CLASS_NAME: string =
  "break-words [overflow-wrap:anywhere] text-xl font-semibold leading-7 text-gray-900 sm:flex sm:min-w-0 sm:items-baseline sm:tracking-tight";

export const PAGE_RECORD_TITLE_WORDS_CLASS_NAME: string =
  "sm:shrink-0 sm:whitespace-pre";

export const PAGE_RECORD_TITLE_NAME_CLASS_NAME: string =
  "sm:min-w-0 sm:truncate";

export const PAGE_RECORD_TITLE_TEST_IDS: {
  heading: string;
  name: string;
} = {
  heading: "page-record-title-heading",
  name: "page-record-title-name",
};

const Page: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  // Looked up once: English here, a title in the reader's words as given.
  const translatedTitle: string | undefined = props.isTitleTranslated
    ? props.title
    : translateString(props.title);
  const translatedDescription: string | undefined = translateString(
    props.description,
  );

  // A numbered record's heading, when the page is one's and both are known.
  const recordHeading: PageRecordHeading | null =
    props.recordHeading &&
    props.recordHeading.number.trim() &&
    props.recordHeading.name.trim()
      ? props.recordHeading
      : null;

  const recordHeadingText: string | undefined = recordHeading
    ? getNumberedRecordName(recordHeading)
    : undefined;

  // A record's heading by its title and name, when the page is one's and both are known.
  const recordTitle: PageRecordTitle | null =
    !recordHeading &&
    props.recordTitle &&
    props.recordTitle.title.trim() &&
    props.recordTitle.name.trim()
      ? props.recordTitle
      : null;

  // What that record is, in the reader's words: "Cloud Environment".
  const recordKind: string | undefined = recordTitle?.isTitleTranslated
    ? recordTitle.title
    : translateString(recordTitle?.title);

  // A trail the page inside handed up (usePageBreadcrumbLinks), while it has one.
  const [innerBreadcrumbLinks, setInnerBreadcrumbLinks] =
    useState<Array<Link> | null>(null);

  const breadcrumbLinks: Array<Link> | undefined =
    innerBreadcrumbLinks || props.breadcrumbLinks;

  /*
   * One page view for a page opened. A trail is a new array whenever it is
   * drawn anew, and once more when the record's name is read: the same page,
   * which counted twice. Another record's page is another view, though its
   * trail has the same titles, so the address the trail ends at counts too.
   */
  const pageViewed: string = (breadcrumbLinks || [])
    .map((link: Link): string => {
      return link.title;
    })
    .join(" > ");
  const addressViewed: string | undefined =
    breadcrumbLinks?.[breadcrumbLinks.length - 1]?.to.toString();

  useEffect(() => {
    if (pageViewed) {
      Analytics.capture("Page View: " + pageViewed);
    }
  }, [pageViewed, addressViewed]);

  /*
   * Every page has a title of its own (WCAG 2.4.2 Page Titled), said from
   * its trail and beginning with what is open (Utils/DocumentTitle). A page
   * without a trail is titled by its heading, a record's by its name first.
   */
  useEffect(() => {
    const links: Array<Link> = breadcrumbLinks || [];
    const ownerName: string = (props.documentTitleName || "").trim();

    if (ownerName) {
      document.title = getOwnersDocumentTitleText({
        ownerName: ownerName,
        links: links,
        title: recordHeadingText || translatedTitle,
        translateString: translateString,
      });
    } else if (links.length > 0) {
      showDocumentTitle(getTrailDocumentTitle(links, translateString));
    } else {
      showDocumentTitle({
        words: recordTitle
          ? [recordTitle.name, recordKind || ""]
          : [recordHeadingText || translatedTitle || ""],
        isInProject: false,
      });
    }

    // What names this page from outside it: Give Feedback's "this page (SLOs)".
    publishPageTrail(breadcrumbLinks);
  }, [
    translatedTitle,
    recordHeadingText,
    breadcrumbLinks,
    props.documentTitleName,
  ]);

  /*
   * Whose page it is, told to the bar above the page, which says so once the
   * page's title has scrolled away (Utils/RecordOnPage): the record its
   * title names, or its trail where the page draws a title of its own lower
   * down, as a security case's does.
   */
  const titleRef: RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);
  const headerRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const record: { number?: string | undefined; name: string } | null =
    recordHeading || recordTitle || getRecordOfTrail(breadcrumbLinks);
  const recordName: string | undefined = record?.name;
  const recordNumber: string | undefined = record?.number;

  useEffect(() => {
    const title: HTMLElement | null = titleRef.current || headerRef.current;

    if (!recordName || !title) {
      return undefined;
    }

    return setRecordOnPage({
      kind: recordKind,
      number: recordNumber,
      name: recordName,
      title: title,
    });
  }, [recordKind, recordNumber, recordName, props.error]);

  if (props.error) {
    return <ErrorMessage message={props.error} />;
  }

  // What the page holds, able to hand its own trail up to this Page.
  const children: ReactElement = (
    <PageBreadcrumbsContext.Provider value={setInnerBreadcrumbLinks}>
      {props.children}
    </PageBreadcrumbsContext.Provider>
  );

  return (
    <div
      className={
        props.className || "mb-auto max-w-full px-4 sm:px-6 lg:px-8 mt-5 h-max"
      }
    >
      {((breadcrumbLinks && breadcrumbLinks.length > 0) ||
        props.title ||
        recordHeading) && (
        <div ref={headerRef} className="mb-5">
          {breadcrumbLinks && breadcrumbLinks.length > 0 && (
            <div className="mt-2">
              <Breadcrumbs links={breadcrumbLinks} />
            </div>
          )}
          {(props.title || recordHeading) && (
            <div className="mt-2">
              <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:flex-wrap sm:gap-4">
                <div className="flex flex-col gap-1 min-w-0">
                  {recordHeading ? (
                    <h1
                      ref={titleRef}
                      className={PAGE_RECORD_HEADING_CLASS_NAME}
                      data-testid={PAGE_RECORD_HEADING_TEST_IDS.heading}
                    >
                      <bdi
                        className={PAGE_RECORD_NUMBER_CLASS_NAME}
                        data-testid={PAGE_RECORD_HEADING_TEST_IDS.number}
                      >
                        {recordHeading.number}
                      </bdi>
                      {PAGE_RECORD_HEADING_SEPARATOR}
                      <IsolatedText
                        className={PAGE_RECORD_NAME_CLASS_NAME}
                        text={recordHeading.name}
                        dataTestId={PAGE_RECORD_HEADING_TEST_IDS.name}
                      />
                    </h1>
                  ) : recordTitle ? (
                    <h1
                      ref={titleRef}
                      className={PAGE_RECORD_TITLE_HEADING_CLASS_NAME}
                      title={translatedTitle}
                      data-testid={PAGE_RECORD_TITLE_TEST_IDS.heading}
                    >
                      <TranslatedSentence
                        template={PAGE_RECORD_TITLE_SENTENCE}
                        values={{
                          title: recordTitle.isTitleTranslated
                            ? recordTitle.title
                            : translatableTerm(recordTitle.title),
                        }}
                        slots={{
                          name: (
                            <IsolatedText
                              className={PAGE_RECORD_TITLE_NAME_CLASS_NAME}
                              text={recordTitle.name}
                              dataTestId={PAGE_RECORD_TITLE_TEST_IDS.name}
                            />
                          ),
                        }}
                        renderText={(text: string): ReactElement => {
                          return (
                            <span
                              className={PAGE_RECORD_TITLE_WORDS_CLASS_NAME}
                            >
                              {text}
                            </span>
                          );
                        }}
                      />
                    </h1>
                  ) : props.titleRight ? (
                    <div
                      className={PAGE_TITLE_ROW_CLASS_NAME}
                      data-testid={PAGE_TITLE_ROW_TEST_ID}
                    >
                      <h1
                        ref={titleRef}
                        className={`min-w-0 text-xl font-semibold leading-7 text-gray-900 sm:text-xl sm:tracking-tight sm:truncate ${PRODUCT_TEXT_CLASS_NAME}`}
                      >
                        {props.titleGlossaryTerm && translatedTitle ? (
                          <DefinedTerm term={props.titleGlossaryTerm}>
                            {translatedTitle}
                          </DefinedTerm>
                        ) : (
                          translatedTitle
                        )}
                      </h1>
                      {props.titleRight}
                    </div>
                  ) : (
                    <h1
                      ref={titleRef}
                      className={`text-xl font-semibold leading-7 text-gray-900 sm:text-xl sm:tracking-tight sm:truncate ${PRODUCT_TEXT_CLASS_NAME}`}
                    >
                      {props.titleGlossaryTerm && translatedTitle ? (
                        <DefinedTerm term={props.titleGlossaryTerm}>
                          {translatedTitle}
                        </DefinedTerm>
                      ) : (
                        translatedTitle
                      )}
                    </h1>
                  )}
                  {translatedDescription && (
                    <p
                      className={`max-w-3xl text-sm leading-6 text-gray-500 ${PRODUCT_TEXT_CLASS_NAME}`}
                    >
                      {translatedDescription}
                    </p>
                  )}
                </div>
                {/*
                 * Never wider than the header: what sits here shrinks to
                 * the line it is put on, so a wide tab bar (the telemetry
                 * products', which scrolls sideways) stays inside the page
                 * from a phone up. Without min-w-0 it kept the width of all
                 * its tabs, and from 640px to about 700px German pushed the
                 * page sideways.
                 */}
                {props.headerRight && (
                  <div
                    className={PAGE_HEADER_RIGHT_CLASS_NAME}
                    data-testid={PAGE_HEADER_RIGHT_TEST_ID}
                  >
                    {props.headerRight}
                  </div>
                )}
                {props.labels && props.labels.length > 0 && (
                  <div className="max-sm:hidden sm:flex sm:flex-wrap sm:items-center sm:justify-end sm:gap-3">
                    <span className="text-xs font-semibold uppercase tracking-wide text-gray-500 whitespace-nowrap">
                      {translateString("Labels")}
                    </span>
                    <div className="flex flex-wrap items-center gap-2 justify-end">
                      {/*
                       * In natural order, as a record's labels are listed
                       * everywhere (Utils/LabelOrder).
                       */}
                      {sortLabels<LabelModel>(props.labels)
                        .filter((label: LabelModel) => {
                          return Boolean(label.name || label.slug);
                        })
                        .map((label: LabelModel, index: number) => {
                          return (
                            <LabelElement
                              key={
                                label.id?.toString() ||
                                label._id ||
                                label.slug ||
                                `${label.name || "label"}-${index}`
                              }
                              label={label}
                            />
                          );
                        })}
                    </div>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      )}

      {props.sideMenu && (
        <div className="mx-auto max-w-full pb-10">
          <div className="flex flex-col md:flex-row md:gap-4 lg:gap-5">
            <PageTrailEndContext.Provider
              value={
                breadcrumbLinks && breadcrumbLinks.length > 0
                  ? breadcrumbLinks[breadcrumbLinks.length - 1] || null
                  : null
              }
            >
              {props.sideMenu}
            </PageTrailEndContext.Provider>

            {!props.isLoading && (
              <div className="space-y-6 flex-1 min-w-0 ou-animate-fade-in">
                {children}
              </div>
            )}
            {props.isLoading && (
              <div className="flex-1 min-w-0">
                <PageSkeleton />
              </div>
            )}
          </div>
        </div>
      )}

      {!props.sideMenu && !props.isLoading && children}
      {!props.sideMenu && props.isLoading && <PageSkeleton />}
    </div>
  );
};

export default Page;
