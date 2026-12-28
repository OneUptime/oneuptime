/*
 * Live updates, as a server answers them through proxies that pass them on
 * (#12776): socket.io-client in the bundle (server.js), whose only user on
 * the Health landing page is What needs attention's own test of live
 * updates (Common/UI/Utils/LiveUpdatesCheck). Without it, the test's
 * connection to the made-up HOST never opens, and a healthy server is said
 * to have its live updates blocked a few seconds after the page opens.
 *
 * Every connection opens, as the server's first message comes, and stays
 * open until the page closes it - so the test, which holds it open for 70
 * seconds, finds nothing to say. Each is recorded on
 * window.__adminHealthFixture.liveUpdates (Answers.js): where it was opened,
 * over which transport, and whether it is open.
 */

function recordOf(connection) {
  const record = window.__adminHealthFixture;

  if (record && Array.isArray(record.liveUpdates)) {
    record.liveUpdates.push(connection);
  }
}

export function io(url, options = {}) {
  const listeners = new Map();
  const connection = {
    address: `${String(url).replace(/\/+$/, "")}${options.path || ""}`,
    transports: Array.isArray(options.transports) ? options.transports : [],
    isOpen: false,
    isClosed: false,
  };

  recordOf(connection);

  const emit = (event, ...args) => {
    for (const listener of listeners.get(event) || []) {
      listener(...args);
    }
  };

  const socket = {
    connected: false,
    on(event, listener) {
      listeners.set(event, [...(listeners.get(event) || []), listener]);
      return socket;
    },
    off(event, listener) {
      listeners.set(
        event,
        (listeners.get(event) || []).filter((other) => {
          return other !== listener;
        }),
      );
      return socket;
    },
    disconnect() {
      if (connection.isClosed) {
        return socket;
      }

      const wasOpen = connection.isOpen;

      connection.isClosed = true;
      connection.isOpen = false;
      socket.connected = false;

      if (wasOpen) {
        emit("disconnect", "io client disconnect");
      }

      return socket;
    },
    close() {
      return socket.disconnect();
    },
  };

  // Opened as a real connection is: once the server's first message comes.
  setTimeout(() => {
    if (connection.isClosed) {
      return;
    }

    connection.isOpen = true;
    socket.connected = true;
    emit("connect");
  }, 0);

  return socket;
}

export { io as connect };

export default io;
