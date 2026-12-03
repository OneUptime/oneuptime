package utils

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"

	"oneuptime-infrastructure-agent/model"

	"github.com/shirou/gopsutil/v4/cpu"
	"github.com/shirou/gopsutil/v4/process"
)

// A process's CPU% is the CPU it used since the previous collection, as a
// percent of one core - not gopsutil's Process.CPUPercent, which divides all
// the CPU a process has used since it started by its age: a lifetime average
// that barely moves and does not follow the load.
//
// None of these use t.Parallel: the previous collection's readings are
// package-level state.

func TestCpuPercentSince(t *testing.T) {
	start := time.Date(2026, 10, 19, 11, 30, 0, 0, time.UTC)
	at := func(seconds float64) time.Time {
		return start.Add(time.Duration(seconds * float64(time.Second)))
	}
	reading := func(createTimeMs int64, cpuSeconds float64, seconds float64) processCPUReading {
		return processCPUReading{createTimeMs: createTimeMs, cpuSeconds: cpuSeconds, at: at(seconds)}
	}

	cases := []struct {
		name        string
		previous    processCPUReading
		hasPrevious bool
		current     processCPUReading
		percent     float64
		ok          bool
	}{
		{"a quarter of a core over the agent's 30 seconds", reading(1, 50, 0), true, reading(1, 57.5, 30), 25, true},
		{"one and a half cores", reading(1, 10, 0), true, reading(1, 55, 30), 150, true},
		{"idle", reading(1, 10, 0), true, reading(1, 10, 30), 0, true},
		{"10 ms of CPU per second is 1%", reading(1, 3, 0), true, reading(1, 3.3, 30), 1, true},
		{"any interval", reading(1, 3, 0), true, reading(1, 3.47, 47), 1, true},
		{"the process's first collection", processCPUReading{}, false, reading(1, 10, 30), 0, false},
		{"its PID now belongs to another process", reading(1, 900, 0), true, reading(2, 1, 30), 0, false},
		{"no time has passed", reading(1, 10, 30), true, reading(1, 11, 30), 0, false},
		{"the clock went back", reading(1, 10, 30), true, reading(1, 11, 0), 0, false},
		{"the counter went backwards", reading(1, 10, 0), true, reading(1, 9, 30), 0, false},
	}

	for _, c := range cases {
		percent, ok := cpuPercentSince(c.previous, c.hasPrevious, c.current)
		if ok != c.ok || math.Abs(percent-c.percent) > 1e-9 {
			t.Errorf("%s: got (%v, %v), want (%v, %v)", c.name, percent, ok, c.percent, c.ok)
		}
	}
}

// ownProcess is this test binary's entry in a collection.
// listedProcess returns the process with pid from a collection.
func listedProcess(t *testing.T, processes []*model.ServerProcess, pid int32) *model.ServerProcess {
	t.Helper()
	for _, p := range processes {
		if p.Pid == pid {
			return p
		}
	}
	t.Fatalf("the collection does not list process %d", pid)
	return nil
}

func ownProcess(t *testing.T, processes []*model.ServerProcess) *model.ServerProcess {
	t.Helper()
	return listedProcess(t, processes, int32(os.Getpid()))
}

// spinThenIdleEnv marks the re-executed child process below, and
// spinThenIdleSpun is the line it prints once its core is idle again.
const (
	spinThenIdleEnv  = "ONEUPTIME_AGENT_TEST_SPIN_THEN_IDLE"
	spinThenIdleSpun = "spun, now idle"
)

// TestSpinThenIdleHelperProcess is not a standalone test: it is the child
// process that startSpinThenIdle starts. It keeps a core busy, says so, and
// then idles until its standard input is closed.
func TestSpinThenIdleHelperProcess(t *testing.T) {
	if os.Getenv(spinThenIdleEnv) != "1" {
		t.Skip("helper process, only runs when re-executed by the parent test")
	}

	spin(800 * time.Millisecond)
	fmt.Println(spinThenIdleSpun)
	_, _ = io.Copy(io.Discard, os.Stdin)
}

