package utils

import (
	"log/slog"
	"oneuptime-infrastructure-agent/model"
	"os"
	"regexp"
	"strconv"
	"strings"

	"github.com/shirou/gopsutil/v4/net"
)

const (
	procNetSockstatPath  = "/proc/net/sockstat"
	procNetSockstat6Path = "/proc/net/sockstat6"
	procNetSnmpPath      = "/proc/net/snmp"
)

// parseSockstatInUse extracts the integer value immediately following "inuse"
// on a line with the given prefix (e.g. "TCP:", "UDP:", "TCP6:", "UDP6:").
func parseSockstatInUse(content string, prefix string) (int, bool) {
	for _, line := range strings.Split(content, "\n") {
		fields := strings.Fields(line)
		if len(fields) < 3 || fields[0] != prefix {
			continue
		}
		for i := 1; i+1 < len(fields); i += 2 {
			if fields[i] == "inuse" {
				val, err := strconv.Atoi(fields[i+1])
				if err == nil && val >= 0 {
					return val, true
				}
			}
		}
	}
	return 0, false
}

// parseSnmpCurrEstab reads the Tcp CurrEstab counter from /proc/net/snmp.
func parseSnmpCurrEstab(content string) (int, bool) {
	lines := strings.Split(content, "\n")
	for i := 0; i+1 < len(lines); i++ {
		if !strings.HasPrefix(lines[i], "Tcp:") || !strings.HasPrefix(lines[i+1], "Tcp:") {
			continue
		}
		headers := strings.Fields(lines[i])
		values := strings.Fields(lines[i+1])
		if len(headers) != len(values) {
			continue
		}
		for idx, h := range headers {
			if h == "CurrEstab" {
				val, err := strconv.Atoi(values[idx])
				if err == nil && val >= 0 {
					return val, true
				}
			}
		}
	}
	return 0, false
}

// parseProcSocketCounts computes O(1) inet socket totals and established TCP
// counts from Linux's /proc/net/sockstat, /proc/net/sockstat6 and /proc/net/snmp
// without walking /proc/<pid>/fd/* across every process on the host.
func parseProcSocketCounts(sockstat string, sockstat6 string, snmp string) (total int, established int, ok bool) {
	var found bool
	if n, matched := parseSockstatInUse(sockstat, "TCP:"); matched {
		total += n
		found = true
	}
	if n, matched := parseSockstatInUse(sockstat, "UDP:"); matched {
		total += n
		found = true
	}
	if n, matched := parseSockstatInUse(sockstat6, "TCP6:"); matched {
		total += n
		found = true
	}
	if n, matched := parseSockstatInUse(sockstat6, "UDP6:"); matched {
		total += n
		found = true
	}
	if !found {
		return 0, 0, false
	}

	if estab, matched := parseSnmpCurrEstab(snmp); matched {
		established = estab
	}
	return total, established, true
}

func readProcSocketCounts() (total int, established int, ok bool) {
	rawSockstat, err := os.ReadFile(procNetSockstatPath)
	if err != nil {
		return 0, 0, false
	}
	rawSockstat6, _ := os.ReadFile(procNetSockstat6Path)
	rawSnmp, _ := os.ReadFile(procNetSnmpPath)
	return parseProcSocketCounts(string(rawSockstat), string(rawSockstat6), string(rawSnmp))
}

// The interfaces the agent leaves out (#12453): loopback, and the interfaces
// the host gives its containers, pods and VMs, and the bridges, tunnels and
// overlays they hang off. A Docker host with 100 containers carries 100
// veths, a Kubernetes node one a pod, each renamed when its container
// restarts: 6 metric rows a report each on the server, new series at every
// restart, and traffic the host's own interface counts again, so the totals
// counted it twice or more.
//
// The same two patterns as every host collector config OneUptime hands out
// (HOST_COLLECTOR_EXCLUDED_INTERFACES in
// packages/Common/Utils/HostCollector/HostCollectorDefaultConfig.ts, which
// names each one; its test holds these equal to it): whole names, then
// starts of names.
const (
	virtualInterfaceNames    = `^(lo[0-9]*|cbr0|[0-9a-f]{15})$`
	virtualInterfacePrefixes = `^(veth|docker|br-|podman|cni|cali|tunl|vxlan|flannel|eni|azv|gke|lxc|cilium_|genev_sys|ovs-|ovn-|kube-ipvs|kube-bridge|weave|virbr|vnet|tap)`
)

var virtualInterface = regexp.MustCompile(virtualInterfaceNames + "|" + virtualInterfacePrefixes)

// isVirtualInterface reports whether an interface is one the agent leaves out.
func isVirtualInterface(name string) bool {
	return virtualInterface.MatchString(name)
}

// GetNetworkMetrics returns per-interface and aggregate network counters.
// Counters are cumulative since boot — the backend or UI computes deltas/rates.
func GetNetworkMetrics() *model.NetworkMetrics {
	perInterface, err := net.IOCounters(true)
	if err != nil {
		slog.Warn("Failed to fetch per-interface network counters", "error", err)
		return nil
	}

	metrics := networkMetricsFrom(perInterface)

	// Prefer O(1) /proc/net/sockstat + /proc/net/snmp on Linux instead of
	// scanning /proc/<pid>/fd/* across every process. Fall back to
	// net.Connections("inet") on non-Linux hosts or when /proc is unavailable.
	if total, established, ok := readProcSocketCounts(); ok {
		metrics.ConnectionsTotal = total
		metrics.ConnectionsEstablished = established
	} else if conns, err := net.Connections("inet"); err == nil {
		metrics.ConnectionsTotal = len(conns)
		for _, c := range conns {
			switch c.Status {
			case "ESTABLISHED":
				metrics.ConnectionsEstablished++
			case "LISTEN":
				metrics.ConnectionsListen++
			}
		}
	}

	return metrics
}

// networkMetricsFrom turns each interface's counters into the report's
// interfaces and totals, leaving out the virtual interfaces and the ones
// that have carried nothing.
func networkMetricsFrom(perInterface []net.IOCountersStat) *model.NetworkMetrics {
	metrics := &model.NetworkMetrics{}

	for _, c := range perInterface {
		if isVirtualInterface(c.Name) {
			continue
		}
		// Skip down interfaces with zero traffic so the payload stays lean.
		if c.BytesRecv == 0 && c.BytesSent == 0 && c.PacketsRecv == 0 && c.PacketsSent == 0 {
			continue
		}

		iface := &model.NetworkInterfaceMetrics{
			InterfaceName:   c.Name,
			BytesReceived:   c.BytesRecv,
			BytesSent:       c.BytesSent,
			PacketsReceived: c.PacketsRecv,
			PacketsSent:     c.PacketsSent,
			ErrorsIn:        c.Errin,
			ErrorsOut:       c.Errout,
			DropsIn:         c.Dropin,
			DropsOut:        c.Dropout,
		}
		metrics.Interfaces = append(metrics.Interfaces, iface)

		metrics.TotalBytesReceived += c.BytesRecv
		metrics.TotalBytesSent += c.BytesSent
		metrics.TotalPacketsReceived += c.PacketsRecv
		metrics.TotalPacketsSent += c.PacketsSent
	}

	return metrics
}
