/* Why a script does not parse, and where, in the words of V8. Part of quickjs.c, which includes it. */

/* ---- Syntax errors ---- */

/* Line and column of a place in the text, both from 1, the column in UTF-16 units. */
static void ou_find_place(const uint8_t *from, const uint8_t *end, const uint8_t *at)
{
    const uint8_t *p = from, *line_start = from;
    ou_syntax_line = 1;
    for (; p < at; p++) {
        bool is_wide = p + 2 < end && p[0] == 0xe2 && p[1] == 0x80 && (p[2] == 0xa8 || p[2] == 0xa9);
        if (*p == '\n' || (*p == '\r' && p[1] != '\n') || is_wide) {
            ou_syntax_line++;
            p += is_wide ? 2 : 0;
            line_start = p + 1;
        }
    }
    ou_syntax_column = 1;
    for (p = line_start; p < at; p++)
        ou_syntax_column += (*p & 0xc0) != 0x80 ? 1 + (*p >= 0xf0) : 0;
}

static void ou_note_place(JSParseState *s, const uint8_t *at) { ou_find_place(s->buf_start, s->buf_end, at); }

static void ou_throw_syntax(JSParseState *s, const uint8_t *at, DynBuf *out)
{
    JSContext *ctx = s->ctx;
    JSValue error;
    if (dbuf_error(out)) {
        dbuf_free(out);
        JS_ThrowOutOfMemory(ctx);
        return;
    }
    ou_note_place(s, at);
    error = JS_NewObjectProtoClass(ctx, ctx->native_error_proto[JS_SYNTAX_ERROR], JS_CLASS_ERROR);
    if (!JS_IsException(error)) {
        ou_finish_error(ctx, error, JS_NewStringLen(ctx, (const char *)out->buf, out->size), false);
        JS_Throw(ctx, error);
        build_backtrace(ctx, ctx->rt->current_exception, JS_UNDEFINED, s->filename, ou_syntax_line, ou_syntax_column,
                        s->cur_func && s->cur_func->backtrace_barrier ? JS_BACKTRACE_FLAG_SINGLE_LEVEL : 0);
    }
    dbuf_free(out);
}

/* A syntax error with the words of `fmt`, as in ou_print, at a place in the text. */
static int ou_syntax(JSParseState *s, const uint8_t *at, const char *fmt, ...)
{
    DynBuf out;
    va_list ap;
    js_dbuf_init(s->ctx, &out);
    va_start(ap, fmt);
    ou_print(s->ctx, &out, fmt, ap);
    va_end(ap);
    ou_throw_syntax(s, at, &out);
    return -1;
}

/* Where a name begins that was just read; otherwise where the parser is. */
static const uint8_t *ou_before(JSParseState *s, JSAtom name)
{
    return s->before_val == TOK_IDENT && s->before_name == name ? s->before : s->token.ptr;
}

static int ou_no_label(JSParseState *s, JSAtom name, bool is_continue)
{
    for (BlockEnv *be = s->cur_func->top_break; is_continue && be; be = be->prev)
        if (be->label_name == name)
            return ou_syntax(s, s->token.ptr, "Illegal continue statement: '%a' does not denote an iteration statement", name);
    return ou_syntax(s, s->token.ptr, "Undefined label '%a'", name);
}

/* The flags of a regular expression that stands in the script. */
static void ou_literal_flags(JSContext *ctx)
{
    JSValue error = JS_GetException(ctx);
    const char *words = JS_ToCString(ctx, ou_stored(ctx, error, JS_ATOM_message));
    if (words && !strncmp(words, "Invalid flags", 13)) {
        JS_FreeValue(ctx, error);
        ou_error(ctx, JS_SYNTAX_ERROR, "Invalid regular expression flags");
    } else {
        JS_Throw(ctx, error);
    }
    JS_FreeCString(ctx, words);
}

/* The first use of a private name that no class declares. */
static void ou_find_private(JSContext *ctx, JSAtom name)
{
    size_t length;
    const char *text = JS_AtomToCStringLen(ctx, &length, name);
    for (const uint8_t *p = ou_script; text && p + length <= ou_script_end; p++) {
        if (memcmp(p, text, length) || (p + length < ou_script_end && (p[length] >= 0x80 || lre_js_is_ident_next(p[length]))))
            continue;
        ou_find_place(ou_script, ou_script_end, p);
        break;
    }
    JS_FreeCString(ctx, text);
}

/* Whether V8 has a token of its own for the name that is read, although a script may use it. */
static bool ou_is_keyword_at_times(JSParseState *s)
{
    static const char *const names[] = { "accessor", "async", "get", "of", "set", "using" };
    size_t length = s->buf_ptr - s->token.ptr;
    for (int i = 0; i < countof(names); i++)
        if (strlen(names[i]) == length && !memcmp(names[i], s->token.ptr, length))
            return true;
    return false;
}

