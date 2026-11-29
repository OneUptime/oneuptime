package provider

import (
	"context"
	"encoding/json"
	"strings"
	"testing"
)

// The Plugin Framework calls StringSemanticEquals as
// proposedNewValuable.StringSemanticEquals(ctx, priorValuable) — receiver is
// the post-apply server value, argument is the prior planned value. All tests
// below mirror that convention.

// Replays a "was" / "now" payload pattern from real CI failures (the server
// adds MonitorCriteriaInstance.isEnabled = true on create) and confirms
// JSONSubsetValue.StringSemanticEquals reports them equal so the framework
// absorbs the server default instead of raising "Provider produced
// inconsistent result after apply".
func TestStringSemanticEquals_AbsorbsServerIsEnabledDefault(t *testing.T) {
	planned := `{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"id":"step-ping-1","monitorCriteria":{"_type":"MonitorCriteria","value":{"monitorCriteriaInstanceArray":[{"_type":"MonitorCriteriaInstance","value":{"alerts":[],"changeMonitorStatus":true,"createAlerts":false,"createIncidents":false,"description":"Host responds to ping","filterCondition":"All","filters":[{"_type":"CriteriaFilter","value":{"checkOn":"Is Online","filterType":"True"}}],"id":"criteria-ping-online","incidents":[],"monitorStatusId":"5944e59e-1ce5-4122-95e0-53f102d76920","name":"Ping Success"}}]}},"monitorDestination":{"_type":"Hostname","value":"google.com"},"requestType":"GET"}}]}}`
	actual := `{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"id":"step-ping-1","monitorCriteria":{"_type":"MonitorCriteria","value":{"monitorCriteriaInstanceArray":[{"_type":"MonitorCriteriaInstance","value":{"alerts":[],"changeMonitorStatus":true,"createAlerts":false,"createIncidents":false,"description":"Host responds to ping","filterCondition":"All","filters":[{"_type":"CriteriaFilter","value":{"checkOn":"Is Online","filterType":"True"}}],"id":"criteria-ping-online","incidents":[],"isEnabled":true,"monitorStatusId":"5944e59e-1ce5-4122-95e0-53f102d76920","name":"Ping Success"}}]}},"monitorDestination":{"_type":"Hostname","value":"google.com"},"requestType":"GET"}}]}}`

	plannedV := NewJSONSubsetValue(planned)
	actualV := NewJSONSubsetValue(actual)
	eq, diags := actualV.StringSemanticEquals(context.Background(), plannedV)
	if diags.HasError() {
		t.Fatalf("unexpected diagnostics: %v", diags)
	}
	if !eq {
		t.Fatal("expected actual (with isEnabled:true) ≡ planned (no isEnabled) under subset semantics")
	}
}

func TestStringSemanticEquals_DetectsRealDiffs(t *testing.T) {
	plan := NewJSONSubsetValue(`{"_type":"MonitorCriteriaInstance","value":{"isEnabled":true,"name":"x"}}`)
	actual := NewJSONSubsetValue(`{"_type":"MonitorCriteriaInstance","value":{"isEnabled":false,"name":"x"}}`)
	eq, _ := actual.StringSemanticEquals(context.Background(), plan)
	if eq {
		t.Fatal("expected differing scalar leaves to be unequal")
	}
}

func TestStringSemanticEquals_PlanDroppedKeyIsEqualWhenServerKeepsIt(t *testing.T) {
	// User removes a key from HCL; server still has it. With subset semantics
	// the planned value (a subset of state) is treated as equal — the server
	// would re-default it anyway, so no destructive plan churn.
	plan := NewJSONSubsetValue(`{"a":1}`)
	actual := NewJSONSubsetValue(`{"a":1,"b":2}`)
	eq, _ := actual.StringSemanticEquals(context.Background(), plan)
	if !eq {
		t.Fatal("expected actual (superset) ≡ plan (subset)")
	}
}

