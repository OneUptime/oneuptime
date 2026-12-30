package provider

// A TEXT IN THE CONFIGURATION'S SPELLING.
//
// OneUptime keeps some texts in a spelling of its own: a link gets the "/"
// after its host, an email address small letters, a phone number its country
// code after a "+", a subdomain of "@" is none, and a note loses the line
// break a heredoc ends in. Terraform takes any other text than the planned
// one for a mistake of the provider: the apply that wrote one ended with
// "Provider produced inconsistent result after apply", and the new record was
// tainted, so every apply after it deleted the record and made it again
// (OneUptime/oneuptime#18815).
//
// So the state holds a text as the configuration writes it:
//
//   - KeepSpellingAfterWrite ends a create and an update. It puts back each
//     text that was written, and remembers what OneUptime answered for it.
//   - KeepSpellingAfterRead ends a read. It keeps the text for as long as
//     OneUptime answers what it answered then. Any other answer, such as a
//     change made in the dashboard, goes into the state, and the plan shows
//     it.
//   - KeepSpelling is the plan modifier of such an attribute: a configuration
//     that writes the value the state holds another way plans no change.
//
// None of this asks for a rule of OneUptime's, so a column added tomorrow has
// it from its first day: the generator gives every text a configuration
// writes the modifier (Core/KeptSpellings.ts). Only right after an import, or
// when a configuration writes a text it never wrote before, is there nothing
// to remember. There spellingRules says what OneUptime keeps for a text, for
// the kinds of text the provider knows. Without a rule such a plan shows one
// update in place, and no plan after it does.

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/url"
	"slices"
	"strings"
	"sync"

	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/tfsdk"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

// ---------------------------------------------------------------------------
// What OneUptime keeps for a text, by its kind.

// spellingRules says, for each kind of text the generator names, what
// OneUptime may keep for one, as far as the provider knows: nothing for a
// text it cannot tell of. testdata/kept_spellings.json holds what OneUptime
// keeps for a list of texts: the server's own tests hold the server to it,
// and spelling_test.go these rules.
var spellingRules = map[string]func(text string) []string{
	// Any text: only a line break at its end does not count.
	"Text": textAsKept,
	// A secret counts to its last character.
	"Secret": func(string) []string { return nil },
	// An ID, in small letters. Any other answer is the ID of another record.
	"ID":              func(text string) []string { return []string{strings.ToLower(text)} },
	"Email":           emailAsKept,
	"Phone":           phoneAsKept,
	"URL":             linkAsKept,
	"Subdomain":       subdomainAsKept,
	"KeystoneAddress": keystoneAddressAsKept,
	"VCenterAddress":  vCenterAddressAsKept,
}

// textAsKept is a text without the line breaks at its end, which a heredoc
// always has and OneUptime drops from some texts.
func textAsKept(text string) []string {
	if withoutBreaks := strings.TrimRight(text, "\r\n"); withoutBreaks != "" {
		return []string{withoutBreaks}
	}
	return nil
}

func emailAsKept(text string) []string {
	return []string{strings.ToLower(strings.TrimFunc(text, isJSWhitespace))}
}

// phoneAsKept is a number as every phone column keeps it (phone.go), and as a
// status page's subscriber does: its digits, after a "+" when it was written
// with its country code, which follows a "+" or the "00" that most countries
// dial out with.
func phoneAsKept(text string) []string {
	stored, ok := phoneAsStored(text)
	if !ok {
		return nil
	}
	digits := strings.Map(func(r rune) rune {
		if r >= '0' && r <= '9' {
			return r
		}
		return -1
	}, stored)
	if line, isAbroad := strings.CutPrefix(digits, "00"); isAbroad || strings.HasPrefix(stored, "+") {
		return []string{stored, "+" + line}
	}
	return []string{stored, digits}
}

// linkAsKept is a link with its scheme in small letters, https:// when it
// names none, and a "/" after its host; a run of "/" in its path is one.
func linkAsKept(text string) []string {
	scheme, rest, hasScheme := strings.Cut(text, "://")
	if !hasScheme {
		if strings.Contains(text, ":") {
			// mailto: and tel:, or a host with its port.
			return nil
		}
		scheme, rest = "https", text
	}
	address, query := rest, ""
	if at := strings.IndexAny(rest, "?#"); at >= 0 {
		address, query = rest[:at], rest[at:]
	}
	host, route, _ := strings.Cut(address, "/")
	for strings.Contains(route, "//") {
		route = strings.ReplaceAll(route, "//", "/")
	}
	return []string{strings.ToLower(scheme) + "://" + host + "/" + strings.TrimPrefix(route, "/") + query}
}

