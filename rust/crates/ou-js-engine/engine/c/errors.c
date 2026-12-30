/* The other errors in the words of V8, what a script's last match was, and what the door to the host needs.
 * Part of quickjs.c, which includes it. */

/* ---- Errors of the engine's own functions ---- */

/* V8 defines the stack before the message. */
static void ou_finish_error(JSContext *ctx, JSValue error, JSValue message, bool add_backtrace)
{
    const int flags = JS_PROP_WRITABLE | JS_PROP_CONFIGURABLE;
    JS_DefinePropertyValue(ctx, error, JS_ATOM_stack, JS_UNDEFINED, flags);
    if (!JS_IsException(message))
        JS_DefinePropertyValue(ctx, error, JS_ATOM_message, message, flags);
    if (add_backtrace)
        build_backtrace(ctx, error, JS_UNDEFINED, NULL, 0, 0, 0);
}

static JSValue ou_wrong_receiver(JSContext *ctx, JSValueConst value, int class_id)
{
    if (class_id >= JS_CLASS_UINT8C_ARRAY && class_id <= JS_CLASS_FLOAT64_ARRAY)
        return ou_error(ctx, JS_TYPE_ERROR, "this is not a typed array.");
    return ou_error(ctx, JS_TYPE_ERROR, "Method %m called on incompatible receiver %v", value);
}

static JSValue ou_to_object(JSContext *ctx, JSValueConst value)
{
    /* V8 names these, and not the others. */
    static const char *const named[] = { "concat", "find", "findIndex", "findLast", "findLastIndex", "indexOf", "forEach", "filter", "map", "every", "some", "reduce", "reduceRight" };
    DynBuf method;
    bool is_named = false;
    js_dbuf_init(ctx, &method);
    ou_put_method(ctx, &method);
    dbuf_putc(&method, '\0');
    if (!dbuf_error(&method) && !strncmp((const char *)method.buf, "Array.prototype.", 16)) {
        for (int i = 0; i < countof(named) && !is_named; i++)
            is_named = !strcmp((const char *)method.buf + 16, named[i]);
    }
    dbuf_free(&method);
    if (is_named)
        return ou_error(ctx, JS_TYPE_ERROR, "%m called on null or undefined");
    return ou_error(ctx, JS_TYPE_ERROR, "Cannot convert undefined or null to object");
}

/* Reading a date with a method of another value: V8 has two ways to say it. */
static JSValue ou_not_a_date(JSContext *ctx, JSValueConst value)
{
    JSStackFrame *sf = ctx->rt->current_stack_frame;
    const char *name = sf ? JS_ToCString(ctx, ou_name_of(ctx, sf->cur_func)) : NULL;
    bool is_read = name && (!strncmp(name, "get", 3) || !strcmp(name, "valueOf")) && strcmp(name, "getYear");
    JS_FreeCString(ctx, name);
    if (is_read)
        return ou_error(ctx, JS_TYPE_ERROR, "this is not a Date object.");
    return ou_wrong_receiver(ctx, value, JS_CLASS_DATE);
}

/* Function.prototype.call and apply of what is no function. */
static JSValue ou_called_on(JSContext *ctx, const char *method, JSValueConst value)
{
    return ou_error(ctx, JS_TYPE_ERROR, "Function.prototype.%s was called on %v, which is %s %a and not a function", method, value,
                    JS_IsObject(value) ? "an" : "a", js_operator_typeof(ctx, value));
}

static int ou_to_index(JSContext *ctx, uint64_t *out, JSValueConst value, const char *words)
{
    int64_t number;
    *out = 0;
    if (JS_ToInt64Sat(ctx, &number, value))
        return -1;
    if (number < 0 || number > MAX_SAFE_INTEGER) {
        ou_error(ctx, JS_RANGE_ERROR, words, value);
        return -1;
    }
    *out = number;
    return 0;
}

