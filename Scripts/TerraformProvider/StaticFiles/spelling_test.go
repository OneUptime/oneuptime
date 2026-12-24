package provider

/*
 * Texts OneUptime keeps in a spelling of its own (spelling.go), through the
 * provider's real protocol server against a stand-in for OneUptime that
 * keeps each text its own way:
 *
 *   - every text of every resource, each kept in a spelling the provider
 *     knows nothing of: the apply ends well, the next plan is empty, and a
 *     change made in the dashboard still is one. A column added tomorrow is
 *     in this test from its first day;
 *   - what OneUptime does keep (testdata/kept_spellings.json, which the
 *     server's own tests hold the server to), after a create, an import and a
 *     change of the spelling alone.
 */

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"slices"
	"sort"
	"strings"
	"sync"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/tfsdk"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

// ---------------------------------------------------------------------------
// The stand-in for OneUptime.

// spellingAPI holds records of any resource and keeps a text as keeps says.
type spellingAPI struct {
	t      *testing.T
	server *httptest.Server

	mu   sync.Mutex
	rows map[string]map[string]interface{}
	// The resource whose records are asked for, and its columns.
	described spelledResource
	columns   map[string]settleColumn
	// What OneUptime keeps of a text sent for a field.
	keeps func(field, text string) string
	// The fields the last read asked for.
	selected map[string]interface{}
	// The attributes sent since sentBy asked.
	sent map[string]bool
}

func newSpellingAPI(t *testing.T) *spellingAPI {
	t.Helper()
	api := &spellingAPI{t: t, rows: map[string]map[string]interface{}{}}
	api.server = httptest.NewServer(http.HandlerFunc(api.handle))
	t.Cleanup(api.server.Close)
	return api
}

// holds has the API answer for one resource from now on.
func (a *spellingAPI) holds(described spelledResource, keeps func(field, text string) string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.described = described
	a.columns = settleColumnsOfSchema(context.Background(), a.t, described.schema)
	a.keeps = keeps
	a.selected = nil
}

// attributeOf is the attribute that holds an API field.
func (a *spellingAPI) attributeOf(field string) string {
	column, _ := settleColumnFor(a.columns, field)
	return column.attribute
}

// respell gives every text of a write to change, a wrapped one
// ({"_type": "Email", "value": "..."}) by its value.
func respell(data map[string]interface{}, change func(field, text string) string) map[string]interface{} {
	changed := map[string]interface{}{}
	for field, value := range data {
		switch held := value.(type) {
		case string:
			changed[field] = change(field, held)
		case map[string]interface{}:
			text, isText := held["value"].(string)
			if !isText {
				changed[field] = value
				continue
			}
			changed[field] = map[string]interface{}{"_type": held["_type"], "value": change(field, text)}
		default:
			changed[field] = value
		}
	}
	return changed
}