func TestStringSemanticEquals_NewKeyInPlanDifferentFromState(t *testing.T) {
	// User adds a key the server hasn't seen yet — this MUST diff so apply runs.
	plan := NewJSONSubsetValue(`{"a":1,"b":2}`)
	actual := NewJSONSubsetValue(`{"a":1}`)
	eq, _ := actual.StringSemanticEquals(context.Background(), plan)
	if eq {
		t.Fatal("expected new key in plan to be unequal to state without it")
	}
}

func TestStringSemanticEquals_NullEquality(t *testing.T) {
	a := NewJSONSubsetNull()
	b := NewJSONSubsetNull()
	eq, _ := a.StringSemanticEquals(context.Background(), b)
	if !eq {
		t.Fatal("two null values must be equal")
	}
	c := NewJSONSubsetValue(`{"a":1}`)
	eq, _ = a.StringSemanticEquals(context.Background(), c)
	if eq {
		t.Fatal("null and concrete value must be unequal")
	}
}

func TestStringSemanticEquals_NonJSONFallsBackToByteEquality(t *testing.T) {
	// Some `string + isComplexObject` fields can carry non-JSON values
	// (color codes, base64). For those the type degrades to plain equality.
	a := NewJSONSubsetValue(`#FF0000`)
	b := NewJSONSubsetValue(`#FF0000`)
	eq, _ := a.StringSemanticEquals(context.Background(), b)
	if !eq {
		t.Fatal("identical non-JSON strings must be equal")
	}
	c := NewJSONSubsetValue(`#00FF00`)
	eq, _ = a.StringSemanticEquals(context.Background(), c)
	if eq {
		t.Fatal("differing non-JSON strings must be unequal")
	}
}

// The framework calls SemanticEquals with receiver = the newer/refreshed
// value and argument = the prior/planned value. A sparse plan compared
// against the server's default-filled echo must be equal in that direction.
func TestJSONSubsetSemanticEquals_ServerFilledDefaults(t *testing.T) {
	sparse := NewJSONSubsetValue(`{"_type":"RestrictionTimes","value":{"restictionType":"None"}}`)
	full := NewJSONSubsetValue(`{"_type":"RestrictionTimes","value":{"restictionType":"None","weeklyRestrictionTimes":[]}}`)

	equal, diags := full.StringSemanticEquals(context.Background(), sparse)
	if diags.HasError() {
		t.Fatalf("unexpected diagnostics: %v", diags)
	}
	if !equal {
		t.Fatal("server echo with extra keys must equal the sparse plan")
	}
}

func TestJSONSubsetSemanticEquals_ConflictingValuesStillUnequal(t *testing.T) {
	a := NewJSONSubsetValue(`{"value":{"intervalType":"Day"}}`)
	b := NewJSONSubsetValue(`{"value":{"intervalType":"Week","extra":true}}`)
	equal, _ := a.StringSemanticEquals(context.Background(), b)
	if equal {
		t.Fatal("values that disagree on a shared key must stay unequal")
	}
	equal, _ = b.StringSemanticEquals(context.Background(), a)
	if equal {
		t.Fatal("values that disagree on a shared key must stay unequal (reversed)")
	}
}

// OneUptime/terraform-provider-oneuptime#11. restriction_times holds DateTime
// values, and the server writes them back with toISOString(): in UTC, always
// with milliseconds. A configuration without them - what timeadd() returns -
// failed every apply with "Provider produced inconsistent result".
func TestJSONSubsetSemanticEquals_DateTimeWithoutMillisecondsIsTheSameInstant(t *testing.T) {
	planned := NewJSONSubsetValue(`{"_type":"RestrictionTimes","value":{"restictionType":"Weekly","dayRestrictionTimes":null,"weeklyRestrictionTimes":[{"startDay":"Monday","endDay":"Monday","startTime":{"_type":"DateTime","value":"2026-08-17T07:00:00Z"},"endTime":{"_type":"DateTime","value":"2026-08-17T16:00:00Z"}}]}}`)
	returned := NewJSONSubsetValue(`{"_type":"RestrictionTimes","value":{"restictionType":"Weekly","dayRestrictionTimes":null,"weeklyRestrictionTimes":[{"startDay":"Monday","endDay":"Monday","startTime":{"_type":"DateTime","value":"2026-08-17T07:00:00.000Z"},"endTime":{"_type":"DateTime","value":"2026-08-17T16:00:00.000Z"}}]}}`)

	equal, diags := returned.StringSemanticEquals(context.Background(), planned)
	if diags.HasError() {
		t.Fatalf("unexpected diagnostics: %v", diags)
	}
	if !equal {
		t.Fatal("a DateTime written without milliseconds must equal the server's echo with them")
	}
}

