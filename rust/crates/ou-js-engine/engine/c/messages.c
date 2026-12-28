/* What errors say of a script's own expressions, in the words of V8: "o.items is not iterable". The engine keeps the source
 * of every function, and what failed is found again in it. Part of quickjs.c, which includes it. */

/* ---- Values in messages ---- */

static void ou_put(DynBuf *out, const char *text) { dbuf_putstr(out, text); }

static void ou_put_string(JSContext *ctx, DynBuf *out, JSValueConst value)
{
    size_t length;
    const char *text = JS_ToCStringLen(ctx, &length, value);
    if (text) {
        dbuf_put(out, (const uint8_t *)text, length);
        JS_FreeCString(ctx, text);
    } else {
        JS_FreeValue(ctx, JS_GetException(ctx));
    }
}

static void ou_put_atom(JSContext *ctx, DynBuf *out, JSAtom atom)
{
    JSValue value = JS_AtomToValue(ctx, atom);
    if (JS_VALUE_GET_TAG(value) == JS_TAG_SYMBOL) {
        JSValue description = JS_AtomToString(ctx, atom);
        ou_put(out, "Symbol(");
        ou_put_string(ctx, out, description);
        ou_put(out, ")");
        JS_FreeValue(ctx, description);
    } else {
        ou_put_string(ctx, out, value);
    }
    JS_FreeValue(ctx, value);
}

/* A property of the object itself, without running a getter or a proxy; JS_UNINITIALIZED when it has none. */
static JSValueConst ou_own(JSContext *ctx, JSObject *p, JSAtom name)
{
    JSProperty *pr;
    JSShapeProperty *prs = find_own_property(&pr, p, name);
    if (prs && (prs->flags & JS_PROP_TMASK) == JS_PROP_AUTOINIT) {
        /* A function of the engine is made when it is read for the first time. */
        if (JS_AutoInitProperty(ctx, p, name, pr, prs)) {
            JS_FreeValue(ctx, JS_GetException(ctx));
            return JS_UNDEFINED;
        }
        prs = find_own_property(&pr, p, name);
    }
    if (!prs)
        return JS_UNINITIALIZED;
    return (prs->flags & JS_PROP_TMASK) == JS_PROP_NORMAL ? pr->u.value : JS_UNDEFINED;
}

/* The same of the object or of what it inherits from. */
static JSValueConst ou_stored(JSContext *ctx, JSValueConst value, JSAtom name)
{
    JSObject *p = JS_VALUE_GET_TAG(value) == JS_TAG_OBJECT ? JS_VALUE_GET_OBJ(value) : NULL;
    for (int depth = 0; p && depth < 1000; depth++) {
        value = ou_own(ctx, p, name);
        if (!JS_IsUninitialized(value))
            return value;
        p = p->shape->proto;
    }
    return JS_UNDEFINED;
}

static JSValueConst ou_name_of(JSContext *ctx, JSValueConst function)
{
    JSValueConst name = ou_stored(ctx, function, JS_ATOM_name);
    return JS_IsString(name) ? name : JS_AtomToString(ctx, JS_ATOM_empty_string);
}

static bool ou_is_native(JSValueConst value, JSCFunction *function)
{
    JSObject *p;
    if (JS_VALUE_GET_TAG(value) != JS_TAG_OBJECT)
        return false;
    p = JS_VALUE_GET_OBJ(value);
    return p->class_id == JS_CLASS_C_FUNCTION && p->u.cfunc.c_function.generic == function;
}

static bool ou_is_nullish(JSValueConst value) { return JS_IsNull(value) || JS_IsUndefined(value); }

static JSValue js_object_toString(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv);
static JSValue js_error_toString(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv);

/* What V8 prints for a value inside a message. */
static void ou_put_value(JSContext *ctx, DynBuf *out, JSValueConst value)
{
    JSObject *p;
    JSValueConst to_string, other;
    JSAtom name;

    switch (JS_VALUE_GET_NORM_TAG(value)) {
    case JS_TAG_SYMBOL:
        name = js_symbol_to_atom(ctx, js_dup(value));
        ou_put_atom(ctx, out, name);
        JS_FreeAtom(ctx, name);
        return;
    case JS_TAG_OBJECT:
        break;
    default:
        ou_put_string(ctx, out, value);
        return;
    }
    p = JS_VALUE_GET_OBJ(value);
    if (JS_IsFunction(ctx, value) && p->class_id != JS_CLASS_PROXY) {
        JSValue text = js_function_toString(ctx, value, 0, NULL);
        if (JS_IsException(text)) {
            JS_FreeValue(ctx, JS_GetException(ctx));
            ou_put(out, "function");
        } else {
            size_t length, at = out->size;
            const char *source = JS_ToCStringLen(ctx, &length, text);
            if (source && length > 128) {
                dbuf_put(out, (const uint8_t *)source, 111);
                ou_put(out, "...<omitted>...");
                dbuf_put(out, (const uint8_t *)source + length - 2, 2);
            } else if (source) {
                dbuf_put(out, (const uint8_t *)source, length);
            }
            (void)at;
            JS_FreeCString(ctx, source);
            JS_FreeValue(ctx, text);
        }
        return;
    }
    to_string = ou_stored(ctx, value, JS_ATOM_toString);
    if (p->class_id == JS_CLASS_ERROR || ou_is_native(to_string, js_error_toString)) {
        JSValueConst message = ou_stored(ctx, value, JS_ATOM_message);
        other = ou_stored(ctx, value, JS_ATOM_name);
        if (JS_IsUndefined(other))
            ou_put(out, "Error");
        else
            ou_put_string(ctx, out, other);
        if (JS_IsString(message) && !JS_IsEmptyString(message)) {
            if (!JS_IsEmptyString(other))
                ou_put(out, ": ");
            ou_put_string(ctx, out, message);
        }
        return;
    }
    if (ou_is_native(to_string, js_object_toString)) {
        other = ou_stored(ctx, value, JS_ATOM_constructor);
        if (JS_IsFunction(ctx, other)) {
            other = ou_stored(ctx, other, JS_ATOM_name);
            if (JS_IsString(other) && !JS_IsEmptyString(other)) {
                ou_put(out, "#<");
                ou_put_string(ctx, out, other);
                ou_put(out, ">");
                return;
            }
        }
    }
    other = ou_stored(ctx, value, JS_ATOM_Symbol_toStringTag);
    ou_put(out, "[object ");
    if (JS_IsString(other)) {
        ou_put_string(ctx, out, other);
    } else {
        switch (p->class_id) {
        case JS_CLASS_ARRAY: case JS_CLASS_DATE: case JS_CLASS_REGEXP: case JS_CLASS_BOOLEAN: case JS_CLASS_NUMBER: case JS_CLASS_STRING:
            ou_put_atom(ctx, out, ctx->rt->class_array[p->class_id].class_name);
            break;
        default:
            ou_put(out, "Object");
        }
    }
    ou_put(out, "]");
}

