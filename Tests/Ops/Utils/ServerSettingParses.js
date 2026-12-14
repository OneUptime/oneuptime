"use strict";

/*
 * Typed environment variable parser calls in OneUptime's Rust server crates,
 * for SettingRegistry.test.js (#12879):
 *
 *   env.parse_bool("NAME", default, is_exact, &mut warnings)
 *   env.parse_int("NAME", default, min, max, &mut warnings)
 *   env.parse_port("NAME", default, &mut warnings)
 *   parse_boolean(env, "NAME", default)
 *   parse_whole_number(env, "NAME", default, Least::...)
 *   parse_int(env, "NAME", default)
 */

const fs = require("fs");

const PARSERS = {
  parse_bool: { type: "boolean" },
  parse_switch: { type: "boolean" },
  parse_boolean: { type: "boolean" },
  parse_int: { type: "integer" },
  parse_port: { type: "integer" },
  parse_whole_number: { type: "integer" },
  parse_int_env_var: { type: "integer" },
};

const PARSER_CALL =
  /(?:env\.(parse_bool|parse_switch|parse_int|parse_port)|\b(parse_boolean|parse_whole_number|parse_int_env_var))\s*\(([^;]{0,260}?)\)/g;

function lineNumberAt(text, offset) {
  let line = 1;

  for (let i = 0; i < offset; i += 1) {
    if (text.charCodeAt(i) === 10) {
      line += 1;
    }
  }

  return line;
}

function serverSettingParses(_ts, files) {
  const calls = [];

  for (const file of files) {
    if (!file.endsWith(".rs")) {
      continue;
    }

    const raw = fs.readFileSync(file, "utf8");
    const cfgIdx = raw.indexOf("#[cfg(test)]");
    const text = cfgIdx === -1 ? raw : raw.slice(0, cfgIdx);

    for (const match of text.matchAll(PARSER_CALL)) {
      const parserName = match[1] || match[2];
      const argsStr = match[3];
      const nameMatch = /"([A-Z][A-Z0-9_]{2,})"/.exec(argsStr);

      if (!nameMatch) {
        continue;
      }

      const name = nameMatch[1];

      // Skip suffix-only helper calls such as `cache_setting_name(env, "TLS_ENABLED")`.
      if (argsStr.includes("cache_setting_name")) {
        continue;
      }

      const parser = PARSERS[parserName];
      const afterName = argsStr.slice(nameMatch.index + nameMatch[0].length);
      const args = afterName
        .split(",")
        .map((part) => {
          return part.trim();
        })
        .filter(Boolean);

      let defaultValue;

      if (parser.type === "boolean") {
        if (args[0] === "true") {
          defaultValue = true;
        } else if (args[0] === "false") {
          defaultValue = false;
        }
      } else if (args[0] && /^-?\d[\d_]*$/.test(args[0])) {
        defaultValue = Number(args[0].replace(/_/g, ""));
      }

      calls.push({
        file,
        line: lineNumberAt(text, match.index),
        parser: parserName,
        type: parser.type,
        name,
        defaultValue,
        options: {},
        isLiteral: defaultValue !== undefined,
        via: null,
      });
    }
  }

  return calls;
}

module.exports = { serverSettingParses, PARSERS };
