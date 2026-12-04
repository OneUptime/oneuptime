package main

import (
	"bytes"
	"compress/gzip"
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"math/rand"
	"net/http"
	"oneuptime-infrastructure-agent/model"
	"oneuptime-infrastructure-agent/utils"
	"os"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/go-co-op/gocron/v2"
)

// maxLoggedResponseBody is how much of a response that refuses the metrics is
// read into the log: enough to say what went wrong, and no more of a body
// that could be any length.
const maxLoggedResponseBody = 4 << 10

const (
	maxIngestBackoff       = 5 * time.Minute
	baseIngestBackoff      = 30 * time.Second
	baseClientErrorBackoff = 1 * time.Minute
	maxClientErrorBackoff  = 30 * time.Minute
	minRetryAfterBackoff   = time.Second
	maxRetryAfterJitter    = 15 * time.Second
	agentVersionHeader     = "X-OneUptime-Agent-Version"
)

// watchedProcessesRefresh is how often the agent asks OneUptime again what its
// monitor's process filters name (#12655): a filter added or changed is looked
// for among every process within this long. Variable so tests can wait less.
var watchedProcessesRefresh = 5 * time.Minute

// maxKeyCheckAnswer bounds how much of OneUptime's answer to the key check is
// read: the watched processes, at most 50 values of each kind.
const maxKeyCheckAnswer = 1 << 20

// watched is what the monitor's process filters name, as OneUptime last said
// when it checked the key: nil until it has said, or when it does not - a
// OneUptime from before #12655 answers with the status alone.
var watched atomic.Pointer[model.WatchedProcesses]

// watchedProcessesOf reads the watched processes from OneUptime's answer to the
// key check, or nil when it names none.
func watchedProcessesOf(body io.Reader) *model.WatchedProcesses {
	var answer struct {
		WatchedProcesses *model.WatchedProcesses `json:"watchedProcesses"`
	}
	if err := json.NewDecoder(io.LimitReader(body, maxKeyCheckAnswer)).Decode(&answer); err != nil {
		return nil
	}
	return utils.NormalizeWatchedProcesses(answer.WatchedProcesses)
}

// refreshWatchedProcesses asks OneUptime once what the monitor's process
// filters name. An answer that does not accept the key, or no answer, keeps
// what it last said: the reports say whether the key is refused.
func refreshWatchedProcesses(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string) {
	verification, _, names := askAboutSecretKey(ctx, secretKey, oneuptimeUrl, proxyUrl)
	if verification == keyAccepted {
		watched.Store(names)
	}
}

// currentAgentVersion returns the trimmed build version stamped via ldflags
// (or "dev" in unversioned builds). Empty string omits version metadata.
func currentAgentVersion() string {
	return strings.TrimSpace(version)
}

// startupJitterMax spreads simultaneous fleet starts across a random delay in
// [0, startupJitterMax) before the first 30s tick. Variable so tests can
// override it cleanly.
var startupJitterMax = 10 * time.Second

func randomStartupJitter() time.Duration {
	if startupJitterMax <= 0 {
		return 0
	}
	return time.Duration(rand.Int63n(int64(startupJitterMax)))
}

// parseRetryAfter parses an HTTP Retry-After header (delta-seconds or
// HTTP-date) clamped to [1s, 5m]. Returns 0 when absent or unparseable.
func parseRetryAfter(header string, now time.Time) time.Duration {
	raw := strings.TrimSpace(header)
	if raw == "" {
		return 0
	}
	if secs, err := strconv.Atoi(raw); err == nil {
		d := time.Duration(secs) * time.Second
		if d < minRetryAfterBackoff {
			return minRetryAfterBackoff
		}
		if d > maxIngestBackoff {
			return maxIngestBackoff
		}
		return d
	}
	if parsed, err := http.ParseTime(raw); err == nil {
		d := parsed.Sub(now)
		if d < minRetryAfterBackoff {
			return minRetryAfterBackoff
		}
		if d > maxIngestBackoff {
			return maxIngestBackoff
		}
		return d
	}
	return 0
}

