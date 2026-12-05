package utils

import (
	"log/slog"
	"oneuptime-infrastructure-agent/model"
	"sort"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/shirou/gopsutil/v4/cpu"
	"github.com/shirou/gopsutil/v4/mem"
	"github.com/shirou/gopsutil/v4/process"
)

const (
	// MaxProcessCmdlineBytes caps each reported process command line so huge
	// Java/Node classpaths or argument lists do not bloat every 30s payload.
	MaxProcessCmdlineBytes = 512
)

// maxReportedProcesses bounds the number of processes included in a single
// report. When a host runs more processes than this cap, the top processes by
// CPU% (then resident memory, then PID) are sent. Variable so tests can verify
// capping with small synthetic lists.
var maxReportedProcesses = 100

// truncateCmdline shortens s to at most maxBytes UTF-8 bytes without splitting
// a multi-byte rune.
func truncateCmdline(s string, maxBytes int) string {
	if maxBytes <= 0 || len(s) <= maxBytes {
		return s
	}
	n := maxBytes
	for n > 0 && !utf8.RuneStart(s[n]) {
		n--
	}
	return s[:n]
}

// runningProcess is what the agent reads of a running process. On Linux the
// agent reads /proc itself (procfsProcess, procs_linux.go); elsewhere
// gopsutil's *process.Process is one (gopsutilProcess, procs_other.go). Tests
// stand in for processes the agent cannot read all of, as Windows' protected
// ones.
//
// CreateTime, Times and MemoryInfo rank the processes, and are read of every
// one. The rest are read only of the processes reported.
type runningProcess interface {
	PID() int32
	CreateTime() (int64, error)
	Times() (*cpu.TimesStat, error)
	MemoryInfo() (*process.MemoryInfoStat, error)
	Name() (string, error)
	Cmdline() (string, error)
	Status() ([]string, error)
	NumThreads() (int32, error)
	Username() (string, error)
}

// totalMemoryBytes is the host's memory, read once a collection: a process's
// memory percent is its resident memory over it, as gopsutil's
// Process.MemoryPercent works it out, which read /proc/meminfo again for
// every process. It is a variable so tests can give a host of their own.
var totalMemoryBytes = func() (uint64, error) {
	memory, err := mem.VirtualMemory()
	if err != nil {
		return 0, err
	}
	return memory.Total, nil
}

// processCPUReading is a process's CPU time at one collection: the seconds it
// had spent on a CPU (user plus system) since it started, and when that was
// read. createTimeMs tells a process apart from a later one that reuses its PID.
type processCPUReading struct {
	createTimeMs int64
	cpuSeconds   float64
	at           time.Time
}

// The readings of the previous collection, by PID. The agent collects every 30
// seconds, so a process's CPU percent is what it used over those 30 seconds.
// gopsutil's Process.CPUPercent divides all the CPU a process has used since it
// started by its age instead: a lifetime average that barely moves and does not
// follow the load - the flat line the container agents' CPU percent had too
// (agents/DockerAgent/otel-collector-config.yaml).
var (
	processCPUReadingsMu sync.Mutex
	processCPUReadings   = map[int32]processCPUReading{}
)

// cpuPercentSince returns the CPU a process used between its previous reading
// and this one, as a percent of one core - 100 is one core busy for the whole
// interval, as top counts it - and whether there was a previous reading to
// compare with. There is none on a process's first collection, when its PID
// now belongs to another process, when no time has passed, or when the
// counter went backwards.
func cpuPercentSince(previous processCPUReading, hasPrevious bool, current processCPUReading) (float64, bool) {
	if !hasPrevious || previous.createTimeMs != current.createTimeMs {
		return 0, false
	}
	elapsedSeconds := current.at.Sub(previous.at).Seconds()
	usedSeconds := current.cpuSeconds - previous.cpuSeconds
	if elapsedSeconds <= 0 || usedSeconds < 0 {
		return 0, false
	}
	return usedSeconds / elapsedSeconds * 100, true
}

// rankedProcess is a listed process, with what ranks it among the others.
type rankedProcess struct {
	process       runningProcess
	createTimeMs  int64
	hasCreateTime bool
	cpuPercent    float64
	memoryBytes   uint64
	hasMemory     bool
}

// rankProcess reads what ranks p - its CPU since the previous collection and
// its resident memory - and keeps its CPU reading for the next collection.
func rankProcess(p runningProcess, readings map[int32]processCPUReading) rankedProcess {
	ranked := rankedProcess{process: p}

	createdMs, err := p.CreateTime()
	if err == nil {
		ranked.createTimeMs = createdMs
		ranked.hasCreateTime = true
		if times, err := p.Times(); err == nil {
			reading := processCPUReading{
				createTimeMs: createdMs,
				cpuSeconds:   times.User + times.System,
				at:           time.Now(),
			}
			readings[p.PID()] = reading
			previous, hasPrevious := processCPUReadings[p.PID()]
			if cpu, ok := cpuPercentSince(previous, hasPrevious, reading); ok {
				ranked.cpuPercent = cpu
			}
		}
	}
	if memInfo, err := p.MemoryInfo(); err == nil && memInfo != nil {
		ranked.memoryBytes = memInfo.RSS
		ranked.hasMemory = true
	}

	return ranked
}

