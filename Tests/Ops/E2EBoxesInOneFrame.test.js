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
 *   - Promise.all over two or more box reads, boundingBox() calls or the
 *     others below: round trips of their own too, answered when each one is.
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
 *
 * A box read in the page is one too (#13566): an evaluate whose function
 * returns an element's getBoundingClientRect(), or an object that holds
 * where it is drawn - its x, y, left, top, right or bottom, alone or in a sum
 * - such as MonitorOverview's documentBox, which adds the scroll to them, or
 * an object of nothing but its coordinates, its width and height alone. That
 * documentBox read the hero's target and its pulse apart while the side menu
 * eased its width, and failed 49 runs in 100 (#13546). A function run in the
 * page that returns something else - a number such as its top, a string, a
 * style that holds the element's height beside its colours - is not one.
 * Every spec is read, not only those that call boundingBox().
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

function isRectRead(node) {
  return (
    ts.isCallExpression(node) &&
    node.arguments.length === 0 &&
    ts.isPropertyAccessExpression(node.expression) &&
    node.expression.name.text === "getBoundingClientRect"
  );
}

// What of a rect says where it is drawn; and all it says, how big too.
const POSITIONS = new Set(["x", "y", "left", "top", "right", "bottom"]);
const COORDINATES = new Set([...POSITIONS, "width", "height"]);
const ARITHMETIC = new Set([
  ts.SyntaxKind.PlusToken,
  ts.SyntaxKind.MinusToken,
  ts.SyntaxKind.AsteriskToken,
  ts.SyntaxKind.SlashToken,
]);
const pageBoxReads = new WeakMap();

/*
 * Whether a function a spec runs in the page (with evaluate) returns a box it
 * reads there: a getBoundingClientRect(), or an object that holds one of its
 * positions (`{ x: rect.left + window.scrollX, ... }`) or nothing but its
 * coordinates (`{ width: rect.width, height: rect.height }`), through the
 * names and the functions it declares. A number (`rect.top`), a string or a
 * style that holds the element's height beside its colours is not one.
 */
function returnsBoxReadInThePage(fn) {
  if (pageBoxReads.has(fn)) {
    return pageBoxReads.get(fn);
  }

  // The names it binds, and its own functions.
  const bound = [];
  const own = new Map();
  const declare = (node) => {
    if (node !== fn && ts.isFunctionDeclaration(node) && node.name) {
      own.set(node.name.text, node);
    } else if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer
    ) {
      if (
        ts.isArrowFunction(node.initializer) ||
        ts.isFunctionExpression(node.initializer)
      ) {
        own.set(node.name.text, node.initializer);
      } else {
        bound.push([node.name.text, node.initializer]);
      }
    }
    ts.forEachChild(node, declare);
  };
  declare(fn);

  const boxes = new Set();
  // The names bound to a rect's positions, and to any of its coordinates.
  const named = new Map([
    [POSITIONS, new Set()],
    [COORDINATES, new Set()],
  ]);
  const boxFunctions = new Set();

  // Of `keys`, `rect.left`, or a sum of it: `rect.top + window.scrollY`.
  const isCoordinate = (node, keys) => {
    const value = unwrap(node);

    if (ts.isPropertyAccessExpression(value)) {
      return keys.has(value.name.text) && isBox(value.expression);
    }
    if (ts.isIdentifier(value)) {
      return named.get(keys).has(value.text);
    }
    if (ts.isBinaryExpression(value)) {
      return (
        ARITHMETIC.has(value.operatorToken.kind) &&
        (isCoordinate(value.left, keys) || isCoordinate(value.right, keys))
      );
    }
    if (ts.isPrefixUnaryExpression(value)) {
      return isCoordinate(value.operand, keys);
    }
    if (
      ts.isCallExpression(value) &&
      ts.isPropertyAccessExpression(value.expression) &&
      ts.isIdentifier(value.expression.expression) &&
      value.expression.expression.text === "Math"
    ) {
      return value.arguments.some((argument) => {
        return isCoordinate(argument, keys);
      });
    }
    return false;
  };
  const isBox = (node) => {
    const value = unwrap(node);

    if (isRectRead(value)) {
      return true;
    }
    if (ts.isIdentifier(value)) {
      return boxes.has(value.text);
    }
    if (ts.isCallExpression(value)) {
      if (ts.isIdentifier(value.expression)) {
        return boxFunctions.has(value.expression.text);
      }
      // A rect's toJSON() is the rect.
      return (
        ts.isPropertyAccessExpression(value.expression) &&
        value.expression.name.text === "toJSON" &&
        value.arguments.length === 0 &&
        isBox(value.expression.expression)
      );
    }
    // A box or null: `element ? element.getBoundingClientRect() : null`.
    if (ts.isConditionalExpression(value)) {
      return isBox(value.whenTrue) || isBox(value.whenFalse);
    }
    if (
      ts.isBinaryExpression(value) &&
      (value.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken ||
        value.operatorToken.kind === ts.SyntaxKind.BarBarToken)
    ) {
      return isBox(value.left) || isBox(value.right);
    }
    /*
     * An object that holds where it is drawn, or one of nothing but its
     * coordinates. A style that holds its height beside its colours is not
     * a box.
     */
    if (ts.isObjectLiteralExpression(value)) {
      const holds = (property, keys) => {
        if (ts.isPropertyAssignment(property)) {
          return isCoordinate(property.initializer, keys);
        }
        if (ts.isShorthandPropertyAssignment(property)) {
          return named.get(keys).has(property.name.text);
        }
        return ts.isSpreadAssignment(property) && isBox(property.expression);
      };

      return (
        value.properties.some((property) => {
          return holds(property, POSITIONS);
        }) ||
        (value.properties.length > 0 &&
          value.properties.every((property) => {
            return holds(property, COORDINATES);
          }))
      );
    }
    return false;
  };
  const returnsBox = (declared) => {
    if (!ts.isBlock(declared.body)) {
      return isBox(declared.body);
    }

    let returns = false;
    eachIn(declared.body, (node) => {
      if (
        ts.isReturnStatement(node) &&
        node.expression &&
        isBox(node.expression)
      ) {
        returns = true;
      }
    });
    return returns;
  };

  let grew = true;
  while (grew) {
    grew = false;
    for (const [name, initializer] of bound) {
      if (!boxes.has(name) && isBox(initializer)) {
        boxes.add(name);
        grew = true;
      }
      for (const [keys, names] of named) {
        if (!names.has(name) && isCoordinate(initializer, keys)) {
          names.add(name);
          grew = true;
        }
      }
    }
    for (const [name, declared] of own) {
      if (!boxFunctions.has(name) && declared.body && returnsBox(declared)) {
        boxFunctions.add(name);
        grew = true;
      }
    }
  }

  const answer = Boolean(fn.body) && returnsBox(fn);
  pageBoxReads.set(fn, answer);
  return answer;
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

  // `x.evaluate(fn)`, whose function returns a box it reads in the page.
  const isPageBoxRead = (node) => {
    if (
      !ts.isCallExpression(node) ||
      node.arguments.length === 0 ||
      !ts.isPropertyAccessExpression(node.expression) ||
      node.expression.name.text !== "evaluate"
    ) {
      return false;
    }
    const argument = unwrap(node.arguments[0]);
    const fn =
      ts.isArrowFunction(argument) || ts.isFunctionExpression(argument)
        ? argument
        : ts.isIdentifier(argument)
          ? functions.get(argument.text)
          : undefined;
    return Boolean(fn) && returnsBoxReadInThePage(fn);
  };

  const helpers = new Set();
  const callsHelper = (node) => {
    return (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      helpers.has(node.expression.text)
    );
  };
  const isBoxRead = (call) => {
    return isBoundingBoxCall(call) || isPageBoxRead(call) || callsHelper(call);
  };
  const isRead = (node) => {
    if (!ts.isAwaitExpression(node)) {
      return false;
    }
    return isBoxRead(unwrap(node.expression));
  };
  const returnsBox = (fn) => {
    const isBox = (node) => {
      const value = unwrap(node);
      return isRead(value) || isBoxRead(value);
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
    if (isBoundingBoxCall(call)) {
      return `${call.expression.expression.getText(sourceFile)}.boundingBox()`;
    }
    if (isPageBoxRead(call)) {
      return `${call.expression.expression.getText(sourceFile)}.evaluate(...)`;
    }
    return call.getText(sourceFile);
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
      const boxes = node.arguments[0].elements.map(unwrap).filter(isBoxRead);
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

  test("takes an evaluate that returns a box it reads in the page for a box read, in a spec's own function too (#13566)", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "// MonitorOverview's: the box in the document, the scroll added.",
        "async function documentBox(locator: Locator): Promise<Box> {",
        "  return locator.evaluate((element: Element): Box => {",
        "    const rect: DOMRect = element.getBoundingClientRect();",
        "    return {",
        "      x: rect.left + window.scrollX,",
        "      y: rect.top + window.scrollY,",
        "      width: rect.width,",
        "      height: rect.height,",
        "    };",
        "  });",
        "}",
        "async function edgesOf(locator: Locator): Promise<Edges> {",
        "  const edges: Edges = await locator.evaluate((element: Element) => {",
        "    return { bottom: element.getBoundingClientRect().bottom };",
        "  });",
        "  return edges;",
        "}",
        "const rectOf = (element: Element): DOMRect => {",
        "  return element.getBoundingClientRect();",
        "};",
        "test('x', async ({ page }) => {",
        "  const hero: Box = await documentBox(target);",
        "  const row: Edges = await edgesOf(lastRow);",
        "  await page.setViewportSize({ width: 768, height: 1000 });",
        "  const narrow: DOMRect = await target.evaluate(rectOf);",
        "  const pulse = await pulseDot.evaluate((element: Element) => {",
        "    return element.getBoundingClientRect().toJSON();",
        "  });",
        "  await page.click('#open');",
        "  const [a, b] = await Promise.all([",
        "    title.evaluate(rectOf),",
        "    words.evaluate((element) => element.getBoundingClientRect()),",
        "  ]);",
        "  expect((await documentBox(menu)).y).toBeGreaterThan(",
        "    (await card.evaluate(rectOf)).bottom,",
        "  );",
        "  // Boxes of its own functions, and a box or null.",
        "  const header = await card.evaluate((element: Element): Box => {",
        "    const boxOf = (part: Element): Box => {",
        "      const rect: DOMRect = part.getBoundingClientRect();",
        "      return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };",
        "    };",
        "    return boxOf(element.firstElementChild!);",
        "  });",
        "  const main = await page.evaluate((): DOMRect | null => {",
        "    const found: Element | null = document.querySelector('main');",
        "    return found ? found.getBoundingClientRect() : null;",
        "  });",
        "  const content = await list.evaluate((element: HTMLElement) => {",
        "    const padding: number = parseFloat(getComputedStyle(element).paddingLeft);",
        "    return {",
        "      x: element.getBoundingClientRect().left + padding,",
        "      width: element.clientWidth - padding,",
        "    };",
        "  });",
        "  // How big it is drawn, and nothing else: a box too.",
        "  const size = await dialog.evaluate((element: Element) => {",
        "    const rect: DOMRect = element.getBoundingClientRect();",
        "    return { width: rect.width, height: Math.round(rect.height) };",
        "  });",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([
      { kind: "run", line: 23, names: ["hero", "row"] },
      { kind: "run", line: 26, names: ["narrow", "pulse"] },
      {
        kind: "Promise.all",
        line: 31,
        names: ["title.evaluate(...)", "words.evaluate(...)"],
      },
      {
        kind: "statement",
        line: 35,
        names: ["documentBox(menu)", "card.evaluate(...)"],
      },
      {
        kind: "run",
        line: 39,
        names: ["header", "main", "content", "size"],
      },
    ]);
  });

  test("does not take an evaluate that returns a number, a string or a style for a box read", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "async function documentBox(locator: Locator): Promise<Box> {",
        "  return locator.evaluate((element: Element): Box => {",
        "    const rect: DOMRect = element.getBoundingClientRect();",
        "    return { x: rect.left + window.scrollX, y: rect.top + window.scrollY };",
        "  });",
        "}",
        "async function textRight(locator: Locator): Promise<number> {",
        "  return locator.evaluate((element: Element): number => {",
        "    const range: Range = document.createRange();",
        "    range.selectNodeContents(element);",
        "    return range.getBoundingClientRect().right;",
        "  });",
        "}",
        "async function drawnStyleOf(locator: Locator): Promise<DrawnStyle> {",
        "  return locator.evaluate((element: Element): DrawnStyle => {",
        "    const style: CSSStyleDeclaration = getComputedStyle(element);",
        "    return {",
        "      underline: style.textDecorationLine.includes('underline'),",
        "      background: style.backgroundColor,",
        "      height: element.getBoundingClientRect().height,",
        "    };",
        "  });",
        "}",
        "test('x', async ({ page }) => {",
        "  // One box beside the end of its text: one box.",
        "  const rowBox: Box = await documentBox(row);",
        "  const nameEnds: number = await textRight(row);",
        "  const quiet: DrawnStyle = await drawnStyleOf(choose);",
        "  const fix: DrawnStyle = await drawnStyleOf(fixButton);",
        "  const top: number = await title.evaluate((element: Element) => {",
        "    return element.getBoundingClientRect().top;",
        "  });",
        "  const onScreen: boolean = await title.evaluate((element: Element) => {",
        "    const rect: DOMRect = element.getBoundingClientRect();",
        "    return rect.bottom <= window.innerHeight;",
        "  });",
        "  const colour: string = await title.evaluate((element: Element) => {",
        "    return getComputedStyle(element).color;",
        "  });",
        "  const offCanvas: Array<string> = await page.evaluate(() => {",
        "    return Array.from(document.querySelectorAll('.node'))",
        "      .filter((node: Element): boolean => {",
        "        return node.getBoundingClientRect().left < 0;",
        "      })",
        "      .map((node: Element): string => {",
        "        return node.id;",
        "      });",
        "  });",
        "  const furthest: number = await root.evaluate((element: Element) => {",
        "    let end: number = 0;",
        "    for (const child of Array.from(element.children)) {",
        "      end = Math.max(end, child.getBoundingClientRect().right);",
        "    }",
        "    return end;",
        "  });",
        "  await scroller.evaluate((element: Element): void => {",
        "    element.scrollLeft = element.getBoundingClientRect().width;",
        "  });",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([]);
  });
});

describe("browser suites read the boxes they compare in one frame", () => {
  test("the specs are found where they are kept (the check below is not vacuous)", () => {
    expect(specs.length).toBeGreaterThan(200);
    expect(fs.existsSync(path.join(E2E_DIR, "SuiteHelpers", "Frames.ts"))).toBe(
      true,
    );
  });

  test("no spec reads two boxes one after the other with boundingBox(), with an evaluate of getBoundingClientRect(), or with its own function that returns one", () => {
    const found = [];

    for (const file of specs) {
      const source = fs.readFileSync(file, "utf8");

      for (const read of boxReadsOf(file, source)) {
        found.push(
          `${path.relative(E2E_DIR, file).split(path.sep).join("/")}:${read.line} ${read.names.join(", ")}: read them with boxesInOneFrame (SuiteHelpers/Frames.ts)`,
        );
      }
    }

    expect(found).toEqual([]);
  });
});
