import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHY THIS FILE EXISTS
 *
 * OneUptime issue #3585: on the Discovery Scans table, editing a scan makes
 * the server write a 156-character sentence into `statusMessage`
 * (RETIRE_RUN_PAYLOAD in
 * Common/Server/Services/NetworkDeviceDiscoveryScanService.ts), the Discovery
 * page rendered it in the "Responded Hosts" cell, and the sentence painted
 * straight over the "Recurrence" and "Started" cells beside it.
 *
 * The cause is one line of CSS and one property of CSS: every desktop body
 * `<td>` in Common/UI/Components/Table/TableRow.tsx declares
 * `whitespace-nowrap`, and `white-space` is an INHERITED property — so the
 * nowrap reaches whatever element `getElement` returns, no matter what
 * classes that element carries. The `max-w-md` the page had put on its own
 * explanation div then made things WORSE rather than better: a capped box
 * around an unbreakable line is exactly an overflow, so the text left the
 * column instead of merely widening it.
 *
 * The App suite uses the Node test environment, so it cannot measure layout.
 * These source assertions preserve the shared wrapping contract and the
 * page's use of it. The Discovery browser suite separately checks actual
 * column bounds, responsive layout, and access to the expanded explanation.
 *
 * Sources are whitespace-squashed and matched with regexes rather than exact
 * lines, so a prettier run that re-wraps a JSX attribute or a ternary cannot
 * turn a standing invariant into a false alarm. An invariant test that breaks
 * on a reformat is worse than no invariant test at all.
 *
 * The shape (fs/path over Dashboard and Common sources, squash + regex) is
 * the one NetworkFormStepsInvariants.test.ts and
 * SummaryTileFilteringInvariants.test.ts already use in this directory.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const COMMON_TABLE: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "Common",
  "UI",
  "Components",
  "Table",
);

function squash(text: string): string {
  return text.replace(/\s+/g, " ");
}

function readSource(root: string, ...relativeParts: Array<string>): string {
  return squash(fs.readFileSync(path.join(root, ...relativeParts), "utf8"));
}

// Every .ts/.tsx file under a directory, recursively.
function sourceFilePaths(directory: string): Array<string> {
  const filePaths: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const entryPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      filePaths.push(...sourceFilePaths(entryPath));
    } else if (entry.name.endsWith(".ts") || entry.name.endsWith(".tsx")) {
      filePaths.push(entryPath);
    }
  }

  return filePaths;
}

function matchAll(pattern: RegExp, text: string): Array<string> {
  const values: Array<string> = [];
  // Cloned so a shared /g regex cannot carry lastIndex between calls.
  const scanner: RegExp = new RegExp(pattern.source, "g");

  let match: RegExpExecArray | null = scanner.exec(text);

  while (match !== null) {
    values.push(match[1]!);
    match = scanner.exec(text);
  }

  return values;
}

/**
 * The body of one column declaration, found by its `title:` and running to the
 * next column's `title:` (or to the end of the file for the last one).
 *
 * Deliberately crude: a real parser is not worth it here, and the JSX inside a
 * `getElement` spells its own title as `title={...}`, never `title: "..."`, so
 * the next `title: "` really is the next column.
 */
