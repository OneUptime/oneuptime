package utils

import (
	"reflect"
	"testing"

	"github.com/shirou/gopsutil/v4/net"
)

// The interfaces the host gives its containers, pods and VMs are left out
// (#12453), and so is loopback: each one is 6 rows a report on the server,
// renamed when its container restarts, and its traffic is counted again on
// the host's own interface.
func TestIsVirtualInterface(t *testing.T) {
	leftOut := []string{
		"lo", "lo0",
		"veth3f2a1b9", "docker0", "docker_gwbridge", "br-4c9d2e1f0a7b",
		"podman0", "cni-podman0", "cni0", "cbr0",
		"cali8e0b2d9f3a1", "tunl0", "vxlan.calico", "flannel.1",
		"eni5a1c3e7b9d2", "azv0f9e8d7c6b5", "gke2c4e6a8b0d1",
		"lxc9d8e7f6a5b4", "cilium_host",
		"3f2a1b9c8d7e6f5", "ovn-k8s-mp0", "ovs-system", "genev_sys_6081",
		"kube-ipvs0", "kube-bridge", "weave",
		"virbr0", "vnet3", "tap100i0",
	}
	for _, name := range leftOut {
		if !isVirtualInterface(name) {
			t.Errorf("isVirtualInterface(%q) = false, want true", name)
		}
	}

	measured := []string{
		"eth0", "ens5", "enp0s31f6", "eno1", "enX0", "en0",
		"wlan0", "wlp2s0", "bond0", "eth0.100", "ib0",
		"tun0", "wg0", "tailscale0", "vmbr0",
		"Ethernet", "Wi-Fi", "vEthernet (External)", "Loopback Pseudo-Interface 1",
		"3f2a1b9c8d7e6f", "3f2a1b9c8d7e6f5a", "lowpan0",
	}
	for _, name := range measured {
		if isVirtualInterface(name) {
			t.Errorf("isVirtualInterface(%q) = true, want false", name)
		}
	}
}

func TestNetworkMetricsFromLeavesOutVirtualInterfaces(t *testing.T) {
	counters := []net.IOCountersStat{
		{Name: "lo", BytesRecv: 9000, BytesSent: 9000, PacketsRecv: 90, PacketsSent: 90},
		{Name: "eth0", BytesRecv: 1000, BytesSent: 2000, PacketsRecv: 10, PacketsSent: 20, Errin: 1, Dropout: 2},
		{Name: "ens5", BytesRecv: 300, BytesSent: 400, PacketsRecv: 3, PacketsSent: 4},
		// Pods' and containers' traffic, which eth0 counts again.
		{Name: "veth3f2a1b9", BytesRecv: 700, BytesSent: 600, PacketsRecv: 7, PacketsSent: 6},
		{Name: "eni5a1c3e7b9d2", BytesRecv: 500, BytesSent: 500, PacketsRecv: 5, PacketsSent: 5},
		{Name: "lxc9d8e7f6a5b4", BytesRecv: 400, BytesSent: 400, PacketsRecv: 4, PacketsSent: 4},
		{Name: "azv0f9e8d7c6b5", BytesRecv: 300, BytesSent: 300, PacketsRecv: 3, PacketsSent: 3},
		{Name: "docker0", BytesRecv: 1300, BytesSent: 1200, PacketsRecv: 13, PacketsSent: 12},
		{Name: "3f2a1b9c8d7e6f5", BytesRecv: 200, BytesSent: 200, PacketsRecv: 2, PacketsSent: 2},
		// Down: nothing to report.
		{Name: "wlan0"},
	}

	metrics := networkMetricsFrom(counters)

	names := make([]string, 0, len(metrics.Interfaces))
	for _, iface := range metrics.Interfaces {
		names = append(names, iface.InterfaceName)
	}
	if !reflect.DeepEqual(names, []string{"eth0", "ens5"}) {
		t.Fatalf("interfaces = %v, want [eth0 ens5]", names)
	}
	if got := metrics.Interfaces[0]; got.ErrorsIn != 1 || got.DropsOut != 2 || got.BytesSent != 2000 {
		t.Errorf("eth0 = %+v, want its own counters", got)
	}
	if metrics.TotalBytesReceived != 1300 || metrics.TotalBytesSent != 2400 {
		t.Errorf("total bytes = %d received, %d sent; want 1300 and 2400, the host's own interfaces only",
			metrics.TotalBytesReceived, metrics.TotalBytesSent)
	}
	if metrics.TotalPacketsReceived != 13 || metrics.TotalPacketsSent != 24 {
		t.Errorf("total packets = %d received, %d sent; want 13 and 24",
			metrics.TotalPacketsReceived, metrics.TotalPacketsSent)
	}
}

func TestParseProcSocketCounts(t *testing.T) {
	sockstat := `sockets: used 358
TCP: inuse 38 orphan 0 tw 3 alloc 60 mem 0
UDP: inuse 8 mem 2553
UDPLITE: inuse 0
RAW: inuse 0
FRAG: inuse 0 memory 0
`
	sockstat6 := `TCP6: inuse 12
UDP6: inuse 4
UDPLITE6: inuse 0
RAW6: inuse 1
FRAG6: inuse 0 memory 0
`
	snmp := `Tcp: RtoAlgorithm RtoMin RtoMax MaxConn ActiveOpens PassiveOpens AttemptFails EstabResets CurrEstab InSegs OutSegs
Tcp: 1 200 120000 -1 100 50 1 2 27 1000 2000
`

	total, established, ok := parseProcSocketCounts(sockstat, sockstat6, snmp)
	if !ok {
		t.Fatal("expected parseProcSocketCounts to succeed")
	}
	if total != 62 {
		t.Errorf("total = %d, want 62 (38+8+12+4)", total)
	}
	if established != 27 {
		t.Errorf("established = %d, want 27", established)
	}

	if _, _, ok := parseProcSocketCounts("", "", ""); ok {
		t.Error("expected empty sockstat to report ok=false for safe fallback")
	}
}
