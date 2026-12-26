/* Why a text is no JSON, in the words and with the places of V8. Part of quickjs.c, which includes it. */

/* ---- JSON ---- */

static void ou_put_class(JSContext *ctx, DynBuf *out, JSValueConst value)
{
    JSValueConst name = ou_stored(ctx, ou_stored(ctx, value, JS_ATOM_constructor), JS_ATOM_name);
    if (JS_IsString(name) && !JS_IsEmptyString(name))
        ou_put_string(ctx, out, name);
    else
        ou_put(out, "Object");
}

/* "property 'a'" or "index 0": where `holder` holds `value`. */
static void ou_put_place(JSContext *ctx, DynBuf *out, JSValueConst holder, JSValueConst value)
{
    JSObject *p = JS_VALUE_GET_OBJ(holder);
    bool is_list = js_is_array(ctx, holder) > 0, is_found = false;
    JSPropertyEnum *names;
    uint32_t count;
    if (JS_GetOwnPropertyNamesInternal(ctx, &names, &count, p, JS_GPN_STRING_MASK | JS_GPN_ENUM_ONLY)) {
        JS_FreeValue(ctx, JS_GetException(ctx));
        return;
    }
    for (uint32_t i = 0; i < count && !is_found; i++) {
        if (is_list && p->fast_array) {
            is_found = i < p->u.array.count && js_same_value(ctx, p->u.array.u.values[i], value);
        } else {
            JSProperty *pr;
            JSShapeProperty *prs = find_own_property(&pr, p, names[i].atom);
            is_found = prs && (prs->flags & JS_PROP_TMASK) == JS_PROP_NORMAL && js_same_value(ctx, pr->u.value, value);
        }
        if (is_found) {
            ou_put(out, is_list ? "index " : "property '");
            ou_put_atom(ctx, out, names[i].atom);
            if (!is_list)
                ou_put(out, "'");
        }
    }
    if (!is_found)
        ou_put(out, "property");
    JS_FreePropertyEnum(ctx, names, count);
}

/* What JSON.stringify says of an object that holds itself: `stack` is what is open, outermost first. */
static JSValue ou_circular(JSContext *ctx, JSValueConst stack, JSValueConst value)
{
    int64_t count = 0, from = 0;
    DynBuf out;
    js_dbuf_init(ctx, &out);
    if (js_get_length64(ctx, &count, stack))
        return JS_EXCEPTION;
#define OU_OPEN(at) (JS_VALUE_GET_OBJ(stack)->u.array.u.values[at])
    if (!JS_VALUE_GET_OBJ(stack)->fast_array)
        count = 0;
    while (from < count && !js_same_value(ctx, OU_OPEN(from), value))
        from++;
    const int64_t shown = 2; /* lines before "..." */
    ou_put(&out, "Converting circular structure to JSON\n    --> starting at object with constructor '");
    ou_put_class(ctx, &out, value);
    ou_put(&out, "'");
    for (int64_t at = from + 1; at < count; at++) {
        if (at > from + shown && at < count - 1) {
            if (at == from + shown + 1)
                ou_put(&out, "\n    |     ...");
            continue;
        }
        ou_put(&out, "\n    |     ");
        ou_put_place(ctx, &out, OU_OPEN(at - 1), OU_OPEN(at));
        ou_put(&out, " -> object with constructor '");
        ou_put_class(ctx, &out, OU_OPEN(at));
        ou_put(&out, "'");
    }
    ou_put(&out, "\n    --- ");
    ou_put_place(ctx, &out, count > 0 ? OU_OPEN(count - 1) : value, value);
    ou_put(&out, " closes the circle");
#undef OU_OPEN
    return ou_throw(ctx, JS_TYPE_ERROR, &out);
}

/* The text of a JSON.parse that failed, read again to say what is wrong and where. */
typedef struct OuJson {
    JSContext *ctx;
    JSString *text;
    uint32_t at, length;
} OuJson;

static int ou_json_next(OuJson *j) { return j->at < j->length ? string_get(j->text, j->at) : -1; }

