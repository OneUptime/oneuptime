"use strict";

/**
 * Boxes a browser suite compares are read in one frame.
 *
 * Each locator.boundingBox() is a round trip of its own, so two read one
 * after the other come from two moments: while the page moves - a side panel
 * sliding in, a dialog growing in, More fields scrolling its fields into
 * view, a table fitting its columns a frame after it paints - a gap or an
 * alignment between them is off by however far things moved in between
 * (Profiles' notice read 54 to 126 pixels from the words it lines up with,
 * 13 runs in 15 on a busy machine; October 2026). #5328 gave the suites
 * packages/E2E/SuiteHelpers/Frames.ts's boxesInOneFrame, which reads every
 * box in one evaluate, and moved the reads it found racing onto it; on
 * 2026-11-02 the other 103 runs of consecutive boundingBox() reads, in 54
 * specs, moved onto it too.
 *
 * This holds every spec under packages/E2E to it. Two or more boxes are read
 * with boxesInOneFrame instead of:
 *
 *   - statements in a row that each declare one box read with `await`;
 *   - one statement that awaits two or more box reads, as
 *     `expect((await boxOf(a)).y).toBeLessThan((await boxOf(b)).y)` does;
 *   - Promise.all over two or more boundingBox() calls: round trips of their
 *     own too, answered when each one is.
 *
 * A box read is a locator's boundingBox(), or a call of a spec's own
 * function that returns the box it reads (#10880): the boxOf a spec writes to
 * fail on a null box, or one that returns another such function's box. The
 * Workflow Builder run spec's boxOf hid six groups of boxes read apart from
 * this, one of which failed the 17.2.0 release (#10526: two titles read 1.44
 * px apart while the run panel slid in). A function that reads a box and
 * returns something else - whether it is inside the screen, its top - is not
 * one. A box read alone, or one read after an action (to compare where
 * something was with where it went), is left alone.
 */

const fs = require("fs");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const E2E_DIR = path.join(REPO_ROOT, "packages", "E2E");
const SKIPPED_DIRECTORIES = new Set([
  "node_modules",
  "test-results",
  "playwright-report",
]);

function specsUnder(directory) {
  const found = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name.startsWith(".") || SKIPPED_DIRECTORIES.has(entry.name)) {
      continue;
    }

    const full = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      found.push(...specsUnder(full));
    } else if (entry.name.endsWith(".spec.ts")) {
      found.push(full);
    }
  }

  return found.sort();
}

function isFunctionLike(node) {
  return (
    ts.isFunctionDeclaration(node) ||
    ts.isArrowFunction(node) ||
    ts.isFunctionExpression(node) ||
    ts.isMethodDeclaration(node) ||
    ts.isConstructorDeclaration(node) ||
    ts.isGetAccessorDeclaration(node) ||
    ts.isSetAccessorDeclaration(node)
  );
}

// An expression without the parentheses, `!` and `as` around it.
function unwrap(node) {
  let inner = node;

  while (
    inner &&
    (ts.isParenthesizedExpression(inner) ||
      ts.isNonNullExpression(inner) ||
      ts.isAsExpression(inner) ||
      ts.isTypeAssertionExpression(inner) ||
      ts.isSatisfiesExpression(inner))
  ) {
    inner = inner.expression;
  }

  return inner;
}

// Each node under `node`, itself included, and none inside a nested function.
function eachIn(node, visit) {
  const walk = (current) => {
    if (current !== node && isFunctionLike(current)) {
      return;
    }

    visit(current);
    ts.forEachChild(current, walk);
  };

  walk(node);
}

function isBoundingBoxCall(node) {
  return (
    ts.isCallExpression(node) &&
    node.arguments.length === 0 &&
    ts.isPropertyAccessExpression(node.expression) &&
    node.expression.name.text === "boundingBox"
  );
}

/*
 * The box reads of a source a spec could compare: each found by `kind` -
 * "run" (statements in a row), "statement" or "Promise.all" - with the line
 * it starts on and what it reads.
 */
