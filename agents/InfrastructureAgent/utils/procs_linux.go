//go:build linux

package utils

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"os/user"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/shirou/gopsutil/v4/cpu"
	"github.com/shirou/gopsutil/v4/host"
	"github.com/shirou/gopsutil/v4/process"
)

// On Linux the agent lists the processes from /proc itself, and reads each
// one's /proc/<pid>/stat once: the CPU time, start and resident memory that
// rank the processes are all in it, and so is the name. gopsutil's Process
// read that file for the start and again for the CPU time, statm for the
// memory, and the host's boot time (/proc/stat, or /proc/uptime in a
// container) with each of the first two. What only a reported process needs -
// its command line, status, threads and user - is read through gopsutil, of
// the reported processes alone, and a user's name is looked up once an hour,
// not again for every process (usernameOf).

// procRoot is /proc, or where HOST_PROC says the host's is, as gopsutil reads
// it.
func procRoot() string {
	if root := os.Getenv("HOST_PROC"); root != "" {
		return root
	}
	return "/proc"
}

// pageSize is the size of a memory page: stat counts resident memory in pages.
var pageSize = uint64(os.Getpagesize())

// clockTicks is how many clock ticks a second has: stat counts CPU time, and
// when a process started, in ticks. gopsutil reads it from the system.
func clockTicks() uint64 {
	if ticks := uint64(cpu.ClocksPerSec); ticks > 0 {
		return ticks
	}
	return 100
}

// procStat is what the agent reads of a process's /proc/<pid>/stat.
type procStat struct {
	// comm: the command name, which the kernel cuts to 15 bytes.
	comm string
	// utime and stime: the clock ticks the process has spent on a CPU, in
	// user and in kernel mode.
	userTicks, systemTicks float64
	// starttime: the clock ticks after boot the process started.
	startTicks uint64
	// rss: its resident memory, in pages.
	residentPages uint64
}

// parseProcStat reads a /proc/<pid>/stat line (proc(5)). The command name is
// between the first "(" and the last ")": it may hold spaces and parentheses
// of its own.
func parseProcStat(content []byte) (procStat, error) {
	open := bytes.IndexByte(content, '(')
	end := bytes.LastIndexByte(content, ')')
	if open < 0 || end < open || end+2 > len(content) {
		return procStat{}, errors.New("malformed stat file: no command name")
	}
	// The fields after the name: proc(5) numbers them from 3, the state.
	fields := strings.Fields(string(content[end+2:]))
	if len(fields) < 24-2 {
		return procStat{}, fmt.Errorf("malformed stat file: %d fields after the command name, want at least 22", len(fields))
	}
	field := func(number int) string {
		return fields[number-3]
	}

	stat := procStat{comm: string(content[open+1 : end])}
	var err error
	if stat.userTicks, err = strconv.ParseFloat(field(14), 64); err != nil {
		return procStat{}, err
	}
	if stat.systemTicks, err = strconv.ParseFloat(field(15), 64); err != nil {
		return procStat{}, err
	}
	if stat.startTicks, err = strconv.ParseUint(field(22), 10, 64); err != nil {
		return procStat{}, err
	}
	if stat.residentPages, err = strconv.ParseUint(field(24), 10, 64); err != nil {
		return procStat{}, err
	}
	return stat, nil
}

// procfsProcess is a process the agent reads from /proc: its stat, and
// gopsutil's Process for what only a reported process needs.
type procfsProcess struct {
	pid      int32
	statPath string
	// The host's boot time, in seconds since the epoch: the process started
	// startTicks after it.
	bootTime uint64

	statRead bool
	stat     procStat
	statErr  error

	process *process.Process
}

// readStat reads the process's stat the first time it is asked for, when the
// process is ranked. A process that has exited since /proc was listed has
// none: it is not reported, as its name cannot be read either.
func (p *procfsProcess) readStat() (procStat, error) {
	if !p.statRead {
		p.statRead = true
		content, err := os.ReadFile(p.statPath)
		if err == nil {
			p.stat, err = parseProcStat(content)
		}
		p.statErr = err
	}
	return p.stat, p.statErr
}

func (p *procfsProcess) PID() int32 {
	return p.pid
}

// CreateTime is when the process started, in milliseconds since the epoch,
// worked out as gopsutil works it out.
func (p *procfsProcess) CreateTime() (int64, error) {
	stat, err := p.readStat()
	if err != nil {
		return 0, err
	}
	return int64(stat.startTicks*1000/clockTicks() + p.bootTime*1000), nil
}

func (p *procfsProcess) Times() (*cpu.TimesStat, error) {
	stat, err := p.readStat()
	if err != nil {
		return nil, err
	}
	ticks := float64(clockTicks())
	return &cpu.TimesStat{
		CPU:    "cpu",
		User:   stat.userTicks / ticks,
		System: stat.systemTicks / ticks,
	}, nil
}

// MemoryInfo is the process's resident memory, its RSS alone: stat's rss, the
// count statm - where gopsutil reads it - gives too.
func (p *procfsProcess) MemoryInfo() (*process.MemoryInfoStat, error) {
	stat, err := p.readStat()
	if err != nil {
		return nil, err
	}
	return &process.MemoryInfoStat{RSS: stat.residentPages * pageSize}, nil
}

