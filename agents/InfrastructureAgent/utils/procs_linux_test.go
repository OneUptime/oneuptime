//go:build linux

package utils

import (
	"encoding/binary"
	"errors"
	"fmt"
	"os"
	"os/user"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/shirou/gopsutil/v4/cpu"
	"github.com/shirou/gopsutil/v4/process"
	"golang.org/x/sys/unix"
)

func TestParseProcStat(t *testing.T) {
	// A command name with spaces and parentheses of its own, as tmux's.
	line := "4242 (tmux: server (1)) S 1 4242 4242 0 -1 4194560 2154 0 0 0 731 252 0 0 20 0 1 0 98765 9318400 1234 18446744073709551615 1 1 0 0 0 0 0 3670016 134433281 0 0 0 17 3 0 0 0 0 0 0 0 0 0 0 0 0 0\n"

	stat, err := parseProcStat([]byte(line))
	if err != nil {
		t.Fatalf("parseProcStat: %v", err)
	}
	want := procStat{comm: "tmux: server (1)", userTicks: 731, systemTicks: 252, startTicks: 98765, residentPages: 1234}
	if stat != want {
		t.Errorf("got %+v, want %+v", stat, want)
	}

	for _, malformed := range []string{
		"",
		"4242 tmux S 1 4242",
		"4242 (tmux) S 1 4242 4242 0 -1",
		"4242 (tmux) S 1 4242 4242 0 -1 4194560 2154 0 0 0 seven 252 0 0 20 0 1 0 98765 9318400 1234",
	} {
		if _, err := parseProcStat([]byte(malformed)); err == nil {
			t.Errorf("parseProcStat(%q) read it", malformed)
		}
	}
}

// syntheticProcess is a process of a synthetic /proc.
type syntheticProcess struct {
	pid  int32
	comm string
	// The name status gives: comm, unless the kernel cut it short.
	statusName    string
	cmdline       []string
	uid           int
	threads       int
	userTicks     int
	systemTicks   int
	startTicks    int
	residentPages int
}

