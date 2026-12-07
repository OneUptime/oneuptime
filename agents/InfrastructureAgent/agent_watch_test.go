package main

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"testing"

	"oneuptime-infrastructure-agent/model"
)

// OneUptime's answer to the key check names what the monitor's process filters
// look for, and the agent looks for those among every process, not only the
// 100 it details, saying in each report what it looked for (#12655).

// watchingNothing clears what the agent watches until the test ends.
func watchingNothing(t *testing.T) {
	t.Helper()
	previous := watched.Load()
	watched.Store(nil)
	t.Cleanup(func() {
		watched.Store(previous)
	})
}

func watchedString(w *model.WatchedProcesses) string {
	if w == nil {
		return "nothing"
	}
	return fmt.Sprintf("names %q, commands %q, pids %q", w.Names, w.Commands, w.PIDs)
}

const answerNamingProcesses = `{"watchedProcesses":{"names":[" Nginx "],"commands":["node index.js"],"pids":["1"]}}`

func TestTheKeyCheckSaysWhatTheMonitorsProcessFiltersName(t *testing.T) {
	cases := []struct {
		name   string
		answer string
		want   string
	}{
		{
			name:   "OneUptime names the processes",
			answer: answerNamingProcesses,
			want:   `names ["nginx"], commands ["node index.js"], pids ["1"]`,
		},
		{
			name:   "a monitor without process filters",
			answer: `{"watchedProcesses":{"names":[],"commands":[],"pids":[]}}`,
			want:   `names [], commands [], pids []`,
		},
		{
			// It answers {} - with the status alone, as far as the agent
			// is concerned - and its reports say nothing was looked for.
			name:   "a OneUptime from before the watched processes",
			answer: `{}`,
			want:   "nothing",
		},
		{
			name:   "an answer that does not read",
			answer: `not json`,
			want:   "nothing",
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			captureAgentLogs(t)
			watchingNothing(t)
			srv, _ := newRecordingAgentServer(t, http.StatusOK, tc.answer)

			if !checkIfSecretKeyIsValid(context.Background(), testSecretKey, srv.URL, "") {
				t.Fatalf("the key was not accepted")
			}
			if got := watchedString(watched.Load()); got != tc.want {
				t.Errorf("watching %s, want %s", got, tc.want)
			}
		})
	}
}

func TestTheAgentAsksAgainWhatToWatch(t *testing.T) {
	captureAgentLogs(t)
	watchingNothing(t)
	watched.Store(&model.WatchedProcesses{Names: []string{"nginx"}, Commands: []string{}, PIDs: []string{}})

	// An answer that does not accept the key, or none, keeps what was said.
	refused, _ := newRecordingAgentServer(t, http.StatusBadRequest, `{"watchedProcesses":{"names":["other"]}}`)
	refreshWatchedProcesses(context.Background(), testSecretKey, refused.URL, "")
	busy, _ := newRecordingAgentServer(t, http.StatusServiceUnavailable, "")
	refreshWatchedProcesses(context.Background(), testSecretKey, busy.URL, "")
	if got := watchedString(watched.Load()); got != `names ["nginx"], commands [], pids []` {
		t.Fatalf("watching %s after answers that do not accept the key, want nginx still", got)
	}

	// An answer that accepts it replaces it.
	accepting, recorder := newRecordingAgentServer(t, http.StatusOK, answerNamingProcesses)
	refreshWatchedProcesses(context.Background(), testSecretKey, accepting.URL, "")
	if got := watchedString(watched.Load()); got != `names ["nginx"], commands ["node index.js"], pids ["1"]` {
		t.Errorf("watching %s, want what the answer names", got)
	}
	if request := recorder.only(t); request.method != http.MethodGet || request.path != testVerifyPath+testSecretKey {
		t.Errorf("asked with %s %s, want the key check", request.method, request.path)
	}
}

func TestTheReportSaysWhatTheAgentLookedFor(t *testing.T) {
	report := func(t *testing.T) map[string]json.RawMessage {
		t.Helper()
		srv, recorder := newRecordingAgentServer(t, http.StatusOK, "")
		collectMetricsJob(context.Background(), testSecretKey, srv.URL, "")
		var payload struct {
			ServerMonitorResponse map[string]json.RawMessage `json:"serverMonitorResponse"`
		}
		if err := json.Unmarshal(recorder.only(t).body, &payload); err != nil {
			t.Fatalf("the report is not JSON: %v", err)
		}
		if _, ok := payload.ServerMonitorResponse["processes"]; !ok {
			t.Skip("the processes could not be listed here, so the report says nothing of them")
		}
		return payload.ServerMonitorResponse
	}

	t.Run("told what to look for", func(t *testing.T) {
		captureAgentLogs(t)
		watchingNothing(t)
		watched.Store(&model.WatchedProcesses{Names: []string{"nginx"}, Commands: []string{}, PIDs: []string{"1"}})

		got := strings.ReplaceAll(string(report(t)["watchedProcesses"]), " ", "")
		if got != `{"names":["nginx"],"commands":[],"pids":["1"]}` {
			t.Errorf("watchedProcesses %s, want what the agent was told", got)
		}
	})

	t.Run("never told", func(t *testing.T) {
		captureAgentLogs(t)
		watchingNothing(t)

		if got, ok := report(t)["watchedProcesses"]; ok {
			t.Errorf("watchedProcesses %s, want none: the report is judged as reports always were", got)
		}
	})
}
