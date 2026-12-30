/* The door between a script in QuickJS and its host: one import to call the host, a few exports to run a script. */
#include <stdlib.h>
#include <string.h>
#include "quickjs.h"

#define EXPORT(name) __attribute__((export_name(#name))) name

/* One of the texts or bytes that a call gives the host. */
typedef struct Part { const void *at; size_t length; } Part;
enum { MOST_PARTS = 8 };
enum { GIVES_TEXT, GIVES_BYTES, GIVES_NUMBER };

/* The size of the host's answer, or -1 minus the size of what it refuses with. ou_host_take writes that answer. */
__attribute__((import_module("ou"), import_name("call"))) extern int32_t ou_host_call(const Part *parts, int32_t count);
__attribute__((import_module("ou"), import_name("take"))) extern void ou_host_take(void *into);

/* In quickjs.c */
extern bool ou_is_prelude;
void ou_count_steps(JSContext *ctx, int steps);
int ou_steps_ahead(JSContext *ctx);
JSValue ou_throw_text(JSContext *ctx, const char *text, size_t length);
const uint8_t *ou_bytes_of(JSContext *ctx, JSValueConst value, size_t *length);
void ou_seed_context(JSContext *ctx, uint64_t seed);
JSValue ou_eval_body(JSContext *ctx, const char *text, size_t length, const char *name);
int ou_syntax_place(int *column);
static JSRuntime *runtime;
static JSContext *context;
static JSValue run_promise, begin, settle, describe;
static const char *answer;
static size_t answer_length;

/* Promises that failed with nobody listening, while the script runs until it waits for the first time. */
typedef struct Unheard { JSValue promise, reason; struct Unheard *next; } Unheard;
static Unheard *unheard;
static int has_waited;

enum { MOST_STEPS_AT_ONCE = 10000 };
static int is_out_of_steps;

static void forget(JSContext *ctx, Unheard **at) {
  Unheard *one = *at;
  *at = one->next;
  JS_FreeValue(ctx, one->promise);
  JS_FreeValue(ctx, one->reason);
  free(one);
}

static void on_rejection(JSContext *ctx, JSValueConst promise, JSValueConst reason, bool is_handled, void *opaque) {
  Unheard **at = &unheard;
  while (*at && JS_VALUE_GET_PTR((*at)->promise) != JS_VALUE_GET_PTR(promise)) at = &(*at)->next;
  if (is_handled) {
    if (*at) forget(ctx, at);
  } else if (!has_waited && !*at && (*at = calloc(1, sizeof(Unheard)))) {
    (*at)->promise = JS_DupValue(ctx, promise);
    (*at)->reason = JS_DupValue(ctx, reason);
  }
}

static void *resize_bytes(JSRuntime *of, void *opaque, void *bytes, size_t size) {
  if (size) return realloc(bytes, size);
  free(bytes);
  return NULL;
}

/* The host ends a run for which no memory is left: a script that caught that as an error would go on with none. */
void ou_no_room(void) {
  const Part name = { "no room", 7 };
  ou_host_call(&name, 1);
}

/* text(name, ...parts), bytes(name, ...parts), number(name, ...parts): what the host answers, or its error. */
static JSValue call_host(JSContext *ctx, JSValueConst this_value, int count, JSValueConst *given, int gives) {
  Part parts[MOST_PARTS];
  const char *texts[MOST_PARTS] = { NULL };
  JSValue value = JS_EXCEPTION;
  double number;
  char *answer;
  int32_t size;
  if (count > MOST_PARTS) count = MOST_PARTS;
  for (int i = 0; i < count; i++) {
    parts[i].at = ou_bytes_of(ctx, given[i], &parts[i].length);
    if (parts[i].at) continue;
    parts[i].at = texts[i] = JS_ToCStringLen(ctx, &parts[i].length, given[i]);
    if (!texts[i]) goto done;
  }
  size = ou_host_call(parts, count);
  if (gives == GIVES_NUMBER && size == sizeof(number)) {
    ou_host_take(&number);
    value = JS_NewNumber(ctx, number);
    goto done;
  }
  answer = malloc((size_t)(size < 0 ? -size - 1 : size) + 1);
  if (!answer) {
    JS_ThrowOutOfMemory(ctx);
    goto done;
  }
  ou_host_take(answer);
  if (size >= 0 && gives == GIVES_BYTES) {
    value = JS_NewUint8Array(ctx, (uint8_t *)answer, (size_t)size, resize_bytes, NULL, false);
    goto done;
  }
  value = size < 0 ? ou_throw_text(ctx, answer, (size_t)(-size - 1)) : JS_NewStringLen(ctx, answer, (size_t)size);
  free(answer);
done:
  for (int i = 0; i < count; i++) JS_FreeCString(ctx, texts[i]);
  return value;
}

/* Where a character of ASCII stands in the order of English, which is Unicode's own, a letter's two forms in one place; 0: it does
 * not count there. */
