package provider

/*
 * Imports that settle, through the provider's real protocol server, the way
 * terraform import and the plan after it drive it - private state included,
 * which is where an import names what it read - against a fake OneUptime API
 * that answers a record as OneUptime keeps it:
 *
 *   - a schedule layer's times in UTC with milliseconds, and its restriction
 *     times with the "weeklyRestrictionTimes": [] OneUptime fills in;
 *   - a monitor's steps with every criteria's defaults written out, the
 *     request type it defaults to, and a bare origin with its trailing slash.
 *
 * Imported into a configuration written by hand - "2030-01-01T00:00:00Z",
 * restriction times without the empty list, steps without the defaults - the
 * next plan must change nothing (it planned an update of each before). A real
 * change must still plan as one, and once an update has written an attribute
 * from the configuration, taking a key out of it is a change again.
 *
 * The fake answers every column the provider reads, as OneUptime does: a
 * column the row does not hold is answered with its default, taken from the
 * provider's own schema (#11562). A row kept by hand used to leave out each
 * new column with a default; the import read it as null, the plan set it to
 * its default, and that one change made every attribute OneUptime sets
 * "(known after apply)": the test failed listing some 30 of them, twice in
 * three weeks.
 */

import (
	"context"
	"encoding/json"
	"io"
	"math/big"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"sync"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/defaults"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/listdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/numberdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

const (
	settleAPIKey     = "import-settle-key"
	settleProjectID  = "5e771e00-0000-4000-8000-000000000001"
	settleScheduleID = "5e771e00-0000-4000-8000-0000000000a1"
	settleLayerID    = "5e771e00-0000-4000-8000-0000000000b1"
	settleMonitorID  = "5e771e00-0000-4000-8000-0000000000c1"
	settleCreatedAt  = "2026-11-02T08:00:00.000Z"
)

// The resource each table of the fake holds, whose schema says what each of
// its columns holds when nothing sets it.
var settleTables = map[string]string{
	"/on-call-duty-schedule-layer": "oneuptime_on_call_schedule_layer",
	"/monitor":                     "oneuptime_monitor",
}

// settleAPI keeps rows as OneUptime keeps them and answers them so.
type settleAPI struct {
	t      *testing.T
	server *httptest.Server

	mu      sync.Mutex
	rows    map[string]map[string]map[string]interface{}
	updates map[string][]map[string]interface{}
	// Each table's columns, by their attributes' folded names
	// (settleColumnsOf): what OneUptime answers a column with that no write
	// set.
	columns map[string]map[string]settleColumn
}

func newSettleAPI(t *testing.T) *settleAPI {
	t.Helper()
	api := &settleAPI{
		t:       t,
		rows:    map[string]map[string]map[string]interface{}{},
		updates: map[string][]map[string]interface{}{},
		columns: map[string]map[string]settleColumn{},
	}
	for table, typeName := range settleTables {
		api.rows[table] = map[string]map[string]interface{}{}
		api.columns[table] = settleColumnsOf(t, typeName)
	}

	// A layer made in the dashboard.
	api.rows["/on-call-duty-schedule-layer"][settleLayerID] = map[string]interface{}{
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
		"restrictionTimes": map[string]interface{}{
			"_type": "RestrictionTimes",
			"value": map[string]interface{}{"restictionType": "None", "weeklyRestrictionTimes": []interface{}{}},
		},
	}

	// A monitor made in the dashboard: OneUptime keeps its criteria's
	// defaults, the request type it defaults to, and a bare origin with its
	// trailing slash. Every other column it holds is its default - is
	// archived false, keep response content true, and each column added
	// since - which the fake answers from the provider's schema.
	api.rows["/monitor"][settleMonitorID] = map[string]interface{}{
		"name":        "Storefront",
		"monitorType": "Website",
		"monitorSteps": monitorStepWire("https://example.com/", onlineCriteria(serverCriteriaDefaults), map[string]interface{}{
			"requestType": "GET",
		}),
	}

	api.server = httptest.NewServer(http.HandlerFunc(api.handle))
	t.Cleanup(api.server.Close)
	return api
}

// answer is a row as the API answers it: each column the read selects that
// the row does not hold is answered with its default, as OneUptime holds a
// column nothing set.
func (a *settleAPI) answer(table string, id string, row map[string]interface{}, selected map[string]interface{}) map[string]interface{} {
	answer := map[string]interface{}{
		"_id":       id,
		"projectId": map[string]interface{}{"_type": "ObjectID", "value": settleProjectID},
		"createdAt": map[string]interface{}{"_type": "DateTime", "value": settleCreatedAt},
		"updatedAt": map[string]interface{}{"_type": "DateTime", "value": settleCreatedAt},
	}
	for key, value := range row {
		answer[key] = value
	}
	for field := range selected {
		if _, held := answer[field]; held {
			continue
		}
		if column, ok := settleColumnFor(a.columns[table], field); ok && column.hasDefault {
			answer[field] = column.byDefault
		}
	}
	return answer
}

// keep is how OneUptime keeps what a write sends: timestamps in UTC with
// milliseconds, restriction times with every list they may hold.
func keep(key string, value interface{}) interface{} {
	switch key {
	case "startsAt", "handOffTime":
		if text, ok := value.(string); ok {
			if instant, err := parseRFC3339(text); err == nil {
				return map[string]interface{}{"_type": "DateTime", "value": instant.UTC().Format("2006-01-02T15:04:05.000Z")}
			}
		}
	case "restrictionTimes":
		if wrapper, ok := value.(map[string]interface{}); ok {
			if inner, ok := wrapper["value"].(map[string]interface{}); ok {
				if _, has := inner["weeklyRestrictionTimes"]; !has {
					inner["weeklyRestrictionTimes"] = []interface{}{}
				}
			}
		}
	}
	return value
}

func (a *settleAPI) handle(w http.ResponseWriter, r *http.Request) {
	a.mu.Lock()
	defer a.mu.Unlock()

	path := strings.TrimPrefix(r.URL.Path, "/api")
	if r.Header.Get("APIKey") != settleAPIKey {
		a.reply(w, http.StatusUnauthorized, map[string]interface{}{"message": "Invalid API Key"})
		return
	}

	var body map[string]interface{}
	raw, _ := io.ReadAll(r.Body)
	if len(raw) > 0 {
		if err := json.Unmarshal(raw, &body); err != nil {
			a.t.Errorf("%s %s sent a body that is not JSON: %s", r.Method, path, err)
		}
	}

	for table, rows := range a.rows {
		if !strings.HasPrefix(path, table+"/") {
			continue
		}
		rest := strings.TrimPrefix(path, table+"/")
		switch {
		case r.Method == http.MethodPost && strings.HasSuffix(rest, "/get-item"):
			id := strings.TrimSuffix(rest, "/get-item")
			row, ok := rows[id]
			if !ok {
				a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
				return
			}
			selected, _ := body["select"].(map[string]interface{})
			a.reply(w, http.StatusOK, map[string]interface{}{"data": a.answer(table, id, row, selected)})
		case r.Method == http.MethodPut:
			row, ok := rows[rest]
			if !ok {
				a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
				return
			}
			data, _ := body["data"].(map[string]interface{})
			a.updates[table] = append(a.updates[table], data)
			for key, value := range data {
				row[key] = keep(key, value)
			}
			a.reply(w, http.StatusOK, map[string]interface{}{})
		default:
			a.t.Errorf("unexpected request: %s %s", r.Method, path)
			a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
		}
		return
	}

	a.t.Errorf("unexpected request: %s %s", r.Method, path)
	a.reply(w, http.StatusNotFound, map[string]interface{}{"message": "Not found"})
}

func (a *settleAPI) reply(w http.ResponseWriter, status int, body interface{}) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	if err := json.NewEncoder(w).Encode(body); err != nil {
		a.t.Errorf("writing the response: %s", err)
	}
}

