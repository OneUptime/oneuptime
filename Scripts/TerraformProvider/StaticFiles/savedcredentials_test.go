package provider

/*
 * A saved credential is sent only to the address it was entered for (#18850),
 * through the provider's real protocol server - the way terraform plan and
 * terraform apply drive it - against a fake OneUptime API that keeps one data
 * source or one audit log export, and answers no credential, as OneUptime does:
 *
 *   - another address, the credential as it was: one update sends both;
 *   - any other change: the update sends that alone;
 *   - another address and no credential in the configuration: the update sends
 *     the address alone, and says what OneUptime answers.
 */

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"sync"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

const (
	savedCredentialsID = "5a7ed000-0000-4000-8000-000000000001"
	// What OneUptime says to another address without the credential.
	savedCredentialsTokenNeeded = "Enter the API token again: a saved API token is only sent to the address it was entered for."
)

// savedCredentialsAPI is the fake OneUptime API: one record of one resource.
type savedCredentialsAPI struct {
	t      *testing.T
	server *httptest.Server

	mu     sync.Mutex
	record map[string]interface{}
	// The columns nobody reads back.
	writeOnly []string
	// The data of every update the provider sent, and what the next is refused with.
	updates []map[string]interface{}
	refusal string
}

func (a *savedCredentialsAPI) handle(w http.ResponseWriter, r *http.Request) {
	a.mu.Lock()
	defer a.mu.Unlock()

	var body map[string]interface{}
	raw, err := io.ReadAll(r.Body)
	if err == nil && len(raw) > 0 {
		err = json.Unmarshal(raw, &body)
	}
	if err != nil {
		a.t.Errorf("reading %s %s: %s", r.Method, r.URL.Path, err)
	}
	data, _ := body["data"].(map[string]interface{})

	status, answer := http.StatusOK, map[string]interface{}{}
	switch {
	case r.Method == http.MethodPut && a.refusal != "":
		a.updates = append(a.updates, data)
		status, answer["message"] = http.StatusBadRequest, a.refusal
	case r.Method == http.MethodPut:
		a.updates = append(a.updates, data)
		for name, value := range data {
			a.record[name] = value
		}
	default:
		if !strings.HasSuffix(r.URL.Path, "/get-item") {
			a.record = data
			a.record["_id"] = savedCredentialsID
		}
		for name, value := range a.record {
			answer[name] = value
		}
		for _, name := range a.writeOnly {
			delete(answer, name)
		}
	}

	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	if err := json.NewEncoder(w).Encode(answer); err != nil {
		a.t.Errorf("writing the response: %s", err)
	}
}

// lastUpdate is what the last update sent, and how many there were.
func (a *savedCredentialsAPI) lastUpdate() (map[string]interface{}, int) {
	a.mu.Lock()
	defer a.mu.Unlock()
	if len(a.updates) == 0 {
		return nil, 0
	}
	return a.updates[len(a.updates)-1], len(a.updates)
}

// savedCredentialsTerraform drives one resource of the provider the way
// Terraform does.
type savedCredentialsTerraform struct {
	t          *testing.T
	api        *savedCredentialsAPI
	server     tfprotov6.ProviderServer
	typeName   string
	schema     *tfprotov6.Schema
	objectType tftypes.Object
}

func newSavedCredentialsTerraform(t *testing.T, typeName string, writeOnly ...string) *savedCredentialsTerraform {
	t.Helper()
	ctx := context.Background()
	api := &savedCredentialsAPI{t: t, writeOnly: writeOnly}
	api.server = httptest.NewServer(http.HandlerFunc(api.handle))
	t.Cleanup(api.server.Close)

	server := providerserver.NewProtocol6(New("test")())()
	schemas, err := server.GetProviderSchema(ctx, &tfprotov6.GetProviderSchemaRequest{})
	if err != nil {
		t.Fatalf("GetProviderSchema: %s", err)
	}
	resourceSchema := schemas.ResourceSchemas[typeName]
	if resourceSchema == nil {
		t.Fatalf("the provider has no %s resource", typeName)
	}

	providerType := schemas.Provider.ValueType().(tftypes.Object)
	providerConfig, err := tfprotov6.NewDynamicValue(providerType, objectWith(providerType, map[string]tftypes.Value{
		"oneuptime_url": tftypes.NewValue(tftypes.String, api.server.URL),
		"api_key":       tftypes.NewValue(tftypes.String, "saved-credentials-test-key"),
	}))
	if err != nil {
		t.Fatalf("encoding the provider configuration: %s", err)
	}
	configured, err := server.ConfigureProvider(ctx, &tfprotov6.ConfigureProviderRequest{
		TerraformVersion: "1.9.8",
		Config:           &providerConfig,
	})
	if err != nil {
		t.Fatalf("ConfigureProvider: %s", err)
	}
	failOnErrors(t, "configuring the provider", configured.Diagnostics)

	return &savedCredentialsTerraform{
		t:          t,
		api:        api,
		server:     server,
		typeName:   typeName,
		schema:     resourceSchema,
		objectType: resourceSchema.ValueType().(tftypes.Object),
	}
}

