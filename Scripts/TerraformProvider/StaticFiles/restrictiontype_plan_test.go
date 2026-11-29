package provider

/*
 * A RESTRICTION WRITTEN UNDER EITHER SPELLING OF ITS TYPE PLANS NO CHANGES,
 * HOWEVER THE SERVER ANSWERS IT (OneUptime/oneuptime#11514).
 *
 * Through the provider's real protocol server - create, refresh, plan,
 * apply and import, with the private state carried from each to the next -
 * against a fake OneUptime that keeps a schedule layer's restriction times
 * and an on-call rule's working hours as OneUptime does: it reads the type
 * under either spelling, keeps it under restrictionType, and answers with it
 * under
 *
 *   - both spellings, as OneUptime 18 does while the older is deprecated;
 *   - restrictionType alone, as the first major version released on or
 *     after 1 June 2027 will (#11515);
 *   - restictionType alone, as a server before 18.0.0 did, which read no
 *     other spelling.
 *
 * A configuration that writes the older spelling, its name, both or no
 * restriction at all applies, and plans no changes after it. So does a state
 * written while answers carried both spellings - by this provider or an
 * older one, which wrote the same state for the same configuration - once
 * answers carry restrictionType alone. A real change still plans as one.
 */

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

const (
	restrictionLayerType = "oneuptime_on_call_schedule_layer"
	restrictionRuleType  = "oneuptime_incident_on_call_rule"
)

// A OneUptime, by how it reads and answers a restriction's type.
type restrictionServer struct {
	name string
	// The keys an answer names the type under.
	answersWith []string
	// A server before 18.0.0 read the type under restictionType alone.
	readsOnlyTheOlderSpelling bool
}

var (
	serverAnsweringBoth         = restrictionServer{name: "OneUptime 18, answering with both spellings", answersWith: answersWithBoth}
	serverAnsweringItsNameAlone = restrictionServer{name: "OneUptime once answers leave the older spelling out", answersWith: answersWithItsNameAlone}
	serverBefore18              = restrictionServer{name: "OneUptime before 18.0.0", answersWith: answersBefore18, readsOnlyTheOlderSpelling: true}
)

// The column of each table that holds a restriction.
var restrictionColumns = map[string]string{
	"/on-call-duty-schedule-layer": "restrictionTimes",
	"/incident-on-call-rule":       "workingHours",
}

// restrictionAPI keeps schedule layers and incident on-call rules as
// OneUptime keeps them, and answers them so.
type restrictionAPI struct {
	t      *testing.T
	server *httptest.Server

	mu     sync.Mutex
	as     restrictionServer
	rows   map[string]map[string]map[string]interface{}
	writes map[string][]map[string]interface{}
	nextID int
}

func newRestrictionAPI(t *testing.T, as restrictionServer) *restrictionAPI {
	t.Helper()
	api := &restrictionAPI{t: t, as: as, rows: map[string]map[string]map[string]interface{}{}, writes: map[string][]map[string]interface{}{}}
	for table := range restrictionColumns {
		api.rows[table] = map[string]map[string]interface{}{}
	}
	api.server = httptest.NewServer(http.HandlerFunc(api.handle))
	t.Cleanup(api.server.Close)
	return api
}

// upgradeTo is the server upgraded, keeping what it holds.
func (a *restrictionAPI) upgradeTo(as restrictionServer) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.as = as
}

// keptType is the type a stored restriction holds, "" for none.
func (a *restrictionAPI) keptType(table, id string) string {
	a.mu.Lock()
	defer a.mu.Unlock()
	stored, _ := a.rows[table][id][restrictionColumns[table]].(map[string]interface{})
	value, _ := stored["value"].(map[string]interface{})
	kept, _ := value["restrictionType"].(string)
	return kept
}

func (a *restrictionAPI) writesTo(table string) []map[string]interface{} {
	a.mu.Lock()
	defer a.mu.Unlock()
	return append([]map[string]interface{}(nil), a.writes[table]...)
}