func (a *settleAPI) updatesOf(table string) []map[string]interface{} {
	a.mu.Lock()
	defer a.mu.Unlock()
	return append([]map[string]interface{}(nil), a.updates[table]...)
}

// ---------------------------------------------------------------------------
// What OneUptime holds in a column nothing set: its default (#11562)
// ---------------------------------------------------------------------------

// settleColumn is one of a resource's attributes, and the default the
// provider's schema gives it, as the API holds it.
type settleColumn struct {
	attribute  string
	hasDefault bool
	byDefault  interface{}
}

/*
 * foldedColumnName is a name's letters and digits, in lower case. An
 * attribute is named for its column in snake case
 * (Core/StringUtils.ts), which keeps every letter and digit, so the two fold
 * the same: isSSLEnabled and is_ssl_enabled are both issslenabled.
 */
func foldedColumnName(name string) string {
	var folded strings.Builder
	for _, character := range strings.ToLower(name) {
		if (character >= 'a' && character <= 'z') || (character >= '0' && character <= '9') {
			folded.WriteRune(character)
		}
	}
	return folded.String()
}

// settleColumnFor is the attribute that holds an API field: the one named
// for it, else - for a name Terraform keeps for itself, such as count or
// provider - the one with _value after it (toTerraformAttributeName).
func settleColumnFor(columns map[string]settleColumn, field string) (settleColumn, bool) {
	if column, ok := columns[foldedColumnName(field)]; ok {
		return column, true
	}
	column, ok := columns[foldedColumnName(field+"_value")]
	return column, ok
}