func (tf *savedCredentialsTerraform) encode(value tftypes.Value) *tfprotov6.DynamicValue {
	tf.t.Helper()
	encoded, err := tfprotov6.NewDynamicValue(tf.objectType, value)
	if err != nil {
		tf.t.Fatalf("encoding %s: %s", value, err)
	}
	return &encoded
}

// change plans and applies a configuration of texts, and answers the new state
// with what the apply said.
func (tf *savedCredentialsTerraform) change(prior tftypes.Value, configured map[string]string) (tftypes.Value, []*tfprotov6.Diagnostic) {
	tf.t.Helper()
	values := map[string]tftypes.Value{}
	for name, value := range configured {
		values[name] = tftypes.NewValue(tftypes.String, value)
	}
	config := objectWith(tf.objectType, values)

	// What Terraform proposes: the state's value of a computed attribute the
	// configuration leaves out.
	proposed := config
	if !prior.IsNull() {
		attributes, priorAttributes := attributesOf(tf.t, config), attributesOf(tf.t, prior)
		merged := map[string]tftypes.Value{}
		for _, attribute := range tf.schema.Block.Attributes {
			merged[attribute.Name] = attributes[attribute.Name]
			if attribute.Computed && attributes[attribute.Name].IsNull() {
				merged[attribute.Name] = priorAttributes[attribute.Name]
			}
		}
		proposed = tftypes.NewValue(tf.objectType, merged)
	}

	planned, err := tf.server.PlanResourceChange(context.Background(), &tfprotov6.PlanResourceChangeRequest{
		TypeName:         tf.typeName,
		PriorState:       tf.encode(prior),
		ProposedNewState: tf.encode(proposed),
		Config:           tf.encode(config),
	})
	if err != nil {
		tf.t.Fatalf("PlanResourceChange: %s", err)
	}
	failOnErrors(tf.t, "planning", planned.Diagnostics)

	applied, err := tf.server.ApplyResourceChange(context.Background(), &tfprotov6.ApplyResourceChangeRequest{
		TypeName:       tf.typeName,
		PriorState:     tf.encode(prior),
		PlannedState:   planned.PlannedState,
		Config:         tf.encode(config),
		PlannedPrivate: planned.PlannedPrivate,
	})
	if err != nil {
		tf.t.Fatalf("ApplyResourceChange: %s", err)
	}
	state, err := applied.NewState.Unmarshal(tf.objectType)
	if err != nil {
		tf.t.Fatalf("decoding the state: %s", err)
	}
	return state, applied.Diagnostics
}

// apply is a change that is to succeed.
func (tf *savedCredentialsTerraform) apply(prior tftypes.Value, configured map[string]string) tftypes.Value {
	tf.t.Helper()
	state, diagnostics := tf.change(prior, configured)
	failOnErrors(tf.t, "applying", diagnostics)
	return state
}

func (tf *savedCredentialsTerraform) create(configured map[string]string) tftypes.Value {
	tf.t.Helper()
	return tf.apply(tftypes.NewValue(tf.objectType, nil), configured)
}

// requireUpdate: the provider has sent this many updates, and the last was so.
func (tf *savedCredentialsTerraform) requireUpdate(count int, want map[string]interface{}) {
	tf.t.Helper()
	got, updates := tf.api.lastUpdate()
	if updates != count {
		tf.t.Fatalf("%d updates were sent, not %d", updates, count)
	}
	if !reflect.DeepEqual(got, want) {
		tf.t.Errorf("the update sent %v, not %v", got, want)
	}
}

// with is a copy of a configuration with some of its attributes set.
func with(configured map[string]string, changed map[string]string) map[string]string {
	merged := map[string]string{}
	for _, values := range []map[string]string{configured, changed} {
		for name, value := range values {
			merged[name] = value
		}
	}
	return merged
}

