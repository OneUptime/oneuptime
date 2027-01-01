/**
 * An address that holds a key stays out of the ingress's logs (#22224).
 *
 * A heartbeat's address, a workflow trigger's, an unsubscribe link's: whoever
 * has it may do what it stands for. nginx wrote each of them whole, to the
 * access log with every request and to the error log whenever a service did
 * not answer - so for a monitor that reports every minute, with each restart -
 * and with them the user name of basic authentication, which can be a
 * telemetry ingestion key. Whoever may read the ingress's logs, or the place
 * they are shipped to, could take the keys from there.
 *
 * AddressesWithAKey.js lists the addresses, held to the services' routes and
 * to the pages. These tests say what to do about one that is added, try
 * nginx.conf's rules and the template's locations on each, and then send all
 * of them through a real nginx, with the services up and with them down, by
 * every way into the ingress.
 */

const assert = require("node:assert/strict");
const http = require("node:http");
const https = require("node:https");
const test = require("node:test");

const {
  ORDINARY_ADDRESSES,
  QUERY_PARAMETERS_THAT_ARE_NO_KEY,
  ROUTES_WITHOUT_A_KEY,
  ROUTES_WITH_A_KEY,
  holdsAKey,
  listAddressesWithAKey,
  listUnknownServiceAddresses,
  readPagesWithAParameter,
  readSensitiveQueryParameters,
  readServiceAddresses,
  readTokenPages,
  sampleOf,
  withoutRustTests,
} = require("./AddressesWithAKey");
const {
  HANDS_KEYS_ON,
  getDirectives,
  getLocationBlocks,
  getServerBlocks,
  readLogMap,
  readNginxConf,
  readTemplate,
  resolveNestedLocation,
  stripComments,
  withoutOtlpGrpcPort,
} = require("./NginxConfigParser");
const {
  accessLogOf,
  containerEnvironment,
  errorLogOf,
  logOnceItHolds,
  nginxSkipReason,
  startNginx,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");
const { hasOpenssl, makeTestCertificates } = require("./TestCertificates");

const SILENT = "error_log /dev/null crit;";

const nginxConf = stripComments(readNginxConf());
const addressesWithAKey = listAddressesWithAKey();
const serverBlocks = getServerBlocks(withoutOtlpGrpcPort(readTemplate()));

const loggedRequest = readLogMap("request", "oneuptime_logged_request");
const loggedReferer = readLogMap("http_referer", "oneuptime_logged_referer");

function pathOf(address) {
  return sampleOf(address).split("?")[0];
}

function isSilent(location) {
  return getDirectives(location.body, "error_log").includes(SILENT);
}

function nameOf(serverBlock) {
  return getDirectives(serverBlock.body, "listen")[0];
}

// The server for OneUptime's own address. The others take customers' domains.
function isOneUptimesOwn(serverBlock) {
  return getDirectives(serverBlock.body, "server_name")[0].startsWith(
    "server_name localhost ingress",
  );
}

/*
 * nginx.conf's map that sets $`variable` by what the access log keeps of a
 * request: a function from the address, and the Referer, to the value.
 */
function readMapOfTheLog(variable) {
  const map = new RegExp(
    `^\\s*map "?([^"\\n]+?)"? \\$${variable} \\{\\n([\\s\\S]*?)^\\s*\\}`,
    "m",
  ).exec(nginxConf);

  assert.ok(map, `nginx.conf has no map that sets $${variable}`);

  const [, source, body] = map;
  let otherwise;
  const rules = [];

  for (const line of body.split("\n")) {
    const rule = /^\s*(?:default|"~([^*\s].*)")\s+"?([\w-]*)"?;$/.exec(line);

    if (rule && rule[1]) {
      rules.push({ pattern: new RegExp(rule[1]), value: rule[2] });
    } else if (rule) {
      otherwise = rule[2];
    } else {
      assert.equal(line.trim(), "", `a line of the map $${variable}`);
    }
  }

  return (address, referer = "") => {
    const values = {
      uri: pathOf(address),
      oneuptime_logged_request: loggedRequest.write(
        `GET ${sampleOf(address)} HTTP/1.1`,
      ),
      oneuptime_logged_referer: loggedReferer.write(sampleOf(referer)),
    };
    const text = source.replace(/\$(\w+)/g, (_match, name) => {
      assert.ok(name in values, `$${variable} goes by $${name}`);

      return values[name];
    });
    const rule = rules.find(({ pattern }) => {
      return pattern.test(text);
    });

    return rule ? rule.value : otherwise;
  };
}

/*
 * The location that `location` hands a request to when the error line of it
 * would hold a key, if it does that.
 */
function locationForKeys(locations, location) {
  if (!HANDS_KEYS_ON.test(location.body)) {
    return null;
  }

  const [, name] =
    /^error_page 418 = (@\w+);$/.exec(
      getDirectives(location.body, "error_page").join("\n"),
    ) || [];
  const other = locations.find(({ spec }) => {
    return spec === name;
  });

  assert.ok(other, `location ${location.spec} hands a key to ${name}`);

  return other;
}

/*
 * The location that answers a request, and whose error log gets its lines: the
 * one its path names, or the one that hands it on to.
 */
function servingLocation(locations, address, referer = "") {
  const location = resolveNestedLocation(locations, pathOf(address));
  const forKeys = locationForKeys(locations, location);

  return forKeys &&
    readMapOfTheLog("oneuptime_error_line_holds_a_key")(address, referer) ===
      "1"
    ? forKeys
    : location;
}

/*
 * The headers nginx adds to what a location answers: its own or, where it has
 * none, those of the location around it, or else the server's.
 */
function addedHeaders(serverBlock, locations, location) {
  const around = locations.find(({ nested }) => {
    return nested.includes(location);
  });
  const ofTheServer = locations.reduceRight(
    (body, { startIndex, endIndex }) => {
      return body.slice(0, startIndex) + body.slice(endIndex);
    },
    serverBlock.body,
  );

  return (
    [location.body, around ? around.body : "", ofTheServer]
      .map((body) => {
        return getDirectives(body, "add_header");
      })
      .find((headers) => {
        return headers.length > 0;
      }) || []
  );
}

// ---------------------------------------------------------------------------
// The lists hold every address there is
// ---------------------------------------------------------------------------

const serviceAddresses = readServiceAddresses();

test("every route of the services with something other than an id in its address is known", () => {
  /*
   * A route that is added with a key in its path fails here until it is
   * listed, and then below until neither log holds it.
   */
  const unknown = listUnknownServiceAddresses(serviceAddresses).map(
    ({ address, file }) => {
      return `${address} (${file})`;
    },
  );

  assert.deepEqual(
    unknown,
    [],
    "Can whoever has this address do something with it alone? Then list it in ROUTES_WITH_A_KEY (Tests/AddressesWithAKey.js), with the addresses it is reached at, and leave its key out of the logs: a rule in nginx.conf, in both maps, and the location that serves it in default.conf.template. If not, say what the parameter is in PARAMETERS_THAT_ARE_NO_KEY, or why the route holds no key in ROUTES_WITHOUT_A_KEY.",
  );
});

test("every listed route is one a service has", () => {
  const served = serviceAddresses.map(({ address }) => {
    return address;
  });

  for (const { route } of ROUTES_WITH_A_KEY) {
    assert.ok(
      served.includes(route),
      `no service has ${route} any more: take it out of the list, and out of nginx's rules when nothing else needs them`,
    );
  }

  for (const { routes, why } of ROUTES_WITHOUT_A_KEY) {
    assert.ok(
      served.some((route) => {
        return routes.test(route);
      }),
      `no service has a route for "${why}" any more`,
    );
  }
});

test("the reader of routes leaves out inline tests and keeps what follows them", () => {
  const source = [
    'Router::new().route("/a/{token}", get(a));',
    "#[cfg(test)]",
    "mod tests {",
    '    fn t() { Router::new().route("/b/{token}", get(b)); }',
    "}",
    'Router::new().route("/c/{token}", get(c));',
  ].join("\n");

  assert.equal(
    withoutRustTests(source),
    [
      'Router::new().route("/a/{token}", get(a));',
      "",
      'Router::new().route("/c/{token}", get(c));',
    ].join("\n"),
  );
});

test("every page that takes a token from its address is one the browser hides it on", () => {
  /*
   * SensitiveUrlToken.ejs takes the token out of the address bar on the pages
   * it lists, and the logs leave it out on the same ones. A form's link holds
   * the form's share key, which is made to be handed round.
   */
  const tokenPages = readTokenPages();

  for (const { page, parameter, file } of readPagesWithAParameter()) {
    if (parameter === "shareKey") {
      continue;
    }

    assert.ok(
      tokenPages.includes(page),
      `${file}: /${page}/:${parameter} takes something other than an id from its address. If it is a token, add the page to TOKEN_ROUTES in SensitiveUrlToken.ejs and SensitiveUrlToken.ts, and to nginx's rules`,
    );
  }
});

test("every key a page takes from its query is one the access log leaves out", () => {
  /*
   * SensitiveUrlToken.ejs names them for the browser. One that is added there
   * and not to nginx's rules is kept from the tags on the page, and written to
   * the log with every visit.
   */
  const names = readSensitiveQueryParameters();

  for (const name of names) {
    const line = loggedRequest.write(
      sampleOf(`GET /accounts/a-page?first=1&${name}={KEY}&last=1 HTTP/1.1`),
    );

    assert.equal(
      holdsAKey(line),
      name in QUERY_PARAMETERS_THAT_ARE_NO_KEY,
      `${name} is in SENSITIVE_QUERY_PARAMETERS (SensitiveUrlToken.ejs), and a request with it is written as ${line}: add it to the last rule of both maps in nginx.conf, and an address with it to ADDRESSES_WITH_A_KEY_IN_THE_QUERY (Tests/AddressesWithAKey.js), or say in QUERY_PARAMETERS_THAT_ARE_NO_KEY why a log may hold it`,
    );
  }

  for (const name of Object.keys(QUERY_PARAMETERS_THAT_ARE_NO_KEY)) {
    assert.ok(
      names.includes(name),
      `SensitiveUrlToken.ejs does not name ${name} any more: take it out of QUERY_PARAMETERS_THAT_ARE_NO_KEY`,
    );
  }
});

// ---------------------------------------------------------------------------
// The access log
// ---------------------------------------------------------------------------

test("the access log leaves the key out of every address, and out of the Referer", () => {
  for (const { address } of addressesWithAKey) {
    const sample = sampleOf(address);

    for (const method of ["GET", "POST"]) {
      const request = loggedRequest.write(`${method} ${sample} HTTP/1.1`);

      assert.ok(!holdsAKey(request), `${address} is written as ${request}`);
      // Three words, as ever: HelmChart's diagnose.sh counts a line's words.
      assert.match(
        request,
        new RegExp(`^${method} /\\S*\\[REDACTED\\] HTTP/1\\.1$`),
      );
    }

    const referer = loggedReferer.write(
      `https://oneuptime.example.com${sample}`,
    );

    assert.ok(!holdsAKey(referer), `as Referer, ${address} is ${referer}`);
    assert.match(
      referer,
      /^https:\/\/oneuptime\.example\.com\/\S*\[REDACTED\]$/,
    );
  }
});

test("a line keeps the address up to its key", () => {
  for (const [address, expected] of [
    ["/heartbeat/{KEY}", "/heartbeat/[REDACTED]"],
    // Nothing after the key either: a query can hold another.
    ["/heartbeat/{KEY}?status=up", "/heartbeat/[REDACTED]"],
    ["/heartbeat/{KEY}/", "/heartbeat/[REDACTED]"],
    // A OneUptime URL that ends in a slash.
    ["//heartbeat/{KEY}", "//heartbeat/[REDACTED]"],
    ["/runbook/webhook/{ID}/{KEY}", "/runbook/webhook/{ID}/[REDACTED]"],
    [
      "/notification/sms/status-callback/{ID}/{KEY}",
      "/notification/sms/status-callback/{ID}/[REDACTED]",
    ],
    [
      "/notification/sms/status-callback/{ID}/{KEY}/?again=1",
      "/notification/sms/status-callback/{ID}/[REDACTED]",
    ],
    [
      "/notification/sms/aws-status-callback/{KEY}",
      "/notification/sms/aws-status-callback/[REDACTED]",
    ],
    [
      "/status-page-api/unsubscribe/{ID}/{ID}/{KEY}",
      "/status-page-api/unsubscribe/{ID}/{ID}/[REDACTED]",
    ],
    [
      "/status-page/{ID}/unsubscribe/{KEY}",
      "/status-page/{ID}/unsubscribe/[REDACTED]",
    ],
    [
      "/api/blocklist-feed/{ID}/{KEY}/blocklist.txt",
      "/api/blocklist-feed/{ID}/[REDACTED]",
    ],
    [
      "/accounts/register?email=ada%40example.com&token={KEY}",
      "/accounts/register?[REDACTED]",
    ],
    ["/accounts/form/{ID}?followUp={KEY}", "/accounts/form/{ID}?[REDACTED]"],
    [
      "/status-page/{ID}/requests?formId={ID}&followUp={KEY}",
      "/status-page/{ID}/requests?[REDACTED]",
    ],
    // A form on a domain of its own.
    ["/?followUp={KEY}", "/?[REDACTED]"],
    [
      "/accounts/login?redirectUrl=%2Fa%3FpageToken%3D{KEY}",
      "/accounts/login?[REDACTED]",
    ],
    [
      "/accounts/login?redirectUrl=%252Fa%253Fcode%253D{KEY}",
      "/accounts/login?[REDACTED]",
    ],
  ]) {
    assert.equal(
      loggedRequest.write(`GET ${sampleOf(address)} HTTP/2.0`),
      `GET ${sampleOf(expected)} HTTP/2.0`,
    );
  }

  // A proxy's request names the host too, and HTTP/0.9 no version.
  assert.equal(
    loggedRequest.write(sampleOf("GET http://one.example/heartbeat/{KEY}")),
    "GET http://one.example/heartbeat/[REDACTED]",
  );
});

test("an address without a key is written as it is", () => {
  for (const address of ORDINARY_ADDRESSES) {
    const request = `GET ${sampleOf(address)} HTTP/1.1`;
    const referer = `https://oneuptime.example.com${sampleOf(address)}`;

    assert.equal(loggedRequest.write(request), request);
    assert.equal(loggedReferer.write(referer), referer);
  }

  assert.equal(loggedReferer.write(""), "");
});

test("the request and the Referer have the same rules", () => {
  // nginx cannot share them. One that is added to one map alone is a key in
  // the other's field.
  assert.deepEqual(
    loggedReferer.rules.map(({ rule }) => {
      return rule;
    }),
    loggedRequest.rules.map(({ rule }) => {
      return rule;
    }),
  );
});

test("a line is written with these rules, and names no user", () => {
  const format = /log_format\s+main\s+([\s\S]*?);/.exec(nginxConf)[1];

  assert.ok(format.includes('"$oneuptime_logged_request"'), format);
  assert.ok(format.includes('"$oneuptime_logged_referer"'), format);
  // The raw request in any of its forms, the raw Referer, the basic auth user
  // and what the Authorization header or a cookie says.
  assert.doesNotMatch(
    format,
    /\$(request|request_uri|uri|args|query_string|http_referer|remote_user|http_authorization|http_cookie)\b/,
  );
  // Fields in their places: address, "-", "-", time, request, status.
  assert.match(
    format,
    /^'\$remote_addr - - \[\$time_local\] "\$oneuptime_logged_request" '\s+'\$status /,
  );

  // One format, for every access log there is.
  assert.equal(nginxConf.match(/log_format\s/g).length, 1);

  for (const line of [
    ...getDirectives(nginxConf, "access_log"),
    ...getDirectives(readTemplate(), "access_log"),
  ]) {
    assert.match(
      line,
      /^access_log (off;|\/var\/log\/nginx\/access\.log main )/,
    );
  }
});

// ---------------------------------------------------------------------------
// The error log
// ---------------------------------------------------------------------------

test("the location that serves an address with a key writes no error line", () => {
  assert.equal(serverBlocks.length, 3);

  for (const serverBlock of serverBlocks) {
    const locations = getLocationBlocks(serverBlock.body);

    for (const {
      address,
      errorLineMayHoldIt,
      onlyOnACustomDomain,
    } of addressesWithAKey) {
      if (onlyOnACustomDomain && isOneUptimesOwn(serverBlock)) {
        continue;
      }

      const location = servingLocation(locations, address);

      assert.equal(
        isSilent(location),
        !errorLineMayHoldIt,
        `${nameOf(serverBlock)} serves ${address} in location ${location.spec}, which ${
          errorLineMayHoldIt
            ? `writes no error line, and may: ${errorLineMayHoldIt}`
            : `writes error lines, and with them the whole address: give the location "${SILENT}", or, where it serves others too, one inside it for these`
        }`,
      );
      if (!errorLineMayHoldIt) {
        // Mixed-case prefixes normalized by ou-app must still hit a silent location.
        const upperFirst = pathOf(address).replace(
          /^\/([a-z][^/]*)/,
          (_, seg) => {
            return `/${seg.toUpperCase()}`;
          },
        );
        if (upperFirst !== pathOf(address)) {
          const mixedLocation = resolveNestedLocation(locations, upperFirst);
          assert.equal(
            isSilent(mixedLocation),
            true,
            `${nameOf(serverBlock)} serves mixed-case ${upperFirst} in location ${mixedLocation.spec}, which writes error lines`,
          );
        }
      }
    }
  }
});

test("every other address keeps its error lines, and every silent location serves a key", () => {
  for (const serverBlock of serverBlocks) {
    const locations = getLocationBlocks(serverBlock.body);

    for (const address of ORDINARY_ADDRESSES) {
      const location = servingLocation(locations, address);

      assert.ok(
        !isSilent(location),
        `${nameOf(serverBlock)}: ${address} lands in location ${location.spec}, where nobody sees why it failed`,
      );
    }

    const serving = new Set(
      addressesWithAKey.map(({ address }) => {
        return servingLocation(locations, address).spec;
      }),
    );

    for (const location of locations.flatMap((outer) => {
      return [outer, ...outer.nested];
    })) {
      assert.ok(
        !isSilent(location) || serving.has(location.spec),
        `${nameOf(serverBlock)}: location ${location.spec} writes no error line, and serves none of the addresses in AddressesWithAKey.js`,
      );
    }
  }
});

test("a location inside another hands a request on as that one does", () => {
  /*
   * nginx gives the inner location the outer one's headers, timeouts, sizes
   * and access log, and none of what follows. An inner one without the
   * outer's rewrite would ask the App for another address.
   */
  const NOT_INHERITED =
    /^\s*(set|rewrite|if|return|proxy_pass|grpc_pass|add_trailer)\b.*$/gm;
  const handsOn = (body) => {
    return (body.match(NOT_INHERITED) || []).map((line) => {
      return line.trim().replace(/\s+/g, " ");
    });
  };
  let inner = 0;

  for (const serverBlock of serverBlocks) {
    for (const outer of getLocationBlocks(serverBlock.body)) {
      for (const location of outer.nested) {
        inner++;
        // It has no error lines, so it need not hand a key on for that.
        assert.deepEqual(
          handsOn(location.body),
          handsOn(outer.body.replace(HANDS_KEYS_ON, "")),
          `${nameOf(serverBlock)}: ${location.spec} inside ${outer.spec}`,
        );
        // resolveNestedLocation() handles `~` and `~*` regex locations.
        assert.match(location.spec, /^~\*? /);
        assert.deepEqual(location.nested, []);
        // One header of its own, and nginx takes none of the outer one's.
        assert.doesNotMatch(
          location.body,
          /^\s*(proxy_set_header|add_header|proxy_hide_header|access_log)\s/m,
        );
      }
    }
  }

  assert.ok(inner > 15, `only ${inner} locations inside another`);
});

test("a request that another location takes for its key is served as the rest are", () => {
  const does = (body) => {
    return body
      .split("\n")
      .map((line) => {
        return line.trim().replace(/\s+/g, " ");
      })
      .filter((line) => {
        return !/^(\}|(error_log|error_page|if|return)\s.*)?$/.test(line);
      });
  };
  let handingOn = 0;

  for (const serverBlock of serverBlocks) {
    const locations = getLocationBlocks(serverBlock.body);

    for (const location of locations) {
      const forKeys = locationForKeys(locations, location);

      if (!forKeys) {
        continue;
      }

      handingOn++;
      assert.deepEqual(
        does(forKeys.body),
        does(location.body),
        `${nameOf(serverBlock)}: ${forKeys.spec}, for ${location.spec}`,
      );
      // Plain HTTP goes to https first, where everything does (BILLING_ENABLED).
      assert.ok(
        location.body.indexOf("return 301 ") <
          location.body.indexOf("return 418;"),
      );
    }
  }

  // The root of a domain of a customer's own, with and without TLS.
  assert.equal(handingOn, 2);
});

