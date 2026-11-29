# Reads a helm-unittest suite file the way assertions-can-fail.sh needs to
# rewrite it (#11511), line by line: the helm-test job has no YAML library
# for a shell to use.
#
# On helm-unittest 1.2.1 a negated assertion (notExists, notEqual,
# notContains, notMatchRegex, isNull and the rest, or a positive one with
# `not: true`) passes on a template that renders no document, having
# checked nothing: each validator passes a negation over no document. So
# where `out` names a file, this writes the suite there with a probe put
# before each such assertion, on the same template:
#
#   - not: true
#     hasDocuments:
#       count: 0
#     template: <the assertion's own, if it names one>
#
# which fails when that template renders no document, and passes when it
# renders one. An assertion that selects its documents by a documentSelector
# of its own gets none: one that selects nothing fails as it is ("document
# not found"). Nor does one about the documents as a whole (hasDocuments,
# containsDocument, a template's failure, a snapshot), which no document
# answers as it should.
#
# Whether or not it writes, it prints one tab-separated line for each
# assertion it reads, for the suite to name a failing probe with, and for
# Tests/Ops/HelmUnittestAssertions.test.js to hold against what a YAML
# parser reads:
#
#   item   suite test index line type not template selector probe
#   anchor suite test name           (an asserts list others share)
#   alias  suite test name           (a test whose asserts are another's)
#
# where index counts the test's assertions from 0, line is the assertion's
# first line in the file, not is the `not:` it is written with (or empty),
# selector is yes or no, and probe is the index the probe before it has in
# the rewritten list, or - when it has none. An assertion this cannot read
# (no type it knows, or two) has type ?, and gets no probe.
#
# It relies on the layout HelmUnittestAssertions.test.js holds the suites
# to: each test begins with `- it:`, an asserts list is written in block
# style (or is an alias of one), and each assertion is an item of it whose
# keys - its type, not, template, documentSelector - are plain keys of the
# item, the first on its `- ` line.
#
#   awk -v out=<rewritten suite> -f probe-negated-assertions.awk <suite>
#   awk -v tables=1 -f probe-negated-assertions.awk     (prints its tables)

BEGIN {
    # assertTypeMapping in helm-unittest 1.2.1's pkg/unittest/assertion.go.
    split("matchSnapshot matchSnapshotRaw equal notEqual greaterOrEqual " \
        "notGreaterOrEqual lessOrEqual notLessOrEqual equalRaw notEqualRaw " \
        "exists notExists matchRegex notMatchRegex matchRegexRaw " \
        "notMatchRegexRaw contains notContains isKind isAPIVersion " \
        "hasDocuments isSubset isNotSubset isNullOrEmpty isNotNullOrEmpty " \
        "failedTemplate notFailedTemplate containsDocument lengthEqual " \
        "notLengthEqual isNull isNotNull isEmpty isNotEmpty isType isNotType", list, " ")
    for (i in list) {
        TYPE[list[i]] = 1
    }
    # The antonyms there: a validator run negated, unless `not: true` turns
    # it back.
    split("notEqual notGreaterOrEqual notLessOrEqual notEqualRaw notExists " \
        "notMatchRegex notMatchRegexRaw notContains isNotSubset " \
        "isNotNullOrEmpty notFailedTemplate notLengthEqual isNull isNotEmpty " \
        "isNotType", list, " ")
    for (i in list) {
        ANTONYM[list[i]] = 1
    }
    # About the documents as a whole, or the render: no document is an answer.
    split("matchSnapshot matchSnapshotRaw hasDocuments failedTemplate " \
        "notFailedTemplate containsDocument", list, " ")
    for (i in list) {
        WHOLE[list[i]] = 1
    }
    if (tables) {
        for (t in TYPE) {
            print "type\t" t "\t" ((t in ANTONYM) ? "antonym" : "-") "\t" ((t in WHOLE) ? "whole" : "-")
        }
        exit
    }
    in_list = 0
    have_item = 0
}

function indent_of(s) {
    match(s, /^ */)
    return RLENGTH
}

function emit(s) {
    if (out != "") {
        print s > out
    }
}