// computeIngestBackoff returns a jittered backoff delay, honoring a server
// Retry-After hint when present.
func computeIngestBackoff(failures int, retryAfter time.Duration) time.Duration {
	if retryAfter > 0 {
		jitterCap := retryAfter / 4
		if jitterCap > maxRetryAfterJitter {
			jitterCap = maxRetryAfterJitter
		}
		jitter := time.Duration(0)
		if jitterCap > 0 {
			jitter = time.Duration(rand.Int63n(int64(jitterCap)))
		}
		delay := retryAfter + jitter
		if delay > maxIngestBackoff {
			return maxIngestBackoff
		}
		return delay
	}

	shift := failures - 1
	if shift < 0 {
		shift = 0
	}
	if shift > 4 {
		shift = 4
	}
	base := baseIngestBackoff << shift
	if base > maxIngestBackoff {
		base = maxIngestBackoff
	}
	spread := base / 5
	if spread <= 0 {
		return base
	}
	offset := time.Duration(rand.Int63n(int64(spread*2))) - spread
	delay := base + offset
	if delay < 5*time.Second {
		return 5 * time.Second
	}
	if delay > maxIngestBackoff {
		return maxIngestBackoff
	}
	return delay
}

func isTransientIngestStatus(statusCode int) bool {
	return statusCode == http.StatusRequestTimeout ||
		statusCode == http.StatusTooManyRequests ||
		statusCode >= http.StatusInternalServerError
}

// isClientErrorIngestStatus matches non-transient 4xx responses (e.g. 400/401/
// 403/404 from a revoked or deleted secret key) so a misconfigured agent backs
// off exponentially instead of hammering OneUptime every 30s forever.
func isClientErrorIngestStatus(statusCode int) bool {
	return statusCode >= http.StatusBadRequest &&
		statusCode < http.StatusInternalServerError &&
		!isTransientIngestStatus(statusCode)
}

// computeClientErrorBackoff returns a jittered exponential backoff delay
// starting at 1m and capped at 30m for persistent 4xx ingest refusals.
func computeClientErrorBackoff(failures int) time.Duration {
	shift := failures - 1
	if shift < 0 {
		shift = 0
	}
	if shift > 5 {
		shift = 5
	}
	base := baseClientErrorBackoff << shift
	if base > maxClientErrorBackoff {
		base = maxClientErrorBackoff
	}
	spread := base / 5
	if spread <= 0 {
		return base
	}
	offset := time.Duration(rand.Int63n(int64(spread*2))) - spread
	delay := base + offset
	if delay < baseClientErrorBackoff/2 {
		return baseClientErrorBackoff / 2
	}
	if delay > maxClientErrorBackoff {
		return maxClientErrorBackoff
	}
	return delay
}

// ingestBackoff tracks consecutive ingest failures (429/5xx/network and
// non-transient 4xx) so a fleet backs off with jitter instead of hammering
// OneUptime every 30s in lockstep.
type ingestBackoff struct {
	mu                  sync.Mutex
	consecutiveFailures int
	nextAllowed         time.Time
}

func (b *ingestBackoff) shouldSkip(now time.Time) bool {
	b.mu.Lock()
	defer b.mu.Unlock()
	return !b.nextAllowed.IsZero() && now.Before(b.nextAllowed)
}

func (b *ingestBackoff) recordSuccess() {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.consecutiveFailures = 0
	b.nextAllowed = time.Time{}
}

func (b *ingestBackoff) recordFailure(statusCode int, retryAfterHeader string, now time.Time) time.Duration {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.consecutiveFailures++
	var delay time.Duration
	if isClientErrorIngestStatus(statusCode) {
		delay = computeClientErrorBackoff(b.consecutiveFailures)
	} else {
		retryAfter := parseRetryAfter(retryAfterHeader, now)
		delay = computeIngestBackoff(b.consecutiveFailures, retryAfter)
	}
	b.nextAllowed = now.Add(delay)
	return delay
}

