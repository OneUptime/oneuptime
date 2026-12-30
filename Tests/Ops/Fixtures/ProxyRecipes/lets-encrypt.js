"use strict";

/*
 * Let's Encrypt's address for ProxyRecipes.test.js: hands each request to
 * Pebble, Let's Encrypt's own small server for tests, whose directory is at
 * /dir rather than /directory.
 */

const fs = require("fs");
const https = require("https");

https
  .createServer(
    {
      cert: fs.readFileSync("/certificates/acme-v02.api.letsencrypt.org.crt"),
      key: fs.readFileSync("/certificates/acme-v02.api.letsencrypt.org.key"),
    },
    (request, response) => {
      const passedOn = https.request(
        {
          host: "pebble",
          port: 14000,
          path: request.url === "/directory" ? "/dir" : request.url,
          method: request.method,
          headers: request.headers,
          rejectUnauthorized: false,
        },
        (answer) => {
          response.writeHead(answer.statusCode, answer.headers);
          answer.pipe(response);
        },
      );

      passedOn.on("error", () => {
        response.destroy();
      });
      request.pipe(passedOn);
    },
  )
  .listen(443);