func TestJSONSubsetSemanticEquals_DateTimeInAnotherOffsetIsTheSameInstant(t *testing.T) {
	planned := NewJSONSubsetValue(`{"startTime":{"_type":"DateTime","value":"2026-08-17T09:00:00+02:00"}}`)
	returned := NewJSONSubsetValue(`{"startTime":{"_type":"DateTime","value":"2026-08-17T07:00:00.000Z"}}`)

	if equal, _ := returned.StringSemanticEquals(context.Background(), planned); !equal {
		t.Fatal("the same instant written in another offset must be equal")
	}
}

func TestJSONSubsetSemanticEquals_DifferentInstantsStayUnequal(t *testing.T) {
	planned := NewJSONSubsetValue(`{"startTime":{"_type":"DateTime","value":"2026-08-17T07:00:00Z"}}`)
	returned := NewJSONSubsetValue(`{"startTime":{"_type":"DateTime","value":"2026-08-17T07:00:01.000Z"}}`)

	if equal, _ := returned.StringSemanticEquals(context.Background(), planned); equal {
		t.Fatal("timestamps a second apart must stay unequal")
	}
}

// Only full RFC 3339 timestamps compare as instants: other strings, a date on
// its own among them, still have to match exactly.
func TestJSONSubsetSemanticEquals_OtherStringsStillMatchExactly(t *testing.T) {
	cases := []struct {
		name     string
		planned  string
		returned string
	}{
		{"a date without a time", `{"day":"2026-08-17"}`, `{"day":"2026-08-17T00:00:00.000Z"}`},
		{"a word in another case", `{"startDay":"Monday"}`, `{"startDay":"monday"}`},
		{"a timestamp and a word", `{"at":"2026-08-17T07:00:00Z"}`, `{"at":"later"}`},
	}

	for _, testCase := range cases {
		t.Run(testCase.name, func(t *testing.T) {
			planned := NewJSONSubsetValue(testCase.planned)
			returned := NewJSONSubsetValue(testCase.returned)
			if equal, _ := returned.StringSemanticEquals(context.Background(), planned); equal {
				t.Fatalf("%s must stay unequal to %s", testCase.planned, testCase.returned)
			}
		})
	}
}

// ---------------------------------------------------------------------------
// A restriction's type, under either of its spellings (OneUptime/oneuptime#11514)
// ---------------------------------------------------------------------------

// The keys OneUptime answers a restriction's type under: both since 18.0.0,
// while the older spelling is deprecated; restrictionType alone from the
// first major version released on or after 1 June 2027 (#11515); and
// restictionType alone before 18.0.0, which read no other spelling.
var (
	answersWithBoth         = []string{"restrictionType", "restictionType"}
	answersWithItsNameAlone = []string{"restrictionType"}
	answersBefore18         = []string{"restictionType"}
)

// restrictionAnswer is a restriction as OneUptime answers it: its type under
// each key given, then the rest of its value (by default, every list it may
// hold, empty).
func restrictionAnswer(restrictionType string, typeKeys []string, rest string) string {
	value := ""
	for _, key := range typeKeys {
		value += `"` + key + `":"` + restrictionType + `",`
	}
	if rest == "" {
		rest = `"dayRestrictionTimes":null,"weeklyRestrictionTimes":[]`
	}
	return `{"_type":"RestrictionTimes","value":{` + value + rest + `}}`
}