static const uint8_t places[128] = {
  0,  0,  0,  0,  0,  0,  0,  0,  0,  1,  2,  3,  4,  5,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,
  6,  12, 16, 28, 38, 29, 27, 15, 17, 18, 24, 32, 9,  8,  14, 25, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 11, 10, 33, 34, 35, 13,
  23, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 19, 26, 20, 31, 7,
  30, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 21, 36, 22, 37, 0,
};

static bool has_places(const char *text, size_t length) {
  for (size_t i = 0; i < length; i++) {
    if ((uint8_t)text[i] > 127 || !places[(uint8_t)text[i]]) return false;
  }
  return true;
}

/* order(first, second): how two texts of ASCII stand to each other in English, or undefined where the host has to look. */
static JSValue order_ascii(JSContext *ctx, JSValueConst this_value, int count, JSValueConst *given) {
  size_t lengths[2] = { 0, 0 }, i = 0, least;
  const char *first = JS_ToCStringLen(ctx, &lengths[0], given[0]);
  const char *second = first ? JS_ToCStringLen(ctx, &lengths[1], given[1]) : NULL;
  JSValue value = second ? JS_UNDEFINED : JS_EXCEPTION;
  if (second && has_places(first, lengths[0]) && has_places(second, lengths[1])) {
    int by_place = 0, by_case = 0;
    least = lengths[0] < lengths[1] ? lengths[0] : lengths[1];
    for (; i < least && !by_place; i++) {
      uint8_t a = (uint8_t)first[i], b = (uint8_t)second[i];
      by_place = (int)places[a] - (int)places[b];
      /* Of the same letter the small one comes first. */
      if (!by_case) by_case = (int)b - (int)a;
    }
    if (!by_place) by_place = (lengths[0] > lengths[1]) - (lengths[0] < lengths[1]);
    if (!by_place) by_place = by_case;
    value = JS_NewInt32(ctx, (by_place > 0) - (by_place < 0));
  }
  JS_FreeCString(ctx, first);
  JS_FreeCString(ctx, second);
  return value;
}

/* The time that a text names, for Date.parse and new Date(text). */
double ou_parse_date(const char *text, size_t length) {
  Part parts[2] = { { "date", 4 }, { text, length } };
  double time = __builtin_nan("");
  if (ou_host_call(parts, 2) == sizeof(time)) ou_host_take(&time);
  return time;
}

static void keep_answer(JSValue value) {
  if (answer) JS_FreeCString(context, answer);
  answer = JS_ToCStringLen(context, &answer_length, value);
  if (!answer) { JS_FreeValue(context, JS_GetException(context)); answer_length = 0; }
}

static void keep_error(JSValue error) {
  if (JS_IsFunction(context, describe)) {
    JSValue words = JS_Call(context, describe, JS_UNDEFINED, 1, (JSValueConst *)&error);
    keep_answer(words);
    JS_FreeValue(context, words);
  } else {
    keep_answer(error);
  }
}

static int fail(void) {
  JSValue error = JS_GetException(context);
  keep_error(error);
  JS_FreeValue(context, error);
  return 2;
}

void *EXPORT(ou_room)(int32_t size) { return malloc((size_t)size); }

static JSValue door(int gives, const char *name) { return JS_NewCFunctionMagic(context, call_host, name, 1, JS_CFUNC_generic_magic, gives); }

/* Makes the realm. The prelude is one function: it gets the doors to the host, and answers the functions that begin a run, settle
 * a waiting call and describe an error. What follows it in `after` belongs to the scripts' own scope. */
int32_t EXPORT(ou_start)(const char *prelude, int32_t length, const char *after, int32_t after_length, int32_t stack) {
  runtime = JS_NewRuntime();
  if (!runtime) return 1;
  JS_SetMaxStackSize(runtime, (size_t)stack);
  context = JS_NewContext(runtime);
  if (!context) return 1;
  JS_SetHostPromiseRejectionTracker(runtime, on_rejection, NULL);
  run_promise = begin = settle = describe = JS_UNDEFINED;
  ou_is_prelude = true;
  JSValue maker = JS_Eval(context, prelude, (size_t)length, "<prelude>", JS_EVAL_TYPE_GLOBAL);
  if (JS_IsException(maker)) return fail();
  JSValue doors[] = { door(GIVES_TEXT, "text"), door(GIVES_BYTES, "bytes"), door(GIVES_NUMBER, "number"),
                      JS_NewCFunction(context, order_ascii, "order", 2) };
  JSValue made = JS_Call(context, maker, JS_UNDEFINED, 4, (JSValueConst *)doors);
  for (int i = 0; i < 4; i++) JS_FreeValue(context, doors[i]);
  JS_FreeValue(context, maker);
  if (JS_IsException(made)) return fail();
  begin = JS_GetPropertyStr(context, made, "begin");
  settle = JS_GetPropertyStr(context, made, "settle");
  describe = JS_GetPropertyStr(context, made, "describe");
  JS_FreeValue(context, made);
  JSValue rest = JS_Eval(context, after, (size_t)after_length, "<prelude>", JS_EVAL_TYPE_GLOBAL);
  ou_is_prelude = false;
  if (JS_IsException(rest)) return fail();
  JS_FreeValue(context, rest);
  return 0;
}

