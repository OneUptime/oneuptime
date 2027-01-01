/**
 * A deliberately small nginx-config reader, shared by the tests in this
 * directory.
 *
 * It is not a general nginx parser and does not try to be one. It knows just
 * enough to answer the questions the tests ask: which server blocks exist,
 * which location blocks live inside each one, and which directives a given
 * block contains. That is enough to assert on default.conf.template and
 * nginx.conf without a running nginx, which matters because the ingress config
 * is one of the few things in this repo that has no unit-testable code path.
 */

const fs = require("node:fs");
const path = require("node:path");

const NGINX_DIRECTORY = path.resolve(__dirname, "..");

const TEMPLATE_PATH = path.join(NGINX_DIRECTORY, "default.conf.template");
const NGINX_CONF_PATH = path.join(NGINX_DIRECTORY, "nginx.conf");

/**
 * Drop `#` comments so brace counting and directive matching never trip over
 * prose. Comments in these files never appear inside a quoted string, so the
 * naive "cut at the first #" rule is safe here.
 */
function stripComments(source) {
  return source
    .split("\n")
    .map((line) => {
      const commentStart = line.indexOf("#");
      return commentStart === -1 ? line : line.slice(0, commentStart);
    })
    .join("\n");
}

/**
 * Walk forward from an opening brace and return the index just past its
 * matching closing brace.
 *
 * `{8,}` inside a location regex is balanced, so plain counting is correct
 * for these files, but callers must hand in the index of the brace that opens
 * the block (see findBlocks, which takes the LAST brace on the header line).
 */
function findMatchingBrace(source, openBraceIndex) {
  let depth = 0;

  for (let index = openBraceIndex; index < source.length; index++) {
    if (source[index] === "{") {
      depth++;
    } else if (source[index] === "}") {
      depth--;

      if (depth === 0) {
        return index;
      }
    }
  }

  throw new Error(`Unbalanced braces starting at index ${openBraceIndex}`);
}

/**
 * Find every block whose header line matches `headerPattern`.
 *
 * The pattern must capture the header text and end at the line's final `{`,
 * which is what lets a regex location such as
 *   location ~ ^/x/.+-[A-Z0-9]{8,}\.js$ {
 * be read correctly instead of stopping at the `{` of `{8,}`.
 */
function findBlocks(source, headerPattern) {
  const pattern = new RegExp(headerPattern.source, "gm");
  const blocks = [];
  let match;

  while ((match = pattern.exec(source)) !== null) {
    const headerEnd = match.index + match[0].length;
    const openBraceIndex = source.lastIndexOf("{", headerEnd);
    const closeBraceIndex = findMatchingBrace(source, openBraceIndex);

    blocks.push({
      header: match[0].trim(),
      spec: (match[1] || "").trim(),
      body: source.slice(openBraceIndex + 1, closeBraceIndex),
      startIndex: match.index,
      endIndex: closeBraceIndex + 1,
    });

    pattern.lastIndex = closeBraceIndex;
  }

  return blocks;
}