func (a *spellingAPI) handle(w http.ResponseWriter, r *http.Request) {
	a.mu.Lock()
	defer a.mu.Unlock()

	var body map[string]interface{}
	raw, _ := io.ReadAll(r.Body)
	if len(raw) > 0 {
		if err := json.Unmarshal(raw, &body); err != nil {
			a.t.Errorf("%s %s sent a body that is not JSON: %s", r.Method, r.URL.Path, err)
		}
	}
	data, _ := body["data"].(map[string]interface{})
	path := strings.TrimSuffix(r.URL.Path, "/")
	parts := strings.Split(path, "/")
	last := parts[len(parts)-1]

	switch {
	case r.Header.Get("APIKey") != settleAPIKey:
		a.reply(w, http.StatusUnauthorized, map[string]interface{}{"message": "Invalid API Key"})
	case r.Method == http.MethodPost && last == "get-item":
		row, ok := a.rows[parts[len(parts)-2]]
		if !ok {
			a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
			return
		}
		a.selected, _ = body["select"].(map[string]interface{})
		a.reply(w, http.StatusOK, map[string]interface{}{"data": a.answer(row, a.selected)})
	case r.Method == http.MethodPost && path == "/api"+teamMemberListPath:
		// Everybody somebody asks for is in the project.
		query, _ := body["query"].(map[string]interface{})
		user := map[string]interface{}{"email": map[string]interface{}{"_type": "Email", "value": "person@example.com"}}
		person := map[string]interface{}{"userId": query["userId"], "user": user}
		a.reply(w, http.StatusOK, map[string]interface{}{"data": []interface{}{person}})
	case r.Method == http.MethodPost && last != "get-list":
		id := spellingRecordID(len(a.rows) + 1)
		row := a.kept(data)
		row["_id"] = id
		a.rows[id] = row
		a.reply(w, http.StatusOK, a.answer(row, a.fields(row)))
	case r.Method == http.MethodPut && a.rows[last] != nil:
		for field, value := range a.kept(data) {
			a.rows[last][field] = value
		}
		// A list may be sent by its single entries, beside the data (entries.go).
		for _, key := range []string{addToListKey, removeFromListKey} {
			lists, _ := body[key].(map[string]interface{})
			for field := range lists {
				a.isSent(field)
			}
		}
		a.reply(w, http.StatusOK, map[string]interface{}{})
	case r.Method == http.MethodDelete && a.rows[last] != nil:
		delete(a.rows, last)
		a.reply(w, http.StatusOK, map[string]interface{}{})
	default:
		a.t.Errorf("unexpected request: %s %s", r.Method, r.URL.Path)
		a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
	}
}

func spellingRecordID(number int) string {
	return fmt.Sprintf("5be11000-0000-4000-8000-%012d", number)
}

// kept is what OneUptime keeps of a write.
func (a *spellingAPI) kept(data map[string]interface{}) map[string]interface{} {
	for field := range data {
		a.isSent(field)
	}
	return respell(data, a.keeps)
}

// isSent notes for sentBy that a write sends a field.
func (a *spellingAPI) isSent(field string) {
	if a.sent != nil {
		a.sent[a.attributeOf(field)] = true
	}
}

// fields is every field of a record, as a create answers it: those that were
// sent, and the others by their attributes' names.
func (a *spellingAPI) fields(row map[string]interface{}) map[string]interface{} {
	fields := map[string]interface{}{}
	for name := range a.described.schema.Attributes {
		words := strings.Split(name, "_")
		for i, word := range words {
			if i > 0 && word != "" {
				words[i] = strings.ToUpper(word[:1]) + word[1:]
			}
		}
		fields[strings.Join(words, "")] = true
	}
	for field := range row {
		fields[field] = true
	}
	return fields
}

// answer is the given fields of a record: a link, an email address and a
// phone number in its wrapper, and what nothing set with its default, which
// for a flag is false.
func (a *spellingAPI) answer(row, fields map[string]interface{}) map[string]interface{} {
	answer := map[string]interface{}{"_id": row["_id"]}
	for field := range fields {
		column, _ := settleColumnFor(a.columns, field)
		if value, ok := row[field]; ok {
			answer[field] = value
			kind := a.described.texts[column.attribute].kind
			if text, isText := value.(string); isText && slices.Contains([]string{"Email", "Phone", "URL"}, kind) {
				answer[field] = map[string]interface{}{"_type": kind, "value": text}
			}
		} else if column.hasDefault {
			answer[field] = column.byDefault
		} else if _, isFlag := a.described.schema.Attributes[column.attribute].(schema.BoolAttribute); isFlag {
			answer[field] = false
		}
	}
	return answer
}

func (a *spellingAPI) reply(w http.ResponseWriter, status int, body interface{}) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	if err := json.NewEncoder(w).Encode(body); err != nil {
		a.t.Errorf("writing the response: %s", err)
	}
}

// changeInDashboard gives a record's texts to change, as somebody does in the
// dashboard.
func (a *spellingAPI) changeInDashboard(id string, change func(field, text string) string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.rows[id] = respell(a.rows[id], change)
}