/* Runs the jobs that wait. 0: the script waits for the host, 1: it returned, 2: it failed, 3: it returned nothing, 5: it took all its
 * steps. */
int32_t EXPORT(ou_pump)(void) {
  JSContext *of;
  int state;
  while ((state = JS_ExecutePendingJob(runtime, &of)) > 0) {}
  if (state < 0) JS_FreeValue(context, JS_GetException(context));
  if (is_out_of_steps) return 5;
  if (!has_waited && unheard && JS_VALUE_GET_PTR(unheard->promise) != JS_VALUE_GET_PTR(run_promise)) {
    keep_error(unheard->reason);
    return 2;
  }
  has_waited = 1;
  while (unheard) forget(context, &unheard);
  switch (JS_PromiseState(context, run_promise)) {
    case JS_PROMISE_FULFILLED: {
      JSValue value = JS_PromiseResult(context, run_promise);
      JSValue text = JS_IsUndefined(value) ? JS_UNDEFINED : JS_JSONStringify(context, value, JS_UNDEFINED, JS_UNDEFINED);
      JS_FreeValue(context, value);
      if (JS_IsException(text)) JS_FreeValue(context, JS_GetException(context));
      if (!JS_IsString(text)) { JS_FreeValue(context, text); return 3; }
      keep_answer(text);
      JS_FreeValue(context, text);
      return 1;
    }
    case JS_PROMISE_REJECTED: {
      JSValue error = JS_PromiseResult(context, run_promise);
      keep_error(error);
      JS_FreeValue(context, error);
      return 2;
    }
    default:
      return 0;
  }
}

/* Runs a script with its arguments, a JSON text. 4: it does not parse; ou_line and ou_column say where. */
int32_t EXPORT(ou_run)(char *code, int32_t length, char *args, int32_t args_length) {
  JSValue given = JS_NewStringLen(context, args, (size_t)args_length);
  JSValue begun = JS_Call(context, begin, JS_UNDEFINED, 1, (JSValueConst *)&given);
  free(args);
  JS_FreeValue(context, given);
  if (JS_IsException(begun)) return fail();
  JS_FreeValue(context, begun);
  while (unheard) forget(context, &unheard);
  has_waited = 0;
  run_promise = ou_eval_body(context, code, (size_t)length, "script");
  free(code);
  if (JS_IsException(run_promise)) {
    int column;
    run_promise = JS_UNDEFINED;
    fail();
    return is_out_of_steps ? 5 : ou_syntax_place(&column) ? 4 : 2;
  }
  return ou_pump();
}

/* The steps a script may take: every call and every turn of a loop is one. */
static int64_t steps_left, steps_taken, steps_now;

static void count_from_here(JSContext *of) {
  steps_now = steps_left < MOST_STEPS_AT_ONCE ? steps_left : MOST_STEPS_AT_ONCE;
  ou_count_steps(of, (int)steps_now);
}

static int next_steps(JSContext *of, void *opaque) {
  steps_taken += steps_now;
  steps_left -= steps_now;
  if (steps_left <= 0) return is_out_of_steps = 1;
  count_from_here(of);
  return 0;
}

/* Lets the script take so many steps; ou_steps_taken answers how many it took. */
void EXPORT(ou_steps)(int64_t steps) {
  steps_left = steps < 1 ? 1 : steps;
  steps_taken = 0;
  JS_SetInterruptHandler(runtime, next_steps, NULL);
  count_from_here(context);
}
int64_t EXPORT(ou_steps_taken)(void) { return steps_taken + steps_now - ou_steps_ahead(context); }

int32_t EXPORT(ou_line)(void) { int column; return ou_syntax_place(&column); }
int32_t EXPORT(ou_column)(void) { int column; ou_syntax_place(&column); return column; }

/* The host's answer to the call `id` that waits: a text, or, where it failed, the letter of the error's kind and its words. */
int32_t EXPORT(ou_settle)(int32_t id, int32_t has_failed, char *text, int32_t length) {
  if (has_failed) ou_throw_text(context, text, (size_t)length);
  JSValue given[] = { JS_NewInt32(context, id), JS_NewBool(context, has_failed != 0),
                      has_failed ? JS_GetException(context) : JS_NewStringLen(context, text, (size_t)length) };
  free(text);
  JSValue value = JS_Call(context, settle, JS_UNDEFINED, 3, (JSValueConst *)given);
  JS_FreeValue(context, given[2]);
  if (JS_IsException(value)) JS_FreeValue(context, JS_GetException(context));
  JS_FreeValue(context, value);
  return ou_pump();
}

const char *EXPORT(ou_answer)(void) { return answer; }
int32_t EXPORT(ou_answer_length)(void) { return (int32_t)answer_length; }

/* A copy of a prepared memory starts here: its own random numbers. */
void EXPORT(ou_seed)(int32_t high, int32_t low) { ou_seed_context(context, ((uint64_t)(uint32_t)high << 32) | (uint32_t)low); }
