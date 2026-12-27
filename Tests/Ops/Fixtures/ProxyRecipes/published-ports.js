"use strict";

/*
 * The server of ProxyRecipes.test.js, whose network the proxy under test
 * shares: it listens where Docker publishes the ingress's ports, and passes
 * each connection on to the ingress, as Docker does.
 *
 *   node published-ports.js 127.0.0.1:8080=ingress:7849 ...
 */

const net = require("net");

for (const published of process.argv.slice(2)) {
  const [from, to] = published.split("=");
  const [address, port] = from.split(":");
  const [host, target] = to.split(":");

  net
    .createServer({ allowHalfOpen: true }, (connection) => {
      const ingress = net.connect({
        host,
        family: 4,
        port: Number(target),
        allowHalfOpen: true,
      });

      connection.pipe(ingress).pipe(connection);
      connection.on("error", () => {
        ingress.destroy();
      });
      ingress.on("error", () => {
        connection.destroy();
      });
    })
    .listen(Number(port), address);
}