// madeInTheDashboard is a layer made in the dashboard, on call on Mondays.
func (a *restrictionAPI) madeInTheDashboard(id string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.rows["/on-call-duty-schedule-layer"][id] = map[string]interface{}{
		"onCallDutyPolicyScheduleId": settleScheduleID,
		"name":                       "Business hours",
		"description":                "Weekdays",
		"order":                      1,
		"startsAt":                   map[string]interface{}{"_type": "DateTime", "value": "2030-01-01T00:00:00.000Z"},
		"handOffTime":                map[string]interface{}{"_type": "DateTime", "value": "2030-01-01T09:00:00.000Z"},
		"rotation": map[string]interface{}{
			"_type": "Recurring",
			"value": map[string]interface{}{
				"intervalType":  "Day",
				"intervalCount": map[string]interface{}{"_type": "PositiveNumber", "value": 1},
			},
		},
		"restrictionTimes": a.keepRestriction(parsedRestriction(a.t, mondaysUnder("restrictionType"))),
	}
}

/*
 * keepRestriction is a restriction as OneUptime keeps one a write sends
 * (RestrictionTimes.fromWrittenJSON, toDatabaseJSON): the type read under
 * restrictionType, else restictionType - or under restictionType alone,
 * before 18.0.0 - and kept under restrictionType; every list it may hold;
 * and each moment in UTC, with milliseconds.
 */
func (a *restrictionAPI) keepRestriction(sent interface{}) interface{} {
	envelope, _ := sent.(map[string]interface{})
	value, _ := envelope["value"].(map[string]interface{})
	if envelope["_type"] != "RestrictionTimes" || value == nil {
		return sent
	}

	keys := []string{"restrictionType", "restictionType"}
	if a.as.readsOnlyTheOlderSpelling {
		keys = []string{"restictionType"}
	}
	kept := map[string]interface{}{
		"dayRestrictionTimes":    keepMoments(value["dayRestrictionTimes"]),
		"weeklyRestrictionTimes": keepMoments(value["weeklyRestrictionTimes"]),
	}
	if kept["weeklyRestrictionTimes"] == nil {
		kept["weeklyRestrictionTimes"] = []interface{}{}
	}
	for _, key := range keys {
		if restrictionType, ok := value[key].(string); ok {
			kept["restrictionType"] = restrictionType
			break
		}
	}
	return map[string]interface{}{"_type": "RestrictionTimes", "value": kept}
}

// keepMoments is each {"_type": "DateTime"} in a value, as OneUptime writes
// it back: toISOString(), in UTC and with milliseconds.
func keepMoments(value interface{}) interface{} {
	switch typed := value.(type) {
	case map[string]interface{}:
		if typed["_type"] == "DateTime" {
			if text, ok := typed["value"].(string); ok {
				if instant, err := parseRFC3339(text); err == nil {
					return map[string]interface{}{"_type": "DateTime", "value": instant.UTC().Format("2006-01-02T15:04:05.000Z")}
				}
			}
		}
		kept := map[string]interface{}{}
		for key, child := range typed {
			kept[key] = keepMoments(child)
		}
		return kept
	case []interface{}:
		kept := make([]interface{}, len(typed))
		for i, child := range typed {
			kept[i] = keepMoments(child)
		}
		return kept
	default:
		return value
	}
}

// answerRestriction is a kept restriction as the server answers it: its
// type under each key it answers with (RestrictionTimes.toJSON).
func (a *restrictionAPI) answerRestriction(stored interface{}) interface{} {
	envelope, _ := stored.(map[string]interface{})
	value, _ := envelope["value"].(map[string]interface{})
	if value == nil {
		return stored
	}
	answered := map[string]interface{}{
		"dayRestrictionTimes":    value["dayRestrictionTimes"],
		"weeklyRestrictionTimes": value["weeklyRestrictionTimes"],
	}
	if restrictionType, ok := value["restrictionType"]; ok {
		for _, key := range a.as.answersWith {
			answered[key] = restrictionType
		}
	}
	return map[string]interface{}{"_type": "RestrictionTimes", "value": answered}
}

func (a *restrictionAPI) keep(table string, data map[string]interface{}, row map[string]interface{}) {
	for key, value := range data {
		if key == restrictionColumns[table] {
			row[key] = a.keepRestriction(value)
			continue
		}
		row[key] = keep(key, value)
	}
}

