package utils

import (
	"errors"
	"testing"
	"time"

	"github.com/shirou/gopsutil/v4/host"
)

// The host's facts - its platform, kernel, virtualization and ID - are read at
// most once an hour, not on every 30-second report (#12465): gopsutil's
// host.Info runs lsb_release on Debian and RHEL hosts that have it installed
// and lists /proc each time. The uptime and the process count still change
// with every report.
//
// None of these use t.Parallel: the facts read are package-level state.

// fakeHost stands in for the host: its facts, its uptime and the clock. It
// counts the reads of the facts. kernels are the kernel versions the reads
// find, one a read (the last one again after that), and a read whose number
// is in fail fails.
type fakeHost struct {
	now     time.Time
	uptime  uint64
	reads   int
	kernels []string
	fail    map[int]bool
}

func fakingTheHost(t *testing.T, start time.Time) *fakeHost {
	t.Helper()
	fake := &fakeHost{now: start, uptime: 1000, kernels: []string{"6.8.0-49-generic"}, fail: map[int]bool{}}

	previousRead, previousUptime, previousClock := readHostInfo, readHostUptime, hostFactsClock
	readHostInfo = func() (*host.InfoStat, error) {
		fake.reads++
		if fake.fail[fake.reads] {
			return nil, errors.New("could not read the host")
		}
		kernel := fake.kernels[min(fake.reads, len(fake.kernels))-1]
		return &host.InfoStat{
			OS:                   "linux",
			Platform:             "debian",
			PlatformFamily:       "debian",
			PlatformVersion:      "12.8",
			KernelVersion:        kernel,
			KernelArch:           "x86_64",
			HostID:               "4b1a3a52-2c8f-4f1e-9d33-0f0e8d6c1a7e",
			VirtualizationSystem: "kvm",
			VirtualizationRole:   "guest",
			BootTime:             1764800000,
			Uptime:               fake.uptime,
			Procs:                999,
		}, nil
	}
	readHostUptime = func() (uint64, error) {
		return fake.uptime, nil
	}
	hostFactsClock = func() time.Time {
		return fake.now
	}

	hostFactsMu.Lock()
	hostFacts, hostFactsReadAt = nil, time.Time{}
	hostFactsMu.Unlock()

	t.Cleanup(func() {
		readHostInfo, readHostUptime, hostFactsClock = previousRead, previousUptime, previousClock
		hostFactsMu.Lock()
		hostFacts, hostFactsReadAt = nil, time.Time{}
		hostFactsMu.Unlock()
	})
	return fake
}

// advance moves the clock and the uptime on by one report's interval.
func (f *fakeHost) advance(by time.Duration) {
	f.now = f.now.Add(by)
	f.uptime += uint64(by / time.Second)
}

func TestGetHostMetricsReadsTheHostsFactsAtMostOnceAnHour(t *testing.T) {
	fake := fakingTheHost(t, time.Date(2026, 12, 3, 12, 0, 0, 0, time.UTC))

	// Two hours of reports, one every 30 seconds: 241 of them.
	reports := 0
	for elapsed := time.Duration(0); elapsed <= 2*time.Hour; elapsed += 30 * time.Second {
		if elapsed > 0 {
			fake.advance(30 * time.Second)
		}
		processes := uint64(200 + reports%7)

		metrics := GetHostMetrics(processes)
		reports++
		if metrics == nil {
			t.Fatalf("report %d has no host metrics", reports)
		}
		if metrics.UptimeSeconds != fake.uptime {
			t.Errorf("report %d: uptime %d, want %d: it is read every report", reports, metrics.UptimeSeconds, fake.uptime)
		}
		if metrics.NumProcesses != processes {
			t.Errorf("report %d: %d processes, want %d: the count the process collection made", reports, metrics.NumProcesses, processes)
		}
		if metrics.Platform != "debian" || metrics.KernelVersion != "6.8.0-49-generic" || metrics.HostID == "" || metrics.VirtualizationSystem != "kvm" {
			t.Errorf("report %d: host facts %+v", reports, metrics)
		}
	}

	if reports != 241 {
		t.Fatalf("made %d reports, want 241", reports)
	}
	// Read at the start, after one hour and after two.
	if fake.reads != 3 {
		t.Errorf("host.Info was read %d times in two hours of reports, want 3: once an hour", fake.reads)
	}
}

func TestGetHostMetricsReportsAnUpgradeMadeInPlaceWithinTheHour(t *testing.T) {
	fake := fakingTheHost(t, time.Date(2026, 12, 3, 12, 0, 0, 0, time.UTC))
	fake.kernels = []string{"6.8.0-49-generic", "6.8.0-51-generic"}

	if kernel := GetHostMetrics(10).KernelVersion; kernel != "6.8.0-49-generic" {
		t.Fatalf("kernel %q, want the one read at the start", kernel)
	}
	fake.advance(59 * time.Minute)
	if kernel := GetHostMetrics(10).KernelVersion; kernel != "6.8.0-49-generic" {
		t.Fatalf("kernel %q within the hour, want the one read at the start", kernel)
	}
	fake.advance(time.Minute)
	if kernel := GetHostMetrics(10).KernelVersion; kernel != "6.8.0-51-generic" {
		t.Errorf("kernel %q after an hour, want the upgraded one", kernel)
	}
}

func TestGetHostMetricsKeepsTheLastFactsWhenAReadFails(t *testing.T) {
	fake := fakingTheHost(t, time.Date(2026, 12, 3, 12, 0, 0, 0, time.UTC))
	fake.fail[2] = true

	GetHostMetrics(10)
	fake.advance(time.Hour)

	// The hourly read fails: the facts read before stand.
	metrics := GetHostMetrics(11)
	if metrics == nil || metrics.Platform != "debian" || metrics.NumProcesses != 11 {
		t.Fatalf("after a failed read, got %+v, want the facts read before", metrics)
	}

	// And the next report reads again.
	fake.advance(30 * time.Second)
	GetHostMetrics(12)
	if fake.reads != 3 {
		t.Errorf("host.Info was read %d times, want 3: the read after a failure is not put off an hour", fake.reads)
	}
}

func TestGetHostMetricsHasNoMetricsUntilTheFactsAreRead(t *testing.T) {
	fake := fakingTheHost(t, time.Date(2026, 12, 3, 12, 0, 0, 0, time.UTC))
	fake.fail[1] = true

	if metrics := GetHostMetrics(10); metrics != nil {
		t.Fatalf("got %+v, want no host metrics when the facts could not be read", metrics)
	}

	fake.advance(30 * time.Second)
	if metrics := GetHostMetrics(10); metrics == nil {
		t.Errorf("no host metrics after a read that worked")
	}
}