/* The words for a token that should not stand where it does. */
static void ou_put_unexpected(JSParseState *s, DynBuf *out)
{
    int val = s->token.val;
    switch (val) {
    case TOK_EOF: ou_put(out, "Unexpected end of input"); return;
    case TOK_NUMBER: ou_put(out, "Unexpected number"); return;
    case TOK_STRING: ou_put(out, "Unexpected string"); return;
    case TOK_TEMPLATE: ou_put(out, "Unexpected template string"); return;
    case TOK_REGEXP: ou_put(out, "Unexpected regular expression"); return;
    case TOK_ERROR: case '@': case '\\': ou_put(out, "Invalid or unexpected token"); return;
    case TOK_AWAIT: case TOK_ENUM: ou_put(out, "Unexpected reserved word"); return;
    }
    if (val == TOK_IDENT && s->token.u.ident.atom == JS_ATOM_await && s->before_val == TOK_FOR) {
        ou_put(out, "Unexpected reserved word");
        return;
    }
    if (val == TOK_IDENT || val == TOK_PRIVATE_NAME || val == TOK_LET || val == TOK_STATIC || val == TOK_YIELD || (val >= TOK_IMPLEMENTS && val <= TOK_PUBLIC)) {
        if (val != TOK_IDENT && val != TOK_PRIVATE_NAME && s->cur_func && s->cur_func->is_strict_mode) {
            ou_put(out, "Unexpected strict mode reserved word");
            return;
        }
        ou_put(out, val == TOK_IDENT && ou_is_keyword_at_times(s) ? "Unexpected token '" : "Unexpected identifier '");
        ou_put_atom(s->ctx, out, s->token.u.ident.atom);
        ou_put(out, "'");
        return;
    }
    ou_put(out, "Unexpected token '");
    if (val >= TOK_FIRST_KEYWORD && val <= TOK_LAST_KEYWORD)
        ou_put_atom(s->ctx, out, s->token.u.ident.atom);
    else
        dbuf_put(out, s->token.ptr, s->buf_ptr > s->token.ptr ? s->buf_ptr - s->token.ptr : 1);
    ou_put(out, "'");
}