// gzipJSON compresses a JSON payload for Content-Encoding: gzip ingestion.
func gzipJSON(data []byte) ([]byte, error) {
	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	if _, err := gz.Write(data); err != nil {
		_ = gz.Close()
		return nil, err
	}
	if err := gz.Close(); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

type Agent struct {
	SecretKey     string
	OneUptimeURL  string
	ProxyURL      string
	ctx           context.Context
	startupJitter time.Duration
	backoff       *ingestBackoff
	scheduler     gocron.Scheduler
	mainJob       gocron.Job
}

// NewAgent verifies the secret key and schedules the metrics report. It exits
// the process when the configuration is incomplete or OneUptime refuses the
// key, and returns nil when ctx is cancelled - the agent stopping - while the
// key is being verified. A key that cannot be verified yet - OneUptime or the
// network is down, as at boot - is asked about again until it can be.
func NewAgent(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string) *Agent {

	ag := &Agent{
		SecretKey:     secretKey,
		OneUptimeURL:  oneuptimeUrl,
		ProxyURL:      proxyUrl,
		ctx:           ctx,
		startupJitter: randomStartupJitter(),
		backoff:       &ingestBackoff{},
	}

	slog.Info("Starting agent...")
	slog.Info("Agent configuration:")
	slog.Info("Secret key: " + utils.MaskSecret(ag.SecretKey))
	slog.Info("OneUptime URL: " + ag.OneUptimeURL)
	slog.Info("Proxy URL: " + ag.ProxyURL)
	if ag.SecretKey == "" || ag.OneUptimeURL == "" {
		slog.Error("Secret key and OneUptime URL are required")
		os.Exit(1)
		return ag
	}

	// check if secret key is valid
	if !checkIfSecretKeyIsValid(ctx, ag.SecretKey, ag.OneUptimeURL, ag.ProxyURL) {
		if ctx.Err() != nil {
			// The verification was cut short, so it says nothing about the key.
			slog.Info("The agent stopped before its secret key was verified")
			return nil
		}
		slog.Error("Secret key is invalid. If you are sure that the secret key is correct, please check the OneUptime URL (" + ag.OneUptimeURL + ") and Proxy URL (" + ag.ProxyURL + ") and try again.")
		os.Exit(1)
		return ag
	}

	scheduler, err := gocron.NewScheduler()
	if err != nil {
		slog.Error(err.Error())
		os.Exit(1)
		return ag
	}

	// collectMetricsJobWithBackoff takes a context first, so gocron passes it
	// one, which it cancels when the scheduler shuts down. LimitModeReschedule
	// guarantees at most one metrics collection runs at a time even on a slow
	// host or congested network.
	job, err := scheduler.NewJob(
		gocron.DurationJob(30*time.Second),
		gocron.NewTask(collectMetricsJobWithBackoff, ag.SecretKey, ag.OneUptimeURL, ag.ProxyURL, ag.backoff),
		gocron.WithSingletonMode(gocron.LimitModeReschedule),
	)
	if err != nil {
		slog.Error(err.Error())
		os.Exit(1)
		return ag
	}

	// What the monitor's process filters name, asked again every 5 minutes:
	// the key check above told the agent first.
	_, err = scheduler.NewJob(
		gocron.DurationJob(watchedProcessesRefresh),
		gocron.NewTask(refreshWatchedProcesses, ag.SecretKey, ag.OneUptimeURL, ag.ProxyURL),
		gocron.WithSingletonMode(gocron.LimitModeReschedule),
	)
	if err != nil {
		slog.Error(err.Error())
		os.Exit(1)
		return ag
	}

	ag.scheduler = scheduler
	ag.mainJob = job

	return ag
}

func (ag *Agent) Start() {
	if ag.startupJitter > 0 && ag.ctx != nil {
		timer := time.NewTimer(ag.startupJitter)
		select {
		case <-ag.ctx.Done():
			timer.Stop()
			return
		case <-timer.C:
		}
	}
	ag.scheduler.Start()
	err := ag.mainJob.RunNow()
	if err != nil {
		if ag.ctx != nil && ag.ctx.Err() != nil {
			return
		}
		slog.Info(err.Error())
		os.Exit(1)
		return
	}
}

// Close stops the scheduler. A report still being collected or sent is
// abandoned, and Close returns once the report has finished.
func (ag *Agent) Close() {
	err := ag.scheduler.Shutdown()
	if err != nil {
		slog.Error(err.Error())
	}
	slog.Info("Agent stopped")
}

// agentStopped says whether ctx is done - the agent stopping - and, when it
// is, logs that the report is not sent.
func agentStopped(ctx context.Context) bool {
	if ctx.Err() == nil {
		return false
	}
	slog.Info("The agent stopped before the metrics were sent")
	return true
}

// collectMetricsJob collects the server's metrics and sends them to OneUptime.
func collectMetricsJob(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string) {
	collectMetricsJobWithBackoff(ctx, secretKey, oneuptimeUrl, proxyUrl, nil)
}

// collectMetricsJobWithBackoff collects the server's metrics and sends them
// gzip-compressed to OneUptime, respecting backoff after 429/5xx/network
// failures. gocron passes it a context that it cancels when the agent stops.
func collectMetricsJobWithBackoff(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string, backoff *ingestBackoff) {
	if backoff != nil && backoff.shouldSkip(time.Now()) {
		return
	}

	memMetrics := utils.GetMemoryMetrics()
	if memMetrics == nil {
		slog.Warn("Failed to get memory metrics")
	}
	if agentStopped(ctx) {
		return
	}

	cpuMetrics := utils.GetCpuMetrics()
	if cpuMetrics == nil {
		slog.Warn("Failed to get CPU metrics")
	}
	if agentStopped(ctx) {
		return
	}

	diskMetrics := utils.ListDiskMetrics()
	if diskMetrics == nil {
		slog.Warn("Failed to get disk metrics")
	}
	if agentStopped(ctx) {
		return
	}

	networkMetrics := utils.GetNetworkMetrics()
	if networkMetrics == nil {
		slog.Warn("Failed to get network metrics")
	}
	if agentStopped(ctx) {
		return
	}

	loadMetrics := utils.GetLoadMetrics()
	if loadMetrics == nil {
		slog.Warn("Failed to get load average metrics")
	}
	if agentStopped(ctx) {
		return
	}

	// The processes the monitor's filters name are looked for among every
	// process, and reported with the top ones when found (#12655).
	watchedNow := watched.Load()
	servProcesses, processCount := utils.CollectServerProcessesWatching(watchedNow)
	if servProcesses == nil {
		slog.Warn("Failed to get server processes; the report has no process list")
	}
	if agentStopped(ctx) {
		return
	}

	// The host's facts, read at most once an hour, with the uptime and the
	// process count the collection above made (#12465).
	hostMetrics := utils.GetHostMetrics(processCount)
	if hostMetrics == nil {
		slog.Warn("Failed to get host metrics")
	}

	agentVer := currentAgentVersion()

	metricsReport := &model.ServerMonitorReport{
		SecretKey: secretKey,
		BasicInfrastructureMetrics: &model.BasicInfrastructureMetrics{
			MemoryMetrics:  memMetrics,
			CpuMetrics:     cpuMetrics,
			DiskMetrics:    diskMetrics,
			NetworkMetrics: networkMetrics,
			LoadMetrics:    loadMetrics,
			HostMetrics:    hostMetrics,
		},
		RequestReceivedAt:          time.Now().UTC().Format("2006-01-02T15:04:05.000Z"),
		OnlyCheckRequestReceivedAt: false,
		Processes:                  servProcesses,
		Hostname:                   utils.GetHostname(),
		AgentVersion:               agentVer,
	}
	// What the agent looked for, so OneUptime can tell a process that is not
	// running from one outside the top ones. Nothing was looked for without a
	// process list.
	if servProcesses != nil && watchedNow != nil {
		metricsReport.WatchedProcesses = watchedNow
	}

	reqData := struct {
		ServerMonitorResponse *model.ServerMonitorReport `json:"serverMonitorResponse"`
	}{
		ServerMonitorResponse: metricsReport,
	}
	reqBody, err := json.Marshal(reqData)
	if err != nil {
		slog.Error("Failed to marshal request data", "error", err)
		return
	}

	wireBody, err := gzipJSON(reqBody)
	if err != nil {
		slog.Error("Failed to compress request data", "error", err)
		return
	}

	const ingestPath = "/server-monitor/response/ingest/"

	request, err := http.NewRequestWithContext(ctx, http.MethodPost, oneuptimeUrl+ingestPath+secretKey, bytes.NewReader(wireBody))
	if err != nil {
		// A URL that cannot be parsed is quoted whole in the error, the secret
		// key at its end.
		slog.Error("Failed to send request to server", "error", utils.RedactSecret(err.Error(), secretKey))
		return
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Content-Encoding", "gzip")
	if agentVer != "" {
		request.Header.Set(agentVersionHeader, agentVer)
	}

	resp, err := newHTTPClient(proxyUrl).Do(request)
	if err != nil {
		if agentStopped(ctx) {
			return
		}
		// client.Do returns a *url.Error whose text embeds the whole request
		// URL, and the secret is that URL's final path segment - so the error
		// carries the secret even though nothing here names it.
		slog.Error("Failed to send request to server", "error", utils.RedactSecret(err.Error(), secretKey))
		if backoff != nil {
			backoff.recordFailure(0, "", time.Now())
		}
		return
	}

	defer resp.Body.Close()

	if resp.StatusCode == http.StatusOK {
		// Drain the small response body before Close so net/http returns the
		// keep-alive TCP/TLS connection to the idle pool.
		_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, maxLoggedResponseBody))
		if backoff != nil {
			backoff.recordSuccess()
		}
		// The secret key is the last path segment of the endpoint, so log the
		// URL with that segment replaced rather than the URL we requested.
		slog.Info("Metrics successfully pushed to OneUptime server", "status", resp.StatusCode, "endpoint", oneuptimeUrl+ingestPath+utils.RedactedPlaceholder)
	} else {
		slog.Error("Failed to ingest metrics", "status_code", resp.StatusCode)
		respBody, err := io.ReadAll(io.LimitReader(resp.Body, maxLoggedResponseBody))
		if err != nil {
			slog.Error("Failed to read error response body", "error", err)
		} else {
			slog.Error("Server response", "body", string(respBody))
		}
		if backoff != nil {
			if isTransientIngestStatus(resp.StatusCode) {
				delay := backoff.recordFailure(resp.StatusCode, resp.Header.Get("Retry-After"), time.Now())
				slog.Warn("Backing off metrics ingestion after transient server response", "status_code", resp.StatusCode, "backoff", delay.String())
			} else if isClientErrorIngestStatus(resp.StatusCode) {
				delay := backoff.recordFailure(resp.StatusCode, resp.Header.Get("Retry-After"), time.Now())
				slog.Warn("Backing off metrics ingestion after client error response", "status_code", resp.StatusCode, "backoff", delay.String())
			}
		}
	}
}