// startSpinThenIdle starts TestSpinThenIdleHelperProcess, waits until it has
// kept its core busy and is idle, and returns its PID. The process is killed
// when the test ends.
func startSpinThenIdle(t *testing.T) int32 {
	t.Helper()

	cmd := exec.Command(os.Args[0], "-test.run=^TestSpinThenIdleHelperProcess$")
	cmd.Env = append(os.Environ(), spinThenIdleEnv+"=1")
	// The helper idles reading its standard input, which closes if this
	// process dies first.
	if _, err := cmd.StdinPipe(); err != nil {
		t.Fatalf("could not make the helper process's standard input: %v", err)
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatalf("could not read the helper process's output: %v", err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatalf("could not start the helper process: %v", err)
	}
	t.Cleanup(func() {
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
	})

	spun := make(chan bool, 1)
	go func() {
		scanner := bufio.NewScanner(stdout)
		for scanner.Scan() {
			if scanner.Text() == spinThenIdleSpun {
				spun <- true
				return
			}
		}
		spun <- false
	}()

	select {
	case ok := <-spun:
		if !ok {
			t.Fatal("the helper process exited before it had kept a core busy")
		}
	case <-time.After(30 * time.Second):
		t.Fatal("the helper process had not kept a core busy within 30s")
	}

	return int32(cmd.Process.Pid)
}

// spin keeps one core busy for d.
func spin(d time.Duration) {
	deadline := time.Now().Add(d)
	x := 0
	for time.Now().Before(deadline) {
		x++
	}
	_ = x
}

func resetProcessCPUReadings() {
	processCPUReadingsMu.Lock()
	processCPUReadings = map[int32]processCPUReading{}
	processCPUReadingsMu.Unlock()
}

func TestGetServerProcessesReportsCPUOnlyFromTheSecondCollection(t *testing.T) {
	resetProcessCPUReadings()

	first := ownProcess(t, GetServerProcesses())
	if first.CPUPercent != 0 {
		t.Fatalf("first collection: CPU%% %v, want none (nothing to compare with)", first.CPUPercent)
	}

	spin(400 * time.Millisecond)

	second := ownProcess(t, GetServerProcesses())
	if second.CPUPercent < 20 {
		t.Fatalf("second collection after keeping a core busy: CPU%% %v, want at least 20", second.CPUPercent)
	}
}

// The regression: busy first, then idle between two collections. The lifetime
// average (gopsutil's CPUPercent) still remembers the busy part; the CPU% the
// agent reports is what the process used between the collections - next to
// nothing.
//
// The process that is busy and then idle is a helper process, not this one.
// The collections run in this process, and where there are many processes to
// list a collection keeps it busy for seconds - on a Mac listing 500, a
// quarter of a core for six seconds - so this process is never idle between
// two of them.
func TestGetServerProcessesFollowsTheLoadRatherThanTheLifetimeAverage(t *testing.T) {
	resetProcessCPUReadings()
	pid := startSpinThenIdle(t)

	listedProcess(t, GetServerProcesses(), pid)
	time.Sleep(800 * time.Millisecond)
	idle := listedProcess(t, GetServerProcesses(), pid)

	helper, err := process.NewProcess(pid)
	if err != nil {
		t.Fatalf("reading the helper process: %v", err)
	}
	lifetime, err := helper.CPUPercent()
	if err != nil {
		t.Fatalf("reading the helper process's lifetime CPU percent: %v", err)
	}

	if lifetime <= 0 {
		t.Fatalf("lifetime CPU%% %v: the spin did not register", lifetime)
	}
	if idle.CPUPercent >= lifetime/2 {
		t.Fatalf("idle interval: CPU%% %v, want well under the lifetime average %v", idle.CPUPercent, lifetime)
	}
}

func TestGetServerProcessesForgetsExitedProcesses(t *testing.T) {
	resetProcessCPUReadings()
	processCPUReadingsMu.Lock()
	// A PID no process has: math.MaxInt32 is above every OS's PID limit.
	processCPUReadings[math.MaxInt32] = processCPUReading{createTimeMs: 1, cpuSeconds: 1, at: time.Now()}
	processCPUReadingsMu.Unlock()

	GetServerProcesses()

	processCPUReadingsMu.Lock()
	defer processCPUReadingsMu.Unlock()
	if _, kept := processCPUReadings[math.MaxInt32]; kept {
		t.Fatalf("the reading of a process that is gone was kept")
	}
	if _, kept := processCPUReadings[int32(os.Getpid())]; !kept {
		t.Fatalf("this process's reading was not kept for the next collection")
	}
}

// fakeProcess is a process the tests list in place of the real ones: what it
// returns for each reading, and the errors of the readings that fail.
type fakeProcess struct {
	pid        int32
	name       string
	nameErr    error
	cmdline    string
	cmdlineErr error
	rssBytes   uint64
	// The CPU seconds it has used, half in user and half in kernel mode: 2
	// when not given.
	cpuSeconds float64
}

func (p fakeProcess) PID() int32                 { return p.pid }
func (p fakeProcess) Name() (string, error)      { return p.name, p.nameErr }
func (p fakeProcess) Cmdline() (string, error)   { return p.cmdline, p.cmdlineErr }
func (p fakeProcess) CreateTime() (int64, error) { return 1700000000000, nil }
func (p fakeProcess) Status() ([]string, error)  { return []string{"running"}, nil }
func (p fakeProcess) NumThreads() (int32, error) { return 4, nil }
func (p fakeProcess) Username() (string, error)  { return "SYSTEM", nil }

func (p fakeProcess) Times() (*cpu.TimesStat, error) {
	if p.cpuSeconds == 0 {
		return &cpu.TimesStat{User: 1, System: 1}, nil
	}
	return &cpu.TimesStat{User: p.cpuSeconds / 2, System: p.cpuSeconds / 2}, nil
}

func (p fakeProcess) MemoryInfo() (*process.MemoryInfoStat, error) {
	rss := p.rssBytes
	if rss == 0 {
		rss = 1024
	}
	return &process.MemoryInfoStat{RSS: rss}, nil
}

// accessDenied is what Windows answers when the agent asks for the command
// line of a protected process, administrator or not.
var accessDenied = errors.New("Access is denied.")

// listingProcesses makes listProcesses return processes and err until the test
// ends.
func listingProcesses(t *testing.T, processes []runningProcess, err error) {
	t.Helper()
	previous := listProcesses
	listProcesses = func() ([]runningProcess, error) {
		return processes, err
	}
	t.Cleanup(func() {
		listProcesses = previous
	})
}

// The regression: a process whose command line could not be read was left out
// of the report, so lsass.exe, csrss.exe and the other protected Windows
// processes read as not executing. Such a process is reported by its name. A
// process whose name cannot be read is still left out: nothing can find it.
func TestGetServerProcessesKeepsAProcessWhoseCommandLineCannotBeRead(t *testing.T) {
	resetProcessCPUReadings()
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 4321, name: "nginx", cmdline: "nginx: master process /usr/sbin/nginx"},
		fakeProcess{pid: 640, name: "lsass.exe", cmdlineErr: accessDenied},
		fakeProcess{pid: 8, nameErr: accessDenied, cmdlineErr: accessDenied},
	}, nil)

	processes := GetServerProcesses()

	if len(processes) != 2 {
		t.Fatalf("reported %d processes, want nginx and lsass.exe: %+v", len(processes), processes)
	}
	protected := listedProcess(t, processes, 640)
	if protected.Name != "lsass.exe" || protected.Command != "" {
		t.Errorf("the protected process was reported as %+v, want its name and no command", *protected)
	}
	if protected.Threads != 4 || protected.Username != "SYSTEM" {
		t.Errorf("the protected process lost what could be read of it: %+v", *protected)
	}
	if nginx := listedProcess(t, processes, 4321); nginx.Command != "nginx: master process /usr/sbin/nginx" {
		t.Errorf("nginx's command = %q", nginx.Command)
	}
}