# The key a line holds at column `at` (the number of characters before it),
# or "".
function key_at(s, at,    rest) {
    rest = substr(s, at + 1)
    if (!match(rest, /^[A-Za-z_][A-Za-z0-9_]*:([ \t]|$)/)) {
        return ""
    }
    rest = substr(rest, 1, RLENGTH)
    sub(/:[ \t]*$/, "", rest)
    return rest
}

# The value after the key at column `at`, without a comment after a plain one.
function value_at(s, at,    rest) {
    rest = substr(s, at + 1)
    sub(/^[A-Za-z_][A-Za-z0-9_]*:[ \t]*/, "", rest)
    if (rest !~ /^["']/) {
        sub(/[ \t]+#.*$/, "", rest)
    }
    sub(/[ \t]+$/, "", rest)
    return rest
}

# A scalar as YAML reads it, where it is plain or quoted on one line.
function scalar(v) {
    if (v ~ /^".*"$/) {
        v = substr(v, 2, length(v) - 2)
        gsub(/\\"/, "\"", v)
        return v
    }
    if (v ~ /^'.*'$/) {
        v = substr(v, 2, length(v) - 2)
        gsub(/''/, "'", v)
        return v
    }
    return v
}

function read_key(s, at,    key) {
    key = key_at(s, at)
    if (key == "") {
        return
    }
    if (key in TYPE) {
        types++
        item_type = key
    } else if (key == "not") {
        item_not = value_at(s, at)
    } else if (key == "template") {
        item_template = value_at(s, at)
    } else if (key == "documentSelector") {
        item_selector = "yes"
    }
}

function start_item(s) {
    have_item = 1
    item_indent = indent_of(s)
    item_line = NR
    item_text = s
    types = 0
    item_type = ""
    item_not = ""
    item_template = ""
    item_selector = "no"
    if (match(s, /^ *-[ \t]+[^ \t]/)) {
        key_column = RLENGTH - 1
        read_key(s, key_column)
    } else {
        key_column = -1
    }
}

function flush_item(    type, negated, probe, pad) {
    if (!have_item) {
        return
    }
    have_item = 0
    type = (types == 1) ? item_type : "?"
    negated = (type in ANTONYM) != (item_not == "true")
    probe = "-"
    if (type != "?" && negated && !(type in WHOLE) && item_selector == "no") {
        probe = items + probes
        probes++
        pad = substr(item_text, 1, item_indent)
        emit(pad "- not: true")
        emit(pad "  hasDocuments:")
        emit(pad "    count: 0")
        if (item_template != "") {
            emit(pad "  template: " item_template)
        }
    }
    emit(item_text)
    print "item\t" suite "\t" test "\t" items "\t" item_line "\t" type "\t" scalar(item_not) "\t" scalar(item_template) "\t" item_selector "\t" probe
    items++
}

{
    line = $0
    if (in_list) {
        if (line ~ /^[ \t]*$/ || line ~ /^[ \t]*#/) {
            if (have_item) {
                item_text = item_text "\n" line
            } else {
                emit(line)
            }
            next
        }
        indent = indent_of(line)
        if (line ~ /^ *-([ \t]|$)/ && (item_indent < 0 ? indent >= list_indent : indent == item_indent)) {
            flush_item()
            start_item(line)
            next
        }
        if (have_item && indent > item_indent) {
            item_text = item_text "\n" line
            if (indent == key_column) {
                read_key(line, key_column)
            }
            next
        }
        flush_item()
        in_list = 0
    }

    if (line ~ /^suite:/) {
        suite = scalar(value_at(line, 0))
    } else if (line ~ /^ *- +it:/) {
        match(line, /^ *- +/)
        test = scalar(value_at(line, RLENGTH))
        items = 0
        probes = 0
    } else if (line ~ /^ *asserts:/) {
        indent = indent_of(line)
        rest = value_at(line, indent)
        if (rest ~ /^\*/) {
            print "alias\t" suite "\t" test "\t" substr(rest, 2)
        } else {
            if (rest ~ /^&/) {
                print "anchor\t" suite "\t" test "\t" substr(rest, 2)
            }
            in_list = (rest == "" || rest ~ /^&[^ \t]+$/)
            list_indent = indent
            item_indent = -1
        }
    }
    emit(line)
}

END {
    if (!tables) {
        flush_item()
    }
}
