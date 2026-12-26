/* Included at the end of quickjs.c: where a text stands in a text, and patterns that list many words. */

/* ---- A text in a text ---- */

/* So many of the first characters are compared before all of them are, and so often all of them are compared in vain before the
   texts are read in the way that takes long for no text. */
enum { OU_FIRST = 16, OU_IN_VAIN = 8 };

static inline int ou_character(JSString *text, int i, bool is_back) { return string_get(text, is_back ? text->len - 1 - i : i); }

/* Where the greatest end of a text begins, by the usual order of characters or by the opposite one, and how long it is until it
   repeats itself. */
static int ou_greatest_end(JSString *text, bool is_back, bool is_opposite, int *period)
{
    int start = 0, other = 1, alike = 0, len = text->len;
    *period = 1;
    while (other + alike < len) {
        int a = ou_character(text, start + alike, is_back), b = ou_character(text, other + alike, is_back);
        if (a == b) {
            if (++alike == *period) {
                other += alike;
                alike = 0;
            }
        } else if ((a > b) != is_opposite) {
            other += alike + 1;
            alike = 0;
            *period = other - start;
        } else {
            start = other++;
            alike = 0;
            *period = 1;
        }
    }
    return start;
}

/* Where `part` stands in `text`, from `from` on, or -1. Backwards, both are read and counted from their ends. The time grows with
   both texts, not with one times the other, whatever they are (M. Crochemore, D. Perrin: Two-way string-matching). */
static int ou_find_text(JSString *text, JSString *part, int from, bool is_back)
{
    int len = text->len, size = part->len, period, other_period, known = 0, kept, i;
    int cut = ou_greatest_end(part, is_back, false, &period), other = ou_greatest_end(part, is_back, true, &other_period);
    if (other > cut) {
        cut = other;
        period = other_period;
    }
    for (i = 0; i < cut && ou_character(part, i, is_back) == ou_character(part, i + period, is_back); i++)
        continue;
    kept = i == cut ? size - period : 0;
    if (i < cut)
        period = max_int(cut - 1, size - cut) + 1;
    while (from <= len - size) {
        for (i = max_int(cut, known); i < size && ou_character(part, i, is_back) == ou_character(text, from + i, is_back); i++)
            continue;
        if (i < size) {
            from += i - cut + 1;
            known = 0;
            continue;
        }
        for (i = cut; i > known && ou_character(part, i - 1, is_back) == ou_character(text, from + i - 1, is_back); i--)
            continue;
        if (i <= known)
            return from;
        from += period;
        known = kept;
    }
    return -1;
}

/* Whether `part` stands at `at` in `text`. `in_vain` counts how often it was only found out after the first characters. */
static bool ou_stands_at(JSString *text, JSString *part, int at, int *in_vain)
{
    int first = min_int(part->len, OU_FIRST);
    if (string_cmp(text, part, at, 0, first))
        return false;
    if (first == part->len || !string_cmp(text, part, at + first, first, part->len - first))
        return true;
    ++*in_vain;
    return false;
}

static int string_indexof(JSString *text, JSString *part, int from)
{
    int in_vain = 0, last = text->len - part->len;
    if (part->len == 0)
        return from;
    for (; from <= last; from++) {
        from = string_indexof_char(text, string_get(part, 0), from);
        if (from < 0 || from > last)
            return -1;
        if (ou_stands_at(text, part, from, &in_vain))
            return from;
        if (in_vain > OU_IN_VAIN)
            return ou_find_text(text, part, from + 1, false);
    }
    return -1;
}

/* Where `part` stands last in `text`, at `from` or before it, or -1. */
static int ou_last_index(JSString *text, JSString *part, int from)
{
    int in_vain = 0, last = text->len - part->len;
    for (; from >= 0; from--) {
        if (ou_stands_at(text, part, from, &in_vain))
            return from;
        if (in_vain > OU_IN_VAIN) {
            from = ou_find_text(text, part, last - (from - 1), true);
            return from < 0 ? -1 : last - from;
        }
    }
    return -1;
}