// When no process can be read, the report carries no process list - not an
// empty one, which says that nothing runs and set off every "Is Not
// Executing" criteria.
func TestGetServerProcessesReportsNoListWhenTheProcessesCannotBeRead(t *testing.T) {
	cases := []struct {
		name      string
		processes []runningProcess
		err       error
	}{
		{name: "listing fails", err: errors.New("could not read /proc")},
		{name: "nothing listed", processes: []runningProcess{}},
		{name: "no process can be named", processes: []runningProcess{
			fakeProcess{pid: 1, nameErr: accessDenied},
			fakeProcess{pid: 2, nameErr: accessDenied},
		}},
	}

	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			resetProcessCPUReadings()
			listingProcesses(t, c.processes, c.err)

			processes := GetServerProcesses()
			if processes != nil {
				t.Fatalf("got %+v, want no process list", processes)
			}

			body, err := json.Marshal(model.ServerMonitorReport{Processes: processes})
			if err != nil {
				t.Fatalf("marshal: %v", err)
			}
			if strings.Contains(string(body), `"processes"`) {
				t.Errorf("the report %s has a process list although no process was read", body)
			}
		})
	}
}

func TestGetServerProcessesTruncatesCmdlineAndCapsTopN(t *testing.T) {
	resetProcessCPUReadings()
	previousCap := maxReportedProcesses
	maxReportedProcesses = 2
	t.Cleanup(func() {
		maxReportedProcesses = previousCap
	})

	longCmd := strings.Repeat("a", MaxProcessCmdlineBytes+200)
	// Multi-byte UTF-8 rune spanning byte 512 must not produce invalid UTF-8.
	utf8Cmd := strings.Repeat("b", MaxProcessCmdlineBytes-1) + "é"

	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 10, name: "small", cmdline: "small", rssBytes: 100},
		fakeProcess{pid: 20, name: "huge-java", cmdline: longCmd, rssBytes: 9000},
		fakeProcess{pid: 30, name: "utf8-proc", cmdline: utf8Cmd, rssBytes: 5000},
	}, nil)

	procs := GetServerProcesses()
	if len(procs) != 2 {
		t.Fatalf("got %d processes, want top 2", len(procs))
	}
	if procs[0].Pid != 20 || procs[1].Pid != 30 {
		t.Fatalf("expected PIDs [20, 30] sorted by RSS desc, got [%d, %d]", procs[0].Pid, procs[1].Pid)
	}
	if len(procs[0].Command) != MaxProcessCmdlineBytes {
		t.Errorf("long cmdline len = %d, want %d", len(procs[0].Command), MaxProcessCmdlineBytes)
	}
	if len(procs[1].Command) != MaxProcessCmdlineBytes-1 {
		t.Errorf("utf8 cmdline len = %d, want %d (trimmed before split rune)", len(procs[1].Command), MaxProcessCmdlineBytes-1)
	}
}

