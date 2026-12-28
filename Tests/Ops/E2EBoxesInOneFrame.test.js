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
 * This holds every spec under packages/E2E to it. Two or more boxes, or
 * edges of boxes, compared with each other are read in one frame (with
 * boxesInOneFrame or wordBoxesInOneFrame from SuiteHelpers/Frames.ts, or one
 * evaluate) instead of:
 *
 *   - statements in a row (or separated only by synchronous statements) that
 *     read boxes, including `let a; a = await ...` and a box declared then
 *     another read in the next statement or an `if` branch (#13636);
 *   - one statement that awaits two or more box/edge reads, as
 *     `expect((await boxOf(a)).y).toBeLessThan((await boxOf(b)).y)` or
 *     `expectBesideItsTile(await placeOf(page), await boxOf(tile))` does;
 *   - Promise.all over two or more box/edge reads, boundingBox() calls or
 *     the others below: round trips of their own too, answered when each
 *     one is;
 *   - two box, edge or compound-layout reads without an action in between
 *     whose values are compared or used together (#13636);
 *   - a loop with no action inside that compares each iteration's read with
 *     a read from before the loop, or collects/carries geometry across
 *     iterations (#13636).
 *
 * A box read is:
 *
 *   - a locator's boundingBox();
 *   - a page evaluate/evaluateAll returning a getBoundingClientRect() or
 *     getClientRects(), a flat object holding a position (x, y, left, top,
 *     right, bottom, alone or in arithmetic other than a translation-invariant
 *     difference `pos - pos`) or only coordinates (width, height, positions)
 *     (#13566);
 *   - a compound layout read (#13636): an evaluate/evaluateAll returning an
 *     object or array that holds boxes beside other things (a colour, a
 *     count, a name); accessing a non-geometry property of it (like
 *     `.cardsInView` or `.background`) is not a box read;
 *   - an edge read (#13636): an evaluate/evaluateAll returning an absolute
 *     position number or array of position numbers (such as `textLeftEdge`,
 *     `textRight`, `wordLefts`, `Math.max(...bottoms)`);
 *   - a call of a spec's own non-action function returning any of the above
 *     (including `topOf` returning `(await locator.boundingBox())!.y`).
 *
 * What is left alone:
 *
 *   - a box or edge read alone, or compared only with a constant;
 *   - two reads separated by an action (click, goto, setViewportSize, hover,
 *     scroll, wait, or a helper that performs one) to compare before vs after;
 *   - two independent edge or compound reads whose values are never compared
 *     with each other (e.g. each checking its own internal layout);
 *   - a loop that checks each element against a constant or its own fields
 *     without escaping geometry across iterations, or runs an action per
 *     iteration;
 *   - an evaluate returning a boolean, a string, a relative distance
 *     (`pos - pos`), or a style holding height beside colours.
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

function bindingNames(nameNode) {
  const names = [];
  const walk = (node) => {
    if (ts.isIdentifier(node)) {
      names.push(node.text);
    } else if (
      ts.isObjectBindingPattern(node) ||
      ts.isArrayBindingPattern(node)
    ) {
      for (const element of node.elements) {
        if (ts.isBindingElement(element)) {
          walk(element.name);
        }
      }
    }
  };

  walk(nameNode);
  return names;
}

function referencedIdentifiers(node) {
  const ids = new Set();
  const walk = (current) => {
    if (ts.isIdentifier(current)) {
      const parent = current.parent;

      if (
        (ts.isPropertyAccessExpression(parent) && parent.name === current) ||
        (ts.isPropertyAssignment(parent) && parent.name === current) ||
        (ts.isVariableDeclaration(parent) && parent.name === current) ||
        (ts.isParameter(parent) && parent.name === current) ||
        (ts.isBindingElement(parent) && parent.name === current) ||
        (ts.isFunctionDeclaration(parent) && parent.name === current) ||
        ts.isTypeReferenceNode(parent)
      ) {
        return;
      }

      ids.add(current.text);
    }

    ts.forEachChild(current, walk);
  };

  walk(node);
  return ids;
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
    (node.expression.name.text === "getBoundingClientRect" ||
      node.expression.name.text === "getClientRects")
  );
}

// What of a rect says where it is drawn; and its sizes alone.
const POSITIONS = new Set(["x", "y", "left", "top", "right", "bottom"]);
const SIZES = new Set(["width", "height"]);
const ARITHMETIC = new Set([
  ts.SyntaxKind.PlusToken,
  ts.SyntaxKind.MinusToken,
  ts.SyntaxKind.AsteriskToken,
  ts.SyntaxKind.SlashToken,
]);

// DOM methods/assignments inside evaluate that mutate or scroll the page.
const DOM_MUTATING_METHODS = new Set([
  "scrollIntoView",
  "scrollTo",
  "scrollBy",
  "click",
  "focus",
  "blur",
  "dispatchEvent",
  "setAttribute",
  "removeAttribute",
  "remove",
  "append",
  "appendChild",
  "prepend",
  "insertBefore",
  "replaceChild",
]);

// Passive Playwright query methods that read DOM metadata without mutating.
const PASSIVE_LOCATOR_METHODS = new Set([
  "count",
  "all",
  "textContent",
  "innerText",
  "innerHTML",
  "getAttribute",
  "inputValue",
  "isVisible",
  "isHidden",
  "isEnabled",
  "isDisabled",
  "isChecked",
  "allTextContents",
  "allInnerTexts",
]);

// Playwright methods that change page/viewport/focus state.
const ACTION_METHODS = new Set([
  "goto",
  "reload",
  "goBack",
  "goForward",
  "setViewportSize",
  "setContent",
  "emulateMedia",
  "click",
  "dblclick",
  "tap",
  "fill",
  "type",
  "clear",
  "press",
  "pressSequentially",
  "check",
  "uncheck",
  "setChecked",
  "selectOption",
  "dragTo",
  "dispatchEvent",
  "focus",
  "blur",
  "scrollIntoViewIfNeeded",
  "setInputFiles",
  "move",
  "down",
  "up",
  "wheel",
  "insertText",
  "hover",
]);

const NONE_READ = { kind: "none", boxProps: null };
const pageReadCache = new WeakMap();
const pageMutateCache = new WeakMap();

function pageFnMutates(fn) {
  if (!fn || !fn.body) {
    return false;
  }

  if (pageMutateCache.has(fn)) {
    return pageMutateCache.get(fn);
  }

  let mutates = false;
  const walk = (node) => {
    if (mutates) {
      return;
    }

    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      DOM_MUTATING_METHODS.has(node.expression.name.text)
    ) {
      mutates = true;
      return;
    }

    if (
      ts.isBinaryExpression(node) &&
      (node.operatorToken.kind === ts.SyntaxKind.EqualsToken ||
        node.operatorToken.kind === ts.SyntaxKind.PlusEqualsToken ||
        node.operatorToken.kind === ts.SyntaxKind.MinusEqualsToken)
    ) {
      const lhs = unwrap(node.left);

      // Temporary pointerEvents toggle during elementFromPoint probing is read-only.
      if (
        ts.isPropertyAccessExpression(lhs) &&
        lhs.name.text !== "pointerEvents"
      ) {
        mutates = true;
        return;
      }
    }

    ts.forEachChild(node, walk);
  };

  walk(fn.body);
  pageMutateCache.set(fn, mutates);
  return mutates;
}

/*
 * Classifies what a function run in the page (via evaluate or evaluateAll)
 * returns:
 *   - "box": a getBoundingClientRect() or flat object holding only box
 *     coordinates (positions/sizes) with no nested box/array properties;
 *   - "compound": an object holding nested boxes or positions beside other
 *     non-coordinate things, or an array of boxes/compounds;
 *   - "edge": an absolute position number or array of position numbers (not
 *     a translation-invariant relative distance `pos - pos`);
 *   - "none": a boolean, string, void, relative distance, or style holding
 *     height beside colours.
 *
 * When every non-null return is an object literal without spreads, `boxProps`
 * records which property names carry geometry so callers reading a non-box
 * property (e.g. `(await state()).cardsInView`) are left alone.
 */
function classifyPageRead(fn) {
  if (!fn || !fn.body) {
    return NONE_READ;
  }

  if (pageReadCache.has(fn)) {
    return pageReadCache.get(fn);
  }

  const varExprs = new Map();
  const ownFns = new Map();
  const pushExprs = new Map();
  const addVarExpr = (name, expr) => {
    if (!varExprs.has(name)) {
      varExprs.set(name, []);
    }

    varExprs.get(name).push(expr);
  };

  const declare = (node) => {
    if (node !== fn && ts.isFunctionDeclaration(node) && node.name) {
      ownFns.set(node.name.text, node);
    } else if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer
    ) {
      if (
        ts.isArrowFunction(node.initializer) ||
        ts.isFunctionExpression(node.initializer)
      ) {
        ownFns.set(node.name.text, node.initializer);
      } else {
        addVarExpr(node.name.text, node.initializer);
      }
    } else if (
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
      ts.isIdentifier(node.left)
    ) {
      addVarExpr(node.left.text, node.right);
    } else if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      node.expression.name.text === "push" &&
      ts.isIdentifier(node.expression.expression)
    ) {
      const target = node.expression.expression.text;

      if (!pushExprs.has(target)) {
        pushExprs.set(target, []);
      }

      for (const arg of node.arguments) {
        pushExprs.get(target).push(arg);
      }
    }

    ts.forEachChild(node, declare);
  };

  declare(fn);

  const boxes = new Set();
  const compounds = new Set();
  const positions = new Set();
  const sizes = new Set();
  const boxFns = new Set();
  const compoundFns = new Set();
  const posFns = new Set();
  const sizeFns = new Set();

  const returnExprsOf = (declared) => {
    if (!declared.body) {
      return [];
    }

    if (!ts.isBlock(declared.body)) {
      return [declared.body];
    }

    const returned = [];
    eachIn(declared.body, (node) => {
      if (ts.isReturnStatement(node) && node.expression) {
        returned.push(node.expression);
      }
    });
    return returned;
  };
  const fnReturns = (declared, predicate) => {
    return returnExprsOf(declared).some(predicate);
  };

  const isMappedReturn = (call, predicate) => {
    if (
      ts.isCallExpression(call) &&
      ts.isPropertyAccessExpression(call.expression) &&
      (call.expression.name.text === "map" ||
        call.expression.name.text === "flatMap") &&
      call.arguments.length >= 1
    ) {
      const callback = unwrap(call.arguments[0]);

      if (ts.isArrowFunction(callback) || ts.isFunctionExpression(callback)) {
        return fnReturns(callback, predicate);
      }
    }

    return false;
  };

  const isPosition = (node) => {
    const value = unwrap(node);

    if (!value) {
      return false;
    }

    if (ts.isPropertyAccessExpression(value)) {
      return POSITIONS.has(value.name.text) && isPureBox(value.expression);
    }

    if (ts.isIdentifier(value)) {
      return positions.has(value.text);
    }

    if (ts.isBinaryExpression(value)) {
      if (value.operatorToken.kind === ts.SyntaxKind.MinusToken) {
        // Difference of two positions is a translation-invariant gap/size.
        return isPosition(value.left) !== isPosition(value.right);
      }

      if (ARITHMETIC.has(value.operatorToken.kind)) {
        return isPosition(value.left) || isPosition(value.right);
      }

      if (
        value.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken ||
        value.operatorToken.kind === ts.SyntaxKind.BarBarToken
      ) {
        return isPosition(value.left) || isPosition(value.right);
      }

      return false;
    }

    if (ts.isPrefixUnaryExpression(value)) {
      return isPosition(value.operand);
    }

    if (ts.isConditionalExpression(value)) {
      return isPosition(value.whenTrue) || isPosition(value.whenFalse);
    }

    if (ts.isArrayLiteralExpression(value)) {
      return value.elements.some((element) => {
        return isPosition(
          ts.isSpreadElement(element) ? element.expression : element,
        );
      });
    }

    if (ts.isElementAccessExpression(value)) {
      return isPosition(value.expression);
    }

    if (ts.isCallExpression(value)) {
      if (ts.isIdentifier(value.expression)) {
        return posFns.has(value.expression.text);
      }

      if (
        ts.isPropertyAccessExpression(value.expression) &&
        ts.isIdentifier(value.expression.expression) &&
        value.expression.expression.text === "Math"
      ) {
        return value.arguments.some((argument) => {
          return isPosition(
            ts.isSpreadElement(argument) ? argument.expression : argument,
          );
        });
      }

      if (isMappedReturn(value, isPosition)) {
        return true;
      }

      if (
        ts.isPropertyAccessExpression(value.expression) &&
        (value.expression.name.text === "filter" ||
          value.expression.name.text === "slice" ||
          value.expression.name.text === "sort")
      ) {
        return isPosition(value.expression.expression);
      }
    }

    return false;
  };

  const isSize = (node) => {
    const value = unwrap(node);

    if (!value) {
      return false;
    }

    if (ts.isPropertyAccessExpression(value)) {
      return SIZES.has(value.name.text) && isPureBox(value.expression);
    }

    if (ts.isIdentifier(value)) {
      return sizes.has(value.text);
    }

    if (ts.isBinaryExpression(value)) {
      if (
        value.operatorToken.kind === ts.SyntaxKind.MinusToken &&
        isPosition(value.left) &&
        isPosition(value.right)
      ) {
        return true;
      }

      if (ARITHMETIC.has(value.operatorToken.kind)) {
        return isSize(value.left) || isSize(value.right);
      }

      if (
        value.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken ||
        value.operatorToken.kind === ts.SyntaxKind.BarBarToken
      ) {
        return isSize(value.left) || isSize(value.right);
      }

      return false;
    }

    if (ts.isPrefixUnaryExpression(value)) {
      return isSize(value.operand);
    }

    if (ts.isConditionalExpression(value)) {
      return isSize(value.whenTrue) || isSize(value.whenFalse);
    }

    if (ts.isCallExpression(value)) {
      if (ts.isIdentifier(value.expression)) {
        return sizeFns.has(value.expression.text);
      }

      if (
        ts.isPropertyAccessExpression(value.expression) &&
        ts.isIdentifier(value.expression.expression) &&
        value.expression.expression.text === "Math"
      ) {
        return value.arguments.some((argument) => {
          return isSize(
            ts.isSpreadElement(argument) ? argument.expression : argument,
          );
        });
      }

      if (isMappedReturn(value, isSize)) {
        return true;
      }
    }

    return false;
  };

  const isCoordinate = (node) => {
    return isPosition(node) || isSize(node);
  };

  const propHoldsNestedBox = (property) => {
    if (ts.isPropertyAssignment(property)) {
      return (
        isPureBox(property.initializer) || isCompound(property.initializer)
      );
    }

    if (ts.isShorthandPropertyAssignment(property)) {
      return boxes.has(property.name.text) || compounds.has(property.name.text);
    }

    return (
      ts.isSpreadAssignment(property) &&
      (isPureBox(property.expression) || isCompound(property.expression))
    );
  };

  const holdsPos = (property) => {
    if (ts.isPropertyAssignment(property)) {
      return isPosition(property.initializer);
    }

    if (ts.isShorthandPropertyAssignment(property)) {
      return positions.has(property.name.text);
    }

    return ts.isSpreadAssignment(property) && isPureBox(property.expression);
  };
  const holdsCoord = (property) => {
    if (ts.isPropertyAssignment(property)) {
      return isCoordinate(property.initializer);
    }

    if (ts.isShorthandPropertyAssignment(property)) {
      return positions.has(property.name.text) || sizes.has(property.name.text);
    }

    return ts.isSpreadAssignment(property) && isPureBox(property.expression);
  };

  const isPureBox = (node) => {
    const value = unwrap(node);

    if (!value) {
      return false;
    }

    if (isRectRead(value)) {
      return true;
    }

    if (ts.isIdentifier(value)) {
      return boxes.has(value.text);
    }

    if (ts.isElementAccessExpression(value)) {
      return isPureBox(value.expression);
    }

    if (ts.isCallExpression(value)) {
      if (ts.isIdentifier(value.expression)) {
        return boxFns.has(value.expression.text);
      }

      return (
        ts.isPropertyAccessExpression(value.expression) &&
        value.expression.name.text === "toJSON" &&
        value.arguments.length === 0 &&
        isPureBox(value.expression.expression)
      );
    }

    if (ts.isConditionalExpression(value)) {
      return isPureBox(value.whenTrue) || isPureBox(value.whenFalse);
    }

    if (
      ts.isBinaryExpression(value) &&
      (value.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken ||
        value.operatorToken.kind === ts.SyntaxKind.BarBarToken)
    ) {
      return isPureBox(value.left) || isPureBox(value.right);
    }

    if (ts.isObjectLiteralExpression(value)) {
      // An object holding nested boxes/arrays or non-coordinate properties is compound, not a flat box.
      if (
        value.properties.some((property) => {
          return (
            !ts.isSpreadAssignment(property) && propHoldsNestedBox(property)
          );
        })
      ) {
        return false;
      }

      const isBoxPropName = (property) => {
        if (ts.isSpreadAssignment(property)) {
          return isPureBox(property.expression);
        }

        const name =
          (ts.isPropertyAssignment(property) ||
            ts.isShorthandPropertyAssignment(property)) &&
          (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name))
            ? property.name.text
            : null;

        return name !== null && (POSITIONS.has(name) || SIZES.has(name));
      };

      return (
        value.properties.length > 0 &&
        (value.properties.every(holdsCoord) ||
          (value.properties.some(holdsPos) &&
            value.properties.every(isBoxPropName)))
      );
    }

    return false;
  };

  const isCompound = (node) => {
    const value = unwrap(node);

    if (!value) {
      return false;
    }

    if (ts.isIdentifier(value)) {
      return compounds.has(value.text);
    }

    if (ts.isElementAccessExpression(value)) {
      return isCompound(value.expression);
    }

    if (ts.isArrayLiteralExpression(value)) {
      return value.elements.some((element) => {
        const inner = ts.isSpreadElement(element)
          ? element.expression
          : element;
        return isPureBox(inner) || isCompound(inner);
      });
    }

    if (ts.isCallExpression(value)) {
      if (ts.isIdentifier(value.expression)) {
        return compoundFns.has(value.expression.text);
      }

      if (
        ts.isPropertyAccessExpression(value.expression) &&
        ts.isIdentifier(value.expression.expression) &&
        value.expression.expression.text === "Array" &&
        value.expression.name.text === "from" &&
        value.arguments.length >= 1
      ) {
        return isPureBox(value.arguments[0]) || isCompound(value.arguments[0]);
      }

      if (
        isMappedReturn(value, (inner) => {
          return isPureBox(inner) || isCompound(inner);
        })
      ) {
        return true;
      }

      if (
        ts.isPropertyAccessExpression(value.expression) &&
        (value.expression.name.text === "filter" ||
          value.expression.name.text === "slice" ||
          value.expression.name.text === "sort")
      ) {
        return isCompound(value.expression.expression);
      }
    }

    if (ts.isConditionalExpression(value)) {
      return isCompound(value.whenTrue) || isCompound(value.whenFalse);
    }

    if (
      ts.isBinaryExpression(value) &&
      (value.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken ||
        value.operatorToken.kind === ts.SyntaxKind.BarBarToken)
    ) {
      return isCompound(value.left) || isCompound(value.right);
    }

    if (ts.isObjectLiteralExpression(value)) {
      return (
        value.properties.some(propHoldsNestedBox) ||
        value.properties.some(holdsPos)
      );
    }

    return false;
  };

  let grew = true;
  while (grew) {
    grew = false;

    for (const [name, exprs] of varExprs) {
      for (const expr of exprs) {
        if (!boxes.has(name) && isPureBox(expr)) {
          boxes.add(name);
          grew = true;
        }

        if (!compounds.has(name) && !boxes.has(name) && isCompound(expr)) {
          compounds.add(name);
          grew = true;
        }

        if (!positions.has(name) && isPosition(expr)) {
          positions.add(name);
          grew = true;
        }

        if (!sizes.has(name) && isSize(expr)) {
          sizes.add(name);
          grew = true;
        }
      }
    }

    for (const [name, exprs] of pushExprs) {
      for (const expr of exprs) {
        if (!compounds.has(name) && (isPureBox(expr) || isCompound(expr))) {
          compounds.add(name);
          grew = true;
        }

        if (!positions.has(name) && isPosition(expr)) {
          positions.add(name);
          grew = true;
        }

        if (!sizes.has(name) && isSize(expr)) {
          sizes.add(name);
          grew = true;
        }
      }
    }

    for (const [name, declared] of ownFns) {
      if (!boxFns.has(name) && fnReturns(declared, isPureBox)) {
        boxFns.add(name);
        grew = true;
      }

      if (
        !compoundFns.has(name) &&
        !boxFns.has(name) &&
        fnReturns(declared, isCompound)
      ) {
        compoundFns.add(name);
        grew = true;
      }

      if (!posFns.has(name) && fnReturns(declared, isPosition)) {
        posFns.add(name);
        grew = true;
      }

      if (!sizeFns.has(name) && fnReturns(declared, isSize)) {
        sizeFns.add(name);
        grew = true;
      }
    }
  }

  const boxPropsOf = (exprs) => {
    const props = new Set();
    let sawObject = false;

    for (const raw of exprs) {
      const value = unwrap(raw);

      if (
        value.kind === ts.SyntaxKind.NullKeyword ||
        (ts.isIdentifier(value) && value.text === "undefined")
      ) {
        continue;
      }

      if (!ts.isObjectLiteralExpression(value)) {
        return null;
      }

      sawObject = true;

      for (const property of value.properties) {
        if (ts.isSpreadAssignment(property)) {
          return null;
        }

        if (
          ts.isPropertyAssignment(property) &&
          (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name))
        ) {
          if (
            isPureBox(property.initializer) ||
            isCompound(property.initializer) ||
            isCoordinate(property.initializer)
          ) {
            props.add(property.name.text);
          }
        } else if (ts.isShorthandPropertyAssignment(property)) {
          const text = property.name.text;

          if (
            boxes.has(text) ||
            compounds.has(text) ||
            positions.has(text) ||
            sizes.has(text)
          ) {
            props.add(text);
          }
        }
      }
    }

    return sawObject ? props : null;
  };

  const returned = returnExprsOf(fn);
  let answer = NONE_READ;

  if (returned.some(isPureBox)) {
    answer = { kind: "box", boxProps: boxPropsOf(returned) };
  } else if (returned.some(isCompound)) {
    answer = { kind: "compound", boxProps: boxPropsOf(returned) };
  } else if (returned.some(isPosition)) {
    answer = { kind: "edge", boxProps: null };
  }

  pageReadCache.set(fn, answer);
  return answer;
}