// settleColumnsOf is every attribute of a resource, by its folded name, with
// the default the provider's own schema gives it.
func settleColumnsOf(t *testing.T, typeName string) map[string]settleColumn {
	t.Helper()
	ctx := context.Background()
	for _, newResource := range New("test")().Resources(ctx) {
		described := newResource()
		metadata := resource.MetadataResponse{}
		described.Metadata(ctx, resource.MetadataRequest{ProviderTypeName: "oneuptime"}, &metadata)
		if metadata.TypeName != typeName {
			continue
		}
		schemaResponse := resource.SchemaResponse{}
		described.Schema(ctx, resource.SchemaRequest{}, &schemaResponse)
		return settleColumnsOfSchema(ctx, t, schemaResponse.Schema)
	}
	t.Fatalf("the provider has no resource %s", typeName)
	return nil
}

func settleColumnsOfSchema(ctx context.Context, t *testing.T, described schema.Schema) map[string]settleColumn {
	t.Helper()
	columns := map[string]settleColumn{}
	for name, attribute := range described.Attributes {
		folded := foldedColumnName(name)
		if other, taken := columns[folded]; taken {
			t.Fatalf("%s and %s fold to the same name, %s: the fake cannot tell their columns apart", name, other.attribute, folded)
		}
		column := settleColumn{attribute: name}
		if value := attributeDefault(ctx, t, name, attribute); value != nil {
			column.hasDefault = true
			column.byDefault = apiValueOf(ctx, t, value)
		}
		columns[folded] = column
	}
	return columns
}

/*
 * attributeDefault is the value an attribute's schema gives it when a
 * configuration leaves it out, or nil for none: of each kind the generator
 * writes a default of (Core/ResourceGenerator.ts) - true or false, a number,
 * a string, an empty list or set. A default of any other kind fails the
 * test, so it is read here before it is answered as none.
 */
func attributeDefault(ctx context.Context, t *testing.T, name string, attribute schema.Attribute) attr.Value {
	t.Helper()
	at := path.Root(name)
	switch typed := attribute.(type) {
	case schema.BoolAttribute:
		if typed.Default != nil {
			planned := defaults.BoolResponse{}
			typed.Default.DefaultBool(ctx, defaults.BoolRequest{Path: at}, &planned)
			return planned.PlanValue
		}
	case schema.NumberAttribute:
		if typed.Default != nil {
			planned := defaults.NumberResponse{}
			typed.Default.DefaultNumber(ctx, defaults.NumberRequest{Path: at}, &planned)
			return planned.PlanValue
		}
	case schema.StringAttribute:
		if typed.Default != nil {
			planned := defaults.StringResponse{}
			typed.Default.DefaultString(ctx, defaults.StringRequest{Path: at}, &planned)
			return planned.PlanValue
		}
	case schema.ListAttribute:
		if typed.Default != nil {
			planned := defaults.ListResponse{}
			typed.Default.DefaultList(ctx, defaults.ListRequest{Path: at}, &planned)
			return planned.PlanValue
		}
	case schema.SetAttribute:
		if typed.Default != nil {
			planned := defaults.SetResponse{}
			typed.Default.DefaultSet(ctx, defaults.SetRequest{Path: at}, &planned)
			return planned.PlanValue
		}
	default:
		described := reflect.Indirect(reflect.ValueOf(attribute))
		if described.Kind() == reflect.Struct {
			if field := described.FieldByName("Default"); field.IsValid() && !field.IsNil() {
				t.Fatalf("%s has a default of a kind the fake does not answer yet (%T): read it in attributeDefault", name, attribute)
			}
		}
	}
	return nil
}

// apiValueOf is a value as the API's JSON holds it.
func apiValueOf(ctx context.Context, t *testing.T, value attr.Value) interface{} {
	t.Helper()
	terraformValue, err := value.ToTerraformValue(ctx)
	if err != nil {
		t.Fatalf("reading %s: %s", value, err)
	}
	return apiJSONOf(t, terraformValue)
}