// The host metrics report the number of processes running, which the process
// collection counts: every process listed, not only those reported (#12465).
func TestCollectServerProcessesCountsEveryProcessListed(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 2)
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 10, name: "a", rssBytes: 100},
		fakeProcess{pid: 20, name: "b", rssBytes: 200},
		fakeProcess{pid: 30, name: "c", rssBytes: 300},
		fakeProcess{pid: 40, nameErr: accessDenied},
	}, nil)

	processes, listed := CollectServerProcesses()
	if len(processes) != 2 || listed != 4 {
		t.Errorf("reported %d processes and counted %d, want 2 reported of the 4 listed", len(processes), listed)
	}

	listingProcesses(t, nil, errors.New("could not read /proc"))
	if processes, listed := CollectServerProcesses(); processes != nil || listed != 0 {
		t.Errorf("reported %v and counted %d when the processes could not be listed, want neither", processes, listed)
	}
}

// cappingAt reports at most n processes until the test ends.
func cappingAt(t *testing.T, n int) {
	t.Helper()
	previous := maxReportedProcesses
	maxReportedProcesses = n
	t.Cleanup(func() {
		maxReportedProcesses = previous
	})
}

// withTotalMemory makes the host's memory total, or err, until the test ends,
// and returns how many times it was read.
func withTotalMemory(t *testing.T, total uint64, err error) *int {
	t.Helper()
	reads := 0
	previous := totalMemoryBytes
	totalMemoryBytes = func() (uint64, error) {
		reads++
		return total, err
	}
	t.Cleanup(func() {
		totalMemoryBytes = previous
	})
	return &reads
}