const (
	mondayWindowAsWritten  = `"weeklyRestrictionTimes":[{"startDay":"Monday","endDay":"Monday","startTime":{"_type":"DateTime","value":"2026-01-05T09:00:00Z"},"endTime":{"_type":"DateTime","value":"2026-01-05T17:00:00Z"}}]`
	mondayWindowAsAnswered = `"dayRestrictionTimes":null,"weeklyRestrictionTimes":[{"startDay":"Monday","endDay":"Monday","startTime":{"_type":"DateTime","value":"2026-01-05T09:00:00.000Z"},"endTime":{"_type":"DateTime","value":"2026-01-05T17:00:00.000Z"}}]`
	dailyWindowAsWritten   = `"dayRestrictionTimes":{"startTime":{"_type":"DateTime","value":"2026-01-05T09:00:00Z"},"endTime":{"_type":"DateTime","value":"2026-01-05T17:00:00Z"}}`
	dailyWindowAsAnswered  = `"dayRestrictionTimes":{"startTime":{"_type":"DateTime","value":"2026-01-05T09:00:00.000Z"},"endTime":{"_type":"DateTime","value":"2026-01-05T17:00:00.000Z"}},"weeklyRestrictionTimes":[]`
)

type restrictionSpellingCase struct {
	name     string
	planned  string
	answered string
}

// The same restriction, whichever spelling the configuration writes and
// whichever the server answers with.
var sameRestrictionUnderEitherSpelling = []restrictionSpellingCase{
	{
		"the older spelling, against an answer with the type under its name alone",
		`{"_type":"RestrictionTimes","value":{"restictionType":"None"}}`,
		restrictionAnswer("None", answersWithItsNameAlone, ""),
	},
	{
		"the older spelling, against an answer with both",
		`{"_type":"RestrictionTimes","value":{"restictionType":"None"}}`,
		restrictionAnswer("None", answersWithBoth, ""),
	},
	{
		"the older spelling, against an answer with it alone, as before 18.0.0",
		`{"_type":"RestrictionTimes","value":{"restictionType":"None"}}`,
		restrictionAnswer("None", answersBefore18, ""),
	},
	{
		"its name, against an answer with it alone",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"None"}}`,
		restrictionAnswer("None", answersWithItsNameAlone, ""),
	},
	{
		"its name, against an answer with both",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"None"}}`,
		restrictionAnswer("None", answersWithBoth, ""),
	},
	{
		"its name, against an answer with the older spelling alone, as before 18.0.0",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"None"}}`,
		restrictionAnswer("None", answersBefore18, ""),
	},
	{
		"both spellings, naming the same type, against an answer with its name alone",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"None","restictionType":"None"}}`,
		restrictionAnswer("None", answersWithItsNameAlone, ""),
	},
	{
		"both spellings, naming the same type, against an answer with the older spelling alone",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"None","restictionType":"None"}}`,
		restrictionAnswer("None", answersBefore18, ""),
	},
	{
		"a weekly window under the older spelling, without milliseconds, against its name alone, with them",
		`{"_type":"RestrictionTimes","value":{"restictionType":"Weekly",` + mondayWindowAsWritten + `}}`,
		restrictionAnswer("Weekly", answersWithItsNameAlone, mondayWindowAsAnswered),
	},
	{
		"a weekly window under its name, against the older spelling alone",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"Weekly",` + mondayWindowAsWritten + `}}`,
		restrictionAnswer("Weekly", answersBefore18, mondayWindowAsAnswered),
	},
	{
		"a daily window under the older spelling, against its name alone",
		`{"_type":"RestrictionTimes","value":{"restictionType":"Daily",` + dailyWindowAsWritten + `}}`,
		restrictionAnswer("Daily", answersWithItsNameAlone, dailyWindowAsAnswered),
	},
	{
		"the server's whole answer with both, as a state an import left holds it, against its name alone",
		restrictionAnswer("Weekly", answersWithBoth, mondayWindowAsAnswered),
		restrictionAnswer("Weekly", answersWithItsNameAlone, mondayWindowAsAnswered),
	},
	{
		"a restriction inside another JSON value",
		`{"rules":[{"workingHours":{"_type":"RestrictionTimes","value":{"restictionType":"None"}}}]}`,
		`{"rules":[{"workingHours":` + restrictionAnswer("None", answersWithItsNameAlone, "") + `}]}`,
	},
}

