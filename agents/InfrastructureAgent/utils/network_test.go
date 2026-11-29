package utils

import "testing"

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
