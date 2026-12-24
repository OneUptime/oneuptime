// The doors to the host. text(name, ...parts), bytes(name, ...parts) and number(name, ...parts) ask it for something and get
// the answer at once, or the host's error. What takes time goes through `later`, and the host settles it by its number.
// Nothing here is a limit: the host counts and refuses, because a script can change everything it finds.
const { parse, stringify } = JSON;
const { defineProperty, freeze, getOwnPropertyDescriptor } = Object;

const waiting = new Map();
let calls = 0;

function later(name, ...parts) {
  const id = ++calls;
  return new Promise((resolve, reject) => {
    text(name, id, ...parts);
    waiting.set(id, [resolve, reject]);
  });
}

function settle(id, hasFailed, value) {
  const call = waiting.get(id);
  waiting.delete(id);
  if (call) call[hasFailed ? 1 : 0](value);
}

// What stands where a script finds it, and stays there.
function constant(name, value) {
  defineProperty(globalThis, name, { value, writable: false, enumerable: false, configurable: false });
}

// Adds members to an object as the language's own stand there: nobody meets them in a loop.
function add(target, members) {
  for (const name of Reflect.ownKeys(members)) {
    defineProperty(target, name, { ...getOwnPropertyDescriptor(members, name), enumerable: false });
  }
  return target;
}

function begin(args) {
  constant('args', parse(args));
}

const NOTHING_SAID = 'Sandbox script failed';

// The words for what a script threw.
function describe(error) {
  const kind = typeof error;
  if (kind === 'string') return error || NOTHING_SAID;
  if (error === null || !['object', 'function', 'symbol'].includes(kind)) return NOTHING_SAID;
  const message = kind === 'symbol' ? undefined : error.message;
  if (['string', 'number', 'boolean', 'bigint'].includes(typeof message)) return String(message) || NOTHING_SAID;
  return error instanceof Error ? NOTHING_SAID : `The script threw an object that is not an Error: ${shown(error)}`;
}

globalThis.global = globalThis;
delete globalThis.performance;
delete globalThis.InternalError;
delete globalThis.queueMicrotask;
delete globalThis[Symbol.toStringTag];

function shown(value) {
  try {
    return typeof value === 'object' ? stringify(value) : String(value);
  } catch {
    return String(value);
  }
}

constant('console', freeze({
  log: (...values) => {
    text('log', values.map(shown).join(' '));
  },
}));

const CODE_ASKS = 3;

constant('oneuptime', freeze({
  captureMetric: (name, value, attributes) => {
    if (typeof name !== 'string' || name.length === 0) return;
    if (typeof value !== 'number' || Number.isNaN(value)) return;
    text('metric', name, value, attributes ? stringify(attributes) : '');
  },
  getTotpCode: async (name) => {
    for (let asked = 0; asked < CODE_ASKS; asked++) {
      const answer = parse(text('code', typeof name === 'string' ? name : ''));
      if (answer.code) return answer.code;
      await sleepFor(answer.wait);
    }
    throw new Error(text('no code'));
  },
}));

// The delay of a timer: what is no number is none. The host holds it to the script's time limit.
function sleepFor(delay) {
  const milliseconds = Number(delay || 0);
  return later('sleep', Number.isFinite(milliseconds) ? Math.max(0, milliseconds) : 0);
}

const timers = new WeakMap();

// A timer past the hundred that may wait is dropped, as Node.js's sandbox drops it.
function setTimeout(callback, delay, ...args) {
  if (typeof callback !== 'function') throw new TypeError('setTimeout callback must be a function');
  const timer = {};
  const slept = sleepFor(delay);
  timers.set(timer, calls);
  slept.then(() => {
    if (timers.delete(timer)) callback(...args);
  }, () => timers.delete(timer));
  return timer;
}

function clearTimeout(timer) {
  const id = timers.get(timer);
  if (id === undefined) return;
  timers.delete(timer);
  if (waiting.delete(id)) text('wake', id);
}

async function sleep(delay) {
  await sleepFor(delay);
}

constant('setTimeout', setTimeout);
constant('clearTimeout', clearTimeout);
constant('sleep', sleep);