// Another restriction, whichever spellings name it: still a change.
var anotherRestriction = []restrictionSpellingCase{
	{
		"another type under the older spelling",
		`{"_type":"RestrictionTimes","value":{"restictionType":"Daily"}}`,
		restrictionAnswer("None", answersWithItsNameAlone, ""),
	},
	{
		"another type under the older spelling, against an answer with both",
		`{"_type":"RestrictionTimes","value":{"restictionType":"Daily"}}`,
		restrictionAnswer("None", answersWithBoth, ""),
	},
	{
		"another type under its name, against the older spelling alone",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"Daily"}}`,
		restrictionAnswer("None", answersBefore18, ""),
	},
	{
		"two spellings that name different types, its name agreeing with the answer",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"Weekly","restictionType":"None"}}`,
		restrictionAnswer("Weekly", answersWithItsNameAlone, ""),
	},
	{
		"two spellings that name different types, the older agreeing with the answer",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"None","restictionType":"Weekly"}}`,
		restrictionAnswer("Weekly", answersWithBoth, ""),
	},
	{
		"the same type with another window",
		`{"_type":"RestrictionTimes","value":{"restictionType":"Weekly",` + mondayWindowAsWritten + `}}`,
		restrictionAnswer("Weekly", answersWithItsNameAlone, strings.Replace(mondayWindowAsAnswered, "17:00:00.000Z", "18:00:00.000Z", 1)),
	},
	{
		"a type in another letter case",
		`{"_type":"RestrictionTimes","value":{"restictionType":"none"}}`,
		restrictionAnswer("None", answersWithItsNameAlone, ""),
	},
	{
		"a type that is no type",
		`{"_type":"RestrictionTimes","value":{"restictionType":"Hourly"}}`,
		restrictionAnswer("None", answersWithItsNameAlone, ""),
	},
	{
		"an answer that names no type",
		`{"_type":"RestrictionTimes","value":{"restictionType":"None"}}`,
		`{"_type":"RestrictionTimes","value":{"weeklyRestrictionTimes":[]}}`,
	},
	{
		"a restriction inside another JSON value, with another type",
		`{"rules":[{"workingHours":{"_type":"RestrictionTimes","value":{"restictionType":"Daily"}}}]}`,
		`{"rules":[{"workingHours":` + restrictionAnswer("None", answersWithItsNameAlone, "") + `}]}`,
	},
}

// Only a restriction's own type is read under either spelling: anywhere
// else the two are different keys, as any two keys are.
var theSpellingsAreTwoKeysElsewhere = []restrictionSpellingCase{
	{
		"outside a RestrictionTimes value",
		`{"restictionType":"None"}`,
		`{"restrictionType":"None"}`,
	},
	{
		"in a value of another _type",
		`{"_type":"Recurring","value":{"restictionType":"None"}}`,
		`{"_type":"Recurring","value":{"restrictionType":"None"}}`,
	},
	{
		"a planned RestrictionTimes value against an answer of another _type",
		`{"_type":"RestrictionTimes","value":{"restictionType":"None"}}`,
		`{"_type":"Restrictions","value":{"restrictionType":"None"}}`,
	},
	{
		"deeper inside a restriction than its type",
		`{"_type":"RestrictionTimes","value":{"restrictionType":"Weekly","weeklyRestrictionTimes":[{"restictionType":"x"}]}}`,
		`{"_type":"RestrictionTimes","value":{"restrictionType":"Weekly","weeklyRestrictionTimes":[{"restrictionType":"x"}]}}`,
	},
}

func parsedJSON(t *testing.T, text string) interface{} {
	t.Helper()
	var value interface{}
	if err := json.Unmarshal([]byte(text), &value); err != nil {
		t.Fatalf("%s is not JSON: %s", text, err)
	}
	return value
}

func TestJSONIsSubset_ARestrictionsTypeUnderEitherSpellingIsTheTypeTheAnswerNames(t *testing.T) {
	for _, c := range sameRestrictionUnderEitherSpelling {
		t.Run(c.name, func(t *testing.T) {
			if !jsonIsSubset(parsedJSON(t, c.planned), parsedJSON(t, c.answered)) {
				t.Fatalf("%s\nis not read as a subset of\n%s", c.planned, c.answered)
			}
		})
	}
}

func TestJSONIsSubset_AnotherRestrictionIsStillAChange(t *testing.T) {
	for _, c := range anotherRestriction {
		t.Run(c.name, func(t *testing.T) {
			if jsonIsSubset(parsedJSON(t, c.planned), parsedJSON(t, c.answered)) {
				t.Fatalf("%s\nis read as a subset of\n%s", c.planned, c.answered)
			}
		})
	}
}

func TestJSONIsSubset_TheSpellingsAreTwoKeysOutsideARestrictionsType(t *testing.T) {
	for _, c := range theSpellingsAreTwoKeysElsewhere {
		t.Run(c.name, func(t *testing.T) {
			if jsonIsSubset(parsedJSON(t, c.planned), parsedJSON(t, c.answered)) {
				t.Fatalf("%s\nis read as a subset of\n%s", c.planned, c.answered)
			}
		})
	}
}

// What the framework asks after an apply and after a refresh: the answer
// (the receiver) against the planned value or the prior state (the argument).
func TestStringSemanticEquals_ARestrictionsTypeUnderEitherSpelling(t *testing.T) {
	for _, c := range sameRestrictionUnderEitherSpelling {
		t.Run(c.name, func(t *testing.T) {
			equal, diags := NewJSONSubsetValue(c.answered).StringSemanticEquals(context.Background(), NewJSONSubsetValue(c.planned))
			if diags.HasError() {
				t.Fatalf("unexpected diagnostics: %v", diags)
			}
			if !equal {
				t.Fatalf("the answer\n%s\nis not the planned\n%s", c.answered, c.planned)
			}
		})
	}
	stillChanges := append(append([]restrictionSpellingCase{}, anotherRestriction...), theSpellingsAreTwoKeysElsewhere...)
	for _, c := range stillChanges {
		t.Run("still a change: "+c.name, func(t *testing.T) {
			if equal, _ := NewJSONSubsetValue(c.answered).StringSemanticEquals(context.Background(), NewJSONSubsetValue(c.planned)); equal {
				t.Fatalf("the answer\n%s\nis read as the planned\n%s", c.answered, c.planned)
			}
		})
	}
}

// Right after an import: the configuration against what the import read.
func TestJSONSameAfterImport_ARestrictionsTypeUnderEitherSpelling(t *testing.T) {
	for _, c := range sameRestrictionUnderEitherSpelling {
		t.Run(c.name, func(t *testing.T) {
			if !jsonSameAfterImport(c.planned, c.answered) {
				t.Fatalf("%s\nis not the same as the imported\n%s", c.planned, c.answered)
			}
		})
	}
	for _, c := range anotherRestriction {
		t.Run("still a change: "+c.name, func(t *testing.T) {
			if jsonSameAfterImport(c.planned, c.answered) {
				t.Fatalf("%s\nis read as the imported\n%s", c.planned, c.answered)
			}
		})
	}
}

// The type as OneUptime reads it (RestrictionTimes.readRestrictionType):
// under its name, else under its older spelling, and only a type there is.
func TestRestrictionTypeOf_ReadsTheTypeAsOneUptimeDoes(t *testing.T) {
	for _, c := range []struct {
		value string
		want  string
	}{
		{`{"restrictionType":"Weekly"}`, "Weekly"},
		{`{"restictionType":"Daily"}`, "Daily"},
		{`{"restrictionType":"None","restictionType":"None"}`, "None"},
		{`{"restrictionType":"Weekly","restictionType":"Daily"}`, "Weekly"},
		{`{"restrictionType":"Hourly","restictionType":"Daily"}`, "Daily"},
		{`{"restrictionType":null,"restictionType":"None"}`, "None"},
		{`{"restrictionType":"weekly"}`, ""},
		{`{"weeklyRestrictionTimes":[]}`, ""},
	} {
		value, _ := parsedJSON(t, c.value).(map[string]interface{})
		if got := restrictionTypeOf(value); got != c.want {
			t.Errorf("%s names %q, want %q", c.value, got, c.want)
		}
	}
}