// ---------------------------------------------------------------------------
// The Referer, on a customer's domain
// ---------------------------------------------------------------------------

/*
 * When no service answers there, the visitor gets nginx's own page, which has
 * nothing to keep the browser from naming the address it is on as it asks for
 * the next thing, the icon. nginx ends an error line with the Referer.
 */
const customersServers = serverBlocks.filter((serverBlock) => {
  return !isOneUptimesOwn(serverBlock);
});

test("nginx has the browser name no address with a key, where a failure shows nginx's own page", () => {
  const header =
    "add_header Referrer-Policy $oneuptime_referrer_policy always;";

  assert.equal(customersServers.length, 2);

  for (const serverBlock of customersServers) {
    const locations = getLocationBlocks(serverBlock.body);

    for (const { address } of addressesWithAKey) {
      const location = servingLocation(locations, address);

      assert.ok(
        addedHeaders(serverBlock, locations, location).includes(header),
        `${nameOf(serverBlock)}: location ${location.spec}, which serves ${address}, does not send "${header}"`,
      );
    }
  }

  const policyFor = readMapOfTheLog("oneuptime_referrer_policy");

  for (const { address } of addressesWithAKey) {
    assert.equal(policyFor(address), "no-referrer", address);
  }
  // No header: what the App says of its pages stands.
  for (const address of ORDINARY_ADDRESSES) {
    assert.equal(policyFor(address), "", address);
  }
});

