"use strict";

/**
 * kubectl's -o jsonpath=<template>, for the templates
 * HelmChart/Public/diagnose.sh uses, so its fake kubectl
 * (Tests/Ops/Utils/FakeKubectl.js) answers from Kubernetes objects as kubectl
 * does, and a template that names a field wrongly finds nothing here too.
 *
 * What kubectl does, and this with it (checked against kubectl 1.31):
 *
 *   - text outside braces is printed as it is, and {"\n"} prints a string;
 *   - {.a.b} prints a field, {.a[*].b} every element's, separated by a
 *     space, {.a[0]} one element and {.a[?(@.type=="Ready")].b} the
 *     elements whose field equals a string;
 *   - a field's name may hold a / and, after a backslash, a dot, as an
 *     annotation's does: {.metadata.annotations.deployment\.kubernetes\.io/revision};
 *   - {range <path>}...{end} prints its body for each element, relative to
 *     it, and nests;
 *   - a missing field prints nothing (kubectl's allow-missing-template-keys,
 *     on by default), while a field that is null prints "null": an event's
 *     unset lastTimestamp, say;
 *   - a number prints as JSON writes it, a boolean as true or false.
 */

const unquote = (literal) => {
  return literal.replace(
    /\\(x[0-9a-fA-F]{2}|u[0-9a-fA-F]{4}|.)/g,
    (_whole, escape) => {
      if (escape[0] === "x" || escape[0] === "u") {
        return String.fromCharCode(parseInt(escape.slice(1), 16));
      }

      return (
        { n: "\n", t: "\t", r: "\r", "\\": "\\", '"': '"' }[escape] || escape
      );
    },
  );
};

// The template's text and {actions}, in order.
const tokensOf = (template) => {
  const tokens = [];
  let at = 0;

  while (at < template.length) {
    const open = template.indexOf("{", at);

    if (open === -1) {
      tokens.push({ text: template.slice(at) });
      break;
    }

    if (open > at) {
      tokens.push({ text: template.slice(at, open) });
    }

    // A } inside a quoted string does not close the action.
    let close = open + 1;
    let quoted = false;

    while (close < template.length) {
      const character = template[close];

      if (quoted && character === "\\") {
        close += 2;
        continue;
      }

      if (character === '"') {
        quoted = !quoted;
      } else if (character === "}" && !quoted) {
        break;
      }

      close++;
    }

    if (close >= template.length) {
      throw new Error(`unclosed action in jsonpath template: ${template}`);
    }

    tokens.push({ action: template.slice(open + 1, close).trim() });
    at = close + 1;
  }

  return tokens;
};

// A path such as .status.conditions[?(@.type=="Ready")].status, as steps.
const stepsOf = (path) => {
  const steps = [];
  let at = 0;

  if (path === "." || path === "@" || path === "$") {
    return steps;
  }

  while (at < path.length) {
    if (path[at] === ".") {
      const name = /^(?:\\.|[A-Za-z0-9_$/-])+/.exec(path.slice(at + 1));

      if (!name) {
        throw new Error(`unsupported jsonpath at "${path.slice(at)}"`);
      }

      // kubectl drops the backslashes: \. is a dot of the name.
      steps.push({ field: name[0].replace(/\\/g, "") });
      at += 1 + name[0].length;
      continue;
    }

    if (path[at] === "[") {
      const close = path.indexOf("]", at);
      const inside = path.slice(at + 1, close);

      if (inside === "*") {
        steps.push({ all: true });
      } else if (/^[0-9]+$/.test(inside)) {
        steps.push({ index: Number(inside) });
      } else {
        const filter = /^\?\(@((?:\.[A-Za-z0-9_-]+)+)\s*==\s*"([^"]*)"\)$/.exec(
          inside,
        );

        if (!filter) {
          throw new Error(`unsupported jsonpath filter [${inside}]`);
        }

        steps.push({ where: stepsOf(filter[1]), equals: filter[2] });
      }

      at = close + 1;
      continue;
    }

    throw new Error(`unsupported jsonpath at "${path.slice(at)}"`);
  }

  return steps;
};

const isObject = (value) => {
  return value !== null && typeof value === "object" && !Array.isArray(value);
};

// The values a path finds from one value: none when a field is missing.
const evaluate = (steps, value) => {
  let current = [value];

  for (const step of steps) {
    const next = [];

    for (const item of current) {
      if (step.field !== undefined) {
        if (isObject(item) && Object.hasOwn(item, step.field)) {
          next.push(item[step.field]);
        }
      } else if (step.all) {
        if (Array.isArray(item)) {
          next.push(...item);
        } else if (isObject(item)) {
          next.push(...Object.values(item));
        }
      } else if (step.index !== undefined) {
        if (Array.isArray(item) && step.index < item.length) {
          next.push(item[step.index]);
        }
      } else if (Array.isArray(item)) {
        for (const element of item) {
          const found = evaluate(step.where, element);

          if (found.length > 0 && String(found[0]) === step.equals) {
            next.push(element);
          }
        }
      }
    }

    current = next;
  }

  return current;
};

const textOf = (value) => {
  if (value === null) {
    return "null";
  }

  if (typeof value === "object") {
    return JSON.stringify(value);
  }

  return String(value);
};

// The tokens as a tree: a range holds the tokens up to its {end}.
const treeOf = (tokens) => {
  const root = { body: [] };
  const open = [root];

  for (const token of tokens) {
    const here = open[open.length - 1];

    if (token.text !== undefined) {
      here.body.push(token);
    } else if (token.action.startsWith("range ")) {
      const range = {
        range: stepsOf(token.action.slice("range ".length).trim()),
        body: [],
      };

      here.body.push(range);
      open.push(range);
    } else if (token.action === "end") {
      if (open.length === 1) {
        throw new Error("not in range, nothing to end");
      }

      open.pop();
    } else if (token.action.startsWith('"')) {
      here.body.push({ text: unquote(token.action.slice(1, -1)) });
    } else {
      here.body.push({ path: stepsOf(token.action) });
    }
  }

  if (open.length !== 1) {
    throw new Error("a range has no end");
  }

  return root;
};

const render = (nodes, value) => {
  let out = "";

  for (const node of nodes) {
    if (node.text !== undefined) {
      out += node.text;
    } else if (node.path) {
      out += evaluate(node.path, value).map(textOf).join(" ");
    } else {
      for (const element of evaluate(node.range, value)) {
        out += render(node.body, element);
      }
    }
  }

  return out;
};

// What kubectl prints for `-o jsonpath=<template>` of an object or a List.
const jsonPath = (template, value) => {
  return render(treeOf(tokensOf(template)).body, value);
};

module.exports = { jsonPath };