// writeSyntheticProc writes a /proc of the processes, laid out as Linux lays
// it out, and the host files gopsutil reads with them, into a new directory.
func writeSyntheticProc(t testing.TB, processes []syntheticProcess) string {
	t.Helper()
	root := t.TempDir()
	write := func(name, content string) {
		if err := os.WriteFile(filepath.Join(root, name), []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write("stat", "cpu  4705 356 584 3699 23 23 0 0 0 0\nbtime 1767225600\nprocesses 26442\n")
	write("uptime", "123456.78 234567.89\n")
	write("meminfo", "MemTotal:       16384000 kB\nMemFree:         8192000 kB\nMemAvailable:   12288000 kB\nBuffers:           10240 kB\nCached:          2048000 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\n")
	// Not a process.
	if err := os.Mkdir(filepath.Join(root, "sys"), 0o755); err != nil {
		t.Fatal(err)
	}

	for _, p := range processes {
		directory := strconv.Itoa(int(p.pid))
		if err := os.Mkdir(filepath.Join(root, directory), 0o755); err != nil {
			t.Fatal(err)
		}
		statusName := p.statusName
		if statusName == "" {
			statusName = p.comm
		}
		write(directory+"/comm", p.comm+"\n")
		write(directory+"/cmdline", strings.Join(p.cmdline, "\x00")+"\x00")
		write(directory+"/stat", fmt.Sprintf(
			"%d (%s) S 1 %d %d 0 -1 4194560 2154 0 0 0 %d %d 0 0 20 0 %d 0 %d %d %d 18446744073709551615 1 1 0 0 0 0 0 3670016 134433281 0 0 0 17 3 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
			p.pid, p.comm, p.pid, p.pid, p.userTicks, p.systemTicks, p.threads, p.startTicks, 4096*(p.residentPages+100), p.residentPages,
		))
		write(directory+"/statm", fmt.Sprintf("%d %d 50 10 0 %d 0\n", p.residentPages+100, p.residentPages, p.residentPages/2))
		write(directory+"/status", fmt.Sprintf(
			"Name:\t%s\nUmask:\t0022\nState:\tS (sleeping)\nTgid:\t%d\nNgid:\t0\nPid:\t%d\nPPid:\t1\nTracerPid:\t0\nUid:\t%d\t%d\t%d\t%d\nGid:\t%d\t%d\t%d\t%d\nFDSize:\t64\nGroups:\t%d\nVmRSS:\t%d kB\nThreads:\t%d\nvoluntary_ctxt_switches:\t150\nnonvoluntary_ctxt_switches:\t7\n",
			statusName, p.pid, p.pid, p.uid, p.uid, p.uid, p.uid, p.uid, p.uid, p.uid, p.uid, p.uid, p.residentPages*4, p.threads,
		))
	}
	return root
}

// manySyntheticProcesses is count processes, PIDs from 1000, each with less
// resident memory than the one before, so that they rank in PID order.
func manySyntheticProcesses(count int) []syntheticProcess {
	processes := make([]syntheticProcess, 0, count)
	for i := 0; i < count; i++ {
		pid := int32(1000 + i)
		processes = append(processes, syntheticProcess{
			pid:           pid,
			comm:          fmt.Sprintf("worker-%d", pid),
			cmdline:       []string{fmt.Sprintf("/usr/bin/worker-%d", pid), "--serve"},
			uid:           []int{0, 65534}[i%2],
			threads:       1 + i%8,
			userTicks:     100 + i,
			systemTicks:   50 + i,
			startTicks:    1000 + 10*i,
			residentPages: 10*count - i,
		})
	}
	return processes
}

func cpuSecondsOf(times *cpu.TimesStat, err error) (float64, error) {
	if err != nil {
		return 0, err
	}
	return times.User + times.System, nil
}

func residentBytesOf(memory *process.MemoryInfoStat, err error) (uint64, error) {
	if err != nil {
		return 0, err
	}
	return memory.RSS, nil
}

// What the agent reads of a process from /proc itself is what gopsutil read
// of it.
func TestProcfsProcessesReadWhatGopsutilReads(t *testing.T) {
	processes := append(manySyntheticProcesses(3),
		// Cut short at the kernel's 15 bytes: the whole name is in the command line.
		syntheticProcess{
			pid: 2001, comm: "a-very-long-pro", cmdline: []string{"/opt/app/a-very-long-process-name", "--x"},
			threads: 3, userTicks: 7, systemTicks: 3, startTicks: 400, residentPages: 77,
		},
		// Spaces and parentheses in the name, which stat holds as they are.
		syntheticProcess{
			pid: 2002, comm: "my (odd) name", cmdline: []string{"odd"},
			uid: 65534, threads: 1, userTicks: 1, systemTicks: 1, startTicks: 5, residentPages: 3,
		},
	)
	t.Setenv("HOST_PROC", writeSyntheticProc(t, processes))

	listed, err := listProcesses()
	if err != nil {
		t.Fatalf("listProcesses: %v", err)
	}

	// Inside a container gopsutil works the boot time out from /proc/uptime
	// and the clock, a whole second at a time, so it can move on by a second
	// between the listing, which reads it once, and gopsutil's own read.
	for _, p := range listed {
		ourStart, err := p.CreateTime()
		theirStart, theirErr := (&process.Process{Pid: p.PID()}).CreateTime()
		if err != nil || theirErr != nil || ourStart-theirStart < -2000 || ourStart-theirStart > 2000 {
			t.Errorf("process %d: started at %d (%v), gopsutil's %d (%v)", p.PID(), ourStart, err, theirStart, theirErr)
		}
	}

	pids, err := process.Pids()
	if err != nil {
		t.Fatalf("process.Pids: %v", err)
	}
	if fmt.Sprint(pidsOfListed(listed)) != fmt.Sprint(pids) {
		t.Fatalf("listed %v, want gopsutil's %v", pidsOfListed(listed), pids)
	}

	for _, p := range listed {
		theirs := &process.Process{Pid: p.PID()}
		same := func(what string, ours, gopsutils any, oursErr, gopsutilsErr error) {
			t.Helper()
			if oursErr != nil || gopsutilsErr != nil || fmt.Sprint(ours) != fmt.Sprint(gopsutils) {
				t.Errorf("process %d: %s %v (%v), gopsutil's %v (%v)", p.PID(), what, ours, oursErr, gopsutils, gopsutilsErr)
			}
		}

		ourCPU, ourErr := cpuSecondsOf(p.Times())
		theirCPU, theirErr := cpuSecondsOf(theirs.Times())
		same("CPU seconds", ourCPU, theirCPU, ourErr, theirErr)
		ourMemory, ourErr := residentBytesOf(p.MemoryInfo())
		theirMemory, theirErr := residentBytesOf(theirs.MemoryInfo())
		same("resident bytes", ourMemory, theirMemory, ourErr, theirErr)
		ourName, ourErr := p.Name()
		theirName, theirErr := theirs.Name()
		same("name", ourName, theirName, ourErr, theirErr)
		ourCmdline, ourErr := p.Cmdline()
		theirCmdline, theirErr := theirs.Cmdline()
		same("command line", ourCmdline, theirCmdline, ourErr, theirErr)
		ourStatus, ourErr := p.Status()
		theirStatus, theirErr := theirs.Status()
		same("status", ourStatus, theirStatus, ourErr, theirErr)
		ourThreads, ourErr := p.NumThreads()
		theirThreads, theirErr := theirs.NumThreads()
		same("threads", ourThreads, theirThreads, ourErr, theirErr)
		ourUser, ourErr := p.Username()
		theirUser, theirErr := theirs.Username()
		same("user", ourUser, theirUser, ourErr, theirErr)
	}

	if name, _ := listedByPID(t, listed, 2001).Name(); name != "a-very-long-process-name" {
		t.Errorf("the long name was read as %q", name)
	}
}

func pidsOfListed(listed []runningProcess) []int32 {
	pids := make([]int32, 0, len(listed))
	for _, p := range listed {
		pids = append(pids, p.PID())
	}
	return pids
}

func listedByPID(t *testing.T, listed []runningProcess, pid int32) runningProcess {
	t.Helper()
	for _, p := range listed {
		if p.PID() == pid {
			return p
		}
	}
	t.Fatalf("process %d is not listed", pid)
	return nil
}

// A process that exits between the listing and its reading is not reported:
// its name cannot be read either.
func TestGetServerProcessesLeavesOutAProcessThatHasExited(t *testing.T) {
	resetProcessCPUReadings()
	root := writeSyntheticProc(t, manySyntheticProcesses(2))
	t.Setenv("HOST_PROC", root)
	listed, err := listProcesses()
	if err != nil {
		t.Fatalf("listProcesses: %v", err)
	}
	if err := os.RemoveAll(filepath.Join(root, "1000")); err != nil {
		t.Fatal(err)
	}
	listingProcesses(t, listed, nil)

	if pids := pidsOf(GetServerProcesses()); fmt.Sprint(pids) != "[1001]" {
		t.Errorf("reported %v, want only the process still running", pids)
	}
}

// usersLookedUp makes lookupUserID count its lookups of each uid, and the
// cache's clock read now, until the test ends.
func usersLookedUp(t *testing.T, now *time.Time, lookup func(uid string) (*user.User, error)) map[string]int {
	t.Helper()
	lookups := map[string]int{}
	previousLookup, previousNow := lookupUserID, usernamesNow
	lookupUserID = func(uid string) (*user.User, error) {
		lookups[uid]++
		return lookup(uid)
	}
	usernamesNow = func() time.Time {
		return *now
	}
	resetUsernames := func() {
		usernamesMu.Lock()
		usernames = map[uint32]cachedUsername{}
		usernamesMu.Unlock()
	}
	resetUsernames()
	t.Cleanup(func() {
		lookupUserID, usernamesNow = previousLookup, previousNow
		resetUsernames()
	})
	return lookups
}

// gopsutil looked the user up again for every process, every 30 seconds, and
// without cgo each lookup read the whole of /etc/passwd.
func TestUsernameOfLooksEachUserUpOnceAnHour(t *testing.T) {
	now := time.Date(2026, 12, 3, 9, 0, 0, 0, time.UTC)
	readable := true
	lookups := usersLookedUp(t, &now, func(uid string) (*user.User, error) {
		if !readable {
			return nil, errors.New("open /etc/passwd: too many open files")
		}
		if uid == "1000" {
			return &user.User{Uid: uid, Username: "deploy"}, nil
		}
		id, _ := strconv.Atoi(uid)
		return nil, user.UnknownUserIdError(id)
	})

	for i := 0; i < 3; i++ {
		if name, err := usernameOf(1000); name != "deploy" || err != nil {
			t.Fatalf("usernameOf(1000) = %q, %v", name, err)
		}
		// A uid with no user stays unknown, and is not looked for again.
		if _, err := usernameOf(4242); err == nil {
			t.Fatalf("usernameOf(4242) found a user")
		}
	}
	if lookups["1000"] != 1 || lookups["4242"] != 1 {
		t.Fatalf("looked up %v, want each uid once", lookups)
	}

	now = now.Add(usernameTTL)
	if name, _ := usernameOf(1000); name != "deploy" || lookups["1000"] != 2 {
		t.Fatalf("an hour on: %q, looked up %d times, want deploy, looked up again", name, lookups["1000"])
	}

	// An /etc/passwd that cannot be read is no answer: it is read again the
	// next time.
	now = now.Add(usernameTTL)
	readable = false
	if _, err := usernameOf(1000); err == nil {
		t.Fatalf("usernameOf(1000) answered without /etc/passwd")
	}
	readable = true
	if name, _ := usernameOf(1000); name != "deploy" || lookups["1000"] != 4 {
		t.Fatalf("once /etc/passwd could be read again: %q, looked up %d times, want deploy, 4", name, lookups["1000"])
	}
}

// countOpens counts, with inotify, the files collect opens in the watched
// directories, and the watched directories and files themselves.
func countOpens(t testing.TB, watched []string, collect func()) int {
	t.Helper()
	fd, err := unix.InotifyInit1(unix.IN_CLOEXEC)
	if err != nil {
		t.Skipf("inotify is not available: %v", err)
	}
	defer unix.Close(fd)

	marker := filepath.Join(t.TempDir(), "collected")
	if err := os.WriteFile(marker, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	markerWatch, err := unix.InotifyAddWatch(fd, marker, unix.IN_OPEN)
	if err != nil {
		t.Skipf("cannot watch %s: %v", marker, err)
	}
	for _, path := range watched {
		// Closes too: inotify merges an event into an identical one still
		// queued, so a file opened twice in a row would count once.
		if _, err := unix.InotifyAddWatch(fd, path, unix.IN_OPEN|unix.IN_CLOSE_NOWRITE); err != nil {
			t.Skipf("cannot watch %s: %v", path, err)
		}
	}

	counted := make(chan int, 1)
	go func() {
		opens := 0
		buffer := make([]byte, 1<<16)
		for {
			n, err := unix.Read(fd, buffer)
			if errors.Is(err, unix.EINTR) {
				continue
			}
			if err != nil || n <= 0 {
				counted <- -1
				return
			}
			for offset := 0; offset+unix.SizeofInotifyEvent <= n; {
				watch := int32(binary.NativeEndian.Uint32(buffer[offset:]))
				mask := binary.NativeEndian.Uint32(buffer[offset+4:])
				offset += unix.SizeofInotifyEvent + int(binary.NativeEndian.Uint32(buffer[offset+12:]))
				switch {
				case mask&unix.IN_Q_OVERFLOW != 0:
					counted <- -1
					return
				case watch == int32(markerWatch):
					counted <- opens
					return
				case mask&unix.IN_OPEN != 0:
					opens++
				}
			}
		}
	}()

	collect()
	// Opened after everything collect opened, so its event comes after
	// theirs.
	file, err := os.Open(marker)
	if err != nil {
		t.Fatal(err)
	}
	_ = file.Close()

	select {
	case opens := <-counted:
		if opens < 0 {
			t.Fatal("inotify's queue overflowed, or could not be read: the count would be short")
		}
		return opens
	case <-time.After(time.Minute):
		t.Fatal("inotify never reported the marker's open")
		return 0
	}
}

// watchedProc is every directory of a synthetic /proc, and /etc/passwd, which
// a user lookup reads.
func watchedProc(t testing.TB, root string) []string {
	t.Helper()
	watched := []string{root}
	entries, err := os.ReadDir(root)
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if entry.IsDir() {
			watched = append(watched, filepath.Join(root, entry.Name()))
		}
	}
	if _, err := os.Stat("/etc/passwd"); err == nil {
		watched = append(watched, "/etc/passwd")
	}
	return watched
}

// readAsBefore reads the processes as the agent read every process before
// #12457: process.Processes, which read each one's start, then all of each.
func readAsBefore(pids []int32) {
	for _, pid := range pids {
		// process.NewProcess, but for its check that the PID runs: none of
		// these synthetic processes does.
		p := &process.Process{Pid: pid}
		_, _ = p.CreateTime()
		_, _ = p.Name()
		_, _ = p.Cmdline()
		_, _ = p.CreateTime()
		_, _ = p.Times()
		_, _ = p.MemoryInfo()
		_, _ = p.MemoryPercent()
		_, _ = p.Status()
		_, _ = p.NumThreads()
		_, _ = p.Username()
	}
}

// opensAsBefore counts the files a collection opened before #12457, every
// process read in full. A few hundred processes are counted at a time:
// inotify queues 16,384 events, and these are 26 a process.
func opensAsBefore(t testing.TB, watched []string) int {
	t.Helper()
	var pids []int32
	opens := countOpens(t, watched, func() {
		pids, _ = process.Pids()
	})
	for start := 0; start < len(pids); start += 250 {
		batch := pids[start:min(start+250, len(pids))]
		opens += countOpens(t, watched, func() {
			readAsBefore(batch)
		})
	}
	return opens
}

// opensNow counts the files a collection opens now.
func opensNow(t testing.TB, watched []string) int {
	t.Helper()
	return countOpens(t, watched, func() {
		GetServerProcesses()
	})
}

func TestACollectionOpensUnderAFifthOfTheFilesItDid(t *testing.T) {
	root := writeSyntheticProc(t, manySyntheticProcesses(1000))
	t.Setenv("HOST_PROC", root)
	watched := watchedProc(t, root)

	// Each counted after a first collection.
	opensAsBefore(t, watched)
	before := opensAsBefore(t, watched)
	resetProcessCPUReadings()
	if reported := len(GetServerProcesses()); reported != maxReportedProcesses {
		t.Fatalf("reported %d processes, want %d", reported, maxReportedProcesses)
	}
	now := opensNow(t, watched)

	t.Logf("a collection of 1,000 processes opened %d files before #12457, %d now", before, now)
	if now*5 > before {
		t.Errorf("a collection opened %d files, %d before: want under a fifth", now, before)
	}
}

// go test -run '^$' -bench ProcessCollection -benchmem ./utils times a
// collection of a synthetic /proc of 1,000 processes, as the agent collected
// before #12457 and as it collects now, and counts the files it opens.
func BenchmarkProcessCollection(b *testing.B) {
	root := writeSyntheticProc(b, manySyntheticProcesses(1000))
	b.Setenv("HOST_PROC", root)
	watched := watchedProc(b, root)

	b.Run("every process read in full, as before", func(b *testing.B) {
		for i := 0; i < b.N; i++ {
			pids, err := process.Pids()
			if err != nil {
				b.Fatal(err)
			}
			readAsBefore(pids)
		}
		b.StopTimer()
		b.ReportMetric(float64(opensAsBefore(b, watched)), "opens/op")
	})

	b.Run("the top 100 read in full", func(b *testing.B) {
		resetProcessCPUReadings()
		GetServerProcesses()
		b.ResetTimer()
		for i := 0; i < b.N; i++ {
			GetServerProcesses()
		}
		b.StopTimer()
		b.ReportMetric(float64(opensNow(b, watched)), "opens/op")
	})
}