// subdomainAsKept is a subdomain in small letters. "@" is the domain itself,
// which has none.
func subdomainAsKept(text string) []string {
	subdomain := strings.ToLower(strings.TrimSpace(text))
	if subdomain == "@" {
		subdomain = ""
	}
	return []string{subdomain}
}

// managementAddress takes the address of a server that a probe signs in to
// apart: https:// with its host in small letters and its port, unless that is
// https's own, and its path without a "/" at the end. False for a text
// OneUptime refuses.
func managementAddress(text string) (server, route string, ok bool) {
	text = strings.TrimFunc(text, isJSWhitespace)
	if !strings.Contains(text, "://") {
		text = "https://" + text
	}
	address, err := url.Parse(text)
	if err != nil || !strings.EqualFold(address.Scheme, "https") || strings.ContainsAny(text, "@?#") {
		return "", "", false
	}
	host := strings.TrimSuffix(strings.ToLower(address.Hostname()), ".")
	if strings.Contains(host, ":") {
		host = "[" + host + "]"
	}
	server = "https://" + host
	if port := address.Port(); port != "" && port != "443" {
		server += ":" + port
	}
	return server, strings.TrimRight(address.Path, "/"), host != ""
}

// keystoneAddressAsKept is Keystone's address without the version of its API.
func keystoneAddressAsKept(text string) []string {
	server, route, ok := managementAddress(text)
	if !ok {
		return nil
	}
	for _, version := range []string{"/v3", "/v3.0", "/v2.0"} {
		if strings.HasSuffix(strings.ToLower(route), version) {
			route = strings.TrimRight(route[:len(route)-len(version)], "/")
			break
		}
	}
	return []string{server + route}
}

// vCenterAddressAsKept is vCenter's address without the path of its client or
// its API.
func vCenterAddressAsKept(text string) []string {
	server, route, ok := managementAddress(text)
	if !ok || !slices.Contains([]string{"", "/sdk", "/ui"}, strings.ToLower(route)) {
		return nil
	}
	return []string{server}
}

// ---------------------------------------------------------------------------
// What OneUptime answered for a text that was written.

// The private state key of the texts OneUptime keeps in another spelling: a
// JSON object of keptSpellings, by attribute.
const keptSpellingsKey = "kept_spellings"

// keptSpelling is a text that was written and what OneUptime answered for it,
// each as a fingerprint: the state holds the text itself, which may be long,
// or a secret.
type keptSpelling struct {
	Written string `json:"written"`
	Kept    string `json:"kept"`
}

func newKeptSpelling(written, kept string) keptSpelling {
	return keptSpelling{Written: fingerprintOf(written), Kept: fingerprintOf(kept)}
}

func fingerprintOf(text string) string {
	sum := sha256.Sum256([]byte(text))
	return hex.EncodeToString(sum[:16])
}

// spellingsUnderCrossplane holds, by the record's ID, what the private state
// holds under Terraform: Crossplane has none, and runs this provider for as
// long as its pod does. After a restart a text without a rule is written once
// more. The maps in it are never written to.
var spellingsUnderCrossplane sync.Map

// keptSpellingsOf is what is remembered of a record's texts, a map of its own.
func keptSpellingsOf(ctx context.Context, private PrivateState, id string) map[string]keptSpelling {
	remembered := map[string]keptSpelling{}
	if underCrossplane.Load() {
		held, _ := spellingsUnderCrossplane.Load(id)
		spellings, _ := held.(map[string]keptSpelling)
		for name, spelling := range spellings {
			remembered[name] = spelling
		}
		return remembered
	}
	if noPrivateState(private) {
		return remembered
	}
	value, diags := private.GetKey(ctx, keptSpellingsKey)
	if diags.HasError() || len(value) == 0 || json.Unmarshal(value, &remembered) != nil {
		return map[string]keptSpelling{}
	}
	return remembered
}