test("what names an address with a key as its Referer leaves no error line there either", () => {
  for (const serverBlock of customersServers) {
    const locations = getLocationBlocks(serverBlock.body);
    const servesTheIcon = (address) => {
      return servingLocation(
        locations,
        "/favicon.ico",
        `https://status.customer.example${address}`,
      );
    };

    for (const { address } of addressesWithAKey) {
      const location = servesTheIcon(address);

      assert.ok(
        isSilent(location),
        `${nameOf(serverBlock)}: asked for from ${address}, the icon is served in location ${location.spec}, which writes error lines, and with them the Referer`,
      );
    }

    for (const address of ORDINARY_ADDRESSES) {
      assert.ok(!isSilent(servesTheIcon(address)), address);
    }
  }
});

// ---------------------------------------------------------------------------
// A real nginx (in CI's ingress image job; skipped where there is none)
// ---------------------------------------------------------------------------

const ONEUPTIME_HOST = "oneuptime.example.com";
const CUSTOMER_HOST = "status.customer.example";

/*
 * The ways into the ingress, and the HOST it is given: OneUptime's own
 * address, a customer's domain with and without TLS, and the machine's address
 * where HOST was left at localhost, which nginx takes for a customer's domain
 * and which serves all of OneUptime.
 */
const WAYS_IN = [
  { host: ONEUPTIME_HOST, configuredHost: ONEUPTIME_HOST },
  { host: CUSTOMER_HOST, configuredHost: ONEUPTIME_HOST },
  { host: CUSTOMER_HOST, configuredHost: ONEUPTIME_HOST, tls: true },
  { host: "localhost", configuredHost: "localhost" },
  { host: "192.0.2.10", configuredHost: "localhost" },
];