// readCounts counts what a collection read of each process, by PID and
// reading.
type readCounts map[int32]map[string]int

func (c readCounts) of(pid int32, reading string) int {
	return c[pid][reading]
}

// countedProcess is a fakeProcess that counts what is read of it.
type countedProcess struct {
	fakeProcess
	reads readCounts
}

func (p countedProcess) count(reading string) {
	if p.reads[p.pid] == nil {
		p.reads[p.pid] = map[string]int{}
	}
	p.reads[p.pid][reading]++
}

func (p countedProcess) CreateTime() (int64, error) {
	p.count("CreateTime")
	return p.fakeProcess.CreateTime()
}

func (p countedProcess) Times() (*cpu.TimesStat, error) {
	p.count("Times")
	return p.fakeProcess.Times()
}

func (p countedProcess) MemoryInfo() (*process.MemoryInfoStat, error) {
	p.count("MemoryInfo")
	return p.fakeProcess.MemoryInfo()
}

func (p countedProcess) Name() (string, error) {
	p.count("Name")
	return p.fakeProcess.Name()
}

func (p countedProcess) Cmdline() (string, error) {
	p.count("Cmdline")
	return p.fakeProcess.Cmdline()
}

func (p countedProcess) Status() ([]string, error) {
	p.count("Status")
	return p.fakeProcess.Status()
}

func (p countedProcess) NumThreads() (int32, error) {
	p.count("NumThreads")
	return p.fakeProcess.NumThreads()
}

func (p countedProcess) Username() (string, error) {
	p.count("Username")
	return p.fakeProcess.Username()
}

func pidsOf(processes []*model.ServerProcess) []int32 {
	pids := make([]int32, 0, len(processes))
	for _, p := range processes {
		pids = append(pids, p.Pid)
	}
	return pids
}

// countedProcesses lists one countedProcess for each resident memory, PIDs
// 1, 2, 3 ..., each named process-<pid> unless nameErr says otherwise.
func countedProcesses(reads readCounts, nameErr map[int32]error, rssBytes ...uint64) []runningProcess {
	listed := make([]runningProcess, 0, len(rssBytes))
	for i, rss := range rssBytes {
		pid := int32(i + 1)
		listed = append(listed, countedProcess{
			fakeProcess: fakeProcess{
				pid:      pid,
				name:     fmt.Sprintf("process-%d", pid),
				nameErr:  nameErr[pid],
				rssBytes: rss,
			},
			reads: reads,
		})
	}
	return listed
}

// What ranks a process - its CPU time, start and resident memory - is read of
// every one; the rest only of the processes reported (#12457). Reading all of
// it of every process, to report the top 100, cost about 13 file reads a
// process every 30 seconds.
func TestGetServerProcessesReadsTheRestOfTheReportedProcessesAlone(t *testing.T) {
	cases := []struct {
		name     string
		nameErr  map[int32]error
		reported []int32
		named    []int32
	}{
		{
			name:     "every process can be named",
			reported: []int32{2, 5},
			named:    []int32{2, 5},
		},
		{
			// It is passed over for the next, which is read in its place.
			name:     "the top process cannot be named",
			nameErr:  map[int32]error{2: accessDenied},
			reported: []int32{5, 3},
			named:    []int32{2, 5, 3},
		},
	}

	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			resetProcessCPUReadings()
			cappingAt(t, 2)
			withTotalMemory(t, 1<<30, nil)
			reads := readCounts{}
			listingProcesses(t, countedProcesses(reads, c.nameErr, 100, 900, 500, 300, 700), nil)

			reported := pidsOf(GetServerProcesses())

			if fmt.Sprint(reported) != fmt.Sprint(c.reported) {
				t.Fatalf("reported %v, want %v: the top 2 by resident memory", reported, c.reported)
			}
			wanted := func(pids []int32, pid int32) int {
				for _, p := range pids {
					if p == pid {
						return 1
					}
				}
				return 0
			}
			for pid := int32(1); pid <= 5; pid++ {
				for _, reading := range []string{"CreateTime", "Times", "MemoryInfo"} {
					if got := reads.of(pid, reading); got != 1 {
						t.Errorf("process %d: %s read %d times, want once, as of every process", pid, reading, got)
					}
				}
				if got, want := reads.of(pid, "Name"), wanted(c.named, pid); got != want {
					t.Errorf("process %d: Name read %d times, want %d", pid, got, want)
				}
				for _, reading := range []string{"Cmdline", "Status", "NumThreads", "Username"} {
					if got, want := reads.of(pid, reading), wanted(c.reported, pid); got != want {
						t.Errorf("process %d: %s read %d times, want %d", pid, reading, got, want)
					}
				}
			}
		})
	}
}