// sentBy is the attributes that an apply sends to OneUptime, whatever comes of
// it: some texts only an update takes, and some records, such as the entries
// of a feed, no update changes.
func (a *spellingAPI) sentBy(tf *settleTerraform, typeName string, prior settled, config tftypes.Value) map[string]bool {
	tf.t.Helper()
	planned := tf.plan(typeName, prior, config)
	sent := map[string]bool{}
	a.mu.Lock()
	a.sent = sent
	a.mu.Unlock()
	_, err := tf.server.ApplyResourceChange(tf.ctx, &tfprotov6.ApplyResourceChangeRequest{
		TypeName:       typeName,
		PriorState:     tf.encode(typeName, prior.state),
		PlannedState:   planned.PlannedState,
		Config:         tf.encode(typeName, config),
		PlannedPrivate: planned.PlannedPrivate,
	})
	if err != nil {
		tf.t.Fatalf("ApplyResourceChange: %s", err)
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	a.sent = nil
	return sent
}

// isRead says whether the last read asked for an attribute.
func (a *spellingAPI) isRead(attribute string) bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	for field := range a.selected {
		if a.attributeOf(field) == attribute {
			return true
		}
	}
	return false
}

// ---------------------------------------------------------------------------
// Every resource.

// The one resource written by hand: all layers of a schedule in one call. It
// keeps the schedule's ID as the configuration writes it, and puts no answer
// of OneUptime in its place.
const resourceOfAllLayers = "oneuptime_on_call_schedule_layers"

// spelledResource is a resource, and its texts that keep their spelling.
type spelledResource struct {
	typeName string
	schema   schema.Schema
	texts    map[string]keepSpelling
}

func everyResource(t *testing.T) []spelledResource {
	t.Helper()
	ctx := context.Background()
	resources := []spelledResource{}
	for _, newResource := range New("test")().Resources(ctx) {
		described := newResource()
		metadata := resource.MetadataResponse{}
		described.Metadata(ctx, resource.MetadataRequest{ProviderTypeName: "oneuptime"}, &metadata)
		response := resource.SchemaResponse{}
		described.Schema(ctx, resource.SchemaRequest{}, &response)
		resources = append(resources, spelledResource{
			typeName: metadata.TypeName,
			schema:   response.Schema,
			texts:    spelledTexts(&tfsdk.State{Schema: response.Schema}),
		})
	}
	sort.Slice(resources, func(i, j int) bool { return resources[i].typeName < resources[j].typeName })
	return resources
}

func resourceNamed(t *testing.T, typeName string) spelledResource {
	t.Helper()
	for _, described := range everyResource(t) {
		if described.typeName == typeName {
			return described
		}
	}
	t.Fatalf("the provider has no resource %s", typeName)
	return spelledResource{}
}

// written is a value for each of the resource's texts.
func (r spelledResource) written(prefix, idPrefix string) map[string]string {
	texts := map[string]string{}
	for name, spelling := range r.texts {
		texts[name] = prefix + " " + name
		if spelling.kind == "ID" {
			texts[name] = idPrefix + "-0000-4000-8000-0000000000AA"
		}
	}
	return texts
}

// config is a configuration with the given texts, and something for each
// other attribute that a configuration has to give.
func (r spelledResource) config(tf *settleTerraform, texts map[string]string) tftypes.Value {
	tf.t.Helper()
	objectType := tf.objectType(r.typeName)
	values := map[string]tftypes.Value{}
	for name, attribute := range r.schema.Attributes {
		if attribute.IsRequired() {
			values[name] = requiredValue(tf.t, name, attribute, objectType.AttributeTypes[name])
		}
	}
	for name, text := range texts {
		values[name] = str(text)
	}
	return objectWith(objectType, values)
}