/* A private field of what is no object. */
static JSValue ou_no_private(JSContext *ctx, JSValueConst value, JSValueConst name, const char *words, const char *words_of_nothing)
{
    JSValue text;
    JSAtom atom;
    if (JS_VALUE_GET_TAG(name) != JS_TAG_SYMBOL)
        return JS_ThrowTypeErrorNotASymbol(ctx);
    /* Its name without "Symbol(...)" around it. */
    text = JS_AtomToString(ctx, js_symbol_to_atom(ctx, name));
    atom = JS_ValueToAtom(ctx, text);
    JS_FreeValue(ctx, text);
    if (ou_is_nullish(value))
        ou_error(ctx, JS_TYPE_ERROR, words_of_nothing, value, atom);
    else
        ou_error(ctx, JS_TYPE_ERROR, words, atom);
    JS_FreeAtom(ctx, atom);
    return JS_EXCEPTION;
}

/* super() of a class whose parent makes no objects: "class A extends null". */
static JSValue ou_not_a_parent(JSContext *ctx, JSValueConst parent, JSValueConst class)
{
    JSStackFrame *sf = ctx->rt->current_stack_frame;
    JSValueConst name = ou_name_of(ctx, parent);
    if (!sf || !JS_GetFunctionBytecode(sf->cur_func) || !JS_GetFunctionBytecode(sf->cur_func)->is_derived_class_constructor)
        return ou_not_a_constructor(ctx, parent, false);
    class = ou_name_of(ctx, sf->cur_func);
    return ou_error(ctx, JS_TYPE_ERROR, JS_IsEmptyString(class) ? "Super constructor %s%v of anonymous class is not a constructor" : "Super constructor %s%v of %v is not a constructor",
                    JS_IsEmptyString(name) ? "null" : "", name, class);
}

/* The name of the class whose private method is called on something else. */
static JSValueConst ou_class_of_method(JSContext *ctx, JSValueConst method)
{
    JSObject *p = JS_VALUE_GET_TAG(method) == JS_TAG_OBJECT ? JS_VALUE_GET_OBJ(method) : NULL;
    JSValueConst class;
    if (!p || !js_class_has_bytecode(p->class_id) || !p->u.func.home_object)
        return JS_UNDEFINED;
    class = JS_MKPTR(JS_TAG_OBJECT, p->u.func.home_object);
    if (p->u.func.home_object->class_id != JS_CLASS_BYTECODE_FUNCTION)
        class = ou_stored(ctx, class, JS_ATOM_constructor);
    return ou_stored(ctx, class, JS_ATOM_name);
}

/* ---- Regular expressions ---- */

/* Whether every \p of a pattern stands in a class. */
static bool ou_is_in_class(const char *pattern, size_t length)
{
    int depth = 0;
    for (size_t i = 0; i < length; i++) {
        if (pattern[i] == '\\') {
            i++;
            if (!depth && i < length && (pattern[i] == 'p' || pattern[i] == 'P'))
                return false;
        } else if (pattern[i] == '[') {
            depth++;
        } else if (pattern[i] == ']' && depth) {
            depth--;
        }
    }
    return true;
}