/* "number 5", "object null", "object": what V8 says of a value whose name in the script it does not know. */
static void ou_put_kind(JSContext *ctx, DynBuf *out, JSValueConst value)
{
    JSAtom type = js_operator_typeof(ctx, value);
    ou_put_atom(ctx, out, type);
    switch (JS_VALUE_GET_NORM_TAG(value)) {
    case JS_TAG_STRING: case JS_TAG_STRING_ROPE:
        ou_put(out, " \"");
        ou_put_string(ctx, out, value);
        ou_put(out, "\"");
        break;
    case JS_TAG_NULL: case JS_TAG_BOOL: case JS_TAG_INT: case JS_TAG_FLOAT64:
        ou_put(out, " ");
        ou_put_string(ctx, out, value);
        break;
    }
}

/* ---- Throwing ---- */

/* Leaves out the middle of what is too long to show: what is wrong with it stands at the end. */
static void ou_shorten(DynBuf *out)
{
    enum { MOST = 5000, FIRST = 4000, LAST = 500 };
    size_t first = FIRST, last = out->size - LAST;
    DynBuf rest;
    if (dbuf_error(out) || out->size <= MOST)
        return;
    while ((out->buf[first] & 0xC0) == 0x80)
        first--;
    while ((out->buf[last] & 0xC0) == 0x80)
        last++;
    rest = *out;
    dbuf_init2(out, rest.opaque, rest.realloc_func);
    dbuf_put(out, rest.buf, first);
    ou_put(out, "\u2026");
    dbuf_put(out, rest.buf + last, rest.size - last);
    dbuf_free(&rest);
}

/* Throws what stands in `out`, and frees it. */
static JSValue ou_throw(JSContext *ctx, JSErrorEnum kind, DynBuf *out)
{
    JSRuntime *rt = ctx->rt;
    JSStackFrame *sf = rt->current_stack_frame;
    bool add_backtrace = !rt->in_out_of_memory && (!sf || JS_GetFunctionBytecode(sf->cur_func) == NULL);
    JSValue error, message;

    ou_shorten(out);
    if (dbuf_error(out)) {
        dbuf_free(out);
        return JS_ThrowOutOfMemory(ctx);
    }
    error = kind == JS_PLAIN_ERROR ? JS_NewObjectClass(ctx, JS_CLASS_ERROR)
                                   : JS_NewObjectProtoClass(ctx, ctx->native_error_proto[kind], JS_CLASS_ERROR);
    if (!JS_IsException(error)) {
        message = JS_NewStringLen(ctx, (const char *)out->buf, out->size);
        ou_finish_error(ctx, error, message, add_backtrace);
    }
    dbuf_free(out);
    return JS_Throw(ctx, error);
}

/* The words of `fmt`: %s text, %a a name (JSAtom), %v a value, %k its kind, %m the native function that runs, %d a number. */
static void ou_print(JSContext *ctx, DynBuf *out, const char *fmt, va_list ap)
{
    char number[32];
    JSValue value;
    for (; *fmt; fmt++) {
        if (*fmt != '%') {
            dbuf_putc(out, *fmt);
            continue;
        }
        switch (*++fmt) {
        case 's': ou_put(out, va_arg(ap, const char *)); break;
        case 'a': ou_put_atom(ctx, out, va_arg(ap, JSAtom)); break;
        case 'v': value = va_arg(ap, JSValue); ou_put_value(ctx, out, value); break;
        case 'k': value = va_arg(ap, JSValue); ou_put_kind(ctx, out, value); break;
        case 'm': ou_put_method(ctx, out); break;
        case 'd': snprintf(number, sizeof(number), "%d", va_arg(ap, int)); ou_put(out, number); break;
        default: dbuf_putc(out, *fmt);
        }
    }
}

static JSValue ou_error(JSContext *ctx, JSErrorEnum kind, const char *fmt, ...)
{
    DynBuf out;
    va_list ap;
    js_dbuf_init(ctx, &out);
    va_start(ap, fmt);
    ou_print(ctx, &out, fmt, ap);
    va_end(ap);
    return ou_throw(ctx, kind, &out);
}

/* The same where a wrong write is only an error in strict code. */
static int ou_error_or_false(JSContext *ctx, int flags, const char *fmt, ...)
{
    DynBuf out;
    va_list ap;
    if (!(flags & JS_PROP_THROW) && !((flags & JS_PROP_THROW_STRICT) && is_strict_mode(ctx)))
        return false;
    js_dbuf_init(ctx, &out);
    va_start(ap, fmt);
    ou_print(ctx, &out, fmt, ap);
    va_end(ap);
    ou_throw(ctx, JS_TYPE_ERROR, &out);
    return -1;
}

/* Whether the object itself holds the function under this name, as a value or as its getter or setter. */
static bool ou_holds(JSContext *ctx, JSValueConst holder, JSAtom name, JSValueConst function)
{
    JSObject *p = JS_VALUE_GET_TAG(holder) == JS_TAG_OBJECT ? JS_VALUE_GET_OBJ(holder) : NULL;
    JSProperty *pr;
    JSShapeProperty *prs;
    if (!p)
        return false;
    ou_own(ctx, p, name);
    prs = find_own_property(&pr, p, name);
    if (!prs || JS_VALUE_GET_TAG(function) != JS_TAG_OBJECT)
        return false;
    if ((prs->flags & JS_PROP_TMASK) == JS_PROP_GETSET)
        return pr->u.getset.getter == JS_VALUE_GET_OBJ(function) || pr->u.getset.setter == JS_VALUE_GET_OBJ(function);
    return JS_VALUE_GET_TAG(pr->u.value) == JS_TAG_OBJECT && JS_VALUE_GET_OBJ(pr->u.value) == JS_VALUE_GET_OBJ(function);
}