// requiredValue is a value an attribute takes. No plan asks what it means.
func requiredValue(t *testing.T, name string, attribute schema.Attribute, valueType tftypes.Type) tftypes.Value {
	t.Helper()
	switch {
	case valueType.Is(tftypes.Bool):
		return tftypes.NewValue(tftypes.Bool, true)
	case valueType.Is(tftypes.Number):
		return tftypes.NewValue(tftypes.Number, 1)
	case valueType.Is(tftypes.String):
		switch attribute.GetType().(type) {
		case RFC3339Type:
			return str("2030-01-01T00:00:00.000Z")
		case JSONSubsetType:
			return str(`{"written":true}`)
		case PermissionKeyType:
			return str("ProjectAdmin")
		}
		return str(spellingRecordID(0))
	case valueType.Is(tftypes.Set{}):
		return tftypes.NewValue(valueType, []tftypes.Value{})
	case valueType.Is(tftypes.List{}):
		return tftypes.NewValue(valueType, []tftypes.Value{})
	}
	t.Fatalf("%s is a %s, which this test has no value for", name, valueType)
	return tftypes.Value{}
}

// requireTexts checks that the state holds each text as it was written.
func requireTexts(t *testing.T, after string, state tftypes.Value, texts map[string]string) {
	t.Helper()
	held := attributesOf(t, state)
	for name, want := range texts {
		if !held[name].Equal(str(want)) {
			t.Errorf("after %s the state holds %s %s, want it as it was written, %q", after, name, held[name], want)
		}
	}
}

/*
 * No text of a configuration ends an apply with "inconsistent result" or
 * plans a change after it, in whatever spelling OneUptime keeps it: here one
 * the provider has no rule for. What was changed in the dashboard since is a
 * change in the plan.
 */
func TestEveryTextStaysAsTheConfigurationWritesIt(t *testing.T) {
	for _, runner := range []struct {
		name string
		run  func(t *testing.T)
		// Crossplane keeps no private state from one call to the next.
		keepsPrivateState bool
	}{
		{name: "Terraform", run: runUnderTerraform, keepsPrivateState: true},
		{name: "Crossplane", run: runUnderCrossplane},
	} {
		t.Run(runner.name, func(t *testing.T) {
			runner.run(t)
			api := newSpellingAPI(t)
			driver := newSettleTerraformAt(t, api.server.URL)
			checked := 0
			for _, described := range everyResource(t) {
				if len(described.texts) == 0 {
					continue
				}
				checked++
				t.Run(described.typeName, func(t *testing.T) {
					tf := *driver
					tf.t = t
					between := func(held settled) settled {
						if !runner.keepsPrivateState {
							held.private = nil
						}
						return held
					}
					checkTextsStay(&tf, api, described, between)
				})
			}
			// A floor, not a count: a generator that stopped giving texts
			// the modifier would pass a test of none.
			if checked < 200 {
				t.Errorf("checked %d resources, expected at least 200", checked)
			}
		})
	}
}

