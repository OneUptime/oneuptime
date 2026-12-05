package utils

import (
	"log/slog"
	"oneuptime-infrastructure-agent/model"
	"sync"
	"time"

	"github.com/shirou/gopsutil/v4/host"
)

// hostFactsMaxAge is how long the host's facts are kept before they are read
// again. Its platform, kernel, architecture, virtualization and ID hold while
// the agent runs; an hourly read catches an upgrade made in place.
const hostFactsMaxAge = time.Hour

var (
	// readHostInfo reads the host's facts. host.Info reads every one of them
	// again, each call: on a Debian or RHEL host with lsb-release installed
	// and no /etc/lsb-release, it runs lsb_release, a script that starts
	// processes of its own, and it lists /proc to count the processes. The
	// agent read them every 30 seconds (#12465). A variable so tests can count
	// the reads.
	readHostInfo = host.Info
	// readHostUptime reads the seconds since the host started; a variable for
	// tests.
	readHostUptime = host.Uptime
	// hostFactsClock is the clock the facts age by; a variable for tests.
	hostFactsClock = time.Now

	hostFactsMu     sync.Mutex
	hostFacts       *host.InfoStat
	hostFactsReadAt time.Time
)

func init() {
	// The boot time cannot change while the agent runs: gopsutil reads it
	// once, and works out the uptime from it.
	host.EnableBootTimeCache(true)
}

// currentHostFacts returns the host's facts, read at most once an hour. When
// a read fails, the last facts read stand, and the next report reads again.
func currentHostFacts() *host.InfoStat {
	hostFactsMu.Lock()
	defer hostFactsMu.Unlock()

	now := hostFactsClock()
	if hostFacts != nil && now.Sub(hostFactsReadAt) < hostFactsMaxAge {
		return hostFacts
	}

	info, err := readHostInfo()
	if err != nil || info == nil {
		slog.Warn("Failed to fetch host info", "error", err)
		return hostFacts
	}

	hostFacts = info
	hostFactsReadAt = now
	return hostFacts
}

// GetHostMetrics returns the host's OS, platform, kernel and virtualization,
// read at most once an hour, with its uptime and the number of processes
// running now (numProcesses, which the process collection counted).
func GetHostMetrics(numProcesses uint64) *model.HostMetrics {
	info := currentHostFacts()
	if info == nil {
		return nil
	}

	uptime, err := readHostUptime()
	if err != nil {
		slog.Warn("Failed to read the host's uptime", "error", err)
		uptime = 0
	}

	metrics := &model.HostMetrics{
		Platform:             info.Platform,
		PlatformFamily:       info.PlatformFamily,
		PlatformVersion:      info.PlatformVersion,
		KernelVersion:        info.KernelVersion,
		KernelArch:           info.KernelArch,
		OS:                   info.OS,
		UptimeSeconds:        uptime,
		BootTime:             info.BootTime,
		HostID:               info.HostID,
		VirtualizationSystem: info.VirtualizationSystem,
		VirtualizationRole:   info.VirtualizationRole,
		NumProcesses:         numProcesses,
	}

	return metrics
}