// keyVerification is what one attempt to verify the secret key found out.
type keyVerification int

const (
	// OneUptime accepted the key.
	keyAccepted keyVerification = iota
	// OneUptime refused the key, or the agent's settings cannot reach it - a
	// OneUptime URL that cannot be read, or one that redirects to another
	// server. Asking again gets the same answer.
	keyRefused
	// The key could not be verified: OneUptime or the network did not answer,
	// or OneUptime answered with an error of its own. Asking again later may
	// get an answer.
	keyNotVerified
)

// The wait before asking OneUptime about the key again: the first, doubled
// after every answer that is not one, up to the longest. Variables so tests
// can wait less.
var (
	keyVerificationFirstRetry   = 5 * time.Second
	keyVerificationLongestRetry = 5 * time.Minute
)

// nextKeyVerificationRetry returns how long to wait before asking about the key
// again, after waiting previous (0 before the first wait).
func nextKeyVerificationRetry(previous time.Duration) time.Duration {
	if previous <= 0 {
		return keyVerificationFirstRetry
	}
	if next := previous * 2; next < keyVerificationLongestRetry {
		return next
	}
	return keyVerificationLongestRetry
}

// keyVerificationOfStatus says what OneUptime's answer to the verification
// says about the key. OneUptime answers 200 for a key it accepts, and 400 for
// one it does not. A server error, or an answer that the server is too busy
// to give one, says nothing about the key.
func keyVerificationOfStatus(status int) keyVerification {
	switch {
	case status == http.StatusOK:
		return keyAccepted
	case status >= 500, status == http.StatusRequestTimeout, status == http.StatusTooManyRequests:
		return keyNotVerified
	default:
		return keyRefused
	}
}

