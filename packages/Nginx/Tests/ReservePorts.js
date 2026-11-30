/**
 * Free loopback ports for real nginx test runs, reserved together so the
 * operating system cannot hand the same ephemeral port out twice: every probe
 * holds its port until all have one (two probes opened and closed one after
 * the other can receive the same port, making nginx refuse to start with
 * "a duplicate default server", #9428).
 */

const net = require("node:net");

async function reservePorts(count, host = "127.0.0.1") {
  const probes = [];

  try {
    for (let index = 0; index < count; index++) {
      const probe = net.createServer();
      probes.push(probe);

      await new Promise((resolve, reject) => {
        probe.once("error", reject);
        probe.listen(0, host, () => {
          probe.off("error", reject);
          resolve();
        });
      });
    }

    return probes.map((probe) => {
      return probe.address().port;
    });
  } finally {
    await Promise.all(
      probes.map((probe) => {
        return new Promise((resolve) => {
          if (!probe.listening) {
            resolve();
            return;
          }
          probe.close(() => {
            resolve();
          });
        });
      }),
    );
  }
}

module.exports = {
  reservePorts,
};
