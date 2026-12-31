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
  ROUTES_WITHOUT_A_KEY,
  ROUTES_WITH_A_KEY,
  holdsAKey,
  listAddressesWithAKey,
  listUnknownServiceAddresses,
  readPagesWithAParameter,
  readServiceAddresses,
  readTokenPages,
  sampleOf,
  withoutRustTests,
} = require("./AddressesWithAKey");
const {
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

    for (const { address, errorLineMayHoldIt } of addressesWithAKey) {
      const location = resolveNestedLocation(locations, pathOf(address));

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
      const location = resolveNestedLocation(locations, pathOf(address));

      assert.ok(
        !isSilent(location),
        `${nameOf(serverBlock)}: ${address} lands in location ${location.spec}, where nobody sees why it failed`,
      );
    }

    const serving = new Set(
      addressesWithAKey.map(({ address }) => {
        return resolveNestedLocation(locations, pathOf(address)).spec;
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
        assert.deepEqual(
          handsOn(location.body),
          handsOn(outer.body),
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

function send(nginx, { host, tls }, address) {
  const sample = sampleOf(address);

  return new Promise((resolve, reject) => {
    const request = (tls ? https : http).request(
      {
        host: "127.0.0.1",
        port: tls ? nginx.tlsPort : nginx.port,
        servername: host,
        rejectUnauthorized: false,
        path: sample,
        headers: {
          Host: host,
          Referer: `https://${host}${sample}`,
          // curl -u <key>: as telemetry takes it.
          Authorization: `Basic ${Buffer.from(`${sampleOf("{KEY}")}:`).toString(
            "base64",
          )}`,
        },
      },
      (response) => {
        response.resume();
        response.on("end", () => {
          resolve(response.statusCode);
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
 * Sends every address by every way in, to services at `port`, and answers
 * { access, error }: what nginx wrote. `mayBeSent` picks the addresses.
 */
async function logsOfEveryAddress(port, mayBeSent) {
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
            if (mayBeSent(entry)) {
              await send(nginx, way, entry.address);
            }
          }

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
    const service = http.createServer((request, response) => {
      received.push(request.url);
      response.end("ok");
    });

    await new Promise((resolve) => {
      service.listen(0, "127.0.0.1", resolve);
    });

    try {
      const { access } = await logsOfEveryAddress(
        service.address().port,
        () => {
          return true;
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
  },
);

test(
  "a real nginx writes no key while the services are down",
  { skip: realNginxSkipReason, timeout: 120000 },
  async () => {
    const [closedPort] = await reservePorts(1);
    const { access, error } = await logsOfEveryAddress(
      closedPort,
      ({ errorLineMayHoldIt }) => {
        return !errorLineMayHoldIt;
      },
    );

    // The on-call links and the calendars have no access line, but for the one
    // of the page that says OneUptime is down.
    assert.deepEqual(linesWithAKey(access), []);
    assert.deepEqual(linesWithAKey(error), []);
    // The error log is there, for every address that holds none.
    assert.equal(
      error.split('request: "GET /an-ordinary-address-by-every-way HTTP')
        .length - 1,
      WAYS_IN.length,
      error,
    );
  },
);