/* What V8 says where the engine says `fmt`. NULL: the token is not expected there. */
static const char *ou_syntax_words(JSParseState *s, const char *fmt)
{
    static const char *const table[][2] = {
        { "unexpected token in expression: '%.*s'", NULL },
        { "Unexpected token '%.*s'", NULL },
        { "Unexpected identifier '%s'", NULL },
        { "Unexpected string template", NULL },
        { "Unexpected regexp", NULL },
        { "expecting '%c'", NULL },
        { "variable name expected", NULL },
        { "missing formal parameter", NULL },
        { "identifier expected", NULL },
        { "invalid property name", NULL },
        { "invalid switch statement", NULL },
        { "class declarations can't appear in single-statement context", NULL },
        { "class statement requires a name", NULL },
        { "cannot mix ?? with && or ||", NULL },
        { "expected 'of' or 'in' in for control expression", NULL },
        { "'for await' loop should be used with 'of'", NULL },
        { "unsupported keyword: %s", NULL },
        { "unexpected 'yield' keyword", NULL },
        { "yield is a reserved identifier", NULL },
        { "expecting target", NULL },
        { "meta expected", NULL },
        { "missing binding pattern", NULL },
        { "rest element cannot have a default value", NULL },
        { "invalid assignment syntax", NULL },
        { "\"use strict\" not allowed in function with default or destructuring parameter", "Illegal 'use strict' directive in function with non-simple parameter list" },
        { "'let' is not a valid lexical identifier", "let is disallowed as a lexically bound name" },
        { "invalid lexical variable name 'let'", "let is disallowed as a lexically bound name" },
        { "super() is only valid in a derived class constructor", "'super' keyword unexpected here" },
        { "'super' is only valid in a method", "'super' keyword unexpected here" },
        { "invalid use of 'super'", "'super' keyword unexpected here" },
        { "private class field forbidden after super", "Unexpected private field" },
        { "Octal literals are not allowed in strict mode", "Octal literals are not allowed in strict mode." },
        { "a declaration in the head of a for-%s loop can't have an initializer", "for-%s loop variable declaration may not have an initializer." },
        { "assignment rest property must be last", "Rest element must be last element" },
        { "rest element must be the last one", "Rest element must be last element" },
        { "await in default expression", "Illegal await-expression in formal parameters of async function" },
        { "yield in default expression", "Yield expression not allowed in formal parameter" },
        { "break must be inside a loop or switch", "Illegal break statement" },
        { "continue must be inside a loop", "Illegal continue statement: no surrounding iteration statement" },
        { "cannot delete a direct reference in strict mode", "Delete of an unqualified identifier in strict mode." },
        { "cannot delete a private class field", "Private fields can not be deleted" },
        { "duplicate __proto__ property name", "Duplicate __proto__ fields are not allowed in object literals" },
        { "duplicate default", "More than one default clause in switch statement" },
        { "expecting catch or finally", "Missing catch or finally after try" },
        { "import.meta only valid in module code", "Cannot use 'import.meta' outside a module" },
        { "invalid argument name in strict code", "Unexpected eval or arguments in strict mode" },
        { "invalid function name in strict code", "Unexpected eval or arguments in strict mode" },
        { "invalid lvalue in strict mode", "Unexpected eval or arguments in strict mode" },
        { "invalid variable name in strict mode", "Unexpected eval or arguments in strict mode" },
        { "invalid assignment left-hand side", "Invalid left-hand side in assignment" },
        { "invalid destructuring target", "Invalid destructuring assignment target" },
        { "missing destructuring target", NULL },
        { "invalid for-in/of left-hand side", "Invalid left-hand side in for-loop" },
        { "invalid first character of private name", "Invalid or unexpected token" },
        { "invalid keyword: with", "Strict mode code may not include a with statement" },
        { "missing initializer for variable", "Missing initializer in const declaration" },
        { "line terminator not allowed after throw", "Illegal newline after throw" },
        { "new.target only allowed within functions", "new.target expression is not allowed here" },
        { "return in a static initializer block", "Illegal return statement" },
        { "return not in a function", "Illegal return statement" },
        { "template literal cannot appear in an optional chain", "Invalid tagged template on optional chain" },
        { "unexpected 'await' keyword", "Unexpected reserved word" },
        { "for await is only valid in asynchronous functions", "Unexpected reserved word" },
        { "unexpected character", "Invalid or unexpected token" },
        { "unexpected end of comment", "Invalid or unexpected token" },
        { "unexpected end of regexp", "Invalid regular expression: missing /" },
        { "unexpected line terminator in regexp", "Invalid regular expression: missing /" },
        { "unparenthesized unary expression can't appear on the left-hand side of '**'", "Unary operator used immediately before exponentiation expression. Parenthesis must be used to disambiguate operator precedence" },
        { "'arguments' identifier is not allowed in class field initializer", "'arguments' is not allowed in class field initializer or static initialization block" },
        { "'for of' expression cannot start with 'async'", "The left-hand side of a for-of loop may not be 'async'." },
        { "too many arguments in function call (only %d allowed)", "Too many arguments in function call (only %d allowed)" },
    };
    for (int i = 0; i < countof(table); i++)
        if (!strcmp(fmt, table[i][0]))
            return table[i][1];
    return fmt;
}