func (a *restrictionAPI) answer(table string, id string, row map[string]interface{}) map[string]interface{} {
	answer := map[string]interface{}{
		"_id":       id,
		"projectId": map[string]interface{}{"_type": "ObjectID", "value": settleProjectID},
		"createdAt": map[string]interface{}{"_type": "DateTime", "value": settleCreatedAt},
		"updatedAt": map[string]interface{}{"_type": "DateTime", "value": settleCreatedAt},
	}
	for key, value := range row {
		if key == restrictionColumns[table] {
			answer[key] = a.answerRestriction(value)
			continue
		}
		answer[key] = value
	}
	return answer
}

func (a *restrictionAPI) handle(w http.ResponseWriter, r *http.Request) {
	a.mu.Lock()
	defer a.mu.Unlock()

	if r.Header.Get("APIKey") != settleAPIKey {
		a.reply(w, http.StatusUnauthorized, map[string]interface{}{"message": "Invalid API Key"})
		return
	}
	var body map[string]interface{}
	raw, _ := io.ReadAll(r.Body)
	if len(raw) > 0 {
		if err := json.Unmarshal(raw, &body); err != nil {
			a.t.Errorf("%s %s sent a body that is not JSON: %s", r.Method, r.URL.Path, err)
		}
	}
	data, _ := body["data"].(map[string]interface{})

	path := strings.TrimPrefix(r.URL.Path, "/api")
	for table, rows := range a.rows {
		if path != table && !strings.HasPrefix(path, table+"/") {
			continue
		}
		rest := strings.TrimPrefix(strings.TrimPrefix(path, table), "/")
		switch {
		case r.Method == http.MethodPost && rest == "":
			a.nextID++
			id := fmt.Sprintf("5e771e00-0000-4000-8000-%012d", a.nextID)
			row := map[string]interface{}{}
			// A layer created without restriction times is on call around
			// the clock: the column's default.
			if table == "/on-call-duty-schedule-layer" {
				row["restrictionTimes"] = a.keepRestriction(parsedRestriction(a.t, `{"_type":"RestrictionTimes","value":{"restrictionType":"None"}}`))
			}
			a.keep(table, data, row)
			rows[id] = row
			a.writes[table] = append(a.writes[table], data)
			a.reply(w, http.StatusOK, a.answer(table, id, row))
		case r.Method == http.MethodPost && strings.HasSuffix(rest, "/get-item"):
			id := strings.TrimSuffix(rest, "/get-item")
			row, ok := rows[id]
			if !ok {
				a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
				return
			}
			a.reply(w, http.StatusOK, map[string]interface{}{"data": a.answer(table, id, row)})
		case r.Method == http.MethodPut:
			row, ok := rows[rest]
			if !ok {
				a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
				return
			}
			a.keep(table, data, row)
			a.writes[table] = append(a.writes[table], data)
			a.reply(w, http.StatusOK, map[string]interface{}{})
		case r.Method == http.MethodDelete:
			delete(rows, rest)
			a.reply(w, http.StatusOK, map[string]interface{}{})
		default:
			a.t.Errorf("unexpected request: %s %s", r.Method, r.URL.Path)
			a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
		}
		return
	}

	a.t.Errorf("unexpected request: %s %s", r.Method, r.URL.Path)
	a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
}

func (a *restrictionAPI) reply(w http.ResponseWriter, status int, body interface{}) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	if err := json.NewEncoder(w).Encode(body); err != nil {
		a.t.Errorf("writing the response: %s", err)
	}
}

func parsedRestriction(t *testing.T, text string) map[string]interface{} {
	t.Helper()
	var value map[string]interface{}
	if err := json.Unmarshal([]byte(text), &value); err != nil {
		t.Fatalf("%s is not JSON: %s", text, err)
	}
	return value
}

// ---------------------------------------------------------------------------
// What a configuration writes
// ---------------------------------------------------------------------------

/*
 * mondaysUnder is a restriction on call on Mondays, 09:00 to 17:00, as
 * jsonencode() writes it - keys sorted, times without milliseconds - with
 * its type under each key given.
 */