func checkTextsStay(tf *settleTerraform, api *spellingAPI, described spelledResource, between func(settled) settled) {
	t := tf.t
	t.Helper()
	api.holds(described, func(field, text string) string {
		spelling, ok := described.texts[api.attributeOf(field)]
		switch {
		case !ok:
			return text
		case spelling.kind == "ID":
			return strings.ToLower(text)
		}
		return "OneUptime's own spelling of: " + text
	})
	typeName := described.typeName

	// A create with each text it takes, the read of the next plan, and that
	// plan.
	texts := described.written("The first", "AAAAAAAA")
	nothing := settled{state: tftypes.NewValue(tf.objectType(typeName), nil)}
	created := api.sentBy(tf, typeName, nothing, described.config(tf, texts))
	for name := range described.texts {
		if !created[name] {
			delete(texts, name)
		}
	}
	config := described.config(tf, texts)
	held := between(tf.create(typeName, config))
	requireTexts(t, "the create", held.state, texts)
	held = between(tf.refresh(typeName, held))
	requireTexts(t, "the read after the create", held.state, texts)
	if changed := tf.changes(typeName, held, config); len(changed) > 0 {
		t.Fatalf("the plan after the create changes %v", changed)
	}

	// An update of each text that does not replace the record, tried on
	// another one first.
	next := described.written("The second", "BBBBBBBB")
	for _, path := range tf.plan(typeName, held, described.config(tf, next)).RequiresReplace {
		attribute, _ := path.LastStep().(tftypes.AttributeName)
		name := string(attribute)
		if _, ok := texts[name]; !ok {
			t.Fatalf("a change of the texts replaces the record for %s", path)
		}
		next[name] = texts[name]
	}
	updated := api.sentBy(tf, typeName, between(tf.create(typeName, config)), described.config(tf, next))
	for name := range described.texts {
		if !created[name] && !updated[name] {
			t.Errorf("neither a create nor an update sends %s", name)
		}
	}
	if len(updated) > 0 {
		texts, config = next, described.config(tf, next)
		held = between(tf.apply(typeName, held, config))
		requireTexts(t, "the update", held.state, texts)
		held = between(tf.refresh(typeName, held))
		requireTexts(t, "the read after the update", held.state, texts)
		if changed := tf.changes(typeName, held, config); len(changed) > 0 {
			t.Fatalf("the plan after the update changes %v", changed)
		}
	}

	// Another value, written in the dashboard.
	api.changeInDashboard(settledString(t, attributesOf(t, held.state)["id"]), func(field, text string) string {
		if _, ok := described.texts[api.attributeOf(field)]; !ok {
			return text
		}
		return "Changed in the dashboard"
	})
	changed := tf.changes(typeName, between(tf.refresh(typeName, held)), config)
	for name := range texts {
		if api.isRead(name) && !slices.Contains(changed, name) {
			t.Errorf("%s was changed in the dashboard, and the plan changes %v alone", name, changed)
		}
	}
}

/*
 * A text without the modifier is compared in a way of its own, or OneUptime
 * keeps it as it is sent: each such attribute has one of these reasons. Else
 * the generator forgot it (Core/KeptSpellings.ts).
 */
func TestEveryTextAConfigurationWritesKeepsItsSpelling(t *testing.T) {
	for _, described := range everyResource(t) {
		if described.typeName == resourceOfAllLayers {
			continue
		}
		for name, attribute := range described.schema.Attributes {
			text, ok := attribute.(schema.StringAttribute)
			if !ok || !text.Optional && !text.Required {
				continue
			}
			if _, keepsSpelling := described.texts[name]; !keepsSpelling && reasonForNoSpelling(name, text) == "" {
				t.Errorf("%s.%s has no KeepSpelling, and no reason for it", described.typeName, name)
			}
		}
	}
}

func reasonForNoSpelling(name string, text schema.StringAttribute) string {
	switch text.CustomType.(type) {
	case RFC3339Type:
		return "a time, compared as one"
	case PermissionKeyType:
		return "a permission, compared by its key"
	}
	for _, modifier := range text.PlanModifiers {
		switch modifier.(type) {
		case jsonSubsetAfterImportModifier:
			return "a JSON value, compared by its keys"
		case keepAfterCreateModifier:
			return "OneUptime's own once the record exists"
		}
	}
	for _, validator := range text.Validators {
		switch described := validator.(type) {
		case recordIDValidator:
			if described.resourceType == personResourceType {
				return "a person's ID, found by the email address too"
			}
		case emailAddressValidator:
			return "a person's email address, compared as one"
		case deleteChoiceWithValidator:
			return "what a delete does, which no record holds"
		}
		if strings.Contains(fmt.Sprintf("%T", validator), "oneOfValidator") {
			return "one of a list of values"
		}
	}
	if name == "project_id" {
		return "the API key's own project"
	}
	return ""
}

// ---------------------------------------------------------------------------
// What OneUptime keeps.

type spellingCase struct {
	Attribute string `json:"attribute"`
	Written   string `json:"written"`
	Kept      string `json:"kept"`
}

func (c spellingCase) names() (typeName, attribute string) {
	typeName, attribute, _ = strings.Cut(c.Attribute, ".")
	return typeName, attribute
}