func apiJSONOf(t *testing.T, value tftypes.Value) interface{} {
	t.Helper()
	if value.IsNull() || !value.IsKnown() {
		return nil
	}
	var err error
	switch {
	case value.Type().Is(tftypes.Bool):
		var flag bool
		if err = value.As(&flag); err == nil {
			return flag
		}
	case value.Type().Is(tftypes.String):
		var text string
		if err = value.As(&text); err == nil {
			return text
		}
	case value.Type().Is(tftypes.Number):
		var number big.Float
		if err = value.As(&number); err == nil {
			asFloat, _ := number.Float64()
			return asFloat
		}
	case value.Type().Is(tftypes.List{}), value.Type().Is(tftypes.Set{}):
		var elements []tftypes.Value
		if err = value.As(&elements); err == nil {
			list := []interface{}{}
			for _, element := range elements {
				list = append(list, apiJSONOf(t, element))
			}
			return list
		}
	case value.Type().Is(tftypes.Map{}), value.Type().Is(tftypes.Object{}):
		var entries map[string]tftypes.Value
		if err = value.As(&entries); err == nil {
			object := map[string]interface{}{}
			for key, entry := range entries {
				object[key] = apiJSONOf(t, entry)
			}
			return object
		}
	default:
		t.Fatalf("a default of type %s, which the fake cannot answer", value.Type())
	}
	t.Fatalf("reading %s: %s", value, err)
	return nil
}

// settleTerraform drives the provider as terraform import, plan and apply
// do, carrying each resource's private state from one call to the next.
type settleTerraform struct {
	t       *testing.T
	ctx     context.Context
	api     *settleAPI
	server  tfprotov6.ProviderServer
	schemas map[string]*tfprotov6.Schema
}

// settled is a resource's state and the private state beside it.
type settled struct {
	state   tftypes.Value
	private []byte
}

func newSettleTerraform(t *testing.T) *settleTerraform {
	t.Helper()
	api := newSettleAPI(t)
	tf := newSettleTerraformAt(t, api.server.URL)
	tf.api = api
	return tf
}

// newSettleTerraformAt drives the provider against a fake API of a test's
// own, at url, which takes settleAPIKey.
func newSettleTerraformAt(t *testing.T, url string) *settleTerraform {
	t.Helper()
	tf := &settleTerraform{t: t, ctx: context.Background()}
	server := providerserver.NewProtocol6(New("test")())()

	schemas, err := server.GetProviderSchema(tf.ctx, &tfprotov6.GetProviderSchemaRequest{})
	if err != nil {
		t.Fatalf("GetProviderSchema: %s", err)
	}
	providerType := schemas.Provider.ValueType().(tftypes.Object)
	providerConfig, err := tfprotov6.NewDynamicValue(providerType, objectWith(providerType, map[string]tftypes.Value{
		"oneuptime_url": tftypes.NewValue(tftypes.String, url),
		"api_key":       tftypes.NewValue(tftypes.String, settleAPIKey),
	}))
	if err != nil {
		t.Fatalf("encoding the provider configuration: %s", err)
	}
	configured, err := server.ConfigureProvider(tf.ctx, &tfprotov6.ConfigureProviderRequest{TerraformVersion: "1.9.8", Config: &providerConfig})
	if err != nil {
		t.Fatalf("ConfigureProvider: %s", err)
	}
	failOnErrors(t, "configuring the provider", configured.Diagnostics)

	tf.server = server
	tf.schemas = schemas.ResourceSchemas
	return tf
}

func (tf *settleTerraform) objectType(typeName string) tftypes.Object {
	tf.t.Helper()
	schema := tf.schemas[typeName]
	if schema == nil {
		tf.t.Fatalf("the provider has no resource %s", typeName)
	}
	return schema.ValueType().(tftypes.Object)
}

func (tf *settleTerraform) encode(typeName string, value tftypes.Value) *tfprotov6.DynamicValue {
	tf.t.Helper()
	encoded, err := tfprotov6.NewDynamicValue(tf.objectType(typeName), value)
	if err != nil {
		tf.t.Fatalf("encoding %s: %s", value, err)
	}
	return &encoded
}

func (tf *settleTerraform) decode(typeName string, value *tfprotov6.DynamicValue) tftypes.Value {
	tf.t.Helper()
	if value == nil {
		tf.t.Fatalf("the provider returned no value")
	}
	decoded, err := value.Unmarshal(tf.objectType(typeName))
	if err != nil {
		tf.t.Fatalf("decoding: %s", err)
	}
	return decoded
}

// importResource is terraform import: the import, then the read after it.
func (tf *settleTerraform) importResource(typeName, id string) settled {
	tf.t.Helper()
	imported, err := tf.server.ImportResourceState(tf.ctx, &tfprotov6.ImportResourceStateRequest{TypeName: typeName, ID: id})
	if err != nil {
		tf.t.Fatalf("ImportResourceState: %s", err)
	}
	failOnErrors(tf.t, "importing "+typeName, imported.Diagnostics)
	if len(imported.ImportedResources) != 1 {
		tf.t.Fatalf("importing %s gave %d resources", id, len(imported.ImportedResources))
	}

	read, err := tf.server.ReadResource(tf.ctx, &tfprotov6.ReadResourceRequest{
		TypeName:     typeName,
		CurrentState: imported.ImportedResources[0].State,
		Private:      imported.ImportedResources[0].Private,
	})
	if err != nil {
		tf.t.Fatalf("ReadResource: %s", err)
	}
	failOnErrors(tf.t, "reading "+typeName+" after the import", read.Diagnostics)
	return settled{state: tf.decode(typeName, read.NewState), private: read.Private}
}