static void ou_json_space(OuJson *j)
{
    int c;
    while ((c = ou_json_next(j)) == ' ' || c == '\t' || c == '\n' || c == '\r')
        j->at++;
}

/* Throws `what` with the place that is read, and answers false. */
static bool ou_json_at(OuJson *j, const char *what)
{
    int line = 1, line_start = 0;
    for (uint32_t i = 0; i < j->at; i++) {
        int c = string_get(j->text, i);
        if (c == '\r' && i + 1 < j->at && string_get(j->text, i + 1) == '\n')
            continue;
        if (c == '\r' || c == '\n') {
            line++;
            line_start = i + 1;
        }
    }
    ou_error(j->ctx, JS_SYNTAX_ERROR, strstr(what, "JSON") ? "%s at position %d (line %d column %d)" : "%s in JSON at position %d (line %d column %d)", what, (int)j->at, line, (int)j->at - line_start + 1);
    return false;
}

static bool ou_json_unexpected(OuJson *j)
{
    static const char *const special[] = { "[object Object]", "undefined", "Infinity", "NaN" };
    const uint32_t around = 10;
    uint32_t from = 0, to = j->length;
    JSContext *ctx = j->ctx;
    JSValue text = JS_MKPTR(JS_TAG_STRING, j->text), token, part;
    int c = ou_json_next(j);

    if (c < 0) {
        JS_ThrowSyntaxError(ctx, "%s", "Unexpected end of JSON input");
        return false;
    }
    if (c == '"')
        return ou_json_at(j, "Unexpected string");
    if (c == '-' || (c >= '0' && c <= '9'))
        return ou_json_at(j, "Unexpected number");
    for (int i = 0; i < countof(special); i++) {
        DynBuf whole;
        bool is_special;
        js_dbuf_init(ctx, &whole);
        ou_put_string(ctx, &whole, text);
        is_special = whole.size == strlen(special[i]) && !memcmp(whole.buf, special[i], whole.size);
        dbuf_free(&whole);
        if (is_special) {
            ou_error(ctx, JS_SYNTAX_ERROR, "\"%s\" is not valid JSON", special[i]);
            return false;
        }
        if (j->length > 20)
            break;
    }
    if (j->length > 2 * around) {
        if (j->at >= around)
            from = j->at - around;
        if (j->at < around || j->at < j->length - around)
            to = j->at + around;
    }
    token = js_sub_string(ctx, j->text, j->at, j->at + 1);
    part = js_sub_string(ctx, j->text, from, to);
    ou_error(ctx, JS_SYNTAX_ERROR, "Unexpected token '%v', %s\"%v\"%s is not valid JSON", token, from > 0 ? "..." : "", part, to < j->length ? "..." : "");
    JS_FreeValue(ctx, token);
    JS_FreeValue(ctx, part);
    return false;
}

static bool ou_json_string(OuJson *j)
{
    for (;;) {
        int c = ou_json_next(j);
        if (c < 0)
            return ou_json_at(j, "Unterminated string");
        if (c < 0x20)
            return ou_json_at(j, "Bad control character in string literal");
        j->at++;
        if (c == '"')
            return true;
        if (c != '\\')
            continue;
        c = ou_json_next(j);
        if (c < 0 || c > 0xff)
            return ou_json_unexpected(j);
        if (c == 'u') {
            for (int i = 0; i < 4; i++) {
                j->at++;
                if (from_hex(ou_json_next(j)) < 0)
                    return ou_json_at(j, "Bad Unicode escape");
            }
        } else if (!strchr("\"\\/bfnrt", c)) {
            return ou_json_at(j, "Bad escaped character");
        }
        j->at++;
    }
}

static bool ou_json_digits(OuJson *j, const char *what)
{
    if (!is_digit(ou_json_next(j)))
        return ou_json_at(j, what);
    while (is_digit(ou_json_next(j)))
        j->at++;
    return true;
}