// The top processes are the ones that used the most CPU since the previous
// collection, before the ones with the most memory.
func TestGetServerProcessesReportsTheProcessesThatUsedTheMostCPUFirst(t *testing.T) {
	resetProcessCPUReadings()
	cappingAt(t, 2)
	withTotalMemory(t, 1<<30, nil)
	collect := func(cpuSeconds ...float64) []int32 {
		listed := make([]runningProcess, 0, len(cpuSeconds))
		for i, seconds := range cpuSeconds {
			listed = append(listed, fakeProcess{
				pid:        int32(i + 1),
				name:       fmt.Sprintf("process-%d", i+1),
				rssBytes:   uint64(1000 - i),
				cpuSeconds: seconds,
			})
		}
		listingProcesses(t, listed, nil)
		return pidsOf(GetServerProcesses())
	}

	// Nothing to compare with yet: the most memory.
	if first := collect(10, 10, 10, 10); fmt.Sprint(first) != "[1 2]" {
		t.Fatalf("first collection reported %v, want [1 2]: by resident memory", first)
	}
	time.Sleep(10 * time.Millisecond)
	if second := collect(10, 10.5, 40, 10); fmt.Sprint(second) != "[3 2]" {
		t.Fatalf("second collection reported %v, want [3 2]: the two that used CPU since the first, the busier first", second)
	}
}

// A process's memory percent is its resident memory over the host's memory,
// which is read once a collection: gopsutil's Process.MemoryPercent read it
// again for every process.
func TestGetServerProcessesReadsTheHostsMemoryOncePerCollection(t *testing.T) {
	resetProcessCPUReadings()
	reads := withTotalMemory(t, 4096, nil)
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 1, name: "a", rssBytes: 1024},
		fakeProcess{pid: 2, name: "b", rssBytes: 2048},
		fakeProcess{pid: 3, name: "c", rssBytes: 3072},
	}, nil)

	processes := GetServerProcesses()

	if *reads != 1 {
		t.Errorf("the host's memory was read %d times, want once", *reads)
	}
	for pid, percent := range map[int32]float32{1: 25, 2: 50, 3: 75} {
		if got := listedProcess(t, processes, pid).MemoryPercent; got != percent {
			t.Errorf("process %d: memory %v%%, want %v%%", pid, got, percent)
		}
	}
}

func TestGetServerProcessesReportsTheRestWhenTheHostsMemoryCannotBeRead(t *testing.T) {
	resetProcessCPUReadings()
	withTotalMemory(t, 0, errors.New("could not read /proc/meminfo"))
	listingProcesses(t, []runningProcess{
		fakeProcess{pid: 1, name: "nginx", rssBytes: 1024},
	}, nil)

	nginx := listedProcess(t, GetServerProcesses(), 1)

	if nginx.MemoryPercent != 0 || nginx.MemoryBytes != 1024 || nginx.Threads != 4 {
		t.Errorf("got %+v, want its resident memory and threads, and no memory percent", *nginx)
	}
}
