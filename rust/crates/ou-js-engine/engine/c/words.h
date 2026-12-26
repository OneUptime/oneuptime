/* What the changed places of quickjs.c call in messages.c, errors.c, json.c, regexp.c, search.c and syntax.c. */
static JSValue ou_error(JSContext *ctx, JSErrorEnum kind, const char *fmt, ...);
static int ou_error_or_false(JSContext *ctx, int flags, const char *fmt, ...);
static void ou_words_of(JSContext *ctx, char *buf, size_t size, const char *fmt, va_list ap);
static JSValueConst ou_name_of(JSContext *ctx, JSValueConst function);
static JSValue ou_not_a_parent(JSContext *ctx, JSValueConst parent, JSValueConst class);
static JSValue ou_no_private(JSContext *ctx, JSValueConst value, JSValueConst name, const char *words, const char *words_of_nothing);
static JSValue ou_not_a_date(JSContext *ctx, JSValueConst value);
static JSValue ou_called_on(JSContext *ctx, const char *method, JSValueConst value);
static int ou_to_index(JSContext *ctx, uint64_t *out, JSValueConst value, const char *words);
static void ou_finish_error(JSContext *ctx, JSValue error, JSValue message, bool add_backtrace);
static void ou_put_value(JSContext *ctx, DynBuf *out, JSValueConst value);
static void ou_put_method(JSContext *ctx, DynBuf *out);
static JSValue ou_not_a_function(JSContext *ctx, JSValueConst value, bool is_call);
static JSValue ou_not_a_constructor(JSContext *ctx, JSValueConst value, bool is_call);
static JSValue ou_not_iterable(JSContext *ctx, JSValueConst value, bool is_async);
static JSValue ou_cannot_destructure(JSContext *ctx, JSValueConst value);
static JSValue ou_wrong_receiver(JSContext *ctx, JSValueConst value, int class_id);
static JSValue ou_circular(JSContext *ctx, JSValueConst stack, JSValueConst value);
static JSValue ou_to_object(JSContext *ctx, JSValueConst value);
static JSValueConst ou_class_of_method(JSContext *ctx, JSValueConst method);
static JSValue ou_regexp_error(JSContext *ctx, JSValueConst pattern, JSValueConst flags, const char *words);
static void ou_json_error(JSContext *ctx, const char *text, size_t length);
static bool ou_is_nullish(JSValueConst value);
static JSValue js_function_toString(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv);
static JSValue js_promise_constructor(JSContext *ctx, JSValueConst new_target, int argc, JSValueConst *argv);
struct JSParseState;
struct StringBuffer;
static void ou_syntax_error(struct JSParseState *s, const char *fmt, va_list ap);
static int ou_syntax(struct JSParseState *s, const uint8_t *at, const char *fmt, ...);
static int ou_ends_target(struct JSParseState *s, const uint8_t *at, int close);
static bool ou_is_past_unicode(const uint8_t *at);
/* Where the parameters of a function that is made of texts have to end in its source. 0: no such function is read. */
static size_t ou_parameters_end;
static size_t ou_utf8_length(JSValueConst text);
static size_t ou_take_parameters_end(struct JSParseState *s, const uint8_t *function);
static int ou_ends_parameters(struct JSParseState *s, size_t end);
static int ou_ends_made_function(struct JSParseState *s, size_t is_made);
static int ou_no_label(struct JSParseState *s, JSAtom name, bool is_continue);
static const uint8_t *ou_before(struct JSParseState *s, JSAtom name);
static void ou_note_place(struct JSParseState *s, const uint8_t *at);
static void ou_literal_flags(JSContext *ctx);
static void ou_find_private(JSContext *ctx, JSAtom name);
static const uint8_t *ou_script, *ou_script_end;      /* the text that is parsed */
static bool ou_is_body;                               /* the next text is the body of a function */
static int ou_syntax_line, ou_syntax_column;
/* The arrays that are joined to texts at the moment, the innermost first. */
typedef struct OuJoin { JSObject *p; struct OuJoin *up; } OuJoin;
static OuJoin *ou_joins;
/* While the prelude is read: its functions keep no source. */
bool ou_is_prelude;
double ou_parse_date(const char *text, size_t length);
/* How deep a value may nest that JSON.stringify writes: it compares each level with all around it. */
enum { OU_MOST_LEVELS = 10000 };
/* Room on the stack that is counted, for a function that calls itself through few others. What the compiler keeps of its calls is
 * on the stack of the machine, which is not counted and would be full first: that ends the run, and the script can catch no error. */
#define OU_TAKE_STACK(bytes) \
  char taken_stack[bytes]; \
  __asm__ volatile("" : : "r"(taken_stack) : "memory")
/* The same for a function that parses. It looks ahead, and without room for that it would read on at a wrong place. */
#define OU_PARSER_STACK(s, bytes) \
  OU_TAKE_STACK(bytes); \
  if (js_check_stack_overflow((s)->ctx->rt, 4000)) { \
    JS_ThrowStackOverflow((s)->ctx); \
    return -1; \
  }
void ou_no_room(void);
static void ou_keep_match(JSContext *ctx, JSValueConst input, uint8_t **capture, int count, const uint8_t *from, int shift);
static struct JSRegExp *ou_plain_splitter(JSContext *ctx, JSValueConst rx, JSValueConst constructor);
static int ou_find_match(JSContext *ctx, struct JSRegExp *re, JSString *text, int at);
static int ou_put_replacement(JSContext *ctx, struct StringBuffer *out, JSValueConst rep, JSValueConst text, uint8_t **capture,
                              const uint8_t *code, const uint8_t *from, int shift);
static int string_indexof(JSString *text, JSString *part, int from);
static int ou_last_index(JSString *text, JSString *part, int from);
static char *ou_gather_words(JSContext *ctx, const char *pattern, size_t *length, int flags);
static JSValue ou_last_match(JSContext *ctx, JSValueConst this_val, int magic);
static JSValue ou_ignore(JSContext *ctx, JSValueConst this_val, JSValueConst value, int magic);
