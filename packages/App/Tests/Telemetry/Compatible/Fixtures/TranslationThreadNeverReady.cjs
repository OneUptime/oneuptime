"use strict";

// A translation thread whose start hangs: it never says it is ready.

setInterval(() => {
  // Alive, and never ready.
}, 1000);
