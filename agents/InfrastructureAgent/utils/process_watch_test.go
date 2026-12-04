package utils

import (
	"errors"
	"fmt"
	"strings"
	"testing"

	"oneuptime-infrastructure-agent/model"
)

// On a busy host the report details the top processes alone, so a monitor's
// process filter read an idle nginx as stopped (#12655). The processes the
// monitor's filters name are looked for among every process, and reported
// after the top ones when found.

// cutProcess is a fakeProcess whose stat tells its name, or the start of it,
// as a process the agent reads from /proc does (commNamer).
type cutProcess struct {
	fakeProcess
	comm  string
	whole bool
}

func (p cutProcess) commName() (string, bool, bool) {
	return p.comm, p.whole, p.comm != ""
}

func watching(names, commands, pids []string) *model.WatchedProcesses {
	return NormalizeWatchedProcesses(&model.WatchedProcesses{Names: names, Commands: commands, PIDs: pids})
}

func TestCollectServerProcessesReportsTheWatchedProcessesLeftOut(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 2)
	withTotalMemory(t, 1<<30, nil)
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 10, name: "java", cmdline: "java -jar app.jar", rssBytes: 9000},
		fakeProcess{pid: 20, name: "postgres", cmdline: "postgres", rssBytes: 8000},
		fakeProcess{pid: 30, name: "nginx", cmdline: "nginx: master process", rssBytes: 300},
		fakeProcess{pid: 40, name: "node", cmdline: "node index.js", rssBytes: 100},
		fakeProcess{pid: 50, name: "cron", cmdline: "/usr/sbin/cron -f", rssBytes: 200},
		fakeProcess{pid: 60, name: "sshd", cmdline: "sshd: /usr/sbin/sshd -D", rssBytes: 150},
	}, nil)

	processes, listed := CollectServerProcessesWatching(watching(
		[]string{" NGINX "},
		[]string{"Node Index.js"},
		[]string{"50"},
	))

	if listed != 6 {
		t.Errorf("counted %d processes, want the 6 listed", listed)
	}
	// The top 2, then those the filters name in the order they rank: nginx,
	// cron, node.
	if got := fmt.Sprint(pidsOf(processes)); got != "[10 20 30 50 40]" {
		t.Fatalf("reported %s, want [10 20 30 50 40]: the top two, then nginx by its name, cron by its PID and node by its command line", got)
	}
	nginx := listedProcess(t, processes, 30)
	if nginx.Name != "nginx" || nginx.Command != "nginx: master process" || nginx.Threads != 4 || nginx.MemoryBytes != 300 {
		t.Errorf("nginx reported as %+v, want it detailed as the top processes are", *nginx)
	}
}

func TestCollectServerProcessesDoesNotLookAgainForWhatTheTopProcessesHave(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 2)
	withTotalMemory(t, 1<<30, nil)
	reads := readCounts{}
	listingProcesses(t, countedProcesses(reads, nil, 900, 800, 100, 50), nil)

	processes, _ := CollectServerProcessesWatching(watching([]string{"Process-1"}, nil, []string{"2"}))

	if got := fmt.Sprint(pidsOf(processes)); got != "[1 2]" {
		t.Fatalf("reported %s, want the top two alone: they have every value watched", got)
	}
	for _, pid := range []int32{3, 4} {
		for _, reading := range []string{"Name", "Cmdline", "Status", "NumThreads", "Username"} {
			if got := reads.of(pid, reading); got != 0 {
				t.Errorf("process %d: %s read %d times, want none: nothing was left to look for", pid, reading, got)
			}
		}
	}
}

func TestCollectServerProcessesReportsOneProcessForEachWatchedValue(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 1)
	withTotalMemory(t, 1<<30, nil)
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 10, name: "java", rssBytes: 9000},
		fakeProcess{pid: 20, name: "php-fpm", rssBytes: 300},
		fakeProcess{pid: 30, name: "php-fpm", rssBytes: 200},
		fakeProcess{pid: 40, name: "php-fpm", rssBytes: 100},
	}, nil)

	processes, _ := CollectServerProcessesWatching(watching([]string{"php-fpm"}, nil, nil))

	if got := fmt.Sprint(pidsOf(processes)); got != "[10 20]" {
		t.Errorf("reported %s, want [10 20]: one php-fpm says it runs", got)
	}
}

