package model

type ServerMonitorReport struct {
	SecretKey                  string                      `json:"secretKey"`
	BasicInfrastructureMetrics *BasicInfrastructureMetrics `json:"basicInfrastructureMetrics"`
	RequestReceivedAt          string                      `json:"requestReceivedAt"`
	OnlyCheckRequestReceivedAt bool                        `json:"onlyCheckRequestReceivedAt"`
	// Left out when the agent could not read the processes, so the report
	// says nothing about them - rather than that none runs.
	Processes []*ServerProcess `json:"processes,omitempty"`
	// What the agent looked for among every process (WatchedProcesses). Left
	// out until OneUptime has told it, and with the process list.
	WatchedProcesses *WatchedProcesses `json:"watchedProcesses,omitempty"`
	Hostname         string            `json:"hostname"`
	AgentVersion     string            `json:"agentVersion,omitempty"`
}