// Name is stat's command name, which /proc/<pid>/comm - where gopsutil reads
// it - holds too. A name of 15 bytes may have been cut short, and gopsutil then
// reads the whole of it from the process's status and command line.
func (p *procfsProcess) Name() (string, error) {
	if stat, err := p.readStat(); err == nil && stat.comm != "" && len(stat.comm) < 15 {
		return stat.comm, nil
	}
	return p.gopsutilProcess().Name()
}

// commName is stat's command name, which Name gives as it is when shorter than
// 15 bytes (commNamer): what a monitor's process filters name is looked for in
// it before anything more is read (#12655).
func (p *procfsProcess) commName() (string, bool, bool) {
	stat, err := p.readStat()
	if err != nil || stat.comm == "" {
		return "", false, false
	}
	return stat.comm, len(stat.comm) < 15, true
}

func (p *procfsProcess) Cmdline() (string, error) {
	return p.gopsutilProcess().Cmdline()
}

func (p *procfsProcess) Status() ([]string, error) {
	return p.gopsutilProcess().Status()
}

func (p *procfsProcess) NumThreads() (int32, error) {
	return p.gopsutilProcess().NumThreads()
}

// Username is the user of the process's real uid, as gopsutil's is, from the
// cache of user names (usernameOf).
func (p *procfsProcess) Username() (string, error) {
	uids, err := p.gopsutilProcess().Uids()
	if err != nil {
		return "", err
	}
	if len(uids) == 0 {
		return "", nil
	}
	return usernameOf(uids[0])
}

// gopsutilProcess is the process as gopsutil reads it, made when a reported
// process first needs it. Not process.NewProcess, which reads the stat again.
func (p *procfsProcess) gopsutilProcess() *process.Process {
	if p.process == nil {
		p.process = &process.Process{Pid: p.pid}
	}
	return p.process
}

// processID is the PID an entry of /proc names, if it names one.
func processID(name string) (int32, bool) {
	if name == "" || strings.Trim(name, "0123456789") != "" {
		return 0, false
	}
	pid, err := strconv.ParseInt(name, 10, 32)
	if err != nil || pid <= 0 {
		return 0, false
	}
	return int32(pid), true
}

// listProcesses lists the processes running now, by PID, as gopsutil lists
// them. It is a variable so tests can list processes of their own.
var listProcesses = func() ([]runningProcess, error) {
	root := procRoot()
	directory, err := os.Open(root)
	if err != nil {
		return nil, err
	}
	names, err := directory.Readdirnames(-1)
	_ = directory.Close()
	if err != nil {
		return nil, err
	}

	pids := make([]int32, 0, len(names))
	for _, name := range names {
		if pid, ok := processID(name); ok {
			pids = append(pids, pid)
		}
	}
	sort.Slice(pids, func(i, j int) bool {
		return pids[i] < pids[j]
	})

	// The host's boot time, read once a collection: gopsutil read it for every
	// process, twice. One that cannot be read counts as 0, as it did there.
	bootTime, _ := host.BootTime()

	listed := make([]runningProcess, 0, len(pids))
	for _, pid := range pids {
		listed = append(listed, &procfsProcess{
			pid:      pid,
			statPath: filepath.Join(root, strconv.Itoa(int(pid)), "stat"),
			bootTime: bootTime,
		})
	}
	return listed, nil
}

// usernameTTL is how long a uid's user name is kept before it is looked up
// again: a user renamed in /etc/passwd shows within the hour.
const usernameTTL = time.Hour

// maxCachedUsernames bounds the cache: one that grows past it starts again.
const maxCachedUsernames = 4096

type cachedUsername struct {
	name string
	// The lookup's error when the uid has no user, which is kept too: such a
	// uid is not looked for again in every collection.
	err error
	at  time.Time
}

var (
	usernamesMu sync.Mutex
	usernames   = map[uint32]cachedUsername{}

	// lookupUserID looks a uid's user up: in /etc/passwd, whole, when the
	// agent is built without cgo, as it is released. A variable so tests
	// can count the lookups.
	lookupUserID = user.LookupId
	// usernamesNow is the cache's clock, which tests move on.
	usernamesNow = time.Now
)

// usernameOf is the name of uid's user, as gopsutil's Process.Username looks
// it up, from a cache: gopsutil looked it up again for every process.
func usernameOf(uid uint32) (string, error) {
	usernamesMu.Lock()
	defer usernamesMu.Unlock()

	now := usernamesNow()
	if cached, ok := usernames[uid]; ok && now.Sub(cached.at) < usernameTTL {
		return cached.name, cached.err
	}

	found, err := lookupUserID(strconv.FormatUint(uint64(uid), 10))
	var unknown user.UnknownUserIdError
	if err != nil && !errors.As(err, &unknown) {
		// /etc/passwd could not be read: looked up again next time.
		return "", err
	}

	if len(usernames) >= maxCachedUsernames {
		usernames = map[uint32]cachedUsername{}
	}
	cached := cachedUsername{err: err, at: now}
	if err == nil {
		cached.name = found.Username
	}
	usernames[uid] = cached
	return cached.name, cached.err
}
