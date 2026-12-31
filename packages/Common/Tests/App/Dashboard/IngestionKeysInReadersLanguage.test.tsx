import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, RenderResult } from "@testing-library/react";
import fs from "fs";
import i18next from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import {
  ExtractedString,
  scanSourceText,
} from "../../../../App/FeatureSet/Dashboard/scripts/i18n/ExtractStrings";
import TelemetryIngestionKeys from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/TelemetryIngestionKeys";
import TelemetryIngestionKeyView from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/TelemetryIngestionKeyView";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import Route from "../../../Types/API/Route";
import {
  formatReaderCount,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import { withPlainSpaces } from "../../../Types/NoBreakSpaces";
import {
  DEFAULT_BROWSER_KEY_REQUESTS_PER_MINUTE,
  DEFAULT_MOBILE_KEY_REQUESTS_PER_MINUTE,
} from "../../../Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "../../../Types/Telemetry/TelemetryIngestionKeyType";
import { ComponentProps as CardModelDetailProps } from "../../../UI/Components/ModelDetail/CardModelDetail";
import ModelDetailField from "../../../UI/Components/ModelDetail/Field";
import ModelTableColumn from "../../../UI/Components/ModelTable/Column";
import { ComponentProps as ModelTableProps } from "../../../UI/Components/ModelTable/ModelTable";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * THE INGESTION KEYS IN THE READER'S LANGUAGE (#21832).
 *
 * The docs' pictures of a key's page and of the list showed three faults a
 * reader of another language met there: up to ten sentences of the page in
 * English in fourteen languages ("A secret. Full ingest access with no
 * origin check ..."), its default limit in Latin digits on a Persian page
 * ("6000"), and the list's Type column in English in every language, one
 * click away from the page that said "Navigateur".
 *
 * So: every text the two pages spell, read from their own source, is
 * worded in every language; a limit is written in the reader's digits; and
 * the list names a key's type by the word its own page draws, in the line a
 * narrow window reads too, while the exported file keeps the stored word.
 */

const REPOSITORY: string = path.resolve(__dirname, "../../../../..");
const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";

// The two pages and the parts only they draw, or draw beside them.
const PAGE_FILES: ReadonlyArray<string> = [
  `${DASHBOARD}/Pages/Settings/TelemetryIngestionKeyView.tsx`,
  `${DASHBOARD}/Pages/Settings/TelemetryIngestionKeys.tsx`,
  `${DASHBOARD}/Components/Telemetry/IngestionKeyForm.ts`,
  `${DASHBOARD}/Components/Telemetry/IngestionKeyRefusalsCard.tsx`,
  `${DASHBOARD}/Components/Telemetry/AllowedOriginsInput.tsx`,
  `${DASHBOARD}/Components/TelemetryIngestionBudget/IngestionKeyBudgetSummary.tsx`,
  `${DASHBOARD}/Components/Settings/WhichKeyDoINeedCard.tsx`,
  "packages/Common/UI/Components/ResetObjectID/ResetObjectID.tsx",
];

let tableProps: ModelTableProps<TelemetryIngestionKey> | null = null;
const detailProps: Map<
  string,
  CardModelDetailProps<TelemetryIngestionKey>
> = new Map<string, CardModelDetailProps<TelemetryIngestionKey>>();

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: ModelTableProps<TelemetryIngestionKey>): ReactElement => {
      tableProps = props;
      return <></>;
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (
      props: CardModelDetailProps<TelemetryIngestionKey>,
    ): ReactElement => {
      detailProps.set(props.name, props);
      return <></>;
    },
  };
});

// The page's other cards read the server; none of them is what is tested here.
jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <></>;
    },
  };
});

jest.mock(
  "../../../UI/Components/TelemetryIngestionBudget/TelemetryIngestionBudgetStatusCard",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/IngestionKeyRefusalsCard",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Billing/PayAsYouGo",
  () => {
    return {
      ...(jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Components/Billing/PayAsYouGo",
      ) as Record<string, unknown>),
      TelemetryPayAsYouGoCard: (): ReactElement => {
        return <></>;
      },
    };
  },
);