// keyVerificationOfError says what a verification that got no answer says
// about the key: nothing - unless a redirect the agent does not follow stopped
// it, as the same redirect would stop it again.
func keyVerificationOfError(err error) keyVerification {
	var refused *redirectRefused
	if errors.As(err, &refused) {
		return keyRefused
	}
	return keyNotVerified
}

// verifySecretKey asks OneUptime once whether it accepts the secret key. The
// request is abandoned when ctx is cancelled, and the key is then not
// verified.
func verifySecretKey(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string) keyVerification {
	verification, _ := verifySecretKeyWithRetryAfter(ctx, secretKey, oneuptimeUrl, proxyUrl)
	return verification
}

func verifySecretKeyWithRetryAfter(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string) (keyVerification, time.Duration) {
	verification, retryAfter, _ := askAboutSecretKey(ctx, secretKey, oneuptimeUrl, proxyUrl)
	return verification, retryAfter
}

// askAboutSecretKey asks OneUptime once whether it accepts the secret key, and
// returns, with the answer and its Retry-After, what the monitor's process
// filters name when it accepts it (#12655): nil when OneUptime names nothing.
func askAboutSecretKey(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string) (keyVerification, time.Duration, *model.WatchedProcesses) {
	if secretKey == "" {
		slog.Error("Secret key is empty")
		return keyRefused, 0, nil
	}

	request, err := http.NewRequestWithContext(ctx, http.MethodGet, oneuptimeUrl+"/server-monitor/secret-key/verify/"+secretKey, nil)
	if err != nil {
		// A URL that cannot be parsed is quoted whole in the error, the secret
		// key at its end.
		slog.Error(utils.RedactSecret(err.Error(), secretKey))
		return keyRefused, 0, nil
	}

	if agentVer := currentAgentVersion(); agentVer != "" {
		request.Header.Set(agentVersionHeader, agentVer)
	}

	resp, err := newHTTPClient(proxyUrl).Do(request)
	if err != nil {
		if ctx.Err() != nil {
			// The agent is stopping, which NewAgent logs.
			return keyNotVerified, 0, nil
		}
		// Same *url.Error leak as the ingest request above: the verify URL also
		// ends in the secret.
		slog.Error(utils.RedactSecret(err.Error(), secretKey))
		return keyVerificationOfError(err), 0, nil
	}
	defer resp.Body.Close()

	verification := keyVerificationOfStatus(resp.StatusCode)
	var names *model.WatchedProcesses
	if verification == keyAccepted {
		names = watchedProcessesOf(resp.Body)
	} else {
		slog.Error("Secret key verification failed with status code " + strconv.Itoa(resp.StatusCode))
	}
	return verification, parseRetryAfter(resp.Header.Get("Retry-After"), time.Now()), names
}