static const char *ou_regexp_words(const char *pattern, size_t length, const char *words)
{
    static const char *const table[][2] = {
        { "expecting ')'", "Unterminated group" },
        { "unexpected end", "Unterminated character class" },
        { "nothing to repeat", "Nothing to repeat" },
        { "invalid group name", "Invalid capture group name" },
        { "expecting group name", "Invalid named reference" },
        { "duplicate group name", "Duplicate capture group name" },
        { "group name not defined", "Invalid named capture referenced" },
        { "invalid group", "Invalid group" },
        { "expecting ':'", "Invalid group" },
        { "invalid modifiers", "Repeated flag in flag group" },
        { "duplicate modifier", "Repeated flag in flag group" },
        { "invalid class range", "Range out of order in character class" },
        { "invalid repetition count", "numbers out of order in {} quantifier" },
        { "extraneous characters at the end", "Unmatched ')'" },
        { "syntax error", "Lone quantifier brackets" },
        { "malformed unicode char", "Invalid Unicode escape" },
        { "invalid escape sequence", "Invalid escape" },
        { "invalid decimal escape", "Invalid decimal escape" },
        { "back reference out of range", "Invalid escape" },
        { "unknown unicode", "Invalid property name" },
        { "expecting '{' after \\p", "Invalid property name" },
        { "expecting '}'", "Invalid property name" },
        { "invalid class set operation", "Invalid set operation in character class" },
        { "invalid character in class", "Invalid character in character class" },
        { "invalid operation", "Invalid character class" },
        { "negated character class with strings", "Negated character class may contain strings" },
        { "too many captures", "Too many captures" },
        { "too many", "Regular expression too large" },
        { "stack overflow", "Regular expression too large" },
    };
    size_t slashes = 0;
    while (slashes < length && pattern[length - 1 - slashes] == '\\')
        slashes++;
    if (slashes % 2 == 1)
        return "\\ at end of pattern";
    if (!strncmp(words, "invalid modifiers", 17) && strstr(pattern, "(?-:"))
        return "Invalid flag group";
    for (int i = 0; i < countof(table); i++) {
        if (strncmp(words, table[i][0], strlen(table[i][0])))
            continue;
        if (!strcmp(table[i][1], "Invalid property name") && ou_is_in_class(pattern, length))
            return "Invalid property name in character class";
        return table[i][1];
    }
    return words;
}

static JSValue ou_regexp_error(JSContext *ctx, JSValueConst pattern, JSValueConst flags, const char *words)
{
    size_t length;
    const char *text;
    JSValue answer;
    if (!strncmp(words, "out of memory", 13))
        return JS_ThrowOutOfMemory(ctx);
    text = JS_ToCStringLen(ctx, &length, pattern);
    if (!text)
        return JS_EXCEPTION;
    answer = ou_error(ctx, JS_SYNTAX_ERROR, "Invalid regular expression: /%v/%v: %s", pattern,
                      JS_IsUndefined(flags) ? JS_AtomToString(ctx, JS_ATOM_empty_string) : flags, ou_regexp_words(text, length, words));
    JS_FreeCString(ctx, text);
    return answer;
}

/* ---- The other messages ---- */

/* V8's words for a text of the engine that takes the same values; %m is the native function that runs. */
static const char *ou_text(const char *fmt)
{
    static const char *const table[][2] = {
        { "cannot convert BigInt to number", "Cannot convert a BigInt value to a number" },
        { "bigint argument with unary +", "Cannot convert a BigInt value to a number" },
        { "cannot convert symbol to number", "Cannot convert a Symbol value to a number" },
        { "cannot convert symbol to string", "Cannot convert a Symbol value to a string" },
        { "cannot convert object to primitive value", "Cannot convert object to primitive value" },
        { "cannot convert to object", "Cannot convert undefined or null to object" },
        { "BigInt division by zero", "Division by zero" },
        { "BigInt negative exponent", "Exponent must be positive" },
        { "BigInt operands are forbidden for >>>", "BigInts have no unsigned right shift, use >> instead" },
        { "BigInt values are forbidden in JSON.stringify", "Do not know how to serialize a BigInt" },
        { "BigInt is too large to allocate", "Maximum BigInt size exceeded" },
        { "BigInt is too large", "Maximum BigInt size exceeded" },
        { "circular prototype chain", "Cyclic __proto__ value" },
        { "empty array", "Reduce of empty array with no initial value" },
        { "empty iterator", "Reduce of a done iterator with no initial value" },
        { "invalid array length", "Invalid array length" },
        { "invalid string length", "Invalid string length" },
        { "string too long", "Invalid string length" },
        { "Date value is NaN", "Invalid time value" },
        { "bad normalization form", "The normalization form should be one of NFC, NFD, NFKC, NFKD." },
        { "cannot invoke a running generator", "Generator is already running" },
        { "cannot invoke a running iterator", "Generator is already running" },
        { "RegExp exec method must return an object or null", "RegExp exec method returned something other than an Object or null" },
        { "iterator does not have a throw method", "The iterator does not provide a 'throw' method." },
        { "unsupported reference to 'super'", "Unsupported reference to 'super'" },
        { "object is not extensible", "Cannot define property, object is not extensible" },
        { "immutable prototype object 'Object.prototype' cannot have its prototype set", "Immutable prototype object 'Object.prototype' cannot have their prototype set" },
        { "revoked proxy", "Cannot perform an operation on a proxy that has been revoked" },
        { "abstract class not constructable", "Abstract class Iterator not directly constructable" },
        { "constructor requires 'new'", "Constructor %m requires 'new'" },
        { "invalid value used as WeakMap key", "Invalid value used as weak map key" },
        { "invalid array buffer max length", "Invalid array buffer max length" },
        { "invalid array buffer length", "Array buffer allocation failed" },
        { "invalid byteOffset or byteLength", "Invalid DataView length" },
        { "out of bounds", "Offset is outside the bounds of the DataView" },
        { "ArrayBuffer is detached", "Cannot perform %m on a detached ArrayBuffer" },
    };
    for (int i = 0; i < countof(table); i++)
        if (!strcmp(fmt, table[i][0]))
            return table[i][1];
    return fmt;
}