/* "Array.prototype.map", "Object.keys": the native function that runs now. */
static void ou_put_method(JSContext *ctx, DynBuf *out)
{
    static const uint16_t prototypes[] = {
        JS_CLASS_ARRAY, JS_CLASS_STRING, JS_CLASS_OBJECT, JS_CLASS_BYTECODE_FUNCTION, JS_CLASS_NUMBER, JS_CLASS_BOOLEAN, JS_CLASS_SYMBOL,
        JS_CLASS_BIG_INT, JS_CLASS_DATE, JS_CLASS_REGEXP, JS_CLASS_MAP, JS_CLASS_SET, JS_CLASS_WEAKMAP, JS_CLASS_WEAKSET, JS_CLASS_PROMISE,
        JS_CLASS_ERROR, JS_CLASS_ARRAY_BUFFER, JS_CLASS_DATAVIEW, JS_CLASS_UINT8_ARRAY, JS_CLASS_GENERATOR, JS_CLASS_ARRAY_ITERATOR,
        JS_CLASS_MAP_ITERATOR, JS_CLASS_SET_ITERATOR, JS_CLASS_STRING_ITERATOR, JS_CLASS_REGEXP_STRING_ITERATOR, JS_CLASS_ITERATOR,
        JS_CLASS_WEAK_REF, JS_CLASS_FINALIZATION_REGISTRY,
    };
    static const char *const holders[] = { "Object", "Reflect", "Array", "Promise", "String", "Number", "Map", "JSON", "Math", "Symbol", "BigInt", "Date", "ArrayBuffer", "Iterator" };
    JSStackFrame *sf = ctx->rt->current_stack_frame;
    JSValueConst holder, name;
    JSValue text;
    const char *said, *plain;
    JSAtom atom;

    if (!sf)
        return;
    text = js_dup(ou_name_of(ctx, sf->cur_func));
    said = plain = JS_ToCString(ctx, text);
    JS_FreeValue(ctx, text);
    if (!said) {
        JS_FreeValue(ctx, JS_GetException(ctx));
        return;
    }
    if (!strncmp(said, "get ", 4) || !strncmp(said, "set ", 4)) {
        dbuf_put(out, (const uint8_t *)said, 4);
        plain += 4;
    }
    atom = JS_NewAtom(ctx, plain);
    for (int i = 0; i < countof(prototypes); i++) {
        holder = prototypes[i] == JS_CLASS_BYTECODE_FUNCTION ? ctx->function_proto : ctx->class_proto[prototypes[i]];
        if (prototypes[i] == JS_CLASS_UINT8_ARRAY && JS_VALUE_GET_TAG(holder) == JS_TAG_OBJECT && JS_VALUE_GET_OBJ(holder)->shape->proto)
            holder = JS_MKPTR(JS_TAG_OBJECT, JS_VALUE_GET_OBJ(holder)->shape->proto);
        if (!ou_holds(ctx, holder, atom, sf->cur_func))
            continue;
        name = ou_own(ctx, JS_VALUE_GET_OBJ(holder), JS_ATOM_constructor);
        if (prototypes[i] == JS_CLASS_GENERATOR)
            ou_put(out, "[Generator]");
        else if (prototypes[i] == JS_CLASS_UINT8_ARRAY)
            ou_put(out, "%TypedArray%");
        else if (JS_IsFunction(ctx, name))
            ou_put_string(ctx, out, ou_name_of(ctx, name));
        else
            ou_put_string(ctx, out, ou_stored(ctx, holder, JS_ATOM_Symbol_toStringTag));
        ou_put(out, ".prototype.");
        goto done;
    }
    for (int i = 0; i < countof(holders); i++) {
        JSAtom of = JS_NewAtom(ctx, holders[i]);
        holder = ou_stored(ctx, ctx->global_obj, of);
        JS_FreeAtom(ctx, of);
        if (ou_holds(ctx, holder, atom, sf->cur_func)) {
            ou_put(out, holders[i]);
            ou_put(out, ".");
            break;
        }
    }
done:
    ou_put(out, plain);
    JS_FreeAtom(ctx, atom);
    JS_FreeCString(ctx, said);
}

/* ---- The expression that failed, from the source of its function ---- */

typedef struct OuToken {
    int val;
    int line, col;
    int partner;                  /* the other bracket, or the first piece of a template; -1 without one */
    JSAtom name;                  /* of a name or a keyword */
    JSValue text;                 /* of a string, a number, a template, the body of a regular expression */
    JSValue flags;                /* of a regular expression */
    bool goes_on;                 /* a piece of a template before ${ */
} OuToken;

typedef struct OuSource {
    JSContext *ctx;
    DynBuf *out;
    OuToken *tokens;
    int count, room;
    int at, stop;                 /* the token that is read, and where the expression ends at the latest */
    int first, bracket;           /* where what is called begins, and the bracket that calls it */
    int depth;
    bool of_iterator;             /* calls are named without "(...)" */
    bool is_call, is_choice;      /* what the outermost expression is */
} OuSource;

static bool ou_keep_token(OuSource *p, JSParseState *s)
{
    OuToken *t;
    if (p->count == p->room) {
        int room = p->room ? p->room * 2 : 256;
        OuToken *more = js_realloc(p->ctx, p->tokens, room * sizeof(*more));
        if (!more)
            return false;
        p->tokens = more;
        p->room = room;
    }
    t = &p->tokens[p->count++];
    memset(t, 0, sizeof(*t));
    t->val = s->token.val;
    t->line = s->token.line_num;
    t->col = s->token.col_num;
    t->partner = -1;
    t->name = JS_ATOM_NULL;
    t->text = t->flags = JS_UNDEFINED;
    switch (t->val) {
    case TOK_STRING:
        t->text = js_dup(s->token.u.str.str);
        break;
    case TOK_TEMPLATE:
        t->text = js_dup(s->token.u.str.str);
        t->goes_on = s->token.u.str.sep != '`';
        break;
    case TOK_NUMBER:
        t->text = js_dup(s->token.u.num.val);
        break;
    case TOK_REGEXP:
        t->text = js_dup(s->token.u.regexp.body);
        t->flags = js_dup(s->token.u.regexp.flags);
        break;
    default:
        if (t->val == TOK_IDENT || t->val == TOK_PRIVATE_NAME || (t->val >= TOK_FIRST_KEYWORD && t->val <= TOK_LAST_KEYWORD))
            t->name = JS_DupAtom(p->ctx, s->token.u.ident.atom);
    }
    return true;
}