// Whether a way in leads to OneUptime's own server, and not to a customer's.
function leadsToOneUptimesOwn({ host, configuredHost }) {
  return host === configuredHost;
}

// Asks for an address from the page at `page`, and answers the response.
function send(nginx, { host, tls }, address, page = address) {
  return new Promise((resolve, reject) => {
    const request = (tls ? https : http).request(
      {
        host: "127.0.0.1",
        port: tls ? nginx.tlsPort : nginx.port,
        servername: host,
        rejectUnauthorized: false,
        path: sampleOf(address),
        headers: {
          Host: host,
          Referer: `https://${host}${sampleOf(page)}`,
          // curl -u <key>: as telemetry takes it.
          Authorization: `Basic ${Buffer.from(`${sampleOf("{KEY}")}:`).toString(
            "base64",
          )}`,
        },
      },
      (response) => {
        response.resume();
        response.on("end", () => {
          resolve(response);
        });
      },
    );

    request.on("error", reject);
    request.end();
  });
}

const realNginxSkipReason =
  nginxSkipReason || (hasOpenssl ? false : "openssl not on PATH");

/*
 * Runs `visit` for every address by every way in, with the services at `port`,
 * and answers { access, error }: what nginx wrote.
 */
async function logsOfEveryAddress(port, visit) {
  const certificates = makeTestCertificates();
  const logs = { access: "", error: "" };

  try {
    for (const configuredHost of [ONEUPTIME_HOST, "localhost"]) {
      const nginx = await startNginx(
        containerEnvironment(port, configuredHost),
        {
          editRendered: (config) => {
            return config.replaceAll(
              "/etc/nginx/certs/StatusPageCerts/$oneuptime_custom_domain_sni",
              certificates.good.certificate.replace(/\.crt$/, ""),
            );
          },
        },
      );

      try {
        for (const way of WAYS_IN) {
          if (way.configuredHost !== configuredHost) {
            continue;
          }

          for (const entry of addressesWithAKey) {
            await visit(nginx, way, entry);
          }

          await send(nginx, way, "/");
          await send(nginx, way, "/an-ordinary-address-by-every-way");
        }

        const ways = WAYS_IN.filter((way) => {
          return way.configuredHost === configuredHost;
        }).length;

        logs.access += await logOnceItHolds(
          nginx,
          accessLogOf(nginx),
          (log) => {
            return (
              log.split('"GET /an-ordinary-address-by-every-way HTTP').length -
                1 ===
              ways
            );
          },
          "the access log does not name the ordinary address by every way in",
        );
        logs.error += await logOnceItHolds(
          nginx,
          errorLogOf(nginx),
          () => {
            return true;
          },
          "",
        );
      } finally {
        await nginx.stop();
      }
    }
  } finally {
    certificates.cleanUp();
  }

  return logs;
}