static void ou_words_of(JSContext *ctx, char *buf, size_t size, const char *fmt, va_list ap)
{
    const char *words = ou_text(fmt), *method = strstr(words, "%m");
    DynBuf out;
    if (!method) {
        vsnprintf(buf, size, words, ap);
        return;
    }
    js_dbuf_init(ctx, &out);
    dbuf_put(&out, (const uint8_t *)words, method - words);
    ou_put_method(ctx, &out);
    ou_put(&out, method + 2);
    dbuf_putc(&out, '\0');
    snprintf(buf, size, "%s", dbuf_error(&out) ? fmt : (const char *)out.buf);
    dbuf_free(&out);
}

/* ---- What the host's door needs ---- */

/* Throws an error of the host: a letter for its kind, then its words. */
JSValue ou_throw_text(JSContext *ctx, const char *text, size_t length)
{
    const char kind = length ? *text : 'E';
    DynBuf out;
    js_dbuf_init(ctx, &out);
    if (length)
        dbuf_put(&out, (const uint8_t *)text + 1, length - 1);
    return ou_throw(ctx, kind == 'T' ? JS_TYPE_ERROR : kind == 'R' ? JS_RANGE_ERROR : kind == 'S' ? JS_SYNTAX_ERROR : JS_PLAIN_ERROR, &out);
}

/* The bytes of a typed array or an ArrayBuffer; NULL for everything else. */
const uint8_t *ou_bytes_of(JSContext *ctx, JSValueConst value, size_t *length)
{
    JSObject *p;
    if (JS_VALUE_GET_TAG(value) != JS_TAG_OBJECT)
        return NULL;
    p = JS_VALUE_GET_OBJ(value);
    if (is_typed_array(p->class_id) && !typed_array_is_oob(p)) {
        *length = (size_t)p->u.array.count << typed_array_size_log2(p->class_id);
        return p->u.array.u.uint8_ptr ? p->u.array.u.uint8_ptr : (const uint8_t *)"";
    }
    return NULL;
}

JSValue ou_eval_body(JSContext *ctx, const char *text, size_t length, const char *name)
{
    ou_syntax_line = 0;
    ou_is_body = true;
    JSValue answer = __JS_EvalInternal(ctx, ctx->global_obj, text, length, name, 1, JS_EVAL_TYPE_GLOBAL | JS_EVAL_FLAG_ASYNC, -1);
    ou_is_body = false;
    return answer;
}

/* The place of the last syntax error; 0 without one. */
int ou_syntax_place(int *column)
{
    *column = ou_syntax_column;
    return ou_syntax_line;
}

/* How many steps the script takes until the host is asked again. */
void ou_count_steps(JSContext *ctx, int steps) { ctx->interrupt_counter = steps; }
int ou_steps_ahead(JSContext *ctx) { return ctx->interrupt_counter; }

/* A copy of a prepared memory starts with its own random numbers. */
void ou_seed_context(JSContext *ctx, uint64_t seed) { ctx->random_state = seed ? seed : 1; }