// The keys one source file looks up: each text, and a plural's "one" form.
const keysOf: (file: string) => Array<string> = (
  file: string,
): Array<string> => {
  const strings: Array<ExtractedString> = scanSourceText(
    file,
    fs.readFileSync(path.join(REPOSITORY, file), "utf8"),
    { kind: "ui" },
  ).strings;

  return strings.flatMap((found: ExtractedString): Array<string> => {
    return found.pluralOne === undefined
      ? [found.text]
      : [found.text, `${found.text}_one`];
  });
};

const makeKey: (
  keyType: TelemetryIngestionKeyType | undefined,
) => TelemetryIngestionKey = (
  keyType: TelemetryIngestionKeyType | undefined,
): TelemetryIngestionKey => {
  const key: TelemetryIngestionKey = new TelemetryIngestionKey();

  if (keyType) {
    key.keyType = keyType;
  }

  return key;
};

const PAGE_PROPS: {
  pageRoute: Route;
  currentProject: null;
  hasPaymentMethod: boolean;
} = {
  pageRoute: new Route("/settings/telemetry-ingestion-keys"),
  currentProject: null,
  hasPaymentMethod: true,
};

const drawPages: () => Promise<void> = async (): Promise<void> => {
  await act(async (): Promise<void> => {
    render(
      <MemoryRouter
        initialEntries={[
          "/settings/telemetry-ingestion-keys/2f2ad8a8-2d9e-4a3f-b6f3-1f9e2b3c4d5e",
        ]}
      >
        <TelemetryIngestionKeys {...PAGE_PROPS} />
        <TelemetryIngestionKeyView {...PAGE_PROPS} />
      </MemoryRouter>,
    );
  });
};

const typeColumn: () => ModelTableColumn<TelemetryIngestionKey> =
  (): ModelTableColumn<TelemetryIngestionKey> => {
    const column: ModelTableColumn<TelemetryIngestionKey> | undefined =
      tableProps?.columns.find(
        (candidate: ModelTableColumn<TelemetryIngestionKey>): boolean => {
          return candidate.title === "Type";
        },
      );

    expect(column).toBeDefined();

    return column!;
  };

// What an element of a page says, as its reader reads it.
const wordsOf: (element: ReactElement) => string = (
  element: ReactElement,
): string => {
  const drawn: RenderResult = render(element);
  const words: string = drawn.container.textContent || "";

  drawn.unmount();

  return withPlainSpaces(withoutIsolateMarks(words));
};

