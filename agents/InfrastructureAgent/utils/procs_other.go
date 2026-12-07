//go:build !linux

package utils

import (
	"github.com/shirou/gopsutil/v4/process"
)

// gopsutilProcess is a process as gopsutil reads it: on Windows, macOS and the
// BSDs, which have no /proc for the agent to read itself (procs_linux.go).
type gopsutilProcess struct {
	*process.Process
}

func (p gopsutilProcess) PID() int32 {
	return p.Pid
}

// listProcesses lists the processes running now. It is a variable so tests can
// list processes of their own.
var listProcesses = func() ([]runningProcess, error) {
	processes, err := process.Processes()
	if err != nil {
		return nil, err
	}

	listed := make([]runningProcess, 0, len(processes))
	for _, p := range processes {
		listed = append(listed, gopsutilProcess{p})
	}
	return listed, nil
}