/*
 * The box/edge reads of a source a spec could compare across frames: each
 * found by `kind` - "run", "statement", "Promise.all", "compared" or "loop" -
 * with the line it starts on and what it reads.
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

  const evalFnOf = (call) => {
    if (
      !ts.isCallExpression(call) ||
      call.arguments.length === 0 ||
      !ts.isPropertyAccessExpression(call.expression) ||
      (call.expression.name.text !== "evaluate" &&
        call.expression.name.text !== "evaluateAll")
    ) {
      return null;
    }

    const argument = unwrap(call.arguments[0]);

    if (ts.isArrowFunction(argument) || ts.isFunctionExpression(argument)) {
      return argument;
    }

    if (ts.isIdentifier(argument)) {
      return functions.get(argument.text) || null;
    }

    return null;
  };

  const isDirectActionCall = (call) => {
    if (!ts.isCallExpression(call)) {
      return false;
    }

    if (ts.isPropertyAccessExpression(call.expression)) {
      const method = call.expression.name.text;

      if (method === "hover") {
        // hover({ trial: true }) waits for hit-test stability without moving the pointer.
        if (
          call.arguments.length === 1 &&
          ts.isObjectLiteralExpression(unwrap(call.arguments[0])) &&
          unwrap(call.arguments[0]).getText(sourceFile).includes("trial: true")
        ) {
          return false;
        }

        return true;
      }

      if (ACTION_METHODS.has(method)) {
        return true;
      }

      if (method === "evaluate" || method === "evaluateAll") {
        const fn = evalFnOf(call);
        return fn ? pageFnMutates(fn) : false;
      }
    }

    return false;
  };

  // Spec helpers that themselves navigate, resize, scroll or interact are actions, not pure readers.
  const actionHelpers = new Set();
  let actionsGrew = true;
  while (actionsGrew) {
    actionsGrew = false;

    for (const [name, fn] of functions) {
      if (actionHelpers.has(name) || !fn.body) {
        continue;
      }

      let doesAction = false;
      eachIn(fn.body, (current) => {
        if (doesAction) {
          return;
        }

        if (ts.isCallExpression(current)) {
          if (isDirectActionCall(current)) {
            doesAction = true;
            return;
          }

          if (
            ts.isIdentifier(current.expression) &&
            actionHelpers.has(current.expression.text)
          ) {
            doesAction = true;
          }
        }
      });

      if (doesAction) {
        actionHelpers.add(name);
        actionsGrew = true;
      }
    }
  }

  const returnsNonGeometry = (fnName) => {
    const fn = functions.get(fnName);

    if (!fn || !fn.type) {
      return false;
    }

    const typeText = fn.type.getText(sourceFile).replace(/\s+/g, "");
    return (
      typeText === "boolean" ||
      typeText === "Array<boolean>" ||
      typeText === "boolean[]" ||
      typeText === "string" ||
      typeText === "Array<string>" ||
      typeText === "string[]"
    );
  };

  const pageReadInfo = (call) => {
    const fn = evalFnOf(call);

    if (!fn || pageFnMutates(fn)) {
      return NONE_READ;
    }

    const info = classifyPageRead(fn);

    if (info.kind === "box" && call.expression.name.text === "evaluateAll") {
      return { kind: "compound", boxProps: null };
    }

    return info;
  };

  const helperInfo = new Map();
  const callInfo = (call) => {
    if (!ts.isCallExpression(call)) {
      return NONE_READ;
    }

    if (isBoundingBoxCall(call)) {
      return { kind: "box", boxProps: null };
    }

    const pageInfo = pageReadInfo(call);

    if (pageInfo.kind !== "none") {
      return pageInfo;
    }

    if (ts.isIdentifier(call.expression)) {
      return helperInfo.get(call.expression.text) || NONE_READ;
    }

    return NONE_READ;
  };

  // Accessing a known non-geometry property on a compound read is not a box read.
  const awaitReadInfo = (node) => {
    if (!ts.isAwaitExpression(node)) {
      return NONE_READ;
    }

    const info = callInfo(unwrap(node.expression));

    if (info.kind === "none") {
      return NONE_READ;
    }

    if (info.boxProps) {
      let current = node;

      while (
        current.parent &&
        (ts.isParenthesizedExpression(current.parent) ||
          ts.isNonNullExpression(current.parent) ||
          ts.isAsExpression(current.parent) ||
          ts.isTypeAssertionExpression(current.parent) ||
          ts.isSatisfiesExpression(current.parent))
      ) {
        current = current.parent;
      }

      if (
        ts.isPropertyAccessExpression(current.parent) &&
        current.parent.expression === current &&
        !info.boxProps.has(current.parent.name.text)
      ) {
        return NONE_READ;
      }
    }

    return info;
  };

  let grew = true;
  while (grew) {
    grew = false;

    for (const [name, fn] of functions) {
      if (helperInfo.has(name) || actionHelpers.has(name) || !fn.body) {
        continue;
      }

      const localVars = new Map();
      const exprInfo = (node) => {
        const value = unwrap(node);

        if (!value) {
          return NONE_READ;
        }

        const awaited = awaitReadInfo(value);

        if (awaited.kind !== "none") {
          return awaited;
        }

        const called = callInfo(value);

        if (called.kind !== "none") {
          return called;
        }

        if (ts.isIdentifier(value)) {
          return localVars.get(value.text) || NONE_READ;
        }

        if (ts.isPropertyAccessExpression(value)) {
          const base = exprInfo(value.expression);

          if (base.kind === "box" && POSITIONS.has(value.name.text)) {
            return { kind: "edge", boxProps: null };
          }

          if (
            base.kind === "compound" &&
            (!base.boxProps || base.boxProps.has(value.name.text))
          ) {
            return { kind: "box", boxProps: null };
          }
        }

        if (ts.isBinaryExpression(value)) {
          if (value.operatorToken.kind === ts.SyntaxKind.MinusToken) {
            const leftIsEdge = exprInfo(value.left).kind === "edge";
            const rightIsEdge = exprInfo(value.right).kind === "edge";
            return leftIsEdge !== rightIsEdge
              ? { kind: "edge", boxProps: null }
              : NONE_READ;
          }

          if (ARITHMETIC.has(value.operatorToken.kind)) {
            if (
              exprInfo(value.left).kind === "edge" ||
              exprInfo(value.right).kind === "edge"
            ) {
              return { kind: "edge", boxProps: null };
            }
          }
        }

        if (
          ts.isCallExpression(value) &&
          ts.isPropertyAccessExpression(value.expression) &&
          ts.isIdentifier(value.expression.expression) &&
          value.expression.expression.text === "Math"
        ) {
          if (
            value.arguments.some((argument) => {
              return exprInfo(argument).kind === "edge";
            })
          ) {
            return { kind: "edge", boxProps: null };
          }
        }

        if (ts.isObjectLiteralExpression(value)) {
          let hasBoxOrEdge = false;
          let hasNestedBox = false;
          let hasOther = false;
          const boxProps = new Set();
          let allNamed = true;

          for (const property of value.properties) {
            if (ts.isPropertyAssignment(property)) {
              const propInfo = exprInfo(property.initializer);

              if (propInfo.kind !== "none") {
                hasBoxOrEdge = true;

                if (propInfo.kind === "box" || propInfo.kind === "compound") {
                  hasNestedBox = true;
                }

                if (
                  ts.isIdentifier(property.name) ||
                  ts.isStringLiteral(property.name)
                ) {
                  boxProps.add(property.name.text);
                } else {
                  allNamed = false;
                }
              } else {
                hasOther = true;
              }
            } else if (ts.isShorthandPropertyAssignment(property)) {
              const propInfo = localVars.get(property.name.text) || NONE_READ;

              if (propInfo.kind !== "none") {
                hasBoxOrEdge = true;

                if (propInfo.kind === "box" || propInfo.kind === "compound") {
                  hasNestedBox = true;
                }

                boxProps.add(property.name.text);
              } else {
                hasOther = true;
              }
            } else {
              allNamed = false;
            }
          }

          if (hasBoxOrEdge) {
            return {
              kind: hasNestedBox || hasOther ? "compound" : "box",
              boxProps: allNamed ? boxProps : null,
            };
          }
        }

        return NONE_READ;
      };

      let found = NONE_READ;

      if (!ts.isBlock(fn.body)) {
        found = exprInfo(fn.body);
      } else {
        eachIn(fn.body, (node) => {
          if (
            ts.isVariableDeclaration(node) &&
            ts.isIdentifier(node.name) &&
            node.initializer
          ) {
            const info = exprInfo(node.initializer);

            if (info.kind !== "none") {
              localVars.set(node.name.text, info);
            }
          }
        });
        eachIn(fn.body, (node) => {
          if (ts.isReturnStatement(node) && node.expression) {
            const info = exprInfo(node.expression);

            if (info.kind === "box") {
              found = info;
            } else if (info.kind === "compound" && found.kind !== "box") {
              found = info;
            } else if (info.kind === "edge" && found.kind === "none") {
              found = info;
            }
          }
        });
      }

      if (found.kind !== "none") {
        helperInfo.set(name, found);
        grew = true;
      }
    }
  }

  const isPassiveAwait = (awaitNode) => {
    const inner = unwrap(awaitNode.expression);

    if (!ts.isCallExpression(inner)) {
      return false;
    }

    if (ts.isPropertyAccessExpression(inner.expression)) {
      const method = inner.expression.name.text;

      if (PASSIVE_LOCATOR_METHODS.has(method)) {
        return true;
      }

      if (method === "evaluate" || method === "evaluateAll") {
        const fn = evalFnOf(inner);
        return Boolean(fn) && !pageFnMutates(fn);
      }
    }

    return false;
  };

  const readsIn = (node) => {
    const reads = [];

    if (isFunctionLike(node)) {
      return reads;
    }

    eachIn(node, (current) => {
      const info = awaitReadInfo(current);

      if (info.kind !== "none") {
        reads.push({
          node: current,
          call: unwrap(current.expression),
          kind: info.kind,
        });
      }
    });
    return reads;
  };

  const hasActionAwait = (node) => {
    if (isFunctionLike(node)) {
      return false;
    }

    let action = false;
    eachIn(node, (current) => {
      if (action) {
        return;
      }

      if (
        ts.isAwaitExpression(current) &&
        awaitReadInfo(current).kind === "none" &&
        !isPassiveAwait(current)
      ) {
        // Non-box property access on a compound reader is also passive.
        if (callInfo(unwrap(current.expression)).kind !== "none") {
          return;
        }

        action = true;
      }
    });
    return action;
  };

  const named = (call) => {
    if (isBoundingBoxCall(call)) {
      return `${call.expression.expression.getText(sourceFile).replace(/\s+/g, " ")}.boundingBox()`;
    }

    if (evalFnOf(call)) {
      return `${call.expression.expression.getText(sourceFile).replace(/\s+/g, " ")}.${call.expression.name.text}(...)`;
    }

    return call.getText(sourceFile).replace(/\s+/g, " ");
  };

  // Whether an expression carries geometry from `geoVars` (not a boolean/count/string).
  const carriesGeometry = (expr, geoVars) => {
    const value = unwrap(expr);

    if (!value) {
      return false;
    }

    if (readsIn(value).length > 0) {
      return true;
    }

    if (ts.isIdentifier(value)) {
      return geoVars.has(value.text);
    }

    if (ts.isPropertyAccessExpression(value)) {
      if (value.name.text === "size" || value.name.text === "length") {
        return false;
      }

      return carriesGeometry(value.expression, geoVars);
    }

    if (ts.isElementAccessExpression(value)) {
      return carriesGeometry(value.expression, geoVars);
    }

    if (ts.isBinaryExpression(value)) {
      if (
        ARITHMETIC.has(value.operatorToken.kind) ||
        value.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken ||
        value.operatorToken.kind === ts.SyntaxKind.BarBarToken
      ) {
        return (
          carriesGeometry(value.left, geoVars) ||
          carriesGeometry(value.right, geoVars)
        );
      }

      return false;
    }

    if (ts.isPrefixUnaryExpression(value)) {
      if (value.operator === ts.SyntaxKind.ExclamationToken) {
        return false;
      }

      return carriesGeometry(value.operand, geoVars);
    }

    if (ts.isConditionalExpression(value)) {
      return (
        carriesGeometry(value.whenTrue, geoVars) ||
        carriesGeometry(value.whenFalse, geoVars)
      );
    }

    if (ts.isObjectLiteralExpression(value)) {
      return value.properties.some((property) => {
        if (ts.isPropertyAssignment(property)) {
          return carriesGeometry(property.initializer, geoVars);
        }

        if (ts.isShorthandPropertyAssignment(property)) {
          return geoVars.has(property.name.text);
        }

        return (
          ts.isSpreadAssignment(property) &&
          carriesGeometry(property.expression, geoVars)
        );
      });
    }

    if (ts.isArrayLiteralExpression(value)) {
      return value.elements.some((element) => {
        return carriesGeometry(
          ts.isSpreadElement(element) ? element.expression : element,
          geoVars,
        );
      });
    }

    if (ts.isCallExpression(value)) {
      if (
        ts.isIdentifier(value.expression) &&
        returnsNonGeometry(value.expression.text)
      ) {
        return false;
      }

      return value.arguments.some((argument) => {
        return carriesGeometry(
          ts.isSpreadElement(argument) ? argument.expression : argument,
          geoVars,
        );
      });
    }

    return false;
  };

  const found = [];
  const reportedKeys = new Set();
  const report = (kind, line, names) => {
    const key = `${kind}:${line}:${names.join(",")}`;

    if (reportedKeys.has(key)) {
      return;
    }

    reportedKeys.add(key);
    found.push({ kind, line, names });
  };

  const visit = (node) => {
    if (
      ts.isBlock(node) ||
      ts.isSourceFile(node) ||
      ts.isCaseClause(node) ||
      ts.isDefaultClause(node)
    ) {
      let segment = [];
      let varToReads = new Map();
      const declaredInBlock = new Set();
      let pureRun = [];

      const flushPureRun = () => {
        if (pureRun.length >= 2) {
          report(
            "run",
            pureRun[0].line,
            pureRun.map((read) => {
              return read.name;
            }),
          );
        }

        pureRun = [];
      };

      const resetSegment = () => {
        flushPureRun();
        segment = [];
        varToReads = new Map();
      };

      const checkCrossReadUses = (statement, stmtReads) => {
        const ids = referencedIdentifiers(statement);
        const touchedReadIds = new Set();

        for (const id of ids) {
          const readIds = varToReads.get(id);

          if (readIds) {
            for (const readId of readIds) {
              touchedReadIds.add(readId);
            }
          }
        }

        if (stmtReads.length === 1 && touchedReadIds.size > 0) {
          const earlier = [...touchedReadIds]
            .sort((a, b) => {
              return a - b;
            })
            .map((index) => {
              return segment[index];
            });
          report("compared", earlier[0].line, [
            ...earlier.map((read) => {
              return read.name;
            }),
            named(stmtReads[0].call),
          ]);
        } else if (touchedReadIds.size >= 2) {
          const involved = [...touchedReadIds]
            .sort((a, b) => {
              return a - b;
            })
            .map((index) => {
              return segment[index];
            });
          report(
            "compared",
            involved[0].line,
            involved.map((read) => {
              return read.name;
            }),
          );
        }
      };

      for (const statement of node.statements) {
        if (ts.isFunctionDeclaration(statement)) {
          flushPureRun();
          continue;
        }

        if (ts.isVariableStatement(statement)) {
          for (const declaration of statement.declarationList.declarations) {
            for (const name of bindingNames(declaration.name)) {
              declaredInBlock.add(name);
            }
          }
        }

        if (
          ts.isForStatement(statement) ||
          ts.isForOfStatement(statement) ||
          ts.isForInStatement(statement) ||
          ts.isWhileStatement(statement) ||
          ts.isDoStatement(statement)
        ) {
          flushPureRun();
          const loopReads = readsIn(statement.statement);
          const loopHasAction = hasActionAwait(statement.statement);

          if (loopReads.length === 0 && !loopHasAction) {
            if (
              ts.isForOfStatement(statement) &&
              ts.isArrayLiteralExpression(unwrap(statement.expression))
            ) {
              // Iterating `[a, b]` checks each item on its own unless the body references both.
              checkCrossReadUses(statement.statement, []);
            } else {
              checkCrossReadUses(statement, []);
            }
          } else if (loopReads.length > 0 && !loopHasAction) {
            const loopIds = referencedIdentifiers(statement.statement);
            const usedPre = new Set();

            for (const id of loopIds) {
              const readIds = varToReads.get(id);

              if (readIds) {
                for (const readId of readIds) {
                  usedPre.add(readId);
                }
              }
            }

            if (usedPre.size > 0) {
              const earlier = [...usedPre]
                .sort((a, b) => {
                  return a - b;
                })
                .map((index) => {
                  return segment[index];
                });
              report("loop", earlier[0].line, [
                ...earlier.map((read) => {
                  return read.name;
                }),
                ...loopReads.map((read) => {
                  return named(read.call);
                }),
              ]);
            }

            const loopLocalGeoVars = new Set();
            let geoGrew = true;
            while (geoGrew) {
              geoGrew = false;
              eachIn(statement.statement, (current) => {
                if (
                  ts.isVariableDeclaration(current) &&
                  current.initializer &&
                  carriesGeometry(current.initializer, loopLocalGeoVars)
                ) {
                  for (const name of bindingNames(current.name)) {
                    if (!loopLocalGeoVars.has(name)) {
                      loopLocalGeoVars.add(name);
                      geoGrew = true;
                    }
                  }
                }
              });
            }

            const escapedTargets = new Set();
            eachIn(statement.statement, (current) => {
              if (
                ts.isBinaryExpression(current) &&
                current.operatorToken.kind === ts.SyntaxKind.EqualsToken
              ) {
                const lhs = unwrap(current.left);
                const lhsRoot = ts.isIdentifier(lhs)
                  ? lhs.text
                  : ts.isElementAccessExpression(lhs) &&
                      ts.isIdentifier(lhs.expression)
                    ? lhs.expression.text
                    : null;

                if (
                  lhsRoot &&
                  declaredInBlock.has(lhsRoot) &&
                  carriesGeometry(current.right, loopLocalGeoVars)
                ) {
                  escapedTargets.add(lhsRoot);
                }
              }

              if (
                ts.isCallExpression(current) &&
                ts.isPropertyAccessExpression(current.expression) &&
                (current.expression.name.text === "push" ||
                  current.expression.name.text === "set") &&
                ts.isIdentifier(current.expression.expression)
              ) {
                const target = current.expression.expression.text;

                if (declaredInBlock.has(target)) {
                  for (const arg of current.arguments) {
                    if (carriesGeometry(arg, loopLocalGeoVars)) {
                      escapedTargets.add(target);
                    }
                  }
                }
              }
            });

            if (escapedTargets.size > 0) {
              report("loop", lineOf(statement), [
                ...escapedTargets,
                ...loopReads.map((read) => {
                  return named(read.call);
                }),
              ]);
            }
          }

          if (loopHasAction) {
            resetSegment();
          }

          continue;
        }

        if (ts.isIfStatement(statement)) {
          flushPureRun();
          const checkBranch = (branch) => {
            if (!branch) {
              return;
            }

            const statements = ts.isBlock(branch)
              ? branch.statements
              : [branch];
            const branchVarToReads = new Map(varToReads);
            const branchSegment = [...segment];

            for (const branchStmt of statements) {
              if (hasActionAwait(branchStmt)) {
                break;
              }

              const branchReads = readsIn(branchStmt);
              const branchIds = referencedIdentifiers(branchStmt);
              const touched = new Set();

              for (const id of branchIds) {
                const readIds = branchVarToReads.get(id);

                if (readIds) {
                  for (const readId of readIds) {
                    touched.add(readId);
                  }
                }
              }

              if (branchReads.length === 1 && touched.size > 0) {
                const earlier = [...touched]
                  .sort((a, b) => {
                    return a - b;
                  })
                  .map((index) => {
                    return branchSegment[index];
                  });
                report("compared", earlier[0].line, [
                  ...earlier.map((read) => {
                    return read.name;
                  }),
                  named(branchReads[0].call),
                ]);
              } else if (touched.size >= 2) {
                const involved = [...touched]
                  .sort((a, b) => {
                    return a - b;
                  })
                  .map((index) => {
                    return branchSegment[index];
                  });
                report(
                  "compared",
                  involved[0].line,
                  involved.map((read) => {
                    return read.name;
                  }),
                );
              }

              if (branchReads.length === 1) {
                const readId = branchSegment.length;
                const readName =
                  ts.isVariableStatement(branchStmt) &&
                  branchStmt.declarationList.declarations.length === 1
                    ? branchStmt.declarationList.declarations[0].name.getText(
                        sourceFile,
                      )
                    : named(branchReads[0].call);
                branchSegment.push({
                  line: lineOf(branchStmt),
                  kind: branchReads[0].kind,
                  name: readName,
                });

                if (ts.isVariableStatement(branchStmt)) {
                  for (const declaration of branchStmt.declarationList
                    .declarations) {
                    if (
                      declaration.initializer &&
                      readsIn(declaration.initializer).length > 0
                    ) {
                      for (const name of bindingNames(declaration.name)) {
                        branchVarToReads.set(name, new Set([readId]));
                      }
                    }
                  }
                }
              }
            }
          };

          checkBranch(statement.thenStatement);
          checkBranch(statement.elseStatement);

          if (hasActionAwait(statement)) {
            resetSegment();
          }

          continue;
        }

        const stmtReads = readsIn(statement);
        const stmtAction = hasActionAwait(statement);

        if (
          stmtReads.length >= 2 &&
          (ts.isExpressionStatement(statement) ||
            ts.isVariableStatement(statement) ||
            ts.isReturnStatement(statement))
        ) {
          flushPureRun();
          report(
            "statement",
            lineOf(statement),
            stmtReads.map((read) => {
              return named(read.call);
            }),
          );

          if (stmtAction) {
            resetSegment();
          }

          continue;
        }

        if (stmtAction) {
          resetSegment();
          continue;
        }

        const isDiscarded =
          ts.isExpressionStatement(statement) &&
          ts.isAwaitExpression(unwrap(statement.expression));

        // Pure box declarations/assignments (including `let a; a = await ...`) and a read in a following statement.
        let pureDeclName = null;

        if (stmtReads.length === 1 && stmtReads[0].kind === "box") {
          if (
            ts.isVariableStatement(statement) &&
            statement.declarationList.declarations.length === 1
          ) {
            const declaration = statement.declarationList.declarations[0];

            if (
              declaration.initializer &&
              awaitReadInfo(unwrap(declaration.initializer)).kind === "box"
            ) {
              pureDeclName = declaration.name.getText(sourceFile);
            }
          } else if (
            ts.isExpressionStatement(statement) &&
            ts.isBinaryExpression(statement.expression) &&
            statement.expression.operatorToken.kind ===
              ts.SyntaxKind.EqualsToken &&
            ts.isIdentifier(statement.expression.left) &&
            awaitReadInfo(unwrap(statement.expression.right)).kind === "box"
          ) {
            pureDeclName = statement.expression.left.text;
          }
        }

        if (pureDeclName) {
          pureRun.push({ line: lineOf(statement), name: pureDeclName });
        } else if (
          pureRun.length >= 1 &&
          stmtReads.length === 1 &&
          stmtReads[0].kind === "box" &&
          !isDiscarded
        ) {
          pureRun.push({
            line: lineOf(statement),
            name: named(stmtReads[0].call),
          });
          flushPureRun();
        } else if (stmtReads.length > 0) {
          flushPureRun();
        } else {
          let hasAnyAwait = false;
          eachIn(statement, (current) => {
            if (ts.isAwaitExpression(current)) {
              hasAnyAwait = true;
            }
          });

          if (hasAnyAwait || pureRun.length >= 2) {
            flushPureRun();
          }
        }

        if (stmtReads.length === 1 && !isDiscarded) {
          checkCrossReadUses(statement, stmtReads);
          const readId = segment.length;
          let readName = named(stmtReads[0].call);

          if (
            ts.isVariableStatement(statement) &&
            statement.declarationList.declarations.length === 1
          ) {
            readName =
              statement.declarationList.declarations[0].name.getText(
                sourceFile,
              );
          } else if (
            ts.isExpressionStatement(statement) &&
            ts.isBinaryExpression(statement.expression) &&
            statement.expression.operatorToken.kind ===
              ts.SyntaxKind.EqualsToken &&
            ts.isIdentifier(statement.expression.left)
          ) {
            readName = statement.expression.left.text;
          }

          segment.push({
            line: lineOf(statement),
            kind: stmtReads[0].kind,
            name: readName,
          });

          if (ts.isVariableStatement(statement)) {
            for (const declaration of statement.declarationList.declarations) {
              if (
                declaration.initializer &&
                readsIn(declaration.initializer).length > 0
              ) {
                for (const name of bindingNames(declaration.name)) {
                  varToReads.set(name, new Set([readId]));
                }
              }
            }
          } else if (
            ts.isExpressionStatement(statement) &&
            ts.isBinaryExpression(statement.expression) &&
            statement.expression.operatorToken.kind ===
              ts.SyntaxKind.EqualsToken &&
            ts.isIdentifier(statement.expression.left)
          ) {
            varToReads.set(statement.expression.left.text, new Set([readId]));
          }
        } else if (stmtReads.length === 0) {
          checkCrossReadUses(statement, stmtReads);

          if (ts.isVariableStatement(statement)) {
            for (const declaration of statement.declarationList.declarations) {
              if (declaration.initializer) {
                const rhsIds = referencedIdentifiers(declaration.initializer);
                const derived = new Set();

                for (const id of rhsIds) {
                  const readIds = varToReads.get(id);

                  if (readIds) {
                    for (const readId of readIds) {
                      derived.add(readId);
                    }
                  }
                }

                if (derived.size > 0) {
                  for (const name of bindingNames(declaration.name)) {
                    varToReads.set(name, derived);
                  }
                }
              }
            }
          }
        }
      }

      flushPureRun();
    }

    if (
      ts.isCallExpression(node) &&
      unwrap(node.expression).getText(sourceFile) === "Promise.all" &&
      node.arguments.length === 1 &&
      ts.isArrayLiteralExpression(node.arguments[0])
    ) {
      const boxes = node.arguments[0].elements.map(unwrap).filter((element) => {
        return callInfo(element).kind !== "none";
      });

      if (boxes.length >= 2) {
        report("Promise.all", lineOf(node), boxes.map(named));
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  // Deduplicate identical findings on the same starting line when both `run` and `compared` trigger.
  const deduped = [];
  const byLine = new Map();

  for (const item of found.sort((a, b) => {
    return a.line - b.line;
  })) {
    const existing = byLine.get(item.line);

    if (
      existing &&
      existing.some((other) => {
        return other.names.join(",") === item.names.join(",");
      })
    ) {
      continue;
    }

    if (!existing) {
      byLine.set(item.line, []);
    }

    byLine.get(item.line).push(item);
    deduped.push(item);
  }

  return deduped;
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

    // topOf read alone and not compared with another edge, and isInside returns a boolean.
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

  test("does not take an uncompared edge, a boolean, a string, a relative gap or a style for a race", () => {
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
        "async function gapLayoutOf(locator: Locator): Promise<{ gap: number; height: number; name: string }> {",
        "  return locator.evaluate((element: Element) => {",
        "    const a = element.firstElementChild!.getBoundingClientRect();",
        "    const b = element.lastElementChild!.getBoundingClientRect();",
        "    return { gap: b.left - a.right, height: a.height, name: element.id };",
        "  });",
        "}",
        "test('x', async ({ page }) => {",
        "  const quiet: DrawnStyle = await drawnStyleOf(choose);",
        "  const fix: DrawnStyle = await drawnStyleOf(fixButton);",
        "  expect(quiet.height).toBe(fix.height);",
        "  const gapA = await gapLayoutOf(firstCard);",
        "  const gapB = await gapLayoutOf(secondCard);",
        "  expect(gapA.gap).toBe(gapB.gap);",
        "  // Single edge compared only with a constant.",
        "  const top: number = await title.evaluate((element: Element) => {",
        "    return element.getBoundingClientRect().top;",
        "  });",
        "  expect(top).toBeGreaterThanOrEqual(0);",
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
        "  expect(furthest).toBeLessThanOrEqual(1280);",
        "  await scroller.evaluate((element: Element): void => {",
        "    element.scrollLeft = element.getBoundingClientRect().width;",
        "  });",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([]);
  });

  test("catches edges returned as numbers or arrays when compared across reads, and leaves constant checks or actions alone (#13636)", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "async function textLeftEdge(locator: Locator): Promise<number> {",
        "  return locator.evaluate((element: Element): number => {",
        "    const range = document.createRange();",
        "    range.selectNodeContents(element);",
        "    return range.getBoundingClientRect().left;",
        "  });",
        "}",
        "async function wordLefts(locator: Locator, words: Array<string>): Promise<Array<number>> {",
        "  return locator.evaluate((element: Element, wanted: Array<string>) => {",
        "    return wanted.map(() => element.getBoundingClientRect().left);",
        "  }, words);",
        "}",
        "async function topOf(locator: Locator): Promise<number> {",
        "  return (await locator.boundingBox())!.y;",
        "}",
        "async function boxOf(locator: Locator): Promise<Box> {",
        "  return (await locator.boundingBox())!;",
        "}",
        "function centreX(box: Box): number { return box.x + box.width / 2; }",
        "test('edges', async ({ page }) => {",
        "  // Two edge helpers compared.",
        "  const labelLeft = await textLeftEdge(a);",
        "  const whereLeft = await textLeftEdge(b);",
        "  expect(Math.abs(labelLeft - whereLeft)).toBeLessThanOrEqual(1);",
        "  await page.click('#next');",
        "  // A box and an edge array compared.",
        "  const provider = await boxOf(bdi);",
        "  const [count, word] = await wordLefts(row, ['2', 'items']);",
        "  expect(provider.x).toBeGreaterThan(count);",
        "  await page.click('#next');",
        "  // Two inline evaluates returning edges compared.",
        "  const legendBottom = await legend.evaluate((el) => {",
        "    return Math.max(...Array.from(el.children).map((c) => c.getBoundingClientRect().bottom));",
        "  });",
        "  const controlsTop = await controls.evaluate((el) => el.getBoundingClientRect().top);",
        "  expect(legendBottom).toBeLessThanOrEqual(controlsTop);",
        "  await page.click('#next');",
        "  // Derived edge from box read compared with another read.",
        "  const rootCentre = centreX(await boxOf(root));",
        "  expect(Math.abs(centreX(await boxOf(child)) - rootCentre)).toBeLessThanOrEqual(2);",
        "  await page.click('#next');",
        "  // Two edge reads in one statement.",
        "  expect(await topOf(first)).toBeLessThan(await topOf(second));",
        "  await page.click('#next');",
        "  // Box edge arithmetic compared across separate reads.",
        "  const aTop = (await a.boundingBox())!.y;",
        "  const bTop = (await b.boundingBox())!.y;",
        "  expect(aTop).toBeLessThan(bTop);",
        "  await page.click('#next');",
        "  // Allowed: two independent wordLefts compared only within themselves.",
        "  const [w1, w2] = await wordLefts(title, ['a', 'b']);",
        "  expect(w1).toBeLessThan(w2);",
        "  const [w3, w4] = await wordLefts(subtitle, ['c', 'd']);",
        "  expect(w3).toBeLessThan(w4);",
        "  await page.click('#next');",
        "  // Allowed: edge before and after an action.",
        "  const beforeTop = await topOf(item);",
        "  await page.click('#move');",
        "  const afterTop = await topOf(item);",
        "  expect(afterTop).toBeGreaterThan(beforeTop);",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([
      { kind: "compared", line: 22, names: ["labelLeft", "whereLeft"] },
      { kind: "compared", line: 27, names: ["provider", "[count, word]"] },
      { kind: "compared", line: 32, names: ["legendBottom", "controlsTop"] },
      { kind: "compared", line: 39, names: ["rootCentre", "boxOf(child)"] },
      { kind: "statement", line: 43, names: ["topOf(first)", "topOf(second)"] },
      { kind: "compared", line: 46, names: ["aTop", "bTop"] },
    ]);
  });

  test("catches reads that return a box among other things when compared, and leaves non-box properties and independent reads alone (#13636)", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "async function boxOf(locator: Locator): Promise<Box> {",
        "  return (await locator.boundingBox())!;",
        "}",
        "async function placeOf(page: Page) {",
        "  return page.locator('#tip').evaluate((el) => {",
        "    const rect = el.getBoundingClientRect();",
        "    return {",
        "      parent: 'body',",
        "      box: { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom },",
        "      background: getComputedStyle(el).backgroundColor,",
        "    };",
        "  });",
        "}",
        "async function rowLayouts(locator: Locator) {",
        "  return locator.evaluate((root) => {",
        "    const rows = [];",
        "    for (const row of Array.from(root.children)) {",
        "      const rect = row.getBoundingClientRect();",
        "      rows.push({ name: row.id, box: { left: rect.left, top: rect.top } });",
        "    }",
        "    return rows;",
        "  });",
        "}",
        "async function nameLayout(locator: Locator) {",
        "  return locator.evaluate((el) => {",
        "    const rect = el.getBoundingClientRect();",
        "    return {",
        "      text: el.textContent || '',",
        "      isCutShort: el.scrollWidth > el.clientWidth,",
        "      left: rect.left,",
        "      right: rect.right,",
        "    };",
        "  });",
        "}",
        "test('compound', async ({ page }) => {",
        "  // Compound + box in one statement.",
        "  expectBeside(await placeOf(page), await boxOf(tile));",
        "  await page.click('#next');",
        "  // Compound declared, sync expects, then box compared with it.",
        "  const dark = await placeOf(page);",
        "  expect(dark.parent).toBe('body');",
        "  expectBeside(dark, await boxOf(tile));",
        "  await page.click('#next');",
        "  // Two compound array reads compared.",
        "  const firstRows = await rowLayouts(sectionA);",
        "  const secondRows = await rowLayouts(sectionB);",
        "  expect(firstRows[0].box.left).toBe(secondRows[0].box.left);",
        "  await page.click('#next');",
        "  // Flat mixed object (text + positions) compared with a box.",
        "  const cut = await nameLayout(nameLine);",
        "  expect(cut.isCutShort).toBe(true);",
        "  const cell = await boxOf(container);",
        "  expect(cut.right).toBeLessThanOrEqual(cell.x + cell.width);",
        "  await page.click('#next');",
        "  // Allowed: two independent flat mixed objects never compared.",
        "  const layout = await nameLayout(firstLink);",
        "  expect(layout.isCutShort).toBe(false);",
        "  const cluster = await nameLayout(secondLink);",
        "  expect(cluster.isCutShort).toBe(false);",
        "  await page.click('#next');",
        "  // Allowed: independent compound reads never compared with each other.",
        "  const dotA = await placeOf(page);",
        "  const dotB = await placeOf(page);",
        "  for (const item of [dotA, dotB]) {",
        "    expect(item.parent).toBe('body');",
        "  }",
        "  await page.click('#next');",
        "  // Allowed: accessing only a non-geometry property on a compound read.",
        "  expect((await placeOf(page)).background).toBe('rgb(0, 0, 0)');",
        "  const onlyTile = await boxOf(tile);",
        "  expect(onlyTile.width).toBeGreaterThan(10);",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([
      { kind: "statement", line: 37, names: ["placeOf(page)", "boxOf(tile)"] },
      { kind: "compared", line: 40, names: ["dark", "boxOf(tile)"] },
      { kind: "compared", line: 45, names: ["firstRows", "secondRows"] },
      { kind: "compared", line: 50, names: ["cut", "cell"] },
    ]);
  });

  test("catches boxes read in loops when compared with a pre-loop read or escaping across iterations, and leaves independent or action loops alone (#13636)", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "async function boxOf(locator: Locator): Promise<Box> {",
        "  return (await locator.boundingBox())!;",
        "}",
        "test('loops', async ({ page }) => {",
        "  // Pre-loop box compared with each iteration's box (even across .count()).",
        "  const tableBox = await boxOf(table);",
        "  const count = await rows.count();",
        "  for (let i = 0; i < count; i++) {",
        "    const btn = await boxOf(rows.nth(i));",
        "    expect(btn.x + btn.width).toBeLessThanOrEqual(tableBox.x + tableBox.width);",
        "  }",
        "  await page.click('#next');",
        "  // Boxes collected into an outer array across iterations.",
        "  const cells = [];",
        "  for (let i = 0; i < 4; i++) {",
        "    cells.push(await boxOf(grid.nth(i)));",
        "  }",
        "  expect(cells[1].x).toBeGreaterThan(cells[0].x);",
        "  await page.click('#next');",
        "  // First box carried across iterations (even with passive getComputedStyle).",
        "  let first = null;",
        "  for (const item of await items.all()) {",
        "    const rect = await boxOf(item);",
        "    if (first) { expect(rect.x).toBe(first.x); }",
        "    expect(await item.evaluate((el) => getComputedStyle(el).color)).not.toBe('red');",
        "    first = first || rect;",
        "  }",
        "  await page.click('#next');",
        "  // Allowed: each iteration checks only a constant.",
        "  for (const row of await rows.all()) {",
        "    expect((await boxOf(row)).height).toBeGreaterThanOrEqual(32);",
        "  }",
        "  // Allowed: loop performs an action per iteration.",
        "  const byWidth = [];",
        "  for (const width of [390, 1280]) {",
        "    await page.setViewportSize({ width, height: 800 });",
        "    byWidth.push(await boxOf(panel));",
        "  }",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([
      { kind: "loop", line: 6, names: ["tableBox", "boxOf(rows.nth(i))"] },
      { kind: "loop", line: 15, names: ["cells", "boxOf(grid.nth(i))"] },
      { kind: "loop", line: 22, names: ["first", "boxOf(item)"] },
    ]);
  });

  test("catches a box declared then another read in the next statement, across sync expects, inside an if branch, or split let+assignment (#13636)", () => {
    const reads = boxReadsOf(
      "Sample.spec.ts",
      [
        "async function boxOf(locator: Locator): Promise<Box> {",
        "  return (await locator.boundingBox())!;",
        "}",
        "test('next-statement', async ({ page }) => {",
        "  // Declared then read in the next statement.",
        "  const sidebarBox = await boxOf(sidebar);",
        "  expect(sidebarBox.x + sidebarBox.width).toBeLessThanOrEqual((await boxOf(listCard)).x);",
        "  await page.click('#next');",
        "  // Declared, sync expect, then read in the following statement.",
        "  const panelBox = await boxOf(panel);",
        "  expect(panelBox.width).toBeGreaterThan(200);",
        "  expect((await boxOf(content)).width).toBeGreaterThan(200);",
        "  await page.click('#next');",
        "  // Declared, then compared with a read inside an if branch.",
        "  const crumbNumber = await boxOf(num);",
        "  if (width === 1280) {",
        "    const crumbName = await boxOf(title);",
        "    expect(crumbName.x + crumbName.width).toBeLessThanOrEqual(crumbNumber.x);",
        "  }",
        "  await page.click('#next');",
        "  // Split declaration then assignment.",
        "  let a;",
        "  a = await first.boundingBox();",
        "  let b;",
        "  b = await second.boundingBox();",
        "  expect(a.y).toBeLessThan(b.y);",
        "  await page.click('#next');",
        "  // Allowed: declared before an action, second read after the action.",
        "  const before = await boxOf(panel);",
        "  await page.click('#expand');",
        "  expect((await boxOf(panel)).width).toBeGreaterThan(before.width);",
        "});",
      ].join("\n"),
    );

    expect(reads).toEqual([
      { kind: "run", line: 6, names: ["sidebarBox", "boxOf(listCard)"] },
      { kind: "run", line: 10, names: ["panelBox", "boxOf(content)"] },
      { kind: "compared", line: 15, names: ["crumbNumber", "crumbName"] },
      { kind: "run", line: 23, names: ["a", "b"] },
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

  test("no spec compares boxes or edges read across frames", () => {
    const found = [];

    for (const file of specs) {
      const source = fs.readFileSync(file, "utf8");

      for (const read of boxReadsOf(file, source)) {
        found.push(
          `${path.relative(E2E_DIR, file).split(path.sep).join("/")}:${read.line} ${read.names.join(", ")}: read them in one frame (SuiteHelpers/Frames.ts)`,
        );
      }
    }

    expect(found).toEqual([]);
  });
});