func spellingCases(t *testing.T) []spellingCase {
	t.Helper()
	raw, err := os.ReadFile("testdata/kept_spellings.json")
	if err != nil {
		t.Fatal(err)
	}
	var file struct {
		Cases []spellingCase `json:"cases"`
	}
	if err := json.Unmarshal(raw, &file); err != nil {
		t.Fatal(err)
	}
	if len(file.Cases) < 30 {
		t.Fatalf("testdata/kept_spellings.json holds %d cases, expected at least 30", len(file.Cases))
	}
	return file.Cases
}

func TestWhatOneUptimeKeepsIsNoChange(t *testing.T) {
	runUnderTerraform(t)
	api := newSpellingAPI(t)
	driver := newSettleTerraformAt(t, api.server.URL)
	resources := map[string]spelledResource{}
	for _, described := range everyResource(t) {
		resources[described.typeName] = described
	}

	for _, held := range spellingCases(t) {
		typeName, attribute := held.names()
		described, ok := resources[typeName]
		if _, isText := described.texts[attribute]; !ok || !isText {
			t.Errorf("%s keeps no spelling", held.Attribute)
			continue
		}
		t.Run(fmt.Sprintf("%s %q", held.Attribute, held.Written), func(t *testing.T) {
			tf := *driver
			tf.t = t
			api.holds(described, func(field, text string) string {
				if api.attributeOf(field) == attribute && text == held.Written {
					return held.Kept
				}
				return text
			})
			asWritten := map[string]string{attribute: held.Written}
			config := described.config(&tf, asWritten)

			made := tf.create(typeName, config)
			requireTexts(t, "the create", made.state, asWritten)
			made = tf.refresh(typeName, made)
			requireTexts(t, "the read after it", made.state, asWritten)
			tf.requireNoChanges(typeName, made, config)
			id := settledString(t, attributesOf(t, made.state)["id"])

			// Imported, the state holds what OneUptime keeps.
			imported := tf.importResource(typeName, id)
			tf.requireNoChanges(typeName, imported, config)

			// A configuration that wrote it as OneUptime keeps it, and then
			// another way.
			asKept := map[string]string{attribute: held.Kept}
			another := tf.refresh(typeName, tf.create(typeName, described.config(&tf, asKept)))
			requireTexts(t, "the create with what OneUptime keeps", another.state, asKept)
			tf.requireNoChanges(typeName, another, config)

			// Another value, written in the dashboard.
			api.changeInDashboard(id, func(field, text string) string {
				if api.attributeOf(field) == attribute {
					return "changed-in-the-dashboard"
				}
				return text
			})
			for from, before := range map[string]settled{"create": made, "import": imported} {
				if changed := tf.changes(typeName, tf.refresh(typeName, before), config); !slices.Contains(changed, attribute) {
					t.Errorf("after the %s a change made in the dashboard is not in the plan, which changes %v", from, changed)
				}
			}
		})
	}
}

// Each rule knows what OneUptime keeps for a text, and takes no other text of
// the same attribute for it.
func TestSpellingRulesKnowWhatOneUptimeKeeps(t *testing.T) {
	cases := spellingCases(t)
	kinds := map[string]bool{}
	for _, held := range cases {
		typeName, attribute := held.names()
		spelling, ok := resourceNamed(t, typeName).texts[attribute]
		if !ok {
			t.Errorf("%s keeps no spelling", held.Attribute)
			continue
		}
		kinds[spelling.kind] = true
		keeps := spelling.kept(held.Written)
		if held.Written != held.Kept && !slices.Contains(keeps, held.Kept) {
			t.Errorf("%s: the rule for %s says OneUptime keeps %q for %q, and it keeps %q", held.Attribute, spelling.kind, keeps, held.Written, held.Kept)
		}
		for _, other := range cases {
			if other.Attribute == held.Attribute && other.Kept != held.Kept && slices.Contains(keeps, other.Kept) {
				t.Errorf("%s: the rule for %s takes %q for %q", held.Attribute, spelling.kind, held.Written, other.Kept)
			}
		}
	}
	for kind := range spellingRules {
		if !kinds[kind] && kind != "Secret" {
			t.Errorf("testdata/kept_spellings.json has no text of the kind %s", kind)
		}
	}
	if keeps := spellingRules["Secret"]("a key\n"); len(keeps) > 0 {
		t.Errorf("the rule for a secret says OneUptime may keep %q", keeps)
	}
}