// A name the stat holds whole is compared as it is, without reading the rest
// of the process; one the kernel cut to 15 bytes is read whole, as the report
// names it, only when a watched name starts with it.
func TestCollectServerProcessesReadsANameTheKernelCutOnlyWhenAWatchedNameStartsWithIt(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 1)
	withTotalMemory(t, 1<<30, nil)
	reads := readCounts{}
	counted := func(pid int32, name string, rss uint64) countedProcess {
		return countedProcess{fakeProcess: fakeProcess{pid: pid, name: name, rssBytes: rss}, reads: reads}
	}
	// Looked through in the order they rank: 2, 5, 3, then 4.
	listingProcesses(t, []runningProcess{
		counted(1, "java", 9000),
		cutCounted{countedProcess: counted(2, "kworker/u16:2-events_unbound", 500), comm: "kworker/u16:2-e"},
		cutCounted{countedProcess: counted(3, "elasticsearch-node", 400), comm: "elasticsearch-n"},
		cutCounted{countedProcess: counted(4, "nginx", 300), comm: "nginx", whole: true},
		cutCounted{countedProcess: counted(5, "redis-server", 450), comm: "redis-server", whole: true},
	}, nil)

	processes, _ := CollectServerProcessesWatching(watching([]string{"elasticsearch-node", "nginx"}, nil, nil))

	if got := fmt.Sprint(pidsOf(processes)); got != "[1 3 4]" {
		t.Fatalf("reported %s, want [1 3 4]: elasticsearch-node by its whole name, nginx by its stat's", got)
	}
	// Name is read once to compare and once to report each found process,
	// and of no other.
	for pid, want := range map[int32]int{2: 0, 3: 2, 4: 1, 5: 0} {
		if got := reads.of(pid, "Name"); got != want {
			t.Errorf("process %d: Name read %d times, want %d", pid, got, want)
		}
	}
}

// cutCounted is a countedProcess whose stat tells its name (commNamer).
type cutCounted struct {
	countedProcess
	comm  string
	whole bool
}

func (p cutCounted) commName() (string, bool, bool) {
	return p.comm, p.whole, p.comm != ""
}

func TestCollectServerProcessesComparesACommandLineAsTheReportCutsIt(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 1)
	withTotalMemory(t, 1<<30, nil)
	long := "java -cp " + strings.Repeat("lib/a.jar:", 100) + " Main"
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 10, name: "busy", rssBytes: 9000},
		fakeProcess{pid: 20, name: "java", cmdline: long, rssBytes: 100},
		fakeProcess{pid: 30, name: "secret", cmdlineErr: accessDenied, rssBytes: 50},
	}, nil)

	processes, _ := CollectServerProcessesWatching(watching(nil, []string{long[:MaxProcessCmdlineBytes]}, nil))

	if got := fmt.Sprint(pidsOf(processes)); got != "[10 20]" {
		t.Errorf("reported %s, want [10 20]: the java process, whose command line the report cuts to %d bytes", got, MaxProcessCmdlineBytes)
	}
}

// A process that cannot be named is not reported, as among the top ones: the
// next process with the value is.
func TestCollectServerProcessesReportsTheNextWatchedProcessWhenOneCannotBeNamed(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 1)
	withTotalMemory(t, 1<<30, nil)
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 10, name: "busy", rssBytes: 9000},
		cutProcess{fakeProcess: fakeProcess{pid: 20, nameErr: errors.New("exited"), rssBytes: 300}, comm: "worker", whole: true},
		fakeProcess{pid: 30, name: "worker", rssBytes: 200},
	}, nil)

	processes, _ := CollectServerProcessesWatching(watching([]string{"worker"}, nil, nil))

	if got := fmt.Sprint(pidsOf(processes)); got != "[10 30]" {
		t.Errorf("reported %s, want [10 30]", got)
	}
}

func TestCollectServerProcessesWithoutAWatchReportsTheTopOnes(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 1)
	withTotalMemory(t, 1<<30, nil)
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 10, name: "busy", rssBytes: 9000},
		fakeProcess{pid: 20, name: "nginx", rssBytes: 300},
	}, nil)

	for name, watch := range map[string]*model.WatchedProcesses{
		"no watch":    nil,
		"empty watch": watching(nil, nil, nil),
	} {
		processes, _ := CollectServerProcessesWatching(watch)
		if got := fmt.Sprint(pidsOf(processes)); got != "[10]" {
			t.Errorf("%s: reported %s, want [10]", name, got)
		}
	}
}

func TestNormalizeWatchedProcesses(t *testing.T) {
	if NormalizeWatchedProcesses(nil) != nil {
		t.Errorf("nil normalized to a watch, want nil: OneUptime named nothing")
	}

	many := make([]string, 0, 60)
	for i := 0; i < 60; i++ {
		many = append(many, fmt.Sprintf("p%d", i))
	}
	got := NormalizeWatchedProcesses(&model.WatchedProcesses{
		Names:    []string{" Nginx ", "nginx", "", "   ", strings.Repeat("x", maxWatchedValueBytes+1)},
		Commands: many,
	})

	if fmt.Sprint(got.Names) != "[nginx]" {
		t.Errorf("names %q, want [nginx]: trimmed, in lower case, once, and no empty or overlong value", got.Names)
	}
	if len(got.Commands) != maxWatchedValuesPerKind || got.Commands[0] != "p0" {
		t.Errorf("kept %d commands starting %q, want the first %d", len(got.Commands), got.Commands[0], maxWatchedValuesPerKind)
	}
	if got.PIDs == nil || len(got.PIDs) != 0 {
		t.Errorf("pids %#v, want an empty list: OneUptime named none, and the report says none was looked for", got.PIDs)
	}
}