static void ou_close(OuSource *p)
{
    for (int i = 0; i < p->count; i++) {
        JS_FreeAtom(p->ctx, p->tokens[i].name);
        JS_FreeValue(p->ctx, p->tokens[i].text);
        JS_FreeValue(p->ctx, p->tokens[i].flags);
    }
    js_free(p->ctx, p->tokens);
}

/* Cuts the source of the running function into tokens. Answers the one at the place where it stands, or -1. */
static int ou_open(JSContext *ctx, OuSource *p, DynBuf *out)
{
    JSStackFrame *sf = ctx->rt->current_stack_frame;
    JSFunctionBytecode *b = sf ? JS_GetFunctionBytecode(sf->cur_func) : NULL;
    JSParseState s1, *s = &s1;
    JSFunctionDef fd;
    int line, col, found = -1, last = 0, level = 0;
    int open[200];

    memset(p, 0, sizeof(*p));
    p->ctx = ctx;
    p->out = out;
    if (!b || !b->source || !sf->cur_pc)
        return -1;
    line = find_line_num(ctx, b, sf->cur_pc - b->byte_code_buf - 1, &col);
    memset(&fd, 0, sizeof(fd));
    fd.func_kind = b->func_kind | JS_FUNC_ASYNC;
    fd.is_strict_mode = false;
    js_parse_init(ctx, s, b->source, b->source_len, "", b->line_num);
    s->cur_func = &fd;
    s->line_num = s->token.line_num = b->line_num;
    s->mark = s->buf_start;
    s->eol = s->buf_start - b->col_num;
    while (!next_token(s)) {
        int val = s->token.val;
        if (val == TOK_EOF)
            break;
        if ((val == '/' || val == TOK_DIV_ASSIGN) && is_regexp_allowed(last)) {
            s->buf_ptr -= val == '/' ? 1 : 2;
            if (js_parse_regexp(s))
                break;
        }
    keep:
        if (!ou_keep_token(p, s))
            break;
        val = p->tokens[p->count - 1].val;
        if (found < 0 && s->token.line_num == line && s->token.col_num == col)
            found = p->count - 1;
        if (val == '(' || val == '[' || val == '{') {
            if (level == countof(open))
                break;
            open[level++] = p->count - 1;
        } else if (val == ')' || val == ']' || val == '}') {
            if (!level)
                break;
            if (val == '}' && p->tokens[open[level - 1]].val == TOK_TEMPLATE) {
                /* the next piece of a template: it takes the place of the bracket */
                int first = open[--level];
                free_token(s, &s->token);
                p->count--;
                if (js_parse_template_part(s, s->buf_ptr))
                    break;
                if (!ou_keep_token(p, s))
                    break;
                p->tokens[p->count - 1].partner = first;
                val = TOK_TEMPLATE;
                if (p->tokens[p->count - 1].goes_on)
                    open[level++] = first;
                else
                    p->tokens[first].partner = p->count - 1;
                last = val;
                continue;
            }
            p->tokens[p->count - 1].partner = open[--level];
            p->tokens[open[level]].partner = p->count - 1;
        } else if (val == TOK_TEMPLATE) {
            p->tokens[p->count - 1].partner = p->count - 1;
            if (p->tokens[p->count - 1].goes_on) {
                if (level == countof(open))
                    break;
                open[level++] = p->count - 1;
            }
        }
        last = val;
        continue;
        goto keep;
    }
    free_token(s, &s->token);
    if (JS_HasException(ctx))
        JS_FreeValue(ctx, JS_GetException(ctx));
    p->stop = p->count;
    return found;
}

static int ou_val(OuSource *p, int i) { return i >= 0 && i < p->count ? p->tokens[i].val : TOK_EOF; }
static int ou_now(OuSource *p) { return p->at < p->stop ? ou_val(p, p->at) : TOK_EOF; }
static bool ou_is_name(int val) { return val == TOK_IDENT || val == TOK_PRIVATE_NAME || (val >= TOK_FIRST_KEYWORD && val <= TOK_LAST_KEYWORD); }

static const char OU_UNNAMED[] = "(intermediate value)";

static void ou_insert(DynBuf *out, size_t at, const char *text)
{
    size_t length = strlen(text), size = out->size;
    ou_put(out, text);
    if (dbuf_error(out))
        return;
    memmove(out->buf + at + length, out->buf + at, size - at);
    memcpy(out->buf + at, text, length);
}

static bool ou_binary(OuSource *p, int least);
static void ou_assignment(OuSource *p);

/* Reads an expression without printing it. */
static void ou_skip(OuSource *p)
{
    size_t size = p->out->size;
    ou_assignment(p);
    p->out->size = size;
}

/* A value that is known only by its place in the script. */
static void ou_unnamed(OuSource *p)
{
    ou_skip(p);
    ou_put(p->out, OU_UNNAMED);
}

static void ou_step(OuSource *p, int to) { p->at = to > p->at ? to : p->at + 1; }

/* Past the partner of the bracket that is read. */
static void ou_past(OuSource *p) { ou_step(p, p->tokens[p->at].partner + 1); }

/* A function or a class: to its end. */
static void ou_past_function(OuSource *p)
{
    while (p->at < p->stop && ou_now(p) != '{') {
        if (ou_now(p) == '(' || ou_now(p) == '[')
            ou_past(p);
        else
            p->at++;
    }
    if (ou_now(p) == '{')
        ou_past(p);
}

static bool ou_is_arrow(OuSource *p)
{
    int now = ou_now(p);
    if (now == '(' && p->tokens[p->at].partner > 0)
        return ou_val(p, p->tokens[p->at].partner + 1) == TOK_ARROW;
    return ou_is_name(now) && ou_val(p, p->at + 1) == TOK_ARROW;
}