// ---------------------------------------------------------------------------
// The two steps on their own.

var noteSchema = schema.Schema{
	Attributes: map[string]schema.Attribute{
		"id":     schema.StringAttribute{Computed: true},
		"note":   schema.StringAttribute{Optional: true, Computed: true, PlanModifiers: []planmodifier.String{KeepSpelling("Text")}},
		"secret": schema.StringAttribute{Optional: true, Sensitive: true, PlanModifiers: []planmodifier.String{KeepSpelling("Secret")}},
		"plain":  schema.StringAttribute{Optional: true},
	},
}

func noteObject(values map[string]tftypes.Value) tftypes.Value {
	noteType := noteSchema.Type().TerraformType(context.Background()).(tftypes.Object)
	given := map[string]tftypes.Value{"id": str(spellingRecordID(1))}
	for name, value := range values {
		given[name] = value
	}
	return objectWith(noteType, given)
}

func noteState(values map[string]tftypes.Value) *tfsdk.State {
	return &tfsdk.State{Schema: noteSchema, Raw: noteObject(values)}
}

func notePlan(values map[string]tftypes.Value) tfsdk.Plan {
	return tfsdk.Plan{Schema: noteSchema, Raw: noteObject(values)}
}

func requireNote(t *testing.T, state *tfsdk.State, name string, want tftypes.Value) {
	t.Helper()
	if got := attributesOf(t, state.Raw)[name]; !got.Equal(want) {
		t.Errorf("the state holds %s %s, want %s", name, got, want)
	}
}

func TestATextThatOneUptimeDidNotTakeIsLeftToTerraform(t *testing.T) {
	runUnderTerraform(t)
	private := &fakePrivate{}
	state := noteState(nil)
	diags := KeepSpellingAfterWrite(context.Background(), notePlan(map[string]tftypes.Value{"note": str("Call the owner")}), nil, state, nil, private)
	if len(diags) > 0 {
		t.Errorf("unexpected diagnostics: %v", diags)
	}
	requireNote(t, state, "note", tftypes.NewValue(tftypes.String, nil))
	if remembered := keptSpellingsOf(context.Background(), private, ""); len(remembered) > 0 {
		t.Errorf("remembers %v of a text OneUptime did not take", remembered)
	}
}

func TestAnUpdateLeavesWhatSomebodyElseChangedInTheState(t *testing.T) {
	runUnderTerraform(t)
	ctx := context.Background()
	private := &fakePrivate{}
	created := noteState(map[string]tftypes.Value{"note": str("OneUptime's own"), "plain": str("one")})
	plan := notePlan(map[string]tftypes.Value{"note": str("Written"), "plain": str("one")})
	KeepSpellingAfterWrite(ctx, plan, nil, created, nil, private)
	requireNote(t, created, "note", str("Written"))

	// An update of another attribute: OneUptime answers the note as before.
	next := notePlan(map[string]tftypes.Value{"note": str("Written"), "plain": str("two")})
	updated := noteState(map[string]tftypes.Value{"note": str("OneUptime's own"), "plain": str("two")})
	if diags := KeepSpellingAfterWrite(ctx, next, created, updated, private, private); len(diags) > 0 {
		t.Errorf("unexpected diagnostics: %v", diags)
	}
	requireNote(t, updated, "note", str("Written"))

	// And one while somebody changes the note.
	changed := noteState(map[string]tftypes.Value{"note": str("Somebody else's"), "plain": str("two")})
	KeepSpellingAfterWrite(ctx, next, created, changed, private, private)
	requireNote(t, changed, "note", str("Somebody else's"))
}

