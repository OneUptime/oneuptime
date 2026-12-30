import React, { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import "Common/UI/Styles/Theme.css";
import Pagination from "Common/UI/Components/Pagination/Pagination";
import PaginationUtil from "Common/UI/Components/Pagination/PaginationUtil";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import useTranslateValue from "Common/UI/Utils/Translation";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";

/*
 * One list of monitors, paged by the production footer the way a table pages
 * its rows. The query string sets it up:
 *
 *   ?total=   how many monitors exist (default 23)
 *   ?page=    the page the list opens on (default 1)
 *   ?size=    rows per page (default 10; any number, as a shared link can)
 *   ?state=   loading | disabled - freezes the footer; error - no rows drew
 *   ?hasMore=1  the analytics lists' mode: the count is only a lower bound
 *   ?cap=     the count stops here, as a table's does at 10,000 (ListCount)
 *   ?sequential=1  the list is read one page after another (a cursor)
 *   ?compact=1  the skin under logs and traces
 *   ?lang=    de | fa | ar - the footer in that language, Persian and Arabic from the right
 *   ?theme=dark  dark mode (server.js)
 *
 * A page past the end is read as the lists that draw this footer read it:
 * PaginationUtil says which page to read instead.
 *
 * Every call the footer makes is appended to [data-testid=navigations] as
 * "page/size", so a test sees exactly what a caller would be asked to fetch.
 */
const params = new URLSearchParams(window.location.search);

const LOCALE_LOADERS = {
  de: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
  },
  fa: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
  },
  ar: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/ar.json");
  },
};

const language = Object.keys(LOCALE_LOADERS).includes(params.get("lang"))
  ? params.get("lang")
  : "en";

// As the Dashboard sets it up: a string is looked up by its English text.
await i18next.use(initReactI18next).init({
  lng: language,
  fallbackLng: "en",
  resources: await localeResources({
    language: language,
    english: EN,
    loaders: LOCALE_LOADERS,
  }),
  interpolation: { escapeValue: false },
  keySeparator: false,
  nsSeparator: false,
});
followLanguageForDates(i18next);
document.documentElement.lang = language;
document.documentElement.dir = ["fa", "ar"].includes(language) ? "rtl" : "ltr";

const readNumber = (name, fallback) => {
  const value = params.get(name);
  return value === null ? fallback : Number(value);
};

const TOTAL = readNumber("total", 23);
const STATE = params.get("state") || "";
const HAS_MORE_MODE = params.get("hasMore") === "1";
const CAP = readNumber("cap", 0);

function Fixture() {
  const { translateString } = useTranslateValue();
  const [pageNumber, setPageNumber] = useState(readNumber("page", 1));
  const [itemsOnPage, setItemsOnPage] = useState(readNumber("size", 10));
  const [navigations, setNavigations] = useState([]);

  const firstIndex = (pageNumber - 1) * itemsOnPage;
  const rows = [];

  for (
    let index = firstIndex;
    index < Math.min(firstIndex + itemsOnPage, TOTAL);
    index++
  ) {
    rows.push(`Monitor ${index + 1}`);
  }

  /*
   * A count that stops at its cap, or at this page's end where that is
   * further, as the API's countUpTo does.
   */
  const countedTo = Math.max(CAP, firstIndex + itemsOnPage);
  const isCountCapped = CAP > 0 && TOTAL > countedTo;

  /*
   * Has-more mode, as the analytics endpoints answer: they fetch one probe
   * row past the page and count it, so the total is the rows seen so far
   * plus one when more follow - never the real count.
   */
  const hasMore =
    HAS_MORE_MODE || isCountCapped
      ? firstIndex + itemsOnPage < TOTAL
      : undefined;

  const getTotalItemsCount = () => {
    if (isCountCapped) {
      return countedTo;
    }

    return HAS_MORE_MODE && rows.length > 0
      ? firstIndex + rows.length + (hasMore ? 1 : 0)
      : TOTAL;
  };

  const pageToReadInstead = PaginationUtil.getPageBeforeEmptyPage({
    currentPageNumber: pageNumber,
    itemsOnPage: itemsOnPage,
    itemsOnCurrentPage: rows.length,
    totalItemsCount: TOTAL,
  });

  useEffect(() => {
    if (pageToReadInstead !== undefined && STATE !== "error") {
      setPageNumber(pageToReadInstead);
    }
  }, [pageToReadInstead]);

  return (
    <main className="mx-auto max-w-5xl p-6 text-gray-700">
      <section className="overflow-hidden rounded-xl border border-gray-200 bg-white">
        <h1 className="border-b border-gray-200 px-6 py-4 text-base font-semibold">
          {translateString("Monitors")}
        </h1>
        <ul aria-label="Monitors" data-testid="rows" className="divide-y">
          {rows.map((row) => {
            return (
              <li key={row} className="px-6 py-2 text-sm">
                {row}
              </li>
            );
          })}
        </ul>
        <Pagination
          currentPageNumber={pageNumber}
          totalItemsCount={getTotalItemsCount()}
          itemsOnPage={itemsOnPage}
          hasMore={hasMore}
          isCountCapped={isCountCapped}
          isSequential={params.get("sequential") === "1"}
          isCompact={params.get("compact") === "1"}
          itemsOnCurrentPage={HAS_MORE_MODE ? rows.length : undefined}
          isLoading={STATE === "loading"}
          isError={STATE === "error"}
          isDisabled={STATE === "disabled"}
          singularLabel={translateString("Monitor")}
          pluralLabel={translateString("Monitors")}
          dataTestId="monitors-pagination"
          onNavigateToPage={(newPageNumber, newItemsOnPage) => {
            setNavigations((previous) => {
              return [...previous, `${newPageNumber}/${newItemsOnPage}`];
            });
            setPageNumber(newPageNumber);
            setItemsOnPage(newItemsOnPage);
          }}
        />
      </section>
      <p className="mt-4 text-xs text-gray-500">
        Requested pages:{" "}
        <span data-testid="navigations">{navigations.join(" ")}</span>
      </p>
    </main>
  );
}

createRoot(document.getElementById("root")).render(<Fixture />);