func (tf *settleTerraform) isComputed(typeName string, name string) bool {
	for _, attribute := range tf.schemas[typeName].Block.Attributes {
		if attribute.Name == name {
			return attribute.Computed
		}
	}
	tf.t.Fatalf("%s has no attribute %s", typeName, name)
	return false
}

// proposedNew is what Terraform proposes: the configuration, with the prior
// state's value for every computed attribute it leaves out - none, for a
// create.
func (tf *settleTerraform) proposedNew(typeName string, prior, config tftypes.Value) tftypes.Value {
	if prior.IsNull() {
		return config
	}
	priorValues := attributesOf(tf.t, prior)
	proposed := map[string]tftypes.Value{}
	for name, configured := range attributesOf(tf.t, config) {
		proposed[name] = configured
		if configured.IsNull() && tf.isComputed(typeName, name) {
			proposed[name] = priorValues[name]
		}
	}
	return tftypes.NewValue(tf.objectType(typeName), proposed)
}

func (tf *settleTerraform) plan(typeName string, prior settled, config tftypes.Value) *tfprotov6.PlanResourceChangeResponse {
	tf.t.Helper()
	planned, err := tf.server.PlanResourceChange(tf.ctx, &tfprotov6.PlanResourceChangeRequest{
		TypeName:         typeName,
		PriorState:       tf.encode(typeName, prior.state),
		ProposedNewState: tf.encode(typeName, tf.proposedNew(typeName, prior.state, config)),
		Config:           tf.encode(typeName, config),
		PriorPrivate:     prior.private,
	})
	if err != nil {
		tf.t.Fatalf("PlanResourceChange: %s", err)
	}
	failOnErrors(tf.t, "planning "+typeName, planned.Diagnostics)
	return planned
}

// changes is what Terraform would show for the plan: each attribute the
// plan sets to anything but its value in state, unknown ones included.
func (tf *settleTerraform) changes(typeName string, prior settled, config tftypes.Value) []string {
	tf.t.Helper()
	response := tf.plan(typeName, prior, config)
	planned := attributesOf(tf.t, tf.decode(typeName, response.PlannedState))
	before := attributesOf(tf.t, prior.state)
	changed := []string{}
	for name, value := range planned {
		if !value.IsKnown() || !sameToTerraform(tf.t, before[name], value) {
			changed = append(changed, name)
		}
	}
	for _, path := range response.RequiresReplace {
		changed = append(changed, "replace "+path.String())
	}
	return changed
}

func (tf *settleTerraform) requireNoChanges(typeName string, prior settled, config tftypes.Value) {
	tf.t.Helper()
	if changed := tf.changes(typeName, prior, config); len(changed) > 0 {
		tf.t.Fatalf("the plan after the import of %s changes %v", typeName, changed)
	}
}

// apply plans and applies, and checks the result as Terraform does: every
// attribute the plan knew is what it said.
func (tf *settleTerraform) apply(typeName string, prior settled, config tftypes.Value) settled {
	tf.t.Helper()
	planResponse := tf.plan(typeName, prior, config)
	applied, err := tf.server.ApplyResourceChange(tf.ctx, &tfprotov6.ApplyResourceChangeRequest{
		TypeName:       typeName,
		PriorState:     tf.encode(typeName, prior.state),
		PlannedState:   planResponse.PlannedState,
		Config:         tf.encode(typeName, config),
		PlannedPrivate: planResponse.PlannedPrivate,
	})
	if err != nil {
		tf.t.Fatalf("ApplyResourceChange: %s", err)
	}
	failOnErrors(tf.t, "applying "+typeName, applied.Diagnostics)

	planned := attributesOf(tf.t, tf.decode(typeName, planResponse.PlannedState))
	state := tf.decode(typeName, applied.NewState)
	got := attributesOf(tf.t, state)
	for name, want := range planned {
		if !got[name].IsFullyKnown() {
			tf.t.Fatalf("Provider returned invalid result object after apply: .%s is unknown", name)
		}
		if want.IsKnown() && !sameToTerraform(tf.t, want, got[name]) {
			tf.t.Fatalf("Provider produced inconsistent result after apply: .%s: was %s, but now %s", name, want, got[name])
		}
	}
	return settled{state: state, private: applied.Private}
}

// create is terraform apply of a resource that does not exist yet.
func (tf *settleTerraform) create(typeName string, config tftypes.Value) settled {
	tf.t.Helper()
	return tf.apply(typeName, settled{state: tftypes.NewValue(tf.objectType(typeName), nil)}, config)
}

