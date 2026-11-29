package main

import (
	"log/slog"
	"net/http"
	"net/url"
	"sync"
	"time"
)

// requestTimeout bounds every request the agent sends to OneUptime, from
// dialing to the last byte of the response body. Without it a server or proxy
// that takes the connection and never answers holds the request open forever:
// at startup that request is the secret key's verification, which the agent
// waits on before it schedules a single report. It stays below the 30s report
// interval.
var requestTimeout = 20 * time.Second

type httpClientKey struct {
	proxyURL string
	timeout  time.Duration
}

// pooledClients and pooledTransports reuse a single pooled *http.Client and
// *http.Transport per (proxyURL, timeout) instead of allocating a fresh
// transport on every 30s metrics tick (which otherwise leaks idle connections
// and forces a fresh TCP+TLS handshake on every report).
var (
	httpClientsMu    sync.Mutex
	pooledClients    = map[httpClientKey]*http.Client{}
	pooledTransports = map[string]*http.Transport{}
)

func getPooledProxyTransport(proxyUrl string) *http.Transport {
	if transport, ok := pooledTransports[proxyUrl]; ok {
		return transport
	}

	proxyURL, _ := url.Parse(proxyUrl)
	var transport *http.Transport
	if base, ok := http.DefaultTransport.(*http.Transport); ok && base != nil {
		transport = base.Clone()
	} else {
		transport = &http.Transport{
			MaxIdleConns:        100,
			MaxIdleConnsPerHost: 10,
			IdleConnTimeout:     90 * time.Second,
			TLSHandshakeTimeout: 10 * time.Second,
		}
	}
	transport.Proxy = http.ProxyURL(proxyURL)
	pooledTransports[proxyUrl] = transport
	slog.Info("Using proxy to send request:" + proxyUrl)
	return transport
}

// newHTTPClient returns a pooled client the agent sends requests to OneUptime
// with, through the proxy when there is one.
func newHTTPClient(proxyUrl string) *http.Client {
	key := httpClientKey{
		proxyURL: proxyUrl,
		timeout:  requestTimeout,
	}

	httpClientsMu.Lock()
	defer httpClientsMu.Unlock()

	if client, ok := pooledClients[key]; ok {
		return client
	}

	// The request carries the secret key, so it follows a redirect only on
	// the server it was sent to (redirect.go).
	client := &http.Client{Timeout: requestTimeout, CheckRedirect: sameServerRedirectsOnly}

	if proxyUrl != "" {
		client.Transport = getPooledProxyTransport(proxyUrl)
	}

	pooledClients[key] = client
	return client
}