function linesWithAKey(log) {
  return log.split("\n").filter(holdsAKey);
}

test(
  "a real nginx writes no key while the services answer, and hands each on whole",
  { skip: realNginxSkipReason, timeout: 120000 },
  async () => {
    const received = [];
    // As the App says of a page on a customer's domain.
    const appsPolicy = "strict-origin-when-cross-origin";
    const service = http.createServer((request, response) => {
      received.push(request.url);
      response.setHeader("Referrer-Policy", appsPolicy);
      response.end("ok");
    });

    await new Promise((resolve) => {
      service.listen(0, "127.0.0.1", resolve);
    });

    try {
      const { access } = await logsOfEveryAddress(
        service.address().port,
        async (nginx, way, { address }) => {
          const { headers } = await send(nginx, way, address);

          // nginx's comes after the App's, and a browser goes by the last.
          if (!leadsToOneUptimesOwn(way)) {
            assert.match(
              headers["referrer-policy"] || "",
              /(^|, )no-referrer$/,
              `${way.host}${address}`,
            );
          }
        },
      );

      assert.deepEqual(linesWithAKey(access), []);
      // The lines are there, for all but those a location writes none for.
      assert.ok(
        access.split("[REDACTED] HTTP/1.1").length - 1 >
          addressesWithAKey.length * 3,
        access,
      );
    } finally {
      service.closeAllConnections();
      service.close();
    }

    /*
     * The service still gets the key: OneUptime's own address, and the
     * machine's where HOST is localhost, hand on every one of them, twice.
     */
    assert.ok(
      received.filter(holdsAKey).length >= addressesWithAKey.length * 3,
      `the services got ${received.filter(holdsAKey).length} keys`,
    );

    // By every way, and through another location on a customer's domain.
    for (const { address, onlyOnACustomDomain } of addressesWithAKey) {
      if (onlyOnACustomDomain) {
        assert.equal(
          received.filter((url) => {
            return url === sampleOf(address);
          }).length,
          WAYS_IN.length,
          address,
        );
      }
    }
  },
);