// refresh is the read every plan and apply starts with.
func (tf *settleTerraform) refresh(typeName string, prior settled) settled {
	tf.t.Helper()
	read, err := tf.server.ReadResource(tf.ctx, &tfprotov6.ReadResourceRequest{
		TypeName:     typeName,
		CurrentState: tf.encode(typeName, prior.state),
		Private:      prior.private,
	})
	if err != nil {
		tf.t.Fatalf("ReadResource: %s", err)
	}
	failOnErrors(tf.t, "refreshing "+typeName, read.Diagnostics)
	return settled{state: tf.decode(typeName, read.NewState), private: read.Private}
}

func (tf *settleTerraform) layerConfig(values map[string]tftypes.Value) tftypes.Value {
	written := map[string]tftypes.Value{
		"on_call_duty_policy_schedule_id": tftypes.NewValue(tftypes.String, settleScheduleID),
		"name":                            tftypes.NewValue(tftypes.String, "Business hours"),
		"description":                     tftypes.NewValue(tftypes.String, "Weekdays"),
		"order":                           tftypes.NewValue(tftypes.Number, configNumberValue(tf.t, "1")),
		// How a configuration writes them: no milliseconds.
		"starts_at":     tftypes.NewValue(tftypes.String, "2030-01-01T00:00:00Z"),
		"hand_off_time": tftypes.NewValue(tftypes.String, "2030-01-01T09:00:00Z"),
		// jsonencode() of what the configuration writes: keys sorted, and no
		// weeklyRestrictionTimes, which OneUptime fills in.
		"rotation":          tftypes.NewValue(tftypes.String, `{"_type":"Recurring","value":{"intervalCount":{"_type":"PositiveNumber","value":1},"intervalType":"Day"}}`),
		"restriction_times": tftypes.NewValue(tftypes.String, `{"_type":"RestrictionTimes","value":{"restictionType":"None"}}`),
	}
	for name, value := range values {
		written[name] = value
	}
	return objectWith(tf.objectType("oneuptime_on_call_schedule_layer"), written)
}

func configNumberValue(t *testing.T, text string) interface{} {
	t.Helper()
	number, ok := parseAPINumberText(text)
	if !ok {
		t.Fatalf("%q is not a number", text)
	}
	return number
}

func TestImportedScheduleLayerPlansNoChangesForAHandWrittenConfiguration(t *testing.T) {
	tf := newSettleTerraform(t)
	layer := tf.importResource("oneuptime_on_call_schedule_layer", settleLayerID)

	// The import reads what OneUptime keeps.
	values := attributesOf(t, layer.state)
	if got := settledString(t, values["starts_at"]); got != "2030-01-01T00:00:00.000Z" {
		t.Fatalf("the import read starts_at %s", got)
	}
	if got := settledString(t, values["restriction_times"]); !strings.Contains(got, "weeklyRestrictionTimes") {
		t.Fatalf("the import read restriction_times %s", got)
	}
	if got := importedAttributes(t, layer.private); len(got) != 2 || got[0] != "restriction_times" || got[1] != "rotation" {
		t.Fatalf("the import named %v in the private state, want [restriction_times rotation]", got)
	}

	tf.requireNoChanges("oneuptime_on_call_schedule_layer", layer, tf.layerConfig(nil))
}

func TestImportedScheduleLayerStillPlansARealChange(t *testing.T) {
	tf := newSettleTerraform(t)
	layer := tf.importResource("oneuptime_on_call_schedule_layer", settleLayerID)

	for _, tc := range []struct {
		attribute string
		value     tftypes.Value
	}{
		{"starts_at", tftypes.NewValue(tftypes.String, "2030-01-01T00:00:01Z")},
		{"restriction_times", tftypes.NewValue(tftypes.String, `{"_type":"RestrictionTimes","value":{"restictionType":"Daily"}}`)},
		{"rotation", tftypes.NewValue(tftypes.String, `{"_type":"Recurring","value":{"intervalCount":{"_type":"PositiveNumber","value":2},"intervalType":"Day"}}`)},
		{"order", tftypes.NewValue(tftypes.Number, configNumberValue(t, "2"))},
		{"name", tftypes.NewValue(tftypes.String, "Nights")},
	} {
		changed := tf.changes("oneuptime_on_call_schedule_layer", layer, tf.layerConfig(map[string]tftypes.Value{tc.attribute: tc.value}))
		found := false
		for _, name := range changed {
			if name == tc.attribute {
				found = true
			}
		}
		if !found {
			t.Errorf("changing %s after the import plans changes to %v only", tc.attribute, changed)
		}
	}
}