// reportedProcess reads what is reported of a ranked process, or nil when its
// name cannot be read: nothing could find it. Any other failure is non-fatal,
// and leaves its field at zero, so the payload stays compatible with older
// backends.
func reportedProcess(ranked rankedProcess, totalMemory uint64) *model.ServerProcess {
	p := ranked.process

	name, err := p.Name()
	if err != nil {
		return nil
	}
	// The command line of a protected process - lsass.exe, csrss.exe and
	// the like on Windows - cannot be read even by an administrator. The
	// process is reported by its name with no command: leaving it out
	// made it read as not executing.
	cmdline, err := p.Cmdline()
	if err != nil {
		cmdline = ""
	} else {
		cmdline = truncateCmdline(cmdline, MaxProcessCmdlineBytes)
	}

	proc := &model.ServerProcess{
		Pid:        p.PID(),
		Name:       name,
		Command:    cmdline,
		CPUPercent: ranked.cpuPercent,
	}
	if ranked.hasCreateTime {
		proc.CreateTimeMs = ranked.createTimeMs
	}
	if ranked.hasMemory {
		proc.MemoryBytes = ranked.memoryBytes
		if totalMemory > 0 {
			// As gopsutil's Process.MemoryPercent works it out.
			proc.MemoryPercent = 100 * float32(ranked.memoryBytes) / float32(totalMemory)
		}
	}
	if statuses, err := p.Status(); err == nil && len(statuses) > 0 {
		proc.Status = statuses[0]
	}
	if threads, err := p.NumThreads(); err == nil {
		proc.Threads = threads
	}
	if username, err := p.Username(); err == nil {
		proc.Username = username
	}

	return proc
}

// GetServerProcesses retrieves the list of server processes with enriched metrics
// (CPU%, memory, threads, status) where available. Missing enrichment fields fall
// back to zero so the payload stays compatible with older backends.
//
// A process's CPU% is the CPU it used since the previous collection, as a
// percent of one core. Its first collection (and every process's first, after
// the agent starts) has nothing to compare with and reports no CPU%.
//
// What ranks the processes - CPU time, start and resident memory - is read of
// every one; the rest - name, command line, status, threads and user - only of
// the processes reported. On Linux, reading all of it of every process, to
// report the top 100, opened 13 files a process every 30 seconds. Now it is
// one file a process, and four more for each process reported
// (procs_linux.go).
//
// It returns nil - and the report then has no process list - when no process
// could be read: the processes could not be listed, or none of them named. A
// server always runs some, so an empty list would only say that every process
// had stopped, and every "Is Not Executing" criteria would fire.
func GetServerProcesses() []*model.ServerProcess {
	processes, _ := CollectServerProcesses()
	return processes
}

// CollectServerProcesses is GetServerProcesses, and the number of processes it
// listed: the host's process count, which its host metrics report rather than
// listing the processes a second time (#12465). The count is 0 when the
// processes could not be listed.
func CollectServerProcesses() ([]*model.ServerProcess, uint64) {
	return CollectServerProcessesWatching(nil)
}

// CollectServerProcessesWatching is CollectServerProcesses, with the processes
// that have a value watch names - the monitor's process filters - reported
// after the top ones, when a host runs more than are reported (#12655).
func CollectServerProcessesWatching(watch *model.WatchedProcesses) ([]*model.ServerProcess, uint64) {
	processList, err := listProcesses()
	if err != nil {
		slog.Error("Failed to fetch process list", "error", err)
		return nil, 0
	}
	listed := uint64(len(processList))

	processCPUReadingsMu.Lock()
	defer processCPUReadingsMu.Unlock()
	readings := make(map[int32]processCPUReading, len(processList))
	ranked := make([]rankedProcess, 0, len(processList))
	for _, p := range processList {
		ranked = append(ranked, rankProcess(p, readings))
	}

	// Only this collection's processes are kept: an exited one is let go.
	processCPUReadings = readings

	// When more processes run than are reported, the top ones are reported:
	// by CPU%, then resident memory, then PID. A process that cannot be named
	// is passed over for the next.
	capped := maxReportedProcesses > 0 && len(ranked) > maxReportedProcesses
	if capped {
		sort.Slice(ranked, func(i, j int) bool {
			if ranked[i].cpuPercent != ranked[j].cpuPercent {
				return ranked[i].cpuPercent > ranked[j].cpuPercent
			}
			if ranked[i].memoryBytes != ranked[j].memoryBytes {
				return ranked[i].memoryBytes > ranked[j].memoryBytes
			}
			return ranked[i].process.PID() < ranked[j].process.PID()
		})
	}

	var totalMemory uint64
	if len(ranked) > 0 {
		if total, err := totalMemoryBytes(); err == nil {
			totalMemory = total
		} else {
			slog.Warn("Failed to read the host's memory; processes are reported without their memory percent", "error", err)
		}
	}

	reported := len(ranked)
	if capped {
		reported = maxReportedProcesses
	}
	serverProcesses := make([]*model.ServerProcess, 0, reported)
	next := 0
	for ; next < len(ranked); next++ {
		if capped && len(serverProcesses) == maxReportedProcesses {
			break
		}
		if proc := reportedProcess(ranked[next], totalMemory); proc != nil {
			serverProcesses = append(serverProcesses, proc)
		}
	}

	// The processes left out, looked through for what the monitor's process
	// filters name - after the top ones, which may already have it.
	if len(serverProcesses) > 0 {
		serverProcesses = append(serverProcesses, watchedProcesses(watch, serverProcesses, ranked[next:], totalMemory)...)
	}

	if len(serverProcesses) == 0 {
		slog.Error("No process could be read; the report will have no process list", "processesListed", len(processList))
		return nil, listed
	}

	return serverProcesses, listed
}