static void ou_past_arrow(OuSource *p)
{
    if (ou_now(p) == '(')
        ou_past(p);
    else
        p->at++;
    p->at++;
    if (ou_now(p) == '{')
        ou_past(p);
    else
        ou_skip(p);
}

static void ou_put_text(OuSource *p, OuToken *t)
{
    ou_put_string(p->ctx, p->out, t->text);
}

/* Answers whether it printed something. */
static bool ou_primary(OuSource *p)
{
    OuToken *t = &p->tokens[p->at];
    int now = ou_now(p);
    size_t size = p->out->size;

    if (ou_is_name(now) && t->name == JS_ATOM_async && ou_val(p, p->at + 1) == TOK_FUNCTION) {
        p->at++;
        now = TOK_FUNCTION;
    }
    if (now == TOK_IDENT && t->name == JS_ATOM_async && ou_val(p, p->at + 1) != TOK_ARROW) {
        p->at++;
        if (ou_is_arrow(p)) {
            ou_past_arrow(p);
            return false;
        }
        p->at--;
    }
    if (ou_is_arrow(p)) {
        ou_past_arrow(p);
        return false;
    }
    switch (now) {
    case TOK_STRING:
        ou_put(p->out, "\"");
        ou_put_text(p, t);
        ou_put(p->out, "\"");
        p->at++;
        return true;
    case TOK_NUMBER:
        p->at++;
        if (JS_IsBigInt(t->text))
            return false;
        ou_put_text(p, t);
        return true;
    case TOK_REGEXP:
        ou_put(p->out, "/");
        ou_put_text(p, t);
        ou_put(p->out, "/");
        ou_put_string(p->ctx, p->out, t->flags);
        p->at++;
        return true;
    case TOK_TEMPLATE:
        if (!t->goes_on) {
            ou_put(p->out, "\"");
            ou_put_text(p, t);
            ou_put(p->out, "\"");
            p->at++;
            return true;
        }
        do {
            p->at++;
            ou_assignment(p);
            while (ou_now(p) == ',') {
                p->at++;
                ou_assignment(p);
            }
            if (ou_now(p) != TOK_TEMPLATE)
                return true;
        } while (p->tokens[p->at].goes_on);
        p->at++;
        return p->out->size != size;
    case TOK_FUNCTION:
    case TOK_CLASS:
        ou_past_function(p);
        return false;
    case '(':
        p->at++;
        ou_assignment(p);
        if (ou_now(p) == ',') {
            ou_insert(p->out, size, "(");
            while (ou_now(p) == ',') {
                p->at++;
                ou_put(p->out, " , ");
                ou_assignment(p);
            }
            ou_put(p->out, ")");
        }
        if (ou_now(p) == ')')
            p->at++;
        return true;
    case '[':
        p->at++;
        ou_put(p->out, "[");
        while (p->at < p->stop && ou_now(p) != ']') {
            if (ou_now(p) == ',') {
                p->at++;
                if (ou_now(p) != ']')
                    ou_put(p->out, ",");
                continue;
            }
            if (ou_now(p) == TOK_ELLIPSIS) {
                p->at++;
                ou_put(p->out, "(...");
                ou_assignment(p);
                ou_put(p->out, ")");
                continue;
            }
            size = p->at;
            ou_assignment(p);
            if (p->at == (int)size)
                p->at++;
        }
        p->at++;
        ou_put(p->out, "]");
        return true;
    case '{': {
        int end = t->partner;
        ou_put(p->out, "{");
        p->at++;
        if (end > 0 && p->at < end) {
            ou_put(p->out, OU_UNNAMED);
            while (p->at < end) {
                int now = ou_now(p);
                if (now == ',' && p->at + 1 < end)
                    ou_put(p->out, OU_UNNAMED);
                if (now == '(' || now == '[' || now == '{')
                    ou_past(p);
                else
                    p->at++;
            }
        }
        p->at = end > 0 ? end + 1 : p->stop;
        ou_put(p->out, "}");
        return true;
    }
    case TOK_SUPER:
        p->at++;
        return false;
    default:
        if (!ou_is_name(now)) {
            p->at++;
            return false;
        }
        ou_put_atom(p->ctx, p->out, t->name);
        p->at++;
        return true;
    }
}

/* Names, calls and members in a row; `new` takes the first call. */
static bool ou_postfix(OuSource *p, bool takes_calls)
{
    bool printed;
    size_t size = p->out->size;

    p->is_call = false;
    if (ou_now(p) == TOK_NEW && ou_val(p, p->at + 1) != '.') {
        p->at++;
        printed = ou_postfix(p, false);
        if (ou_now(p) == '(')
            ou_past(p);
        if (!p->of_iterator) {
            p->out->size = size;
            printed = false;
        }
        p->is_call = true;
    } else {
        printed = ou_primary(p);
    }
    for (;;) {
        bool is_optional = ou_now(p) == TOK_QUESTION_MARK_DOT;
        int now;
        if (is_optional)
            p->at++;
        now = ou_now(p);
        if (now == '(' || now == TOK_TEMPLATE) {
            if (!takes_calls || p->at >= p->stop)
                return printed;
            if (!printed)
                ou_put(p->out, OU_UNNAMED);
            printed = true;
            if (!p->of_iterator)
                ou_put(p->out, "(...)");
            if (now == '(')
                ou_past(p);
            else
                ou_step(p, (p->tokens[p->at].goes_on ? p->tokens[p->at].partner : p->at) + 1);
            p->is_call = true;
            continue;
        }
        if (now != '.' && now != '[' && !is_optional)
            return printed;
        if (!printed)
            ou_put(p->out, OU_UNNAMED);
        printed = true;
        p->is_call = false;
        if (now != '[' && ou_val(p, p->at + (now == '.')) == TOK_PRIVATE_NAME) {
            /* V8 prints them so. */
            p->at += now == '.';
            ou_put(p->out, is_optional ? "?.[" : "[");
            ou_put_atom(p->ctx, p->out, p->tokens[p->at].name);
            ou_put(p->out, "]");
            p->at++;
            continue;
        }
        if (now == '[') {
            int end = p->tokens[p->at].partner;
            OuToken *key = &p->tokens[p->at + 1];
            if (end == p->at + 2 && (key->val == TOK_STRING || (key->val == TOK_TEMPLATE && !key->goes_on))) {
                ou_put(p->out, is_optional ? "?." : ".");
                ou_put_text(p, key);
            } else {
                bool of_iterator = p->of_iterator;
                p->at++;
                ou_put(p->out, is_optional ? "?.[" : "[");
                ou_assignment(p);
                while (ou_now(p) == ',') {
                    p->at++;
                    ou_put(p->out, " , ");
                    ou_assignment(p);
                }
                ou_put(p->out, "]");
                p->of_iterator = of_iterator;
                p->is_call = false;
            }
            p->at = end > 0 ? end + 1 : p->stop;
        } else {
            if (now == '.')
                p->at++;
            ou_put(p->out, is_optional ? "?." : ".");
            if (!ou_is_name(ou_now(p)))
                return printed;
            ou_put_atom(p->ctx, p->out, p->tokens[p->at].name);
            p->at++;
        }
    }
}