func TestDataSourceAtAnotherAddressTakesItsCredentialsAlong(t *testing.T) {
	tf := newSavedCredentialsTerraform(t, "oneuptime_data_source", "password", "apiToken", "customHeaders")
	configured := map[string]string{
		"name":             "Metrics",
		"data_source_type": "Prometheus",
		"url":              "https://prometheus.example.com",
		"api_token":        "a-made-up-token",
		"custom_headers":   `{"X-Scope-OrgID":"acme"}`,
	}
	state := tf.create(configured)

	configured = with(configured, map[string]string{"url": "https://prometheus-2.example.com"})
	state = tf.apply(state, configured)
	// No password is configured, so none is sent.
	tf.requireUpdate(1, map[string]interface{}{
		"url":           "https://prometheus-2.example.com",
		"apiToken":      "a-made-up-token",
		"customHeaders": map[string]interface{}{"X-Scope-OrgID": "acme"},
	})

	tf.apply(state, with(configured, map[string]string{"name": "Metrics of the cluster"}))
	tf.requireUpdate(2, map[string]interface{}{"name": "Metrics of the cluster"})
}

func TestAuditLogExportToAnotherAddressTakesItsCredentialsAlong(t *testing.T) {
	tf := newSavedCredentialsTerraform(t, "oneuptime_audit_log_export", "secrets")
	configured := map[string]string{
		"name":             "To the archive",
		"destination_type": "webhook",
		"config":           `{"headerName":"Authorization","url":"https://logs.example.com/audit"}`,
		"secrets":          `{"headerValue":"a made-up value"}`,
	}
	state := tf.create(configured)

	// A setting that is no part of the address.
	configured["config"] = `{"headerName":"X-Token","url":"https://logs.example.com/audit"}`
	state = tf.apply(state, configured)
	update, _ := tf.api.lastUpdate()
	if _, sent := update["secrets"]; sent || update["config"] == nil {
		t.Errorf("another header sent %v", update)
	}

	configured["config"] = `{"headerName":"X-Token","url":"https://logs-2.example.com/audit"}`
	tf.apply(state, configured)
	tf.requireUpdate(2, map[string]interface{}{
		"config":  map[string]interface{}{"headerName": "X-Token", "url": "https://logs-2.example.com/audit"},
		"secrets": `{"headerValue":"a made-up value"}`,
	})
}

func TestAnotherAddressWithoutTheCredentialSaysWhatOneUptimeAnswers(t *testing.T) {
	tf := newSavedCredentialsTerraform(t, "oneuptime_data_source", "apiToken")
	configured := map[string]string{
		"name":             "Metrics",
		"data_source_type": "Prometheus",
		"url":              "https://prometheus.example.com",
	}
	// Its token was entered in the dashboard.
	state := tf.create(configured)
	tf.api.refusal = savedCredentialsTokenNeeded

	_, diagnostics := tf.change(state, with(configured, map[string]string{"url": "https://prometheus-2.example.com"}))
	tf.requireUpdate(1, map[string]interface{}{"url": "https://prometheus-2.example.com"})

	for _, diagnostic := range diagnostics {
		if strings.Contains(diagnostic.Detail, savedCredentialsTokenNeeded) {
			return
		}
	}
	t.Errorf("the apply said %v, not what OneUptime answered", diagnostics)
}

func TestSettingsChanged(t *testing.T) {
	document := `{"host":"logs.example.com","port":514,"format":"rfc5424"}`

	for name, check := range map[string]struct {
		planned types.String
		saved   types.String
		want    bool
	}{
		"the same settings":              {types.StringValue(document), types.StringValue(document), false},
		"another setting":                {types.StringValue(`{"host":"logs.example.com","port":514}`), types.StringValue(document), false},
		"another host":                   {types.StringValue(`{"host":"logs-2.example.com","port":514}`), types.StringValue(document), true},
		"no port":                        {types.StringValue(`{"host":"logs.example.com"}`), types.StringValue(document), true},
		"settings where there were none": {types.StringValue(document), types.StringNull(), true},
		"none of the address":            {types.StringValue(`{"format":"rfc5424"}`), types.StringNull(), false},
		"known only at apply":            {types.StringUnknown(), types.StringValue(document), false},
		"no document":                    {types.StringValue("logs.example.com"), types.StringValue(document), true},
	} {
		if got := SettingsChanged(check.planned, check.saved, "host", "port"); got != check.want {
			t.Errorf("%s: SettingsChanged = %v, not %v", name, got, check.want)
		}
	}
}