function getServerBlocks(source) {
  return findBlocks(stripComments(source), /^server\s*\{[^\S\n]*$/);
}

/**
 * The locations of a server block. `body` is what stands in the location
 * itself and `nested` the locations inside it: a request that one of those
 * takes is not the outer one's.
 */
function getLocationBlocks(source) {
  return findBlocks(
    stripComments(source),
    /^[^\S\n]*location[^\S\n]+(.*)\{[^\S\n]*$/,
  ).map((location) => {
    const nested = getLocationBlocks(location.body);

    return {
      ...location,
      nested,
      body: nested.reduceRight((body, { startIndex, endIndex }) => {
        return body.slice(0, startIndex) + body.slice(endIndex);
      }, location.body),
    };
  });
}

/**
 * Collect every occurrence of a directive in a chunk of config, as
 * whitespace-normalised single lines ("gzip_proxied    any;" -> "gzip_proxied any;").
 * Nested blocks are included, which is what the tests want: they ask "does this
 * server block set X anywhere inside it".
 *
 * A directive ends at the first `;` that is not inside a double-quoted string.
 * That exception is load-bearing rather than pedantic: the value nginx sends
 * for X-XSS-Protection is "1; mode=block", so a rule that simply stopped at
 * the first semicolon would hand callers the truncated
 * `add_header X-XSS-Protection "1;` -- which still passes a substring check
 * and so lets a test claiming to compare whole headers silently compare half
 * of one.
 */
function getDirectives(source, directiveName) {
  const pattern = new RegExp(
    `^[^\\S\\n]*${directiveName}(?:[^\\S\\n]+(?:"[^"\\n]*"|[^;"\\n])*)?;`,
    "gm",
  );

  return (stripComments(source).match(pattern) || []).map((line) => {
    return line.trim().replace(/\s+/g, " ");
  });
}

function hasDirective(source, directiveName) {
  return getDirectives(source, directiveName).length > 0;
}

/**
 * Pull the regular expression out of a `~` / `~*` location spec.
 *
 * nginx's config tokeniser ends a word at an unquoted `{`, so any regex using
 * a repetition quantifier such as `{8,}` has to be written in double quotes.
 * Both spellings are unwrapped here.
 */
function locationRegexSource(spec) {
  const withoutOperator = spec.replace(/^~\*?/, "").trim();

  const quoted = withoutOperator.match(/^"(.*)"$/);

  return quoted ? quoted[1] : withoutOperator;
}

/**
 * nginx picks a location for a URI in this order:
 *
 *   1. an `=` location naming exactly the URI is chosen, and the search ends;
 *   2. otherwise the longest matching prefix (plain or `^~`) is remembered,
 *      and if that prefix is a `^~` location it is chosen without trying any
 *      regex;
 *   3. otherwise the regex locations (`~` / `~*`) are tried in file order and
 *      the first that matches wins, over any prefix;
 *   4. otherwise the remembered prefix is chosen.
 *
 * This mirrors that well enough to assert which of our own blocks a given
 * request path lands in.
 */
function resolveLocation(locations, uri) {
  for (const location of locations) {
    if (!location.spec.startsWith("=")) {
      continue;
    }

    if (location.spec.replace(/^=\s*/, "").trim() === uri) {
      return location;
    }
  }

  let best = null;
  let bestPrefixLength = -1;

  for (const location of locations) {
    if (location.spec.startsWith("~") || location.spec.startsWith("=")) {
      continue;
    }

    const prefix = location.spec.replace(/^\^~\s*/, "").trim();

    if (!uri.startsWith(prefix)) {
      continue;
    }

    if (prefix.length > bestPrefixLength) {
      best = location;
      bestPrefixLength = prefix.length;
    }
  }

  if (best && best.spec.startsWith("^~")) {
    return best;
  }

  for (const location of locations) {
    const caseInsensitive = location.spec.startsWith("~*");
    const caseSensitive = !caseInsensitive && location.spec.startsWith("~");

    if (!caseInsensitive && !caseSensitive) {
      continue;
    }

    const expression = locationRegexSource(location.spec);

    if (new RegExp(expression, caseInsensitive ? "i" : "").test(uri)) {
      return location;
    }
  }

  return best;
}

/**
 * resolveLocation(), and on into the locations nested in the one it finds.
 * nginx looks among those of the longest prefix before it asks the regex
 * locations beside it. The nested ones here are regex locations, which end the
 * search.
 */
function resolveNestedLocation(locations, uri) {
  const isRegex = (location) => {
    return location.spec.startsWith("~");
  };
  const insideOf = (location) => {
    return location ? resolveLocation(location.nested, uri) : null;
  };
  const prefix = resolveLocation(
    locations.filter((location) => {
      return !isRegex(location);
    }),
    uri,
  );
  const chosen = resolveLocation(locations, uri);

  return insideOf(prefix) || insideOf(chosen) || chosen;
}

/**
 * How `location /` of the servers for customers' domains hands a request whose
 * error line would hold a key to a location without error lines
 * (KeysStayOutOfTheLogs.test.js). A test that holds another location to what
 * that one does with every other request leaves it out.
 */
const HANDS_KEYS_ON =
  /if \(\$oneuptime_error_line_holds_a_key = 1\) \{\s*return 418;\s*\}/;

function readTemplate() {
  return fs.readFileSync(TEMPLATE_PATH, "utf8");
}

/**
 * The template, or a render of it, without the OTLP over gRPC port's server
 * (#12977), as envsubst-on-templates.sh renders it while NGINX_OTLP_GRPC is
 * not "true". That server takes gRPC alone, on 4317, and answers everything
 * else with a 404, so it holds to none of the rules OneUptime's own server
 * blocks hold to: OtlpGrpcPort.test.js holds it to its own.
 */
function withoutOtlpGrpcPort(source) {
  return source.replace(
    /^[ \t]*# BEGIN otlp-grpc[\s\S]*?# END otlp-grpc\n/gm,
    "",
  );
}

/**
 * The template, or a render of it, without what the PROXY protocol adds to
 * it (#12980): the visitor's address taken from it, at the http{} level,
 * and the primary server's port for this server's own requests, 7848. The
 * script strips both while NGINX_PROXY_PROTOCOL is not "true".
 */
function withoutProxyProtocol(source) {
  return source.replace(
    /^[ \t]*# BEGIN proxy-protocol-([a-z]+)\n[\s\S]*?# END proxy-protocol-\1\n/gm,
    "",
  );
}

/**
 * The template, or a render of it, without HOST's trusted edge: the geo of
 * the addresses the primary server takes connections from, at the http{}
 * level, and the primary server's 403 to every other address. The script
 * strips both while NGINX_TRUSTED_EDGE_ONLY is not "true", so a test's own
 * render of the setting left unset strips them too. TrustedEdgeOnly.test.js
 * runs the real script with it on.
 */
function withoutTrustedEdgeOnly(source) {
  return source.replace(
    /^[ \t]*# BEGIN trusted-edge-only\n[\s\S]*?# END trusted-edge-only\n/gm,
    "",
  );
}

/**
 * The listen directives envsubst-on-templates.sh exports for a container, so
 * a test's render listens where the container's would.
 *
 * Unless NGINX_LISTEN_ADDRESS names the one address to listen on, every
 * listen on 7849 and 7850 has an IPv6 twin on [::] whenever the kernel has
 * IPv6 (`ipv6`). With PROVISION_SSL (`provisionSsl`) the primary listens on
 * 7850 as well, without NGINX_LISTEN_OPTIONS: nginx takes a socket's options
 * once per address and port, on its default_server listen.
 *
 * IngressListensOnIpv6.test.js runs the real script and holds it to this.
 */
function ingressListenEnvironment({
  listenAddress = "",
  ipv6 = true,
  provisionSsl = false,
} = {}) {
  const twins = ipv6 && listenAddress === "";

  return {
    NGINX_IPV6_LISTEN_DEFAULT_DIRECTIVE: twins
      ? "    listen [::]:7849 default_server;"
      : "",
    NGINX_IPV6_LISTEN_SSL_DEFAULT_DIRECTIVE: twins
      ? "    listen [::]:7850 ssl default_server;"
      : "",
    NGINX_IPV6_LISTEN_DIRECTIVE: twins ? "    listen [::]:7849;" : "",
    PROVISION_SSL_LISTEN_DIRECTIVE: provisionSsl
      ? `    listen ${listenAddress}7850 ssl;`
      : "",
    PROVISION_SSL_IPV6_LISTEN_DIRECTIVE:
      provisionSsl && twins ? "    listen [::]:7850 ssl;" : "",
  };
}

/**
 * The names the primary server lists before HOST's
 * (`server_name localhost ingress ${HOST_SERVER_NAME};`).
 */
const PRIMARY_SERVER_FIXED_NAMES = ["localhost", "ingress"];

/**
 * What envsubst-on-templates.sh exports to name the primary server by.
 *
 * HOST_WITHOUT_PORT is HOST without its port, which is all of a Host header
 * that nginx compares with a server name. A bracketed IPv6 address keeps its
 * brackets, as nginx keeps them in a Host ("[::1]:8080" is "[::1]"); one
 * without brackets has no port, as all its colons are its own.
 *
 * HOST_SERVER_NAME is what the primary's server_name lists after localhost
 * and ingress: HOST_WITHOUT_PORT, or nothing when it is one of those two, in
 * any case (nginx reads server names in lower case), so that no name is
 * listed twice (#8023).
 *
 * PrimaryServerName.test.js runs the real script and holds it to this.
 */
function primaryServerNameEnvironment(host = "") {
  const closingBracket = host.indexOf("]");
  const colon = host.indexOf(":");
  let hostWithoutPort = host;

  if (host.startsWith("[") && closingBracket !== -1) {
    hostWithoutPort = host.slice(0, closingBracket + 1);
  } else if (colon !== -1 && colon === host.lastIndexOf(":")) {
    hostWithoutPort = host.slice(0, colon);
  }

  return {
    HOST_WITHOUT_PORT: hostWithoutPort,
    HOST_SERVER_NAME: PRIMARY_SERVER_FIXED_NAMES.includes(
      hostWithoutPort.toLowerCase(),
    )
      ? ""
      : hostWithoutPort,
  };
}

/**
 * The settings of NGINX_HTTP2 that turn HTTP/2 off for HOST, in lower case.
 */
const PRIMARY_HTTP2_OFF_SETTINGS = ["off", "false", "no", "0"];

/**
 * What envsubst-on-templates.sh exports for NGINX_HTTP2, which the primary
 * server's `http2` directive reads (`http2  ${NGINX_HTTP2};`): "off" for off,
 * false, no or 0, in any case and with spaces around; "on" for anything else,
 * the setting unset or empty included. A value the script does not know
 * keeps HTTP/2 on, as it always was, and the script warns of it.
 *
 * PrimaryServerHttp2.test.js runs the real script and holds it to this.
 */
function primaryHttp2Environment(setting = "") {
  const normalized = String(setting).replace(/\s/g, "").toLowerCase();

  return {
    NGINX_HTTP2: PRIMARY_HTTP2_OFF_SETTINGS.includes(normalized) ? "off" : "on",
  };
}

const DEFAULT_NGINX_SSL_PROTOCOLS = "TLSv1.2 TLSv1.3";
const DEFAULT_NGINX_SSL_ECDH_CURVE =
  "X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024:X25519:prime256v1:secp384r1:secp521r1";

/**
 * What envsubst-on-templates.sh exports for NGINX_SSL_PROTOCOLS and
 * NGINX_SSL_ECDH_CURVE. NginxTlsPqc.test.js runs the real script and holds
 * it to this model.
 */
function sslTlsEnvironment({ protocols = "", ecdhCurve = "" } = {}) {
  const normalizedProtocols = String(protocols)
    .replace(/[\t\r\n]/g, " ")
    .trim()
    .replace(/\s+/g, " ")
    .toLowerCase();

  let sslProtocols = DEFAULT_NGINX_SSL_PROTOCOLS;

  if (normalizedProtocols === "tlsv1.3") {
    sslProtocols = "TLSv1.3";
  } else if (
    normalizedProtocols === "" ||
    normalizedProtocols === "tlsv1.2 tlsv1.3" ||
    normalizedProtocols === "tlsv1.3 tlsv1.2"
  ) {
    sslProtocols = DEFAULT_NGINX_SSL_PROTOCOLS;
  }

  const trimmedCurve = String(ecdhCurve).trim();
  let sslEcdhCurve = DEFAULT_NGINX_SSL_ECDH_CURVE;

  if (
    trimmedCurve !== "" &&
    /^[A-Za-z0-9_.:/?*-]+$/.test(trimmedCurve) &&
    /[A-Za-z0-9]/.test(trimmedCurve)
  ) {
    sslEcdhCurve = trimmedCurve;
  }

  return {
    NGINX_SSL_PROTOCOLS: sslProtocols,
    NGINX_SSL_ECDH_CURVE: sslEcdhCurve,
  };
}

const DEFAULT_NGINX_RESOLVER_VALID = "30s";

/**
 * What envsubst-on-templates.sh exports for NGINX_RESOLVER_VALID, the
 * `valid=` of every resolver line in the template
 * (`resolver ${NGINX_RESOLVER} valid=${NGINX_RESOLVER_VALID};`): how long
 * nginx keeps an answer when it looks the app's name up (#13783). Docker
 * Compose sets 5s; the Helm chart sets nothing, which is 30s.
 *
 * The setting without its spaces, when that is a whole number of 1 to 6
 * digits once its leading zeros are gone, at least 1, followed by one of the
 * units s, m, h or d: " 05s " is "5s". Anything else is 30s, the setting unset
 * or empty included, and the script warns of a value it does not take: nginx
 * refuses a `valid=` it cannot read, and the ingress has to start.
 *
 * ComposeUpstreamKeepalive.test.js runs the real script and holds it to this.
 */
function resolverValidEnvironment(setting = "") {
  // The script's `tr -d '[:space:]'`.
  const value = String(setting).replace(/[ \t\n\v\f\r]/g, "");
  const match = /^([0-9]+)([smhd])$/.exec(value);
  // Its `sed 's/^0*\([0-9]\)/\1/'`: the leading zeros, never the last digit.
  const amount = match ? match[1].replace(/^0*([0-9])/, "$1") : "";

  return {
    NGINX_RESOLVER_VALID:
      match && amount.length <= 6 && Number(amount) >= 1
        ? `${amount}${match[2]}`
        : DEFAULT_NGINX_RESOLVER_VALID,
  };
}

function readNginxConf() {
  return fs.readFileSync(NGINX_CONF_PATH, "utf8");
}

/**
 * nginx.conf's map that writes $`source` to the logs as $`variable`: `rules`
 * as they stand there, and `write`, what nginx makes of a text - the value of
 * the first rule that matches, with the rule's named captures in it, or the
 * text as it is.
 */
function readLogMap(source, variable) {
  const map = new RegExp(
    `^\\s*map \\$${source} \\$${variable} \\{\\n([\\s\\S]*?)^\\s*\\}`,
    "m",
  ).exec(stripComments(readNginxConf()));

  if (!map) {
    throw new Error(`nginx.conf has no map from $${source} to $${variable}`);
  }

  const rules = [];
  let isWrittenOtherwise = false;

  for (const line of map[1].split("\n")) {
    const rule = /^\s*"~\*(\S.*\S)"\s+"(\S+)";$/.exec(line);

    if (rule) {
      rules.push({
        rule: line.trim(),
        pattern: new RegExp(rule[1], "i"),
        value: rule[2],
      });
    } else if (line.trim().replace(/\s+/g, " ") === `default $${source};`) {
      isWrittenOtherwise = true;
    } else if (line.trim() !== "") {
      throw new Error(`unexpected line in the map $${variable}: ${line}`);
    }
  }

  if (!isWrittenOtherwise) {
    throw new Error(`$${variable} must be $${source} where no rule matches`);
  }

  return {
    rules,
    write: (text) => {
      for (const { pattern, value } of rules) {
        const match = pattern.exec(text);

        if (match) {
          return value.replace(/\$(\w+)/g, (_name, name) => {
            return match.groups[name];
          });
        }
      }

      return text;
    },
  };
}

module.exports = {
  NGINX_DIRECTORY,
  TEMPLATE_PATH,
  NGINX_CONF_PATH,
  readTemplate,
  withoutOtlpGrpcPort,
  withoutProxyProtocol,
  withoutTrustedEdgeOnly,
  readNginxConf,
  readLogMap,
  ingressListenEnvironment,
  PRIMARY_SERVER_FIXED_NAMES,
  primaryServerNameEnvironment,
  PRIMARY_HTTP2_OFF_SETTINGS,
  primaryHttp2Environment,
  DEFAULT_NGINX_SSL_PROTOCOLS,
  DEFAULT_NGINX_SSL_ECDH_CURVE,
  sslTlsEnvironment,
  DEFAULT_NGINX_RESOLVER_VALID,
  resolverValidEnvironment,
  stripComments,
  findBlocks,
  getServerBlocks,
  getLocationBlocks,
  getDirectives,
  hasDirective,
  locationRegexSource,
  resolveLocation,
  resolveNestedLocation,
  HANDS_KEYS_ON,
};