func TestASpellingTheProviderDoesNotKnowIsToldOnce(t *testing.T) {
	runUnderTerraform(t)
	ctx := context.Background()
	private := &fakePrivate{}
	texts := map[string]tftypes.Value{"note": str("Written"), "secret": str("a-long-key")}
	state := noteState(map[string]tftypes.Value{"note": str("Kept"), "secret": str("another-key")})
	diags := KeepSpellingAfterWrite(ctx, notePlan(texts), nil, state, nil, private)

	if len(diags) != 2 {
		t.Fatalf("%d diagnostics, want one warning for each of the two texts: %v", len(diags), diags)
	}
	for _, diagnostic := range diags {
		if diagnostic.Severity() != diag.SeverityWarning {
			t.Errorf("%s: %s, want a warning", diagnostic.Severity(), diagnostic.Summary())
		}
		told := diagnostic.Summary() + diagnostic.Detail()
		if strings.Contains(told, "a-long-key") || strings.Contains(told, "another-key") {
			t.Errorf("the warning shows a secret: %s", told)
		}
		if strings.Contains(told, "keeps note") && (!strings.Contains(told, `"Written"`) || !strings.Contains(told, `"Kept"`)) {
			t.Errorf("the warning does not say what was written and what is kept: %s", told)
		}
	}
	value, _ := private.GetKey(ctx, keptSpellingsKey)
	if strings.Contains(string(value), "a-long-key") || strings.Contains(string(value), "another-key") {
		t.Errorf("the private state holds a secret: %s", value)
	}

	// A read does not tell it again.
	read := noteState(map[string]tftypes.Value{"note": str("Kept"), "secret": str("another-key")})
	if diags := KeepSpellingAfterRead(ctx, *state, read, private, private); len(diags) > 0 {
		t.Errorf("a read tells it again: %v", diags)
	}
	requireNote(t, read, "note", str("Written"))
	requireNote(t, read, "secret", str("a-long-key"))
}

// An ID names the same record in capital and in small letters, whichever of
// them the state holds.
func TestAnIDInOtherLettersIsNoChange(t *testing.T) {
	runUnderTerraform(t)
	small, capital := "5e11a000-0000-4000-8000-00000000000a", "5E11A000-0000-4000-8000-00000000000A"
	other := types.StringValue("5e11a000-0000-4000-8000-00000000000b")
	for _, change := range []struct{ held, configured, planned types.String }{
		{types.StringValue(small), types.StringValue(capital), types.StringValue(small)},
		{types.StringValue(capital), types.StringValue(small), types.StringValue(capital)},
		{types.StringValue(small), other, other},
	} {
		req := planmodifier.StringRequest{ConfigValue: change.configured, PlanValue: change.configured, StateValue: change.held}
		resp := &planmodifier.StringResponse{PlanValue: req.PlanValue}
		KeepSpelling("ID").PlanModifyString(context.Background(), req, resp)
		if !resp.PlanValue.Equal(change.planned) {
			t.Errorf("%s over %s plans %s, want %s", change.configured, change.held, resp.PlanValue, change.planned)
		}
	}
}

func TestKeepSpellingLeavesEveryOtherChangeInThePlan(t *testing.T) {
	runUnderTerraform(t)
	modifier := KeepSpelling("URL")
	for _, change := range []struct{ held, planned string }{
		{"https://www.example.com/", "https://www.example.org"},
		{"https://www.example.com/", "http://www.example.com"},
		{"https://www.example.com/help", "https://www.example.com/HELP"},
		{"https://www.example.com/help", "https://www.example.com/help/"},
		{"https://www.example.com/?from=status", "https://www.example.com/?from=Status"},
		{"mailto:help@example.com", "mailto:sales@example.com"},
	} {
		req := planmodifier.StringRequest{
			ConfigValue: types.StringValue(change.planned),
			PlanValue:   types.StringValue(change.planned),
			StateValue:  types.StringValue(change.held),
		}
		resp := &planmodifier.StringResponse{PlanValue: req.PlanValue}
		modifier.PlanModifyString(context.Background(), req, resp)
		if resp.PlanValue.ValueString() != change.planned {
			t.Errorf("%q planned over %q is taken for the same link", change.planned, change.held)
		}
	}
}