/* ---- Many words in a pattern ---- */

/* One of the words that a pattern lists: what is not written of it yet, its next character, and which one it is. */
typedef struct { const uint8_t *at, *end; uint32_t next; int number; } OuWord;

/* Reads a character of a pattern that stands for itself and says where the next one begins. NULL: it is none. Characters that the
   pattern takes for the same are given as the same. */
static const uint8_t *ou_plain_character(const uint8_t *at, const uint8_t *end, int flags, uint32_t *character)
{
    bool is_unicode = flags & (LRE_FLAG_UNICODE | LRE_FLAG_UNICODE_SETS), is_escaped = at < end && *at == '\\';
    const char *others = is_unicode ? "\\^$.*+?()[]{}|/" : "\\^$.*+?()[]{}|/!\"#%&',-:;<=>@_`~";
    at += is_escaped;
    if (at >= end || !*at)
        return NULL;
    if (*at < 128) {
        if (is_escaped ? !strchr(others, *at) : strchr("^$.*+?()[]{}|", *at) != NULL)
            return NULL;
        *character = *at++;
    } else {
        *character = utf8_decode(at, &at);
        if (is_escaped || (*character >= 0xD800 && *character < 0xE000))
            return NULL;
    }
    if (flags & LRE_FLAG_IGNORECASE)
        *character = lre_canonicalize(*character, is_unicode);
    return at;
}

static int ou_compare_words(const void *a, const void *b, void *opaque)
{
    const OuWord *one = a, *other = b;
    if (one->next != other->next)
        return one->next < other->next ? -1 : 1;
    return one->number - other->number;
}

static void ou_put_words(DynBuf *out, OuWord *words, int count, int flags, int depth);

/* Writes words that begin with the same character: once as far as they are the same, and then what each goes on with. */
static void ou_put_alike(DynBuf *out, OuWord *words, int count, int flags, int depth)
{
    const uint8_t *start = words[0].at;
    if (count == 1) {
        dbuf_put(out, start, words[0].end - start);
        return;
    }
    for (bool is_same = true; is_same;) {
        uint32_t first, next;
        is_same = ou_plain_character(words[0].at, words[0].end, flags, &first) != NULL;
        for (int i = 1; is_same && i < count; i++)
            is_same = ou_plain_character(words[i].at, words[i].end, flags, &next) && next == first;
        for (int i = 0; is_same && i < count; i++)
            words[i].at = ou_plain_character(words[i].at, words[i].end, flags, &next);
    }
    dbuf_put(out, start, words[0].at - start);
    dbuf_putstr(out, "(?:");
    ou_put_words(out, words, count, flags, depth + 1);
    dbuf_putc(out, ')');
}

/* Writes words of which one has to stand at a place, so that few of them are tried there. Two that begin with different characters
   never stand at the same place, so those that begin alike can be put together. The order of these stays, for the first one that
   the rest of the pattern goes with is the match. */
static void ou_put_words(DynBuf *out, OuWord *words, int count, int flags, int depth)
{
    enum { DEEPEST = 60 };
    bool is_first = true, has_empty = false;
    for (int i = 0, end; i < count; i = end) {
        for (end = i; end < count && words[end].at < words[end].end; end++)
            ou_plain_character(words[end].at, words[end].end, flags, &words[end].next);
        if (depth < DEEPEST)
            rqsort(&words[i], end - i, sizeof(words[0]), ou_compare_words, NULL);
        for (int alike; i < end; i += alike) {
            for (alike = 1; depth < DEEPEST && i + alike < end && words[i + alike].next == words[i].next; alike++)
                continue;
            if (!is_first)
                dbuf_putc(out, '|');
            is_first = false;
            ou_put_alike(out, &words[i], alike, flags, depth);
        }
        if (end < count) {
            /* A word that ends here. Another one that does is the same word. */
            if (!has_empty && !is_first)
                dbuf_putc(out, '|');
            is_first = false;
            has_empty = true;
            end++;
        }
    }
}

