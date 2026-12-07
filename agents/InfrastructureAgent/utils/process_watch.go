package utils

import (
	"strconv"
	"strings"

	"oneuptime-infrastructure-agent/model"
)

// A report details at most 100 processes, the ones using the most CPU, then
// memory. A monitor's process filter judged on those alone read an idle
// nginx on a busy host as stopped, and its "Is Not Executing" fired for a
// process that was running (#12655).
//
// So OneUptime tells the agent what the monitor's filters name
// (model.WatchedProcesses), and the agent looks for those among every process
// it lists. A process it finds is reported with the 100, and the report says
// what the agent looked for. Looking costs nothing more for the PIDs, and on
// Linux nothing more for most names: the stat the agent already read of each
// process holds its name. Only a command line, or a name the kernel cut to 15
// bytes that a watched name starts with, is read for it - and only while a
// filter names one.

const (
	// maxWatchedValuesPerKind bounds what the agent looks for: each value
	// found adds a process to every report. OneUptime sends at most 50.
	maxWatchedValuesPerKind = 50
	// maxWatchedValueBytes bounds a value: a command line is reported, and
	// compared, cut to MaxProcessCmdlineBytes.
	maxWatchedValueBytes = 4096
)

// normalizedProcessValue is a name, command line or PID as a monitor's process
// filter compares it with its value: trimmed, in lower case.
func normalizedProcessValue(s string) string {
	return strings.ToLower(strings.TrimSpace(s))
}

// NormalizeWatchedProcesses is what the agent looks for of w: each value
// trimmed and in lower case, once, at most maxWatchedValuesPerKind of each
// kind. Nil for nil.
func NormalizeWatchedProcesses(w *model.WatchedProcesses) *model.WatchedProcesses {
	if w == nil {
		return nil
	}
	normalize := func(values []string) []string {
		kept := make([]string, 0, len(values))
		seen := make(map[string]bool, len(values))
		for _, value := range values {
			value = normalizedProcessValue(value)
			if value == "" || len(value) > maxWatchedValueBytes || seen[value] {
				continue
			}
			if len(kept) == maxWatchedValuesPerKind {
				break
			}
			seen[value] = true
			kept = append(kept, value)
		}
		return kept
	}
	return &model.WatchedProcesses{
		Names:    normalize(w.Names),
		Commands: normalize(w.Commands),
		PIDs:     normalize(w.PIDs),
	}
}

// commNamer is a listed process that tells its name without more being read
// of it, or how its name starts when the name is long: on Linux, the command
// name in the stat read to rank it, which the kernel cuts to 15 bytes
// (procs_linux.go).
type commNamer interface {
	// commName is the command name, whether it is the process's whole name,
	// and whether it could be read at all.
	commName() (name string, whole bool, read bool)
}

// watchSearch is what is still looked for: the values no process found so far
// has.
type watchSearch struct {
	names, commands, pids map[string]bool
}

func valueSet(values []string) map[string]bool {
	set := make(map[string]bool, len(values))
	for _, value := range values {
		set[value] = true
	}
	return set
}

// newWatchSearch looks for what watch names, but for the values the reported
// processes already have.
func newWatchSearch(watch *model.WatchedProcesses, reported []*model.ServerProcess) *watchSearch {
	search := &watchSearch{
		names:    valueSet(watch.Names),
		commands: valueSet(watch.Commands),
		pids:     valueSet(watch.PIDs),
	}
	for _, p := range reported {
		delete(search.names, normalizedProcessValue(p.Name))
		delete(search.commands, normalizedProcessValue(p.Command))
		delete(search.pids, strconv.Itoa(int(p.Pid)))
	}
	return search
}

func (s *watchSearch) done() bool {
	return len(s.names) == 0 && len(s.commands) == 0 && len(s.pids) == 0
}

// watchedValue is a value a process has, of the set it was looked for in.
type watchedValue struct {
	set   map[string]bool
	value string
}

// valuesOf is what p has of the values still looked for.
func (s *watchSearch) valuesOf(p runningProcess) []watchedValue {
	var found []watchedValue

	if len(s.pids) > 0 {
		if pid := strconv.Itoa(int(p.PID())); s.pids[pid] {
			found = append(found, watchedValue{s.pids, pid})
		}
	}

	if len(s.names) > 0 {
		if name, ok := s.nameOf(p); ok && s.names[name] {
			found = append(found, watchedValue{s.names, name})
		}
	}

	if len(s.commands) > 0 {
		if cmdline, err := p.Cmdline(); err == nil {
			command := normalizedProcessValue(truncateCmdline(cmdline, MaxProcessCmdlineBytes))
			if s.commands[command] {
				found = append(found, watchedValue{s.commands, command})
			}
		}
	}

	return found
}

// nameOf is p's name, normalized, when it may be one looked for. A name its
// stat holds whole is taken from there; one the kernel cut to 15 bytes is
// read whole, as the report names the process, only when a name looked for
// starts with it.
func (s *watchSearch) nameOf(p runningProcess) (string, bool) {
	if namer, ok := p.(commNamer); ok {
		comm, whole, read := namer.commName()
		if read {
			comm = normalizedProcessValue(comm)
			if whole {
				return comm, true
			}
			if !s.someNameStartsWith(comm) {
				return "", false
			}
		}
	}

	name, err := p.Name()
	if err != nil {
		return "", false
	}
	return normalizedProcessValue(name), true
}

func (s *watchSearch) someNameStartsWith(prefix string) bool {
	for name := range s.names {
		if strings.HasPrefix(name, prefix) {
			return true
		}
	}
	return false
}

// watchedProcesses are the processes of rest - the ones not reported - that
// have a value watch names, each reported as the top ones are: one process for
// each value, the first found, in rest's order.
func watchedProcesses(watch *model.WatchedProcesses, reported []*model.ServerProcess, rest []rankedProcess, totalMemory uint64) []*model.ServerProcess {
	if watch == nil || len(rest) == 0 {
		return nil
	}

	search := newWatchSearch(watch, reported)
	var found []*model.ServerProcess
	for _, r := range rest {
		if search.done() {
			break
		}
		values := search.valuesOf(r.process)
		if len(values) == 0 {
			continue
		}
		proc := reportedProcess(r, totalMemory)
		if proc == nil {
			// It could not be named, so it is not reported: another process
			// may still have the value.
			continue
		}
		found = append(found, proc)
		for _, v := range values {
			delete(v.set, v.value)
		}
	}
	return found
}