function columnBlockByTitle(source: string, title: string): string {
  const needle: string = `title: "${title}"`;
  const startIndex: number = source.indexOf(needle);

  expect(startIndex).toBeGreaterThan(-1);

  const rest: string = source.slice(startIndex + needle.length);
  const nextTitleIndex: number = rest.search(/title:\s*"/);

  return nextTitleIndex === -1 ? rest : rest.slice(0, nextTitleIndex);
}

const TABLE_ROW: string = readSource(COMMON_TABLE, "TableRow.tsx");
const TABLE_SKELETON_ROWS: string = readSource(
  COMMON_TABLE,
  "TableSkeletonRows.tsx",
);
const DISCOVERY_PAGE: string = readSource(
  DASHBOARD_SRC,
  "Pages",
  "NetworkDevice",
  "Discovery.tsx",
);

/*
 * The composite `<td>` class string that TableRow and TableSkeletonRows each
 * used to hard-code, in either padding variant. Matched loosely — any
 * whitespace mode, any right padding — because the point is that NOBODY
 * spells this string inline any more, not that one particular spelling of it
 * is gone.
 */
const HARD_CODED_CELL_CLASS_LITERAL: RegExp =
  /"whitespace-[a-z]+ py-4 pl-4 pr-\d/;

const CELL_CLASS_HELPER_CALL: RegExp =
  /getTableCellClassName\s*(<[^>]*>)?\s*\(/;

/*
 * A ModelTable that renders as a List rather than a table. Its cells go
 * through Detail, not TableRow.
 */
const LIST_MODE_TABLE: RegExp = /showAs=\{\s*ShowAs\.List\s*\}/;

/*
 * `max-w-full` and `max-w-none` are named max-widths that cap nothing, so
 * neither can generate the overlap this rule is about.
 */
function isRealWidthCap(value: string): boolean {
  return value
    .replace(/max-w-full/g, "")
    .replace(/max-w-none/g, "")
    .includes("max-w-");
}

/*
 * GROUP 1 — on a table, the pairing that generated #3585 must stay unspellable.
 *
 * Inside a `<td>`, `contentClassName` lands on a div that inherits the row's
 * nowrap, so a `max-w-*` written there is a cap around a line that cannot
 * break: the overlap generator itself. A width cap belongs in
 * `wrapMaxWidthClassName`, which `getTableCellContentClassName` only ever
 * emits alongside `whitespace-normal break-words` — so through that option the
 * bad pairing cannot be expressed at all.
 *
 * SCOPE, deliberately narrow, because the rule is only true where there IS a
 * `<td>`. Files whose ModelTable renders `showAs={ShowAs.List}` are skipped: a
 * List goes through Detail rather than TableRow, never produces a `<td>` and
 * never inherits a nowrap, so a width cap there is harmless — and
 * `wrapMaxWidthClassName` is not read on that path at all (BaseModelTable's
 * Detail-field mapping forwards `contentClassName` alone), so banning it would
 * leave those authors no way to say what they mean. That is not a hypothetical
 * carve-out: every `contentClassName` in the Dashboard today except Discovery's
 * own is on such a table — the Incident / Alert / ScheduledMaintenance note
 * lists.
 *
 * Note what is NOT asserted: a `whitespace-*` utility inside
 * `contentClassName` is perfectly legitimate — those same note tables declare
 * `whitespace-nowrap` there on purpose. Only a real width cap is banned.
 *
 * The scan reads the value expression rather than only string literals, so a
 * cap written as a variable or a template literal is caught too. It stops at
 * the value's terminating comma, so one buried inside a multi-argument call
 * (`clsx("a", "max-w-md")`) would slip past. Accepted: nothing in the tree is
 * spelled that way, and a regex is not a parser.
 */
describe("a table column never caps its width through contentClassName", () => {
  test("no contentClassName on a <td>-rendering table declares a width cap", () => {
    const filePaths: Array<string> = sourceFilePaths(DASHBOARD_SRC);

    // Guards against a broken walk quietly asserting over nothing.
    expect(filePaths.length).toBeGreaterThan(100);

    const offenders: Array<string> = [];
    let declarationCount: number = 0;
    let skippedListFiles: number = 0;

    for (const filePath of filePaths) {
      const source: string = squash(fs.readFileSync(filePath, "utf8"));

      if (LIST_MODE_TABLE.test(source)) {
        skippedListFiles++;
        continue;
      }

      for (const value of matchAll(/contentClassName:\s*([^,}]*)/, source)) {
        declarationCount++;

        if (isRealWidthCap(value)) {
          offenders.push(`${path.relative(DASHBOARD_SRC, filePath)}: ${value}`);
        }
      }
    }

    /*
     * Both halves of the scope did something: table-mode declarations were
     * examined, and List-mode files were really found and skipped rather than
     * the exclusion being dead code that silently stops excluding anything.
     */
    expect(declarationCount).toBeGreaterThan(0);
    expect(skippedListFiles).toBeGreaterThan(0);

    expect(offenders).toEqual([]);
  });
});

/*
 * GROUP 2 — the shared cell class must keep coming from one place.
 *
 * The nowrap default is load-bearing for every date, count, badge and actions
 * cell in the product — roughly two hundred column declarations with no
 * layout coverage of their own — so the fix could not simply drop it; it made
 * the class a function of the column instead. If a renderer goes back to
 * writing the literal inline, the `wrapContent` opt-out silently stops
 * working for every cell that renderer draws, and nothing else in CI notices.
 */
describe("Table cell classes are built by the shared helper", () => {
  test("TableRow builds its <td> class with getTableCellClassName", () => {
    expect(TABLE_ROW).toMatch(CELL_CLASS_HELPER_CALL);
  });

  test("TableRow no longer hard-codes the <td> class literal", () => {
    /*
     * If this fails, someone re-inlined the cell classes in TableRow. The
     * shared nowrap default is load-bearing for every date, count, badge and
     * actions cell in the product, and inlining it takes `wrapContent` — the
     * fix for issue #3585 — out of the path for every table at once.
     */
    expect(TABLE_ROW).not.toMatch(HARD_CODED_CELL_CLASS_LITERAL);
  });

  test("TableRow builds its content wrapper class with getTableCellContentClassName", () => {
    /*
     * Handed the column - and where it stands in the row, since the row's
     * name (its first column) may use the room a table that fits has.
     */
    expect(TABLE_ROW).toMatch(
      /getTableCellContentClassName\s*(<[^>]*>)?\s*\(\s*column\s*[,)]/,
    );

    /*
     * And reads `column.contentClassName` nowhere itself: the width cap for a
     * wrapping column has to be merged with it in one place, or a column that
     * declares both ends up with only one of the two on the div.
     */
    expect(TABLE_ROW).not.toMatch(/column\.contentClassName/);
  });

  test("TableSkeletonRows shares the same helper rather than its own copy", () => {
    /*
     * The skeleton's classes were originally copied out of TableRow by hand,
     * which is how two spellings of one cell come to exist in the first
     * place. Routing both through the helper is what stops the placeholder
     * rows from drifting out of alignment with the real rows that replace
     * them.
     */
    expect(TABLE_SKELETON_ROWS).toMatch(CELL_CLASS_HELPER_CALL);
    expect(TABLE_SKELETON_ROWS).not.toMatch(HARD_CODED_CELL_CLASS_LITERAL);
  });
});

/*
 * WHAT IS DELIBERATELY *NOT* ASSERTED HERE
 *
 * Nothing in this file pins how CellClassName.ts is written — not the ternary
 * that keeps `whitespace-nowrap` the default, not the `if (column.wrapContent)`
 * that gates the width cap, not the exact class string a plain column gets.
 * Those are the most important guarantees in the change, and source text is the
 * wrong way to hold them: a regex over the helper's body stays green when the
 * fix is reverted at the renderers (the helper is still spelled correctly, it
 * has simply stopped being called), and goes red for edits that emit exactly
 * the same classes — `??` for `||`, a renamed local, an early return, the two
 * literals lifted into constants.
 *
 * They are held behaviourally instead, against exact strings, in
 * Common/Tests/UI/Components/TableCellWrapping.test.tsx: "a column that
 * declares nothing keeps the pre-#3585 cell classes" pins both padding
 * variants byte-for-byte, "with no width named, the wrapper takes the exported
 * default cap" pins the default, and "a width cap alone emits nothing" pins the
 * gate. What THIS file adds is only the part no rendering test can see: that
 * the renderers still call the helper at all.
 */

/*
 * GROUP 3 — the page that reported #3585 stays fixed as its layout evolves.
 *
 * Discovery now groups the probe and schedule beneath the scan identity and
 * puts long explanations in expandable details (#3672). Counts and progress
 * have compact columns of their own. Inner width caps are safe only while the
 * containing column opts out of nowrap; the full explanation must remain
 * accessible when its preview is shortened.
 */
describe("Discovery page columns opt into wrapping", () => {
  test.each(["Scan", "Status", "Responded Hosts", "Recurrence"])(
    "%s opts into the shared wrapping behavior",
    (title: string) => {
      const block: string = columnBlockByTitle(DISCOVERY_PAGE, title);

      expect(block).toMatch(/wrapContent:\s*true/);
      expect(block).toMatch(/wrapMaxWidthClassName:\s*"max-w-[^"]+"/);
      expect(block).not.toMatch(/className="[^"]*\bwhitespace-nowrap\b/);
    },
  );

  test("Responded Hosts keeps compact counts separate from the long explanation", () => {
    const block: string = columnBlockByTitle(DISCOVERY_PAGE, "Responded Hosts");

    expect(block).toMatch(/wrapContent:\s*true/);
    expect(block).toMatch(/wrapMaxWidthClassName:\s*"max-w-xs"/);
    expect(block).toMatch(/\{outcome\.respondedHostSummary\}/);
    expect(block).toMatch(/outcome\.pingOnlyHostCount/);
    expect(block).not.toMatch(/outcome\.explanation|item\.statusMessage/);
  });

  test("Recurrence wraps when the optional column is shown", () => {
    const block: string = columnBlockByTitle(DISCOVERY_PAGE, "Recurrence");

    expect(block).toMatch(/isHiddenByDefault:\s*true/);
    expect(block).toMatch(/wrapContent:\s*true/);
    expect(block).toMatch(/wrapMaxWidthClassName:\s*"max-w-xs"/);
  });

  /*
   * The explanation is handed to DiscoveryScanStatusMessage, which renders it
   * once as a wrapping two-line preview and offers "Show details" only when
   * that preview cuts it short. The <details> this replaced showed the same
   * text in both of its states whenever the message fit in two lines
   * (issue #3842). Its behaviour is rendered and measured in
   * Common/Tests/App/Dashboard/DiscoveryScanStatusMessage.test.tsx.
   */
  test("Scan hands its full explanation to the measured status-message preview", () => {
    const block: string = columnBlockByTitle(DISCOVERY_PAGE, "Scan");

    expect(block).toMatch(/wrapContent:\s*true/);
    expect(block).toMatch(/wrapMaxWidthClassName:\s*"max-w-sm"/);
    expect(block).toMatch(
      /<DiscoveryScanStatusMessage\b[^>]*message=\{item\.statusMessage\}/,
    );
    expect(block).toMatch(
      /<DiscoveryScanStatusMessage\b[^>]*scanLabel=\{\s*ScanNameUtil\.getScanLabel\(item\)/,
    );

    // The message is rendered once, by the component, not beside it.
    const code: string = block.replace(/\/\*.*?\*\//g, "");
    expect(code).not.toMatch(/>\s*\{item\.statusMessage\}/);
    expect(code).not.toMatch(/<details\b|<summary\b/);
    expect(code).not.toContain("Show details");
    expect(code).not.toContain("Hide details");
  });
});

/*
 * The preview itself (issue #3842). Its toggle has to appear only when the
 * clamp is cutting text off, and the clamp is the thing that has to wrap: a
 * `line-clamp` over an unwrapped line would clip it sideways rather than
 * after two lines, which is #3585 again.
 */
describe("Discovery status-message preview", () => {
  const STATUS_MESSAGE: string = readSource(
    DASHBOARD_SRC,
    "Components",
    "NetworkDevice",
    "DiscoveryScanStatusMessage.tsx",
  );

  test("the message is one paragraph that wraps and is clamped only while collapsed", () => {
    const paragraphs: RegExpMatchArray | null =
      STATUS_MESSAGE.match(/<p\b[^>]*>/g);

    expect(paragraphs).toHaveLength(1);
    const paragraph: string = paragraphs![0]!;

    expect(paragraph).toMatch(/\bbreak-words\b/);
    expect(paragraph).not.toMatch(/\bwhitespace-nowrap\b|\btruncate\b/);
    expect(paragraph).toMatch(/isExpanded\s*\?\s*""\s*:\s*"line-clamp-2"/);
    // Once, as the reader's language words it, and never as the probe wrote it (#22199).
    expect(STATUS_MESSAGE.match(/\{message\}/g)).toHaveLength(1);
    expect(STATUS_MESSAGE.match(/\bprops\.message\b/g)).toHaveLength(1);
    expect(STATUS_MESSAGE).toMatch(
      /const message: string = wordDiscoveryScanMessage\(props\.message, translator\);/,
    );
  });

  test("the toggle is rendered only when the preview cuts the message short", () => {
    expect(STATUS_MESSAGE).toMatch(/\{isTruncatable\s*&&\s*\(\s*<button\b/);
    expect(STATUS_MESSAGE).toMatch(/type="button"/);
    expect(STATUS_MESSAGE).toMatch(/aria-expanded=\{isExpanded\}/);
    expect(STATUS_MESSAGE).toMatch(/aria-controls=\{messageId\}/);
  });

  test("the preview length the measurement uses is the one the clamp class paints", () => {
    expect(STATUS_MESSAGE).toMatch(/COLLAPSED_LINE_COUNT:\s*number\s*=\s*2;/);
  });
});