func TestAnUpdateAfterAnImportWritesWhatTheConfigurationSays(t *testing.T) {
	tf := newSettleTerraform(t)
	layer := tf.importResource("oneuptime_on_call_schedule_layer", settleLayerID)

	// The first change after the import: a new name and new restriction times.
	daily := `{"_type":"RestrictionTimes","value":{"restictionType":"Daily"}}`
	config := tf.layerConfig(map[string]tftypes.Value{
		"name":              tftypes.NewValue(tftypes.String, "Daytime"),
		"restriction_times": tftypes.NewValue(tftypes.String, daily),
	})
	layer = tf.apply("oneuptime_on_call_schedule_layer", layer, config)

	updates := tf.api.updatesOf("/on-call-duty-schedule-layer")
	if len(updates) != 1 {
		t.Fatalf("the update sent %d requests, want 1", len(updates))
	}
	// Only what changed is sent: not the timestamps an import read with
	// milliseconds, nor the rotation it kept as OneUptime has it.
	for _, unchanged := range []string{"startsAt", "handOffTime", "rotation", "order"} {
		if _, sent := updates[0][unchanged]; sent {
			t.Errorf("the update sent %s, which did not change", unchanged)
		}
	}
	if _, sent := updates[0]["restrictionTimes"]; !sent {
		t.Fatalf("the update did not send the new restriction times")
	}

	// Its restriction times are what the configuration says now: the next
	// plan of the same configuration changes nothing...
	tf.requireNoChanges("oneuptime_on_call_schedule_layer", layer, config)
	if got := importedAttributes(t, layer.private); len(got) != 1 || got[0] != "rotation" {
		t.Fatalf("after the update wrote restriction_times and not the rotation, the private state names %v, want [rotation]", got)
	}

	// Taking a key out of the restriction times the update wrote is a change
	// again, as it is for any resource Terraform wrote.
	withKey := tf.layerConfig(map[string]tftypes.Value{
		"name":              tftypes.NewValue(tftypes.String, "Daytime"),
		"restriction_times": tftypes.NewValue(tftypes.String, `{"_type":"RestrictionTimes","value":{"restictionType":"Daily","dayRestrictionTimes":{"startTime":null}}}`),
	})
	layer = tf.apply("oneuptime_on_call_schedule_layer", layer, withKey)
	changed := tf.changes("oneuptime_on_call_schedule_layer", layer, config)
	found := false
	for _, name := range changed {
		if name == "restriction_times" {
			found = true
		}
	}
	if !found {
		t.Fatalf("taking dayRestrictionTimes out of the restriction times an update wrote plans changes to %v only", changed)
	}
}

func TestImportedMonitorPlansNoChangesForHandWrittenSteps(t *testing.T) {
	tf := newSettleTerraform(t)
	monitor := tf.importResource("oneuptime_monitor", settleMonitorID)

	objectType := tf.objectType("oneuptime_monitor")
	stepsType := objectType.AttributeTypes["monitor_steps"]

	// The steps as a configuration writes them: no defaults, no trailing
	// slash, no request type.
	written, diags := MonitorStepsFromAPI(tf.ctx, monitorStepWire("https://example.com", onlineCriteria(nil), nil))
	if diags.HasError() {
		t.Fatalf("building the configuration's steps: %v", diags)
	}
	steps, err := written.ToTerraformValue(tf.ctx)
	if err != nil {
		t.Fatalf("encoding the steps: %s", err)
	}
	if !steps.Type().Equal(stepsType) {
		t.Fatalf("the steps are a %s, the schema's a %s", steps.Type(), stepsType)
	}

	config := objectWith(objectType, map[string]tftypes.Value{
		"name":          tftypes.NewValue(tftypes.String, "Storefront"),
		"monitor_type":  tftypes.NewValue(tftypes.String, "Website"),
		"monitor_steps": steps,
	})
	tf.requireNoChanges("oneuptime_monitor", monitor, config)

	// Another destination is still a change.
	moved, diags := MonitorStepsFromAPI(tf.ctx, monitorStepWire("https://example.org", onlineCriteria(nil), nil))
	if diags.HasError() {
		t.Fatalf("building the moved steps: %v", diags)
	}
	movedSteps, err := moved.ToTerraformValue(tf.ctx)
	if err != nil {
		t.Fatalf("encoding the moved steps: %s", err)
	}
	changed := tf.changes("oneuptime_monitor", monitor, objectWith(objectType, map[string]tftypes.Value{
		"name":          tftypes.NewValue(tftypes.String, "Storefront"),
		"monitor_type":  tftypes.NewValue(tftypes.String, "Website"),
		"monitor_steps": movedSteps,
	}))
	found := false
	for _, name := range changed {
		if name == "monitor_steps" {
			found = true
		}
	}
	if !found {
		t.Fatalf("another destination after the import plans changes to %v only", changed)
	}
}

