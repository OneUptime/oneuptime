"use strict";

// An object in an object, and so on: `levels` of them.
function nestedObject(levels) {
  let value = {};

  for (let level = 1; level < levels; level++) {
    value = { inner: value };
  }

  return value;
}

/*
 * Replies and exits at once, as a worker that fails before it launches a
 * browser does: nothing is left to close, so nothing stands between its reply
 * and its exit. The config chooses the reply, or none.
 */
process.once("message", (message) => {
  const reply = message.config.reply;

  if (reply === "none") {
    process.exit(3);
  }

  const envelope = {
    type: "oneuptime.synthetic.result",
    version: 1,
    nonce: message.nonce,
  };

  process.send(
    reply === "failure"
      ? {
          ...envelope,
          ok: false,
          error: {
            message: "Synthetic worker run directory is unavailable.",
          },
        }
      : {
          ...envelope,
          ok: true,
          result: {
            value: "replied-then-exited",
            ...(reply === "nested" ? { extra: nestedObject(3000) } : {}),
            ...(reply === "pattern" ? { extra: [/a pattern/] } : {}),
          },
        },
    () => {
      process.exit(0);
    },
  );
});