function boxReadsOf(file, source) {
  const sourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const lineOf = (node) => {
    return (
      sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line +
      1
    );
  };

  // The source's named functions, and which of them return a box.
  const functions = new Map();
  const collect = (node) => {
    if (ts.isFunctionDeclaration(node) && node.name && node.body) {
      functions.set(node.name.text, node);
    } else if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer &&
      (ts.isArrowFunction(node.initializer) ||
        ts.isFunctionExpression(node.initializer))
    ) {
      functions.set(node.name.text, node.initializer);
    }
    ts.forEachChild(node, collect);
  };
  collect(sourceFile);

  const helpers = new Set();
  const callsHelper = (node) => {
    return (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      helpers.has(node.expression.text)
    );
  };
  const isRead = (node) => {
    if (!ts.isAwaitExpression(node)) {
      return false;
    }
    const call = unwrap(node.expression);
    return isBoundingBoxCall(call) || callsHelper(call);
  };
  const returnsBox = (fn) => {
    const isBox = (node) => {
      const value = unwrap(node);
      return isRead(value) || isBoundingBoxCall(value) || callsHelper(value);
    };

    if (!ts.isBlock(fn.body)) {
      return isBox(fn.body);
    }

    const boxes = new Set();
    let returns = false;
    eachIn(fn.body, (node) => {
      if (
        ts.isVariableDeclaration(node) &&
        ts.isIdentifier(node.name) &&
        node.initializer &&
        isRead(unwrap(node.initializer))
      ) {
        boxes.add(node.name.text);
      }
    });
    eachIn(fn.body, (node) => {
      if (ts.isReturnStatement(node) && node.expression) {
        const value = unwrap(node.expression);
        if (isBox(value) || (ts.isIdentifier(value) && boxes.has(value.text))) {
          returns = true;
        }
      }
    });
    return returns;
  };
  let grew = true;
  while (grew) {
    grew = false;
    for (const [name, fn] of functions) {
      if (!helpers.has(name) && returnsBox(fn)) {
        helpers.add(name);
        grew = true;
      }
    }
  }

  const readsIn = (node) => {
    const reads = [];
    eachIn(node, (current) => {
      if (isRead(current)) {
        reads.push(unwrap(current.expression));
      }
    });
    return reads;
  };
  const named = (call) => {
    return isBoundingBoxCall(call)
      ? `${call.expression.expression.getText(sourceFile)}.boundingBox()`
      : call.getText(sourceFile);
  };

  // `const x = await <box read>;`: the box's name.
  const boxDeclared = (statement) => {
    if (
      !ts.isVariableStatement(statement) ||
      statement.declarationList.declarations.length !== 1
    ) {
      return null;
    }
    const declaration = statement.declarationList.declarations[0];
    if (!declaration.initializer || !isRead(unwrap(declaration.initializer))) {
      return null;
    }
    return declaration.name.getText(sourceFile);
  };

  const found = [];
  const visit = (node) => {
    if (
      ts.isBlock(node) ||
      ts.isSourceFile(node) ||
      ts.isCaseClause(node) ||
      ts.isDefaultClause(node)
    ) {
      let run = [];
      const flush = () => {
        if (run.length >= 2) {
          found.push({
            kind: "run",
            line: lineOf(run[0].statement),
            names: run.map((read) => {
              return read.name;
            }),
          });
        }
        run = [];
      };

      for (const statement of node.statements) {
        const name = boxDeclared(statement);

        if (name) {
          run.push({ statement, name });
          continue;
        }

        flush();

        if (
          ts.isExpressionStatement(statement) ||
          ts.isVariableStatement(statement) ||
          ts.isReturnStatement(statement)
        ) {
          const reads = readsIn(statement);
          if (reads.length >= 2) {
            found.push({
              kind: "statement",
              line: lineOf(statement),
              names: reads.map(named),
            });
          }
        }
      }

      flush();
    }

    if (
      ts.isCallExpression(node) &&
      unwrap(node.expression).getText(sourceFile) === "Promise.all" &&
      node.arguments.length === 1 &&
      ts.isArrayLiteralExpression(node.arguments[0])
    ) {
      const boxes = node.arguments[0].elements.map(unwrap).filter((element) => {
        return isBoundingBoxCall(element) || callsHelper(element);
      });
      if (boxes.length >= 2) {
        found.push({
          kind: "Promise.all",
          line: lineOf(node),
          names: boxes.map(named),
        });
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return found.sort((a, b) => {
    return a.line - b.line;
  });
}

const specs = specsUnder(E2E_DIR);

describe("the reader of box reads", () => {
  test("finds two or more boxes read one after the other, and no box read alone or after an action", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "test('x', async ({ page }) => {",
        "  const first = await page.getByTestId('a').boundingBox();",
        "  const second = await page.getByTestId('b').boundingBox();",
        "  let third = await page.getByTestId('c').boundingBox();",
        "  await page.click('#open');",
        "  const after = await page.getByTestId('a').boundingBox();",
        "  const [one, two] = await boxesInOneFrame([a, b]);",
        "  // const x = await y.boundingBox();",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([
      { kind: "run", line: 2, names: ["first", "second", "third"] },
    ]);
  });

  test("follows a spec's own functions that return the box they read (#10880)", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "async function boxOf(locator: Locator): Promise<Box> {",
        "  const box: Box | null = await locator.boundingBox();",
        "  if (!box) {",
        "    throw new Error('not drawn');",
        "  }",
        "  return box;",
        "}",
        "const bounds = async (locator: Locator): Promise<Box> => {",
        "  return (await locator.boundingBox())!;",
        "};",
        "async function rowBox(index: number): Promise<Box> {",
        "  return boxOf(rows.nth(index));",
        "}",
        "async function topOf(locator: Locator): Promise<number> {",
        "  return (await locator.boundingBox())!.y;",
        "}",
        "async function isInside(locator: Locator): Promise<boolean> {",
        "  const box = await locator.boundingBox();",
        "  return box!.x >= 0;",
        "}",
        "test('x', async ({ page }) => {",
        "  const clear: Box = await boxOf(clearButton);",
        "  const search: Box = await bounds(searchBox);",
        "  await clearButton.click();",
        "  const row = await rowBox(0);",
        "  const next = (await rowBox(1)) as Box;",
        "  const top = await topOf(title);",
        "  const inside = await isInside(title);",
        "  const left = await topOf(note);",
        "});",
      ].join("\n"),
    );

    // topOf and isInside read a box but return something else of it.
    expect(reads).toEqual([
      { kind: "run", line: 22, names: ["clear", "search"] },
      { kind: "run", line: 25, names: ["row", "next"] },
    ]);
  });

  test("finds two or more boxes awaited in one statement, and in one Promise.all", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "async function boxOf(locator: Locator): Promise<Box> {",
        "  return (await locator.boundingBox())!;",
        "}",
        "test('x', async ({ page }) => {",
        "  expect((await boxOf(error)).y).toBeGreaterThanOrEqual(",
        "    (await boxOf(search)).y + (await boxOf(search)).height,",
        "  );",
        "  expect((await note.boundingBox())!.y).toBeLessThan(",
        "    (await field.boundingBox())!.y,",
        "  );",
        "  const [a, b] = await Promise.all([",
        "    title.boundingBox(),",
        "    words.boundingBox(),",
        "  ]);",
        "  // One box beside something else is not two boxes.",
        "  const [list, overflow] = await Promise.all([",
        "    list.boundingBox(),",
        "    words.evaluate((element) => element.scrollWidth),",
        "  ]);",
        "  // One box, its own size.",
        "  expect((await boxOf(change)).height).toBeGreaterThanOrEqual(24);",
        "  // Inside a callback too: each poll reads the two apart.",
        "  await expect.poll(async () => {",
        "    return (await boxOf(a)).y - (await boxOf(b)).y;",
        "  }).toBe(0);",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([
      {
        kind: "statement",
        line: 5,
        names: ["boxOf(error)", "boxOf(search)", "boxOf(search)"],
      },
      {
        kind: "statement",
        line: 8,
        names: ["note.boundingBox()", "field.boundingBox()"],
      },
      {
        kind: "Promise.all",
        line: 11,
        names: ["title.boundingBox()", "words.boundingBox()"],
      },
      {
        kind: "statement",
        line: 24,
        names: ["boxOf(a)", "boxOf(b)"],
      },
    ]);
  });
});

describe("browser suites read the boxes they compare in one frame", () => {
  test("the specs are found where they are kept (the check below is not vacuous)", () => {
    expect(specs.length).toBeGreaterThan(200);
    expect(fs.existsSync(path.join(E2E_DIR, "SuiteHelpers", "Frames.ts"))).toBe(
      true,
    );
  });

  test("no spec reads two boxes one after the other with boundingBox(), or with its own function that returns one", () => {
    const found = [];

    for (const file of specs) {
      const source = fs.readFileSync(file, "utf8");

      if (!source.includes("boundingBox()")) {
        continue;
      }

      for (const read of boxReadsOf(file, source)) {
        found.push(
          `${path.relative(E2E_DIR, file).split(path.sep).join("/")}:${read.line} ${read.names.join(", ")}: read them with boxesInOneFrame (SuiteHelpers/Frames.ts)`,
        );
      }
    }

    expect(found).toEqual([]);
  });
});