static bool ou_unary(OuSource *p)
{
    int now = ou_now(p), next = ou_val(p, p->at + 1), after = ou_val(p, p->at + 2);
    size_t size = p->out->size;
    const char *sign = NULL;
    bool printed;

    switch (now) {
    case '-': case '+': case '!': case '~':
        if (next == TOK_NUMBER && after != '.' && after != '[' && after != '(' && after != TOK_POW && !JS_IsBigInt(p->tokens[p->at + 1].text)) {
            double number = 0;
            JSValue value;
            JS_ToFloat64(p->ctx, &number, p->tokens[p->at + 1].text);
            value = now == '!' ? js_bool(!number) : now == '~' ? js_int32(~(int32_t)number) : js_float64(now == '-' ? -number : number);
            ou_put_string(p->ctx, p->out, value);
            p->at += 2;
            return true;
        }
        sign = now == '-' ? "(-" : now == '+' ? "(+" : now == '!' ? "(!" : "(~";
        break;
    case TOK_TYPEOF: sign = "(typeof "; break;
    case TOK_VOID: sign = "(void "; break;
    case TOK_DELETE: sign = "(delete "; break;
    case TOK_INC: sign = "(++"; break;
    case TOK_DEC: sign = "(--"; break;
    case TOK_AWAIT:
        p->at++;
        ou_unary(p);
        p->out->size = size;
        p->is_call = false;
        return false;
    case TOK_YIELD:
        p->at++;
        if (ou_now(p) == '*')
            p->at++;
        ou_skip(p);
        p->is_call = false;
        return false;
    }
    if (sign) {
        p->at++;
        ou_put(p->out, sign);
        if (!ou_unary(p))
            ou_put(p->out, OU_UNNAMED);
        ou_put(p->out, ")");
        p->is_call = false;
        return true;
    }
    printed = ou_postfix(p, true);
    now = ou_now(p);
    if (now == TOK_INC || now == TOK_DEC) {
        p->at++;
        ou_insert(p->out, size, "(");
        ou_put(p->out, now == TOK_INC ? "++)" : "--)");
        p->is_call = false;
    }
    return printed;
}

/* The rank of an operator between two values, and its sign. */
static int ou_rank(int val, const char **sign)
{
    switch (val) {
#define OP(token, rank, text) case token: *sign = text; return rank;
    OP(TOK_DOUBLE_QUESTION_MARK, 1, "??") OP(TOK_LOR, 2, "||") OP(TOK_LAND, 3, "&&") OP('|', 4, "|") OP('^', 5, "^") OP('&', 6, "&")
    OP(TOK_EQ, 7, "==") OP(TOK_NEQ, 7, "!=") OP(TOK_STRICT_EQ, 7, "===") OP(TOK_STRICT_NEQ, 7, "!==")
    OP('<', 8, "<") OP('>', 8, ">") OP(TOK_LTE, 8, "<=") OP(TOK_GTE, 8, ">=") OP(TOK_INSTANCEOF, 8, "instanceof") OP(TOK_IN, 8, "in")
    OP(TOK_SHL, 9, "<<") OP(TOK_SAR, 9, ">>") OP(TOK_SHR, 9, ">>>") OP('+', 10, "+") OP('-', 10, "-")
    OP('*', 11, "*") OP('/', 11, "/") OP('%', 11, "%") OP(TOK_POW, 12, "**")
#undef OP
    }
    return 0;
}

static bool ou_binary(OuSource *p, int least)
{
    size_t size = p->out->size;
    bool printed;
    int last = 0;

    if (++p->depth > 200) {
        p->at = p->stop;
        p->depth--;
        return false;
    }
    printed = ou_unary(p);
    for (;;) {
        const char *sign;
        int now = ou_now(p), rank = ou_rank(now, &sign);
        if (!rank || rank < least)
            break;
        p->at++;
        if (!printed)
            ou_put(p->out, OU_UNNAMED);
        printed = true;
        if (now == last && rank != 7 && rank != 8 && rank != 12)
            p->out->size--;
        else
            ou_insert(p->out, size, "(");
        last = now;
        ou_put(p->out, " ");
        ou_put(p->out, sign);
        ou_put(p->out, " ");
        if (!ou_binary(p, rank == 12 ? 12 : rank + 1))
            ou_put(p->out, OU_UNNAMED);
        ou_put(p->out, ")");
        p->is_call = false;
    }
    p->depth--;
    return printed;
}

/* One expression up to a comma; what has no name in the script is printed as "(intermediate value)". */
static void ou_assignment(OuSource *p)
{
    size_t size = p->out->size;
    int now;

    p->is_choice = false;
    if (!ou_binary(p, 1))
        ou_put(p->out, OU_UNNAMED);
    now = ou_now(p);
    if (now == '?') {
        p->out->size = size;
        ou_put(p->out, OU_UNNAMED);
        p->at++;
        ou_unnamed(p);
        if (ou_now(p) == ':')
            p->at++;
        ou_unnamed(p);
        p->is_call = false;
        p->is_choice = true;
    } else if (now == '=' || (now >= TOK_MUL_ASSIGN && now <= TOK_DOUBLE_QUESTION_MARK_ASSIGN)) {
        p->at++;
        ou_skip(p);
        p->is_call = false;
    }
}