func mondaysUnder(keys ...string) string {
	return restrictionUnder("Weekly", `,"weeklyRestrictionTimes":[{"endDay":"Monday","endTime":{"_type":"DateTime","value":"2026-01-05T17:00:00Z"},"startDay":"Monday","startTime":{"_type":"DateTime","value":"2026-01-05T09:00:00Z"}}]`, keys...)
}

// aroundTheClockUnder is a restriction on call around the clock.
func aroundTheClockUnder(keys ...string) string {
	return restrictionUnder("None", "", keys...)
}

func restrictionUnder(restrictionType string, more string, keys ...string) string {
	named := []string{}
	// jsonencode() sorts the keys: restictionType before restrictionType.
	for _, key := range []string{"restictionType", "restrictionType"} {
		for _, wanted := range keys {
			if key == wanted {
				named = append(named, `"`+key+`":"`+restrictionType+`"`)
			}
		}
	}
	return `{"_type":"RestrictionTimes","value":{` + strings.Join(named, ",") + more + `}}`
}

// The ways a configuration names a restriction's type.
var restrictionSpellings = []struct {
	name string
	keys []string
}{
	{"the older spelling, as the examples wrote it before #11514", []string{"restictionType"}},
	{"its name, as the examples write it now", []string{"restrictionType"}},
	{"both spellings", []string{"restictionType", "restrictionType"}},
}

// readsBefore18 says whether a server before 18.0.0 reads the type a
// configuration writes: it reads restictionType alone.
func readsBefore18(keys []string) bool {
	for _, key := range keys {
		if key == "restictionType" {
			return true
		}
	}
	return false
}

func restrictionString(text string) tftypes.Value {
	return tftypes.NewValue(tftypes.String, text)
}

func noRestriction() tftypes.Value {
	return tftypes.NewValue(tftypes.String, nil)
}

func (tf *settleTerraform) ruleConfig(workingHours tftypes.Value) tftypes.Value {
	return objectWith(tf.objectType(restrictionRuleType), map[string]tftypes.Value{
		"name":                   tftypes.NewValue(tftypes.String, "Page during working hours"),
		"when_to_page":           tftypes.NewValue(tftypes.String, "Working Hours"),
		"working_hours":          workingHours,
		"working_hours_timezone": tftypes.NewValue(tftypes.String, "Europe/Oslo"),
	})
}

// requireNoPlannedChanges fails unless the plan of the configuration over
// the state is empty, as Terraform decides it.
func (tf *settleTerraform) requireNoPlannedChanges(typeName string, prior settled, config tftypes.Value, doing string) {
	tf.t.Helper()
	if changed := tf.changes(typeName, prior, config); len(changed) > 0 {
		tf.t.Fatalf("%s, the plan changes %v", doing, changed)
	}
}

func (tf *settleTerraform) requirePlannedChange(typeName string, prior settled, config tftypes.Value, attribute string, doing string) {
	tf.t.Helper()
	changed := tf.changes(typeName, prior, config)
	for _, name := range changed {
		if name == attribute {
			return
		}
	}
	tf.t.Fatalf("%s, the plan changes %v, not %s", doing, changed, attribute)
}