// checkIfSecretKeyIsValid asks OneUptime whether it accepts the secret key
// until it gets an answer: true when OneUptime accepts the key, false when it
// refuses it, or when ctx is cancelled - the agent stopping - first. An agent
// that starts before the network, or while OneUptime is restarting, used to
// exit on the first failed request, and a Windows service then stayed
// stopped.
func checkIfSecretKeyIsValid(ctx context.Context, secretKey string, oneuptimeUrl string, proxyUrl string) bool {
	var wait time.Duration

	for {
		verification, retryAfter, names := askAboutSecretKey(ctx, secretKey, oneuptimeUrl, proxyUrl)
		switch verification {
		case keyAccepted:
			// What the monitor's process filters name, which the reports
			// look for from the first one (#12655).
			watched.Store(names)
			return true
		case keyRefused:
			return false
		}

		if ctx.Err() != nil {
			return false
		}

		wait = nextKeyVerificationRetry(wait)
		sleepFor := wait
		if retryAfter > sleepFor {
			sleepFor = computeIngestBackoff(1, retryAfter)
		}
		slog.Warn("The secret key could not be verified with OneUptime yet; asking again in " + sleepFor.String())

		timer := time.NewTimer(sleepFor)
		select {
		case <-ctx.Done():
			timer.Stop()
			return false
		case <-timer.C:
		}
	}
}