// rememberSpellings remembers them in place of what was remembered before.
func rememberSpellings(ctx context.Context, private PrivateState, id string, spellings map[string]keptSpelling) diag.Diagnostics {
	if underCrossplane.Load() {
		if len(spellings) == 0 {
			spellingsUnderCrossplane.Delete(id)
		} else {
			spellingsUnderCrossplane.Store(id, spellings)
		}
		return nil
	}
	if noPrivateState(private) {
		return nil
	}
	if len(spellings) == 0 {
		return private.SetKey(ctx, keptSpellingsKey, nil)
	}
	value, err := json.Marshal(spellings)
	if err != nil {
		return nil
	}
	return private.SetKey(ctx, keptSpellingsKey, value)
}

// ForgetSpellings ends a delete: nothing is remembered of a record that is
// gone.
func ForgetSpellings(id string) {
	spellingsUnderCrossplane.Delete(id)
}

// ---------------------------------------------------------------------------
// The plan: the same value, however it is written.

type keepSpelling struct {
	kind string
}

// KeepSpelling keeps the text in state when OneUptime keeps the
// configuration's as the same value. kind names one of spellingRules. Like
// the modifiers of importsettle.go, it comes before RequiresReplace, so the
// same value written another way replaces nothing either.
func KeepSpelling(kind string) planmodifier.String {
	return keepSpelling{kind: kind}
}

func (m keepSpelling) Description(ctx context.Context) string {
	return m.MarkdownDescription(ctx)
}

func (m keepSpelling) MarkdownDescription(_ context.Context) string {
	return "A text OneUptime keeps as the value in state is no change, however it is written."
}

func (m keepSpelling) PlanModifyString(ctx context.Context, req planmodifier.StringRequest, resp *planmodifier.StringResponse) {
	if req.StateValue.IsNull() || req.StateValue.IsUnknown() ||
		req.ConfigValue.IsNull() || req.ConfigValue.IsUnknown() ||
		req.PlanValue.IsNull() || req.PlanValue.IsUnknown() {
		return
	}
	planned, held := req.PlanValue.ValueString(), req.StateValue.ValueString()
	if planned == held {
		return
	}

	var id types.String
	if underCrossplane.Load() && req.State.GetAttribute(ctx, path.Root("id"), &id).HasError() {
		return
	}
	remembered := keptSpellingsOf(ctx, req.Private, id.ValueString())[req.Path.String()]
	if m.isHeld(planned, held, remembered) {
		resp.PlanValue = req.StateValue
	}
}

// isHeld says whether OneUptime keeps the planned text as the value it holds
// already, which the state shows as held.
func (m keepSpelling) isHeld(planned, held string, remembered keptSpelling) bool {
	if m.kind == "ID" {
		return strings.EqualFold(planned, held)
	}
	keeps := m.kept(planned)
	switch fingerprintOf(held) {
	case remembered.Written:
		// The state shows a text that was written, and OneUptime holds what
		// it answered for it.
		return slices.ContainsFunc(append(keeps, planned), func(text string) bool {
			return fingerprintOf(text) == remembered.Kept
		})
	case remembered.Kept:
		if fingerprintOf(planned) == remembered.Written {
			return true
		}
	}
	return slices.Contains(keeps, held)
}

// kept is what the provider knows OneUptime to keep for a text.
func (m keepSpelling) kept(text string) []string {
	rule, ok := spellingRules[m.kind]
	if !ok {
		return nil
	}
	return rule(text)
}

// ---------------------------------------------------------------------------
// The state: the text that was written.

// spelledTexts is the attributes of a resource with the modifier above.
func spelledTexts(state *tfsdk.State) map[string]keepSpelling {
	texts := map[string]keepSpelling{}
	for name, attribute := range state.Schema.GetAttributes() {
		text, ok := attribute.(interface {
			StringPlanModifiers() []planmodifier.String
		})
		if !ok {
			continue
		}
		for _, modifier := range text.StringPlanModifiers() {
			if spelling, ok := modifier.(keepSpelling); ok {
				texts[name] = spelling
			}
		}
	}
	return texts
}

// attributeValues is a copy of an object's values, by attribute.
func attributeValues(object tftypes.Value) map[string]tftypes.Value {
	held := map[string]tftypes.Value{}
	if object.IsNull() || !object.IsKnown() || object.As(&held) != nil {
		return map[string]tftypes.Value{}
	}
	values := make(map[string]tftypes.Value, len(held))
	for name, value := range held {
		values[name] = value
	}
	return values
}

// textOf is the text of a value, empty for none, and false for a value that
// is not known.
func textOf(values map[string]tftypes.Value, name string) (string, bool) {
	value, ok := values[name]
	if !ok || !value.IsKnown() {
		return "", false
	}
	var text *string
	if value.As(&text) != nil {
		return "", false
	}
	if text == nil {
		return "", true
	}
	return *text, true
}

