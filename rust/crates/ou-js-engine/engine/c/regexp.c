/* Included at the end of quickjs.c: what the engine does with the matches of an expression. */

/* ---- The last match, for RegExp.$1 and its kin ---- */

static struct { bool is_set; JSValue input; int at[20]; int paren[2]; } ou_last;

static void ou_keep_match(JSContext *ctx, JSValueConst input, uint8_t **capture, int count, const uint8_t *from, int shift)
{
    if (ou_last.is_set)
        JS_FreeValue(ctx, ou_last.input);
    ou_last.is_set = true;
    ou_last.input = js_dup(input);
    for (int i = 0; i < 10; i++) {
        bool is_there = i < count && capture[2 * i] && capture[2 * i + 1];
        ou_last.at[2 * i] = is_there ? (capture[2 * i] - from) >> shift : 0;
        ou_last.at[2 * i + 1] = is_there ? (capture[2 * i + 1] - from) >> shift : 0;
    }
    uint8_t **paren = &capture[2 * (count - 1)];
    bool is_there = count > 1 && paren[0] && paren[1];
    ou_last.paren[0] = is_there ? (paren[0] - from) >> shift : 0;
    ou_last.paren[1] = is_there ? (paren[1] - from) >> shift : 0;
}

/* 1 to 9: a group, 10: the text, 11: the match, 12: the last group, 13 and 14: what stands before and after the match. */
static JSValue ou_last_match(JSContext *ctx, JSValueConst this_val, int magic)
{
    JSString *input;
    if (!ou_last.is_set)
        return js_empty_string(ctx->rt);
    input = JS_VALUE_GET_STRING(ou_last.input);
    switch (magic) {
    case 10: return js_dup(ou_last.input);
    case 11: return js_sub_string(ctx, input, ou_last.at[0], ou_last.at[1]);
    case 12: return js_sub_string(ctx, input, ou_last.paren[0], ou_last.paren[1]);
    case 13: return js_sub_string(ctx, input, 0, ou_last.at[0]);
    case 14: return js_sub_string(ctx, input, ou_last.at[1], input->len);
    default: return js_sub_string(ctx, input, ou_last.at[2 * magic], ou_last.at[2 * magic + 1]);
    }
}

static JSValue ou_ignore(JSContext *ctx, JSValueConst this_val, JSValueConst value, int magic) { return JS_UNDEFINED; }

/* ---- What stands for a match ---- */

/* Writes what String.prototype.replace puts in the place of a match: `rep` is a text, in which $1 and its kin stand for parts of
   the match, or a function that is asked. */
static int ou_put_replacement(JSContext *ctx, StringBuffer *out, JSValueConst rep, JSValueConst text, uint8_t **capture,
                              const uint8_t *code, const uint8_t *from, int shift)
{
    enum { BESIDES = 3 };
    int count = lre_get_capture_count(code), given = count, failed = -1;
    const char *name = lre_get_groupnames(code);
    JSString *whole = JS_VALUE_GET_STRING(text);
    JSValue groups = JS_UNDEFINED, position = js_int32((capture[0] - from) >> shift), made;
    JSValue *values;

    if (JS_IsString(rep) && string_indexof_char(JS_VALUE_GET_STRING(rep), '$', 0) < 0)
        return string_buffer_concat_value(out, rep);
    values = js_malloc(ctx, sizeof(values[0]) * (count + BESIDES));
    if (!values)
        return -1;
    for (int i = 0; i < count; i++)
        values[i] = JS_UNDEFINED;
    if (name) {
        groups = JS_NewObjectProto(ctx, JS_NULL);
        if (JS_IsException(groups))
            goto done;
    }
    for (int i = 0; i < count; i++) {
        uint8_t **match = &capture[2 * i];
        if (match[0] && match[1])
            values[i] = js_sub_string(ctx, whole, (match[0] - from) >> shift, (match[1] - from) >> shift);
        if (JS_IsException(values[i]))
            goto done;
        if (!name || i == 0)
            continue;
        if (*name) {
            JSAtom key = JS_NewAtom(ctx, name);
            /* Of several groups with one name the one that matched counts. */
            bool is_wanted = key != JS_ATOM_NULL && (!JS_IsUndefined(values[i]) || !JS_HasProperty(ctx, groups, key));
            int kept = is_wanted ? JS_DefinePropertyValue(ctx, groups, key, js_dup(values[i]), JS_PROP_C_W_E) : 0;
            JS_FreeAtom(ctx, key);
            if (kept < 0 || key == JS_ATOM_NULL)
                goto done;
        }
        name += strlen(name) + LRE_GROUP_NAME_TRAILER_LEN;
    }
    if (JS_IsString(rep)) {
        JSValue parts = js_create_array(ctx, count, vc(values));
        JSValueConst of[] = { values[0], text, position, parts, groups, rep };
        made = JS_IsException(parts) ? JS_EXCEPTION : js_string___GetSubstitution(ctx, JS_UNDEFINED, countof(of), of);
        JS_FreeValue(ctx, parts);
    } else {
        values[given++] = position;
        values[given++] = js_dup(text);
        if (!JS_IsUndefined(groups))
            values[given++] = js_dup(groups);
        made = JS_ToStringFree(ctx, JS_Call(ctx, rep, JS_UNDEFINED, given, vc(values)));
    }
    if (!JS_IsException(made))
        failed = string_buffer_concat_value_free(out, made);
done:
    for (int i = 0; i < given; i++)
        JS_FreeValue(ctx, values[i]);
    JS_FreeValue(ctx, groups);
    js_free(ctx, values);
    return failed;
}

/* ---- Where a text is split ---- */

/* The expression that splits a text if nothing about it is the script's own, so that a search finds where it matches next. */
static JSRegExp *ou_plain_splitter(JSContext *ctx, JSValueConst rx, JSValueConst constructor)
{
    JSRegExp *re = js_same_value(ctx, constructor, ctx->regexp_ctor) ? js_get_regexp(ctx, rx, false) : NULL;
    if (!re || js_is_standard_regexp(ctx, rx) <= 0 || (lre_get_flags(str8(re->bytecode)) & LRE_FLAG_STICKY))
        return NULL;
    return re;
}

/* Where the next match begins, from `at` on. -1: nowhere, -2: an error was thrown. */
static int ou_find_match(JSContext *ctx, JSRegExp *re, JSString *text, int at)
{
    const uint8_t *code = str8(re->bytecode), *from = str8(text);
    uint8_t **capture = js_malloc(ctx, sizeof(capture[0]) * max_int(lre_get_alloc_count(code), 2));
    int found = -2, answer;
    if (!capture)
        return found;
    answer = lre_exec(capture, code, from, at, text->len, text->is_wide_char, ctx);
    if (answer == 1)
        found = (capture[0] - from) >> text->is_wide_char;
    else if (answer >= 0)
        found = -1;
    else if (answer == LRE_RET_TIMEOUT)
        JS_ThrowInterrupted(ctx);
    else
        JS_ThrowOutOfMemory(ctx);
    js_free(ctx, capture);
    return found;
}