/* Whether a value may end at this token, so that a bracket behind it calls it or reads from it. */
static bool ou_ends_value(OuSource *p, int i)
{
    int val = ou_val(p, i), before;
    switch (val) {
    case TOK_STRING: case TOK_NUMBER: case TOK_REGEXP: case TOK_THIS: case TOK_SUPER: case TOK_NULL: case TOK_TRUE: case TOK_FALSE:
    case TOK_IDENT: case TOK_PRIVATE_NAME: case ']': case '}':
        return true;
    case TOK_TEMPLATE:
        return !p->tokens[i].goes_on;
    case ')':
        before = ou_val(p, p->tokens[i].partner - 1);
        return before != TOK_IF && before != TOK_WHILE && before != TOK_FOR && before != TOK_WITH;
    }
    before = ou_val(p, i - 1);
    return ou_is_name(val) && (before == '.' || before == TOK_QUESTION_MARK_DOT);
}

/* The first token of the names, calls and members that end at token `i`. */
static int ou_first_of(OuSource *p, int i)
{
    for (;;) {
        int first = i, before;
        switch (ou_val(p, i)) {
        case ')': case ']':
            first = p->tokens[i].partner;
            if (first < 0)
                return -1;
            before = first - 1;
            if (ou_val(p, before) == TOK_QUESTION_MARK_DOT)
                before--;
            else if (!ou_ends_value(p, before))
                goto done;
            i = before;
            continue;
        case '}':
            first = p->tokens[i].partner;
            if (first < 0)
                return -1;
            if (ou_val(p, first - 1) == ')') {
                first = p->tokens[first - 1].partner - 1;
                while (first > 0 && ou_val(p, first) != TOK_FUNCTION && ou_is_name(ou_val(p, first)))
                    first--;
            }
            goto done;
        case TOK_TEMPLATE:
            first = p->tokens[i].partner;
            if (first >= 0 && ou_ends_value(p, first - 1)) {
                i = first - 1;
                continue;
            }
            goto done;
        default:
            before = ou_val(p, i - 1);
            if (before == '.' || before == TOK_QUESTION_MARK_DOT) {
                i -= 2;
                continue;
            }
        }
    done:
        while (first > 0 && ou_val(p, first - 1) == TOK_NEW)
            first--;
        return first;
    }
}

/* Prints what the script calls at token `t`. */
static bool ou_print_callee(OuSource *p, int t)
{
    int end = ou_val(p, t) == '(' || ou_val(p, t) == TOK_TEMPLATE ? t : t + 1, first;
    if (t < 0)
        return false;
    if (ou_val(p, end - 1) == TOK_QUESTION_MARK_DOT)
        end--;
    first = ou_first_of(p, end - 1);
    if (first < 0)
        return false;
    p->first = first;
    p->bracket = end;
    p->at = first;
    p->stop = end;
    ou_assignment(p);
    return !dbuf_error(p->out);
}

/* ---- The errors that name an expression ---- */

static int ou_around(OuSource *p, int t);

/* " is not iterable" when the call that begins at `first`, with its bracket at `t`, is what is gone through. */
static const char *ou_gone_through(OuSource *p, int first, int t)
{
    int end = ou_val(p, t) == '(' ? p->tokens[t].partner : t, before, after;
    if (first < 0 || end < 0)
        return NULL;
    while (ou_val(p, first - 1) == '(' && ou_val(p, end + 1) == ')' && !ou_ends_value(p, first - 2) && ou_val(p, first - 2) != TOK_OF) {
        first--;
        end++;
    }
    before = ou_val(p, first - 1);
    after = ou_val(p, end + 1);
    if (before == TOK_ELLIPSIS)
        return ou_val(p, ou_around(p, first)) == '[' && (after == ',' || after == ']') ? " is not iterable" : NULL;
    if (before == TOK_OF || (before == TOK_IDENT && p->tokens[first - 1].name == JS_ATOM_of && after == ')'))
        return after != ')' ? NULL : ou_val(p, ou_around(p, first) - 1) == TOK_AWAIT ? " is not async iterable" : " is not iterable";
    if (before == '=' && ou_val(p, first - 2) == ']' && p->tokens[first - 2].partner >= 0 && !ou_ends_value(p, p->tokens[first - 2].partner - 1) &&
        (after == ';' || after == ',' || after == ')' || after == '}' || after == TOK_EOF))
        return " is not iterable";
    return NULL;
}

/* A call of what is no function: "o.f is not a function". `is_call` when the script's own call failed. */
static JSValue ou_not_a_function(JSContext *ctx, JSValueConst value, bool is_call)
{
    OuSource p;
    DynBuf out;
    const char *end = NULL;
    js_dbuf_init(ctx, &out);
    if (is_call) {
        int t = ou_open(ctx, &p, &out);
        if (!ou_print_callee(&p, t)) {
            out.size = 0;
            ou_put_kind(ctx, &out, value);
        } else {
            end = ou_gone_through(&p, p.first, p.bracket);
        }
        ou_close(&p);
    } else {
        ou_put_kind(ctx, &out, value);
    }
    ou_put(&out, " is not a function");
    if (end) {
        ou_put(&out, " or its return value");
        ou_put(&out, end);
    }
    return ou_throw(ctx, JS_TYPE_ERROR, &out);
}

static JSValue ou_not_a_constructor(JSContext *ctx, JSValueConst value, bool is_call)
{
    OuSource p;
    DynBuf out;
    js_dbuf_init(ctx, &out);
    if (is_call) {
        int t = ou_open(ctx, &p, &out);
        if (ou_val(&p, t) == TOK_NEW) {
            p.at = t + 1;
            if (!ou_postfix(&p, false))
                ou_put(&out, OU_UNNAMED);
        } else {
            ou_put_value(ctx, &out, value);
        }
        ou_close(&p);
    } else {
        ou_put_value(ctx, &out, value);
    }
    ou_put(&out, " is not a constructor");
    return ou_throw(ctx, JS_TYPE_ERROR, &out);
}

static const char OU_NO_ITERATOR[] = " is not iterable (cannot read property Symbol(Symbol.iterator))";