// KeepSpellingAfterWrite ends a create, which has no prior state, and an
// update: state holds OneUptime's answer, and each text it answers in another
// spelling is put back as it was planned, which is as the configuration
// writes it. What OneUptime answered for it is remembered in written. An
// answer of nothing for a text says that OneUptime did not take it, another
// ID that it is of another record, and another answer for a text the update
// did not send that somebody else changed it in the meantime: these stay in
// the state, and Terraform reports them as it does for every attribute.
func KeepSpellingAfterWrite(ctx context.Context, plan tfsdk.Plan, prior, state *tfsdk.State, read, written PrivateState) diag.Diagnostics {
	var diags diag.Diagnostics
	planned, answered := attributeValues(plan.Raw), attributeValues(state.Raw)
	before := map[string]tftypes.Value{}
	if prior != nil {
		before = attributeValues(prior.Raw)
	}
	id, _ := textOf(answered, "id")
	remembered := keptSpellingsOf(ctx, read, id)
	attributes := state.Schema.GetAttributes()

	for name, spelling := range spelledTexts(state) {
		was := remembered[name]
		isSent := prior == nil || !planned[name].Equal(before[name])
		if isSent {
			delete(remembered, name)
		}
		text, isKnown := textOf(planned, name)
		answer, isAnswered := textOf(answered, name)
		if !isKnown || !isAnswered || planned[name].IsNull() || answered[name].Equal(planned[name]) {
			continue
		}

		now := newKeptSpelling(text, answer)
		hasRule := text == answer || slices.Contains(spelling.kept(text), answer)
		if !hasRule && (spelling.kind == "ID" || isSent && answer == "" || !isSent && now != was) {
			continue
		}
		answered[name] = planned[name]
		remembered[name] = now
		if isSent && !hasRule {
			diags.Append(anotherSpellingWarning(name, attributes[name].IsSensitive(), text, answer))
		}
	}

	state.Raw = tftypes.NewValue(state.Raw.Type(), answered)
	diags.Append(rememberSpellings(ctx, written, id, remembered)...)
	return diags
}

// anotherSpellingWarning tells once, in the apply that writes a text, that
// OneUptime keeps it in a spelling the provider does not know: whoever wrote
// it sees whether it is still the same value.
func anotherSpellingWarning(attribute string, isSecret bool, written, kept string) diag.Diagnostic {
	detail := fmt.Sprintf("The configuration says %q, and OneUptime answers %q.", shortened(written), shortened(kept))
	if isSecret {
		detail = "OneUptime answers another text than the configuration's."
	}
	return diag.NewAttributeWarningDiagnostic(
		path.Root(attribute),
		fmt.Sprintf("OneUptime keeps %s in another spelling", attribute),
		detail+" If that is the same value to you, there is nothing to do: the state keeps the configuration's text, and a plan shows a change once OneUptime answers another one.",
	)
}

// shortened is a text short enough for a message.
func shortened(text string) string {
	const most = 200
	characters := []rune(text)
	if len(characters) <= most {
		return text
	}
	return string(characters[:most]) + "..."
}

// KeepSpellingAfterRead ends a read: state holds OneUptime's answer, and each
// text OneUptime still keeps as it kept the one in the prior state stays as
// it is there.
func KeepSpellingAfterRead(ctx context.Context, prior tfsdk.State, state *tfsdk.State, read, written PrivateState) diag.Diagnostics {
	before, answered := attributeValues(prior.Raw), attributeValues(state.Raw)
	id, _ := textOf(answered, "id")
	remembered := keptSpellingsOf(ctx, read, id)

	isKept := false
	for name, spelling := range spelledTexts(state) {
		text, isKnown := textOf(before, name)
		answer, isAnswered := textOf(answered, name)
		if !isKnown || !isAnswered || before[name].IsNull() || answered[name].Equal(before[name]) {
			continue
		}
		now := newKeptSpelling(text, answer)
		if remembered[name] != now && text != answer && !slices.Contains(spelling.kept(text), answer) {
			continue
		}
		answered[name] = before[name]
		remembered[name] = now
		isKept = true
	}
	if !isKept {
		return nil
	}

	state.Raw = tftypes.NewValue(state.Raw.Type(), answered)
	return rememberSpellings(ctx, written, id, remembered)
}
