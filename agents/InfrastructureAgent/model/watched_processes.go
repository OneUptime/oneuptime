package model

// WatchedProcesses is what the monitor's process filters name - each value
// trimmed and in lower case - which OneUptime tells the agent when it checks
// the agent's secret key (#12655). The agent looks for them among every
// process it lists, not only the 100 it details, adds a process it finds to
// the report, and sends this back in the report: OneUptime then knows a value
// it looked for and did not find is not running, rather than outside the 100.
type WatchedProcesses struct {
	Names    []string `json:"names"`
	Commands []string `json:"commands"`
	PIDs     []string `json:"pids"`
}