static void ou_syntax_error(JSParseState *s, const char *fmt, va_list ap)
{
    const int val = s->token.val;
    const uint8_t *at = s->token.ptr;
    const char *words = ou_syntax_words(s, fmt);
    char buf[256];
    DynBuf out;

    /* Where the words depend on what stands there. */
    if (!strcmp(fmt, "expecting '%c'") && s->before_name == JS_ATOM_await && s->before_val == TOK_IDENT && val != TOK_EOF) {
        words = "await is only valid in async functions and the top level bodies of modules";
        at = s->before;
    } else if (!strcmp(fmt, "expecting '%c'") && val == TOK_ARROW) {
        words = "Malformed arrow function parameter list";
    } else if (!strcmp(fmt, "variable name expected") && (val == '[' || val == '{')) {
        words = "Missing initializer in destructuring declaration";
    } else if (!strcmp(fmt, "missing destructuring target") && (val == TOK_NUMBER || val == TOK_STRING)) {
        words = "Invalid destructuring assignment target";
    } else if (!strcmp(fmt, "missing formal parameter") && (val == TOK_NUMBER || val == TOK_STRING) && s->cur_func->func_type == JS_PARSE_FUNC_ARROW) {
        words = "Invalid destructuring assignment target";
    } else if (!strcmp(fmt, "invalid increment/decrement operand")) {
        words = val == TOK_INC || val == TOK_DEC ? "Invalid left-hand side expression in postfix operation" : "Invalid left-hand side expression in prefix operation";
    } else if (!strcmp(fmt, "lexical declarations can't appear in single-statement context")) {
        words = val == TOK_CONST ? NULL : "Lexical declaration cannot appear in a single-statement context";
    } else if (!strcmp(fmt, "expected '}' after template expression")) {
        words = val == TOK_EOF ? NULL : "Missing } in template expression";
    } else if (!strcmp(fmt, "expecting field name")) {
        words = val == TOK_TEMPLATE ? "Invalid tagged template on optional chain" : NULL;
    } else if (!strcmp(fmt, "function name expected")) {
        words = val == '(' ? "Function statements require a function name" : NULL;
    } else if (!strcmp(fmt, "function declarations can't appear in single-statement context")) {
        words = val != TOK_FUNCTION ? "Async functions can only be declared at the top level or inside a block."
              : peek_token(s, false) == '*' ? "Generators can only be declared at the top level or inside a block."
              : s->cur_func->is_strict_mode ? "In strict mode code, functions can only be declared at top level or inside a block."
              : "In non-strict mode code, functions can only be declared at top level, inside a block, or as the body of an if statement.";
    } else if (!strcmp(fmt, "'%s' is a reserved identifier")) {
        words = s->cur_func->is_strict_mode && val != TOK_AWAIT && val != TOK_ENUM ? "Unexpected strict mode reserved word" : "Unexpected reserved word";
    } else if (!strcmp(fmt, "unexpected end of string")) {
        words = *at == '`' || *at == '}' ? "Unexpected end of input" : "Invalid or unexpected token";
        if (*at == '`' || *at == '}')
            at = s->buf_end;
    } else if (!strcmp(fmt, "invalid number literal")) {
        const uint8_t *p = at;
        words = "Invalid or unexpected token";
        if (p[0] == '0' && p[1] == '_')
            words = "Numeric separator can not be used after leading 0.";
        while (*p == '_' || lre_js_is_ident_next(*p)) {
            if (p[0] == '_' && p[1] == '_')
                words = "Only one underscore is allowed as numeric separator";
            else if (p[0] == '_' && !lre_js_is_ident_next(p[1]))
                words = "Numeric separators are not allowed at the end of numeric literals";
            p++;
        }
    }
    if (words) {
        /* What is wrong stands before the token that is read. */
        static const char *const before[] = { "Missing initializer in const", "Illegal break", "Illegal continue", "Invalid left-hand side in assignment", "Invalid left-hand side expression in prefix", "Illegal newline", "Unexpected eval or", "Duplicate parameter", "'super' keyword", "Function statements", "Rest element must", "Delete of" };
        for (int i = 0; i < countof(before); i++)
            if (!strncmp(words, before[i], strlen(before[i])) && s->before)
                at = s->before;
    }
    js_dbuf_init(s->ctx, &out);
    if (words) {
        vsnprintf(buf, sizeof(buf), words, ap);
        ou_put(&out, buf);
    } else {
        ou_put_unexpected(s, &out);
    }
    ou_throw_syntax(s, at, &out);
}

/* Whether a target of a destructuring assignment, which begins at `at`, ends where the parser stands. */
static int ou_ends_target(JSParseState *s, const uint8_t *at, int close)
{
    if (s->token.val == ',' || s->token.val == '=' || s->token.val == close)
        return 0;
    return ou_syntax(s, at, "Invalid destructuring assignment target");
}

/* Whether the escape at `at`, "u{110000}", names a character that Unicode does not have. */
static bool ou_is_past_unicode(const uint8_t *at)
{
    uint32_t code = 0;
    if (at[0] != 'u' || at[1] != '{')
        return false;
    for (at += 2; from_hex(*at) >= 0 && code <= 0x10FFFF; at++)
        code = code << 4 | from_hex(*at);
    return code > 0x10FFFF;
}

/* ---- Functions made of texts: new Function('a', 'return a') ---- */

/* How long a text is in UTF-8. */
static size_t ou_utf8_length(JSValueConst text)
{
    JSString *p = JS_VALUE_GET_STRING(text);
    size_t length = 0;
    for (uint32_t i = 0; i < p->len; i++) {
        uint32_t c = string_get(p, i);
        length += c < 0x80 ? 1 : c < 0x800 ? 2 : 3;
        /* The two halves of a pair are four bytes together. */
        if (is_hi_surrogate(c) && i + 1 < p->len && is_lo_surrogate(string_get(p, i + 1)))
            length -= 2;
    }
    return length;
}

/* Takes the place where the parameters of the function that begins at `function` have to end. 0: it is not made of texts. */
static size_t ou_take_parameters_end(JSParseState *s, const uint8_t *function)
{
    size_t end = function == s->buf_start + 1 ? ou_parameters_end : 0;
    ou_parameters_end = 0;
    return end;
}

/* The bracket that is read closes the parameters: only the one we wrote ourselves may. */
static int ou_ends_parameters(JSParseState *s, size_t end)
{
    size_t at = s->token.ptr - s->buf_start;
    if (!end || at == end)
        return 0;
    return ou_syntax(s, s->token.ptr, at < end ? "Arg string terminates parameters early" : "Unexpected end of arg string");
}

/* The bracket that is read closes the function: nothing may follow but the bracket we wrote ourselves. */
static int ou_ends_made_function(JSParseState *s, size_t is_made)
{
    if (!is_made || s->buf_ptr == s->buf_end - 1)
        return 0;
    return ou_syntax(s, s->token.ptr, "Single function literal required");
}