static bool ou_json_number(OuJson *j)
{
    int c;
    if (ou_json_next(j) == '-')
        j->at++;
    if (ou_json_next(j) == '0') {
        j->at++;
        if (is_digit(ou_json_next(j)))
            return ou_json_at(j, "Unexpected number");
    } else if (!ou_json_digits(j, "No number after minus sign")) {
        return false;
    }
    if (ou_json_next(j) == '.') {
        j->at++;
        if (!ou_json_digits(j, "Unterminated fractional number"))
            return false;
    }
    if ((c = ou_json_next(j)) == 'e' || c == 'E') {
        j->at++;
        if ((c = ou_json_next(j)) == '+' || c == '-')
            j->at++;
        return ou_json_digits(j, "Exponent part is missing a number");
    }
    return true;
}

static bool ou_json_word(OuJson *j, const char *word)
{
    for (; *word; word++, j->at++)
        if (ou_json_next(j) != *word)
            return ou_json_unexpected(j);
    return true;
}

static bool ou_json_name(OuJson *j, const char *what)
{
    ou_json_space(j);
    if (ou_json_next(j) != '"')
        return ou_json_at(j, what);
    j->at++;
    if (!ou_json_string(j))
        return false;
    ou_json_space(j);
    if (ou_json_next(j) != ':')
        return ou_json_at(j, "Expected ':' after property name");
    j->at++;
    return true;
}

/* Answers false when it threw. `open` holds the brackets that are not closed yet. */
static bool ou_json_read(OuJson *j, DynBuf *open)
{
    for (;;) {
        int c;
        ou_json_space(j);
        c = ou_json_next(j);
        if (c == '[' || c == '{') {
            j->at++;
            ou_json_space(j);
            if (ou_json_next(j) != c + 2) {
                dbuf_putc(open, c);
                if (dbuf_error(open))
                    return true;
                if (c == '{' && !ou_json_name(j, "Expected property name or '}'"))
                    return false;
                continue;
            }
            j->at++;
        } else if (c == '"') {
            j->at++;
            if (!ou_json_string(j))
                return false;
        } else if (c == '-' || is_digit(c)) {
            if (!ou_json_number(j))
                return false;
        } else if (!(c == 't' ? ou_json_word(j, "true") : c == 'f' ? ou_json_word(j, "false") : c == 'n' ? ou_json_word(j, "null") : ou_json_unexpected(j))) {
            return false;
        }
        for (;;) {
            ou_json_space(j);
            c = ou_json_next(j);
            if (open->size == 0)
                return c < 0 || ou_json_at(j, "Unexpected non-whitespace character after JSON");
            if (c == ',') {
                j->at++;
                if (open->buf[open->size - 1] == '{' && !ou_json_name(j, "Expected double-quoted property name"))
                    return false;
                break;
            }
            if (c != open->buf[open->size - 1] + 2)
                return ou_json_at(j, open->buf[open->size - 1] == '{' ? "Expected ',' or '}' after property value" : "Expected ',' or ']' after array element");
            j->at++;
            open->size--;
        }
    }
}

static void ou_json_error(JSContext *ctx, const char *text, size_t length)
{
    JSValue thrown = ctx->rt->current_exception, whole;
    OuJson j = { .ctx = ctx };
    DynBuf open;

    /* Not when the stack or the memory ran out. */
    if (!JS_IsObject(thrown) || JS_VALUE_GET_OBJ(thrown)->shape->proto != JS_VALUE_GET_OBJ(ctx->native_error_proto[JS_SYNTAX_ERROR]))
        return;
    thrown = JS_GetException(ctx);
    whole = JS_NewStringLen(ctx, text, length);
    if (JS_IsException(whole)) {
        JS_FreeValue(ctx, thrown);
        return;
    }
    j.text = JS_VALUE_GET_STRING(whole);
    j.length = j.text->len;
    js_dbuf_init(ctx, &open);
    if (ou_json_read(&j, &open))
        JS_Throw(ctx, thrown);
    else
        JS_FreeValue(ctx, thrown);
    dbuf_free(&open);
    JS_FreeValue(ctx, whole);
}