func idOf(t *testing.T, state tftypes.Value) string {
	t.Helper()
	return settledString(t, attributesOf(t, state)["id"])
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

// Each spelling applies and plans no changes after, against each server that
// reads it - a server before 18.0.0 reads restictionType alone, which is why
// the guide still says to write it there - and a change of the type is a
// change, under any spelling.
func TestARestrictionUnderEitherSpellingAppliesAndPlansNoChanges(t *testing.T) {
	for _, spelling := range restrictionSpellings {
		for _, server := range []restrictionServer{serverAnsweringBoth, serverAnsweringItsNameAlone, serverBefore18} {
			if server.readsOnlyTheOlderSpelling && !readsBefore18(spelling.keys) {
				continue
			}
			t.Run(spelling.name+", against "+server.name, func(t *testing.T) {
				api := newRestrictionAPI(t, server)
				tf := newSettleTerraformAt(t, api.server.URL)

				mondays := tf.layerConfig(map[string]tftypes.Value{"restriction_times": restrictionString(mondaysUnder(spelling.keys...))})
				layer := tf.create(restrictionLayerType, mondays)
				if got := settledString(t, attributesOf(t, layer.state)["restriction_times"]); got != mondaysUnder(spelling.keys...) {
					t.Fatalf("after the apply, the state holds %s, not what the configuration writes", got)
				}
				if kept := api.keptType("/on-call-duty-schedule-layer", idOf(t, layer.state)); kept != "Weekly" {
					t.Fatalf("the server keeps the type %q, want Weekly", kept)
				}

				layer = tf.refresh(restrictionLayerType, layer)
				tf.requireNoPlannedChanges(restrictionLayerType, layer, mondays, "after the apply and a refresh")

				// Around the clock instead: a change, written under the same spelling.
				aroundTheClock := tf.layerConfig(map[string]tftypes.Value{"restriction_times": restrictionString(aroundTheClockUnder(spelling.keys...))})
				tf.requirePlannedChange(restrictionLayerType, layer, aroundTheClock, "restriction_times", "with another type")
				layer = tf.apply(restrictionLayerType, layer, aroundTheClock)
				if kept := api.keptType("/on-call-duty-schedule-layer", idOf(t, layer.state)); kept != "None" {
					t.Fatalf("after the change, the server keeps the type %q, want None", kept)
				}
				layer = tf.refresh(restrictionLayerType, layer)
				tf.requireNoPlannedChanges(restrictionLayerType, layer, aroundTheClock, "after the change and a refresh")
			})
		}
	}
}

/*
 * A state written while answers carried both spellings plans no changes
 * once they carry restrictionType alone. Any provider writes the same state
 * for the same apply, older ones too: the configuration's restriction as it
 * writes it, which this provider's refresh keeps. An older provider's
 * refresh took the answer instead, and the plan after it put the older
 * spelling back on every run.
 */
func TestAStateWrittenBeforeAnswersLeaveTheOlderSpellingOutPlansNoChanges(t *testing.T) {
	for _, spelling := range restrictionSpellings {
		t.Run("applied with "+spelling.name, func(t *testing.T) {
			api := newRestrictionAPI(t, serverAnsweringBoth)
			tf := newSettleTerraformAt(t, api.server.URL)
			mondays := tf.layerConfig(map[string]tftypes.Value{"restriction_times": restrictionString(mondaysUnder(spelling.keys...))})
			layer := tf.refresh(restrictionLayerType, tf.create(restrictionLayerType, mondays))
			tf.requireNoPlannedChanges(restrictionLayerType, layer, mondays, "while answers carry both spellings")

			api.upgradeTo(serverAnsweringItsNameAlone)
			layer = tf.refresh(restrictionLayerType, layer)
			if got := settledString(t, attributesOf(t, layer.state)["restriction_times"]); got != mondaysUnder(spelling.keys...) {
				t.Fatalf("the refresh replaced the configuration's restriction with %s", got)
			}
			tf.requireNoPlannedChanges(restrictionLayerType, layer, mondays, "once answers carry restrictionType alone")
		})
	}

	t.Run("with no restriction in the configuration", func(t *testing.T) {
		api := newRestrictionAPI(t, serverAnsweringBoth)
		tf := newSettleTerraformAt(t, api.server.URL)
		unrestricted := tf.layerConfig(map[string]tftypes.Value{"restriction_times": noRestriction()})
		layer := tf.refresh(restrictionLayerType, tf.create(restrictionLayerType, unrestricted))
		if got := settledString(t, attributesOf(t, layer.state)["restriction_times"]); !strings.Contains(got, `"restictionType":"None"`) || !strings.Contains(got, `"restrictionType":"None"`) {
			t.Fatalf("the state holds %s, not the answer with both spellings", got)
		}
		tf.requireNoPlannedChanges(restrictionLayerType, layer, unrestricted, "while answers carry both spellings")

		api.upgradeTo(serverAnsweringItsNameAlone)
		layer = tf.refresh(restrictionLayerType, layer)
		tf.requireNoPlannedChanges(restrictionLayerType, layer, unrestricted, "once answers carry restrictionType alone")
	})

	for _, spelling := range restrictionSpellings {
		t.Run("imported into a configuration with "+spelling.name, func(t *testing.T) {
			api := newRestrictionAPI(t, serverAnsweringBoth)
			api.madeInTheDashboard(settleLayerID)
			tf := newSettleTerraformAt(t, api.server.URL)
			mondays := tf.layerConfig(map[string]tftypes.Value{"restriction_times": restrictionString(mondaysUnder(spelling.keys...))})

			layer := tf.importResource(restrictionLayerType, settleLayerID)
			if got := importedAttributes(t, layer.private); len(got) != 2 || got[0] != "restriction_times" {
				t.Fatalf("the import named %v in the private state, want restriction_times and rotation", got)
			}
			tf.requireNoPlannedChanges(restrictionLayerType, layer, mondays, "right after the import")

			api.upgradeTo(serverAnsweringItsNameAlone)
			layer = tf.refresh(restrictionLayerType, layer)
			tf.requireNoPlannedChanges(restrictionLayerType, layer, mondays, "once answers carry restrictionType alone")

			// And nothing was written to the layer to get there.
			if writes := api.writesTo("/on-call-duty-schedule-layer"); len(writes) != 0 {
				t.Fatalf("planning wrote to the layer: %v", writes)
			}
		})
	}
}

// Right after an import from a server that answers restrictionType alone, a
// configuration with the older spelling plans no changes either.
func TestAnImportOnceAnswersLeaveTheOlderSpellingOutPlansNoChanges(t *testing.T) {
	for _, spelling := range restrictionSpellings {
		t.Run(spelling.name, func(t *testing.T) {
			api := newRestrictionAPI(t, serverAnsweringItsNameAlone)
			api.madeInTheDashboard(settleLayerID)
			tf := newSettleTerraformAt(t, api.server.URL)

			layer := tf.importResource(restrictionLayerType, settleLayerID)
			mondays := tf.layerConfig(map[string]tftypes.Value{"restriction_times": restrictionString(mondaysUnder(spelling.keys...))})
			tf.requireNoPlannedChanges(restrictionLayerType, layer, mondays, "right after the import")

			aroundTheClock := tf.layerConfig(map[string]tftypes.Value{"restriction_times": restrictionString(aroundTheClockUnder(spelling.keys...))})
			tf.requirePlannedChange(restrictionLayerType, layer, aroundTheClock, "restriction_times", "with another type, right after the import")
		})
	}
}

// An on-call rule's working hours are a restriction too: the same holds.
func TestAnOnCallRulesWorkingHoursUnderEitherSpellingPlanNoChanges(t *testing.T) {
	cases := []struct {
		name         string
		workingHours tftypes.Value
	}{}
	for _, spelling := range restrictionSpellings {
		cases = append(cases, struct {
			name         string
			workingHours tftypes.Value
		}{spelling.name, restrictionString(mondaysUnder(spelling.keys...))})
	}
	cases = append(cases, struct {
		name         string
		workingHours tftypes.Value
	}{"no working hours", noRestriction()})

	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			api := newRestrictionAPI(t, serverAnsweringBoth)
			tf := newSettleTerraformAt(t, api.server.URL)
			config := tf.ruleConfig(c.workingHours)

			rule := tf.refresh(restrictionRuleType, tf.create(restrictionRuleType, config))
			tf.requireNoPlannedChanges(restrictionRuleType, rule, config, "while answers carry both spellings")

			api.upgradeTo(serverAnsweringItsNameAlone)
			rule = tf.refresh(restrictionRuleType, rule)
			tf.requireNoPlannedChanges(restrictionRuleType, rule, config, "once answers carry restrictionType alone")

			if c.workingHours.IsNull() {
				return
			}
			if kept := api.keptType("/incident-on-call-rule", idOf(t, rule.state)); kept != "Weekly" {
				t.Fatalf("the server keeps the type %q, want Weekly", kept)
			}
		})
	}
}
