const assert = require("node:assert/strict");
const net = require("node:net");
const test = require("node:test");

const { reservePorts } = require("./ReservePorts");

test("reservePorts returns distinct ephemeral ports and releases every probe afterward", async () => {
  const ports = await reservePorts(8);

  assert.equal(ports.length, 8);
  assert.equal(new Set(ports).size, 8);

  for (const port of ports) {
    assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);
  }

  // Every probe was closed, so a caller (nginx) can bind each port immediately.
  const servers = [];
  try {
    for (const port of ports) {
      const server = net.createServer();
      servers.push(server);
      await new Promise((resolve, reject) => {
        server.once("error", reject);
        server.listen(port, "127.0.0.1", () => {
          server.off("error", reject);
          resolve();
        });
      });
    }
  } finally {
    await Promise.all(
      servers.map((server) => {
        return new Promise((resolve) => {
          if (!server.listening) {
            resolve();
            return;
          }
          server.close(() => {
            resolve();
          });
        });
      }),
    );
  }
});

test("reservePorts returns an empty list for count 0", async () => {
  assert.deepEqual(await reservePorts(0), []);
});