/* The innermost bracket that is open at token `t`. */
static int ou_around(OuSource *p, int t)
{
    for (int i = t - 1; i >= 0; i--) {
        int val = ou_val(p, i);
        if (val == ')' || val == ']' || val == '}') {
            if (p->tokens[i].partner < 0)
                return -1;
            i = p->tokens[i].partner;
        } else if (val == TOK_TEMPLATE && !p->tokens[i].goes_on && p->tokens[i].partner >= 0) {
            i = p->tokens[i].partner;
        } else if (val == '(' || val == '[' || val == '{') {
            return i;
        }
    }
    return -1;
}

static bool ou_put_not_iterable(JSContext *ctx, OuSource *p, int t, JSValueConst value, bool is_async)
{
    DynBuf *out = p->out;
    int around, before = ou_val(p, t - 1);

    p->of_iterator = true;
    if (ou_val(p, t) == '[' && ou_val(p, t - 1) != TOK_ELLIPSIS && p->tokens[t].partner > 0 && before != TOK_OF) {
        /* const [a] = value */
        int after = p->tokens[t].partner + 1;
        if ((before != TOK_CONST && before != TOK_LET && before != TOK_VAR) || ou_val(p, after) != '=')
            return false;
        p->at = after + 1;
        ou_assignment(p);
        if (!p->is_call && p->at != after + 2 && ou_val(p, after + 1) != '{' && ou_val(p, after + 1) != '[')
            return false;
    } else if (before == TOK_ELLIPSIS) {
        around = ou_around(p, t);
        p->at = t;
        if (ou_val(p, around) == '(') {
            /* f(...value): the only one that spreads, and the last argument */
            int end = p->tokens[around].partner;
            for (int i = around + 1; i < t - 1; i++) {
                int val = ou_val(p, i);
                if (val == TOK_ELLIPSIS)
                    return false;
                if ((val == '(' || val == '[' || val == '{') && p->tokens[i].partner > 0)
                    i = p->tokens[i].partner;
            }
            ou_assignment(p);
            if (p->at != end)
                return false;
            if (ou_is_nullish(value)) {
                ou_put(out, JS_IsNull(value) ? " is not iterable (cannot read property null)" : " is not iterable (cannot read property undefined)");
            } else {
                out->size = 0;
                ou_put(out, "Spread syntax requires ...iterable[Symbol.iterator] to be a function");
            }
            return true;
        }
        ou_assignment(p);
    } else if (before == TOK_OF || (before == TOK_IDENT && p->tokens[t - 1].name == JS_ATOM_of)) {
        p->at = t;
        ou_assignment(p);
    } else {
        return false;
    }
    if (p->is_choice)
        return false;
    if (p->is_call)
        ou_put(out, " is not a function or its return value");
    ou_put(out, is_async ? " is not async iterable" : " is not iterable");
    return true;
}

/* A value that cannot be gone through: "y.items is not iterable". */
static JSValue ou_not_iterable(JSContext *ctx, JSValueConst value, bool is_async)
{
    JSStackFrame *sf = ctx->rt->current_stack_frame;
    OuSource p;
    DynBuf out;
    js_dbuf_init(ctx, &out);
    if (sf && JS_GetFunctionBytecode(sf->cur_func)) {
        int t = ou_open(ctx, &p, &out);
        bool is_known = t >= 0 && ou_put_not_iterable(ctx, &p, t, value, is_async);
        ou_close(&p);
        if (is_known)
            return ou_throw(ctx, JS_TYPE_ERROR, &out);
        out.size = 0;
    }
    ou_put_kind(ctx, &out, value);
    ou_put(&out, OU_NO_ITERATOR);
    return ou_throw(ctx, JS_TYPE_ERROR, &out);
}

/* const {a} = undefined */
static JSValue ou_cannot_destructure(JSContext *ctx, JSValueConst value)
{
    OuSource p;
    DynBuf out;
    int t, before, after, around, next;
    OuToken *key = NULL;
    const char *is = JS_IsNull(value) ? "null" : "undefined";
    bool is_nested, is_named;

    js_dbuf_init(ctx, &out);
    t = ou_open(ctx, &p, &out);
    if (t < 0 || ou_val(&p, t) != '{' || p.tokens[t].partner < 0) {
        ou_close(&p);
        ou_put(&out, "Cannot convert undefined or null to object");
        return ou_throw(ctx, JS_TYPE_ERROR, &out);
    }
    before = ou_val(&p, t - 1);
    around = ou_around(&p, t);
    after = p.tokens[t].partner + 1;
    is_nested = before == ':' || ou_val(&p, around) == '[';
    if (ou_is_name(ou_val(&p, t + 1)) || ou_val(&p, t + 1) == TOK_STRING || ou_val(&p, t + 1) == TOK_NUMBER)
        key = &p.tokens[t + 1];
    next = ou_val(&p, t + 2);
    if (key && (is_nested || next == '=')) {
        ou_put(&out, "Cannot read properties of ");
        ou_put(&out, is);
        ou_put(&out, " (reading '");
    } else if (key) {
        ou_put(&out, "Cannot destructure property '");
    } else {
        ou_put(&out, "Cannot destructure '");
    }
    if (key && key->name != JS_ATOM_NULL)
        ou_put_atom(ctx, &out, key->name);
    else if (key)
        ou_put_string(ctx, &out, key->text);
    if (key && (is_nested || next == '=')) {
        ou_put(&out, "')");
        ou_close(&p);
        return ou_throw(ctx, JS_TYPE_ERROR, &out);
    }
    if (key)
        ou_put(&out, "' of '");
    is_named = ou_val(&p, after) == '=';
    if (is_named && ou_val(&p, around) == '(' && p.tokens[around].partner > 0) {
        /* a parameter with a default */
        next = ou_val(&p, p.tokens[around].partner + 1);
        is_named = next != TOK_ARROW && next != '{';
    }
    if (is_named) {
        p.at = after + 1;
        ou_assignment(&p);
    } else {
        ou_put_kind(ctx, &out, value);
    }
    ou_close(&p);
    ou_put(&out, "' as it is ");
    ou_put(&out, is);
    ou_put(&out, ".");
    return ou_throw(ctx, JS_TYPE_ERROR, &out);
}