// A field of the key's own page, drawn for one key.
const fieldOf: (title: string, key: TelemetryIngestionKey) => string = (
  title: string,
  key: TelemetryIngestionKey,
): string => {
  const field: ModelDetailField<TelemetryIngestionKey> | undefined = detailProps
    .get("Telemetry Ingestion Key Details")
    ?.modelDetailProps.fields.find(
      (candidate: ModelDetailField<TelemetryIngestionKey>): boolean => {
        return candidate.title === title;
      },
    );

  expect(field?.getElement).toBeDefined();

  return wordsOf(field!.getElement!(key) as ReactElement);
};

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};

  for (const language of DASHBOARD_LANGUAGES) {
    resources[language] = { translation: readDashboardLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

const readIn: (language: string) => Promise<void> = async (
  language: string,
): Promise<void> => {
  await act(async (): Promise<void> => {
    await i18next.changeLanguage(language);
    setDateDisplayLanguage(language);
  });
};

beforeEach(() => {
  tableProps = null;
  detailProps.clear();
});

afterEach(() => {
  cleanup();
});

afterAll(async () => {
  await readIn("en");
});

describe("every text of the ingestion keys' pages", () => {
  const keys: ReadonlyArray<string> = Array.from(
    new Set<string>(PAGE_FILES.flatMap(keysOf)),
  ).sort();

  test("is read from the pages' own source", () => {
    expect(keys).toEqual(
      expect.arrayContaining([
        "A secret. Full ingest access with no origin check — keep it on your servers and collectors, and never ship it to a browser.",
        "Disabled — telemetry refused",
        "No origins listed — this browser key is refused on every request until at least one origin is added.",
        "Not used — a server key is never origin checked.",
        "Not pinned — senders choose their own service.name",
        "Never expires",
        "{{count}} requests per minute",
        "{{count}} requests per minute_one",
        "{{limit}} requests per minute (default for a browser key)",
        "{{limit}} requests per minute (default for a mobile key)",
        "Your new {{columnName}} is {{value}}",
        "New {{itemName}}",
        "Type",
      ]),
    );
  });

  test.each(DASHBOARD_LANGUAGES)("is worded in %s", (language: string) => {
    expect(
      keys.filter((key: string): boolean => {
        return !isWordedInDashboardLocale(key, language);
      }),
    ).toEqual([]);
  });
});

describe.each(["en", ...DASHBOARD_LANGUAGES])(
  "the ingestion keys read in %s",
  (language: string) => {
    const word: (key: string) => string = (key: string): string => {
      return withPlainSpaces(readDashboardLocale(language)[key] || "");
    };

    beforeEach(async () => {
      await readIn(language);
      await drawPages();
    });

    test.each([
      [TelemetryIngestionKeyType.Server, TelemetryIngestionKeyType.Server],
      [TelemetryIngestionKeyType.Browser, TelemetryIngestionKeyType.Browser],
      [TelemetryIngestionKeyType.Mobile, TelemetryIngestionKeyType.Mobile],
      // A key from before keys had a type: a Server key.
      [undefined, TelemetryIngestionKeyType.Server],
    ])(
      "the list names a key of type %s as its own page does",
      (
        stored: TelemetryIngestionKeyType | undefined,
        named: TelemetryIngestionKeyType,
      ) => {
        const key: TelemetryIngestionKey = makeKey(stored);
        const column: ModelTableColumn<TelemetryIngestionKey> = typeColumn();
        const listed: string = wordsOf(column.getElement!(key) as ReactElement);

        expect(listed).toBe(word(named));
        expect(fieldOf("Key Type", key).startsWith(listed)).toBe(true);
        // The line of a narrow window, and what the bulk bar and a screen reader say.
        expect(column.getLineText!(key)).toBe(word(named));
        // The file keeps the word the API stores; the column sorts by it.
        expect(column.getExportValue!(key)).toBe(named);
        expect(column.field).toEqual({ keyType: true });
        expect(column.disableSort).toBeFalsy();
      },
    );

    test("a limit is written in the reader's digits", () => {
      // The language's own sentence, with the number as the language writes it.
      const sentence: (key: string, slot: string, limit: number) => string = (
        key: string,
        slot: string,
        limit: number,
      ): string => {
        return withPlainSpaces(
          word(key).replace(slot, formatReaderCount(limit, language)),
        );
      };
      const limited: TelemetryIngestionKey = makeKey(
        TelemetryIngestionKeyType.Server,
      );
      limited.requestsPerMinuteLimit = 1200;

      expect(
        [
          makeKey(TelemetryIngestionKeyType.Browser),
          makeKey(TelemetryIngestionKeyType.Mobile),
          limited,
        ].map((key: TelemetryIngestionKey): string => {
          return fieldOf("Requests Per Minute Limit", key);
        }),
      ).toEqual([
        sentence(
          "{{limit}} requests per minute (default for a browser key)",
          "{{limit}}",
          DEFAULT_BROWSER_KEY_REQUESTS_PER_MINUTE,
        ),
        sentence(
          "{{limit}} requests per minute (default for a mobile key)",
          "{{limit}}",
          DEFAULT_MOBILE_KEY_REQUESTS_PER_MINUTE,
        ),
        sentence("{{count}} requests per minute", "{{count}}", 1200),
      ]);
    });
  },
);

test("a Persian page writes the default limit in Persian digits, an English one with its comma", async () => {
  await readIn("fa");
  await drawPages();

  expect(
    fieldOf(
      "Requests Per Minute Limit",
      makeKey(TelemetryIngestionKeyType.Browser),
    ),
  ).toContain("۶٬۰۰۰");

  await readIn("en");

  expect(
    fieldOf(
      "Requests Per Minute Limit",
      makeKey(TelemetryIngestionKeyType.Browser),
    ),
  ).toBe("6,000 requests per minute (default for a browser key)");
});