/* What follows the opening of a group. NULL: it changes the flags. */
static const uint8_t *ou_enter_group(const uint8_t *at, const uint8_t *end, bool *is_behind)
{
    *is_behind = false;
    if (++at >= end || *at != '?')
        return at;
    if (end - at < 3 || !strchr(":=!<", at[1]))
        return NULL;
    if (at[1] != '<')
        return at + 2;
    *is_behind = at[2] == '=' || at[2] == '!';
    while (!*is_behind && at + 3 < end && at[2] != '>')
        at++;
    return at + 3;
}

/* What follows a class such as [a-z]. */
static const uint8_t *ou_pass_class(const uint8_t *at, const uint8_t *end, int flags)
{
    int depth = 0;
    do {
        if (*at == '\\')
            at++;
        else if (*at == '[' && (depth == 0 || (flags & LRE_FLAG_UNICODE_SETS)))
            depth++;
        else if (*at == ']')
            depth--;
        at++;
    } while (at < end && depth > 0);
    return at;
}

/* Reads the words that are listed from `at` on. The first of them begins there. Gives where the last one ends, or NULL if there is
   no word. */
static const uint8_t *ou_read_words(JSContext *ctx, const uint8_t *at, const uint8_t *end, int flags, OuWord **words, int *room,
                                    int *count)
{
    const uint8_t *last = NULL;
    *count = 0;
    for (;; at++) {
        const uint8_t *start = at, *next;
        uint32_t character;
        while ((next = ou_plain_character(at, end, flags, &character)))
            at = next;
        if (at < end && *at != '|' && *at != ')')
            return last;
        if (*count == *room) {
            int size = *room * 2 + 16;
            OuWord *more = js_realloc_rt(ctx->rt, *words, sizeof(more[0]) * size);
            if (!more)
                return last;
            *words = more;
            *room = size;
        }
        (*words)[*count] = (OuWord){ start, at, 0, *count };
        ++*count;
        last = at;
        if (at >= end || *at == ')')
            return last;
    }
}

/* A pattern that finds the same as `pattern`, but where a long list of words, as in one|two|three, is written so that at each place
   of a text only those are tried that begin as the text does there. NULL: `pattern` has no such list. */
static char *ou_gather_words(JSContext *ctx, const char *pattern, size_t *length, int flags)
{
    enum { FEW = 8 };
    const uint8_t *at = (const uint8_t *)pattern, *end = at + *length, *written = at, *last;
    int open = 0, behind = 0, room = 0, count;
    bool is_start = true, is_behind;
    OuWord *words = NULL;
    DynBuf out;

    js_dbuf_init(ctx, &out);
    while (at && at < end) {
        /* Behind a place a text is read backwards, where the order of all words matters. */
        if (is_start && !behind && (last = ou_read_words(ctx, at, end, flags, &words, &room, &count))) {
            if (count > FEW) {
                dbuf_put(&out, written, at - written);
                ou_put_words(&out, words, count, flags, 0);
                written = last;
            }
            at = last;
            is_start = false;
            continue;
        }
        is_start = *at == '|' || *at == '(';
        if (*at == '(') {
            at = ou_enter_group(at, end, &is_behind);
            open++;
            if (is_behind && !behind)
                behind = open;
        } else if (*at == '[') {
            at = ou_pass_class(at, end, flags);
        } else {
            if (*at == ')' && open-- == behind)
                behind = 0;
            at += *at == '\\' ? 2 : 1;
        }
    }
    js_free_rt(ctx->rt, words);
    if (!at || written == (const uint8_t *)pattern) {
        dbuf_free(&out);
        return NULL;
    }
    if (end > written)
        dbuf_put(&out, written, end - written);
    *length = out.size;
    dbuf_putc(&out, '\0');
    if (dbuf_error(&out)) {
        dbuf_free(&out);
        return NULL;
    }
    return (char *)out.buf;
}