// Every column of the monitor with a default imports as that default, read
// from the provider's own schema: a column added with a default is answered
// with it, and needs no line here (#11562).
func TestTheImportedMonitorHoldsEveryDefaultItsSchemaGives(t *testing.T) {
	tf := newSettleTerraform(t)
	monitor := tf.importResource("oneuptime_monitor", settleMonitorID)
	imported := attributesOf(t, monitor.state)

	defaulted := 0
	for _, column := range tf.api.columns["/monitor"] {
		if !column.hasDefault {
			continue
		}
		defaulted++
		if got := apiJSONOf(t, imported[column.attribute]); !reflect.DeepEqual(got, column.byDefault) {
			t.Errorf("%s imports as %#v; its default is %#v", column.attribute, got, column.byDefault)
		}
	}
	if defaulted == 0 {
		t.Fatalf("no attribute of oneuptime_monitor has a default: the schema was not read")
	}
}

// A column the monitor does not have yet, with a default: the fake answers
// it, under the name the provider reads it by, whatever its letter case or
// a name Terraform keeps for itself makes its attribute's name.
func TestTheFakeAnswersAColumnAddedWithADefault(t *testing.T) {
	ctx := context.Background()
	columns := settleColumnsOfSchema(ctx, t, schema.Schema{Attributes: map[string]schema.Attribute{
		"name":                    schema.StringAttribute{Required: true},
		"description":             schema.StringAttribute{Optional: true},
		"is_ssl_enabled":          schema.BoolAttribute{Optional: true, Computed: true, Default: booldefault.StaticBool(true)},
		"provider_value":          schema.StringAttribute{Optional: true, Computed: true, Default: stringdefault.StaticString("Amazon Web Services")},
		"minimum_probe_agreement": schema.NumberAttribute{Optional: true, Computed: true, Default: numberdefault.StaticBigFloat(big.NewFloat(2))},
		"notify_owners":           schema.ListAttribute{ElementType: types.StringType, Optional: true, Computed: true, Default: listdefault.StaticValue(types.ListValueMust(types.StringType, []attr.Value{}))},
	}})
	api := &settleAPI{columns: map[string]map[string]settleColumn{"/monitor": columns}}

	answer := api.answer("/monitor", settleMonitorID, map[string]interface{}{"name": "Storefront", "isSSLEnabled": false}, map[string]interface{}{
		"name":                  true,
		"description":           true,
		"isSSLEnabled":          true,
		"provider":              true,
		"minimumProbeAgreement": true,
		"notifyOwners":          true,
		"columnWithNoAttribute": true,
	})

	for field, want := range map[string]interface{}{
		// What the row holds is answered as it holds it, default or not.
		"name":         "Storefront",
		"isSSLEnabled": false,
		// What it does not, with the default its attribute's schema gives.
		"provider":              "Amazon Web Services",
		"minimumProbeAgreement": float64(2),
		"notifyOwners":          []interface{}{},
	} {
		if got := answer[field]; !reflect.DeepEqual(got, want) {
			t.Errorf("%s is answered as %#v, want %#v", field, got, want)
		}
	}
	// A column with no default, or no attribute, is not answered at all.
	for _, field := range []string{"description", "columnWithNoAttribute"} {
		if got, answered := answer[field]; answered {
			t.Errorf("%s is answered as %#v; it has no default", field, got)
		}
	}

	// And with the row leaving it out, a column is answered with its default.
	unset := api.answer("/monitor", settleMonitorID, map[string]interface{}{"name": "Storefront"}, map[string]interface{}{"isSSLEnabled": true})
	if got := unset["isSSLEnabled"]; got != true {
		t.Errorf("isSSLEnabled left out of the row is answered as %#v, want its default, true", got)
	}
}

func settledString(t *testing.T, value tftypes.Value) string {
	t.Helper()
	var text string
	if err := value.As(&text); err != nil {
		t.Fatalf("reading %s: %s", value, err)
	}
	return text
}

// importedAttributes is what the private state the framework hands Terraform
// says still holds what an import read.
func importedAttributes(t *testing.T, private []byte) []string {
	t.Helper()
	if len(private) == 0 {
		return nil
	}
	keys := map[string][]byte{}
	if err := json.Unmarshal(private, &keys); err != nil {
		t.Fatalf("reading the private state %s: %s", private, err)
	}
	value, ok := keys[importedFromServerKey]
	if !ok {
		return nil
	}
	var attributes []string
	if err := json.Unmarshal(value, &attributes); err != nil {
		t.Fatalf("reading %s: %s", value, err)
	}
	return attributes
}
