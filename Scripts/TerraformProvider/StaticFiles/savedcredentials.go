package provider

/*
 * A saved credential is sent only to the address it was entered for (OneUptime
 * issue #18850): OneUptime refuses an update that moves a setting to another
 * address and does not bring the credentials that are sent there.
 *
 * The provider's Update sends only what changed between state and plan, and a
 * new address seldom comes with a new password. The generated Update of such a
 * resource therefore sends the configured credentials too when a part of its
 * address changed. Which attributes those are, Common/Utils/SavedCredentials
 * says; these are the two questions the generated code asks.
 */

import (
	"context"
	"encoding/json"
	"reflect"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/types/basetypes"
)

// ValueChanged tells whether the plan gives an attribute another value than
// the one in state. One that is known only at apply is not sent, so it changes
// nothing here either.
func ValueChanged(planned attr.Value, saved attr.Value) bool {
	return !planned.IsUnknown() && !saved.IsUnknown() && !planned.Equal(saved)
}

// SettingsChanged tells whether a document of settings changed under any of
// these names, for a resource that keeps its settings in one JSON attribute.
// Of a text that is no JSON object nothing can be told but whether it changed.
func SettingsChanged(planned basetypes.StringValuable, saved basetypes.StringValuable, names ...string) bool {
	if !ValueChanged(planned, saved) {
		return false
	}

	plannedSettings, isPlannedRead := settingsOf(planned)
	savedSettings, isSavedRead := settingsOf(saved)
	if !isPlannedRead || !isSavedRead {
		return true
	}

	for _, name := range names {
		if !reflect.DeepEqual(plannedSettings[name], savedSettings[name]) {
			return true
		}
	}
	return false
}

// settingsOf reads a document of settings: an unset one has none.
func settingsOf(document basetypes.StringValuable) (map[string]interface{}, bool) {
	text, diagnostics := document.ToStringValue(context.Background())
	if diagnostics.HasError() {
		return nil, false
	}
	if text.ValueString() == "" {
		return nil, true
	}

	var settings map[string]interface{}
	if err := json.Unmarshal([]byte(text.ValueString()), &settings); err != nil {
		return nil, false
	}
	return settings, true
}