test(
  "a real nginx writes no key while the services are down",
  { skip: realNginxSkipReason, timeout: 120000 },
  async () => {
    const [closedPort] = await reservePorts(1);
    const { access, error } = await logsOfEveryAddress(
      closedPort,
      async (
        nginx,
        way,
        { address, errorLineMayHoldIt, onlyOnACustomDomain },
      ) => {
        if (
          errorLineMayHoldIt ||
          (onlyOnACustomDomain && leadsToOneUptimesOwn(way))
        ) {
          return;
        }

        const { headers } = await send(nginx, way, address);

        // OneUptime's page for a failure says so itself (UnavailablePage).
        if (!leadsToOneUptimesOwn(way)) {
          assert.equal(
            headers["referrer-policy"],
            "no-referrer",
            `${way.host}${address}`,
          );
          // From a browser that names the page it is on all the same.
          await send(nginx, way, "/favicon.ico", address);
        }
      },
    );

    // The on-call links and the calendars have no access line, but for the one
    // of the page that says OneUptime is down.
    assert.deepEqual(linesWithAKey(access), []);
    assert.deepEqual(linesWithAKey(error), []);
    // The error log is there, for every address that holds none.
    for (const address of ["/", "/an-ordinary-address-by-every-way"]) {
      assert.equal(
        error.split(`request: "GET ${address} HTTP`).length - 1,
        WAYS_IN.length,
        error,
      );
    }
  },
);
