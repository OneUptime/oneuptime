import http from "http";
import https from "https";
import { HttpProxyAgent } from "http-proxy-agent";
import { HttpsProxyAgent } from "https-proxy-agent";

/*
 * THE PROBE KEEPS ITS CONNECTIONS TO ONEUPTIME OPEN BETWEEN REQUESTS (issue
 * #12312).
 *
 * Every request the probe sends OneUptime (ProbeAPIRequest: list fetches,
 * result batches, heartbeats, hints, syslog and flow flushes) went out:
 *
 *   - through the probe's proxy on agents that kept no connection open, so
 *     each request opened a connection to the proxy, a CONNECT tunnel and a
 *     TLS handshake with OneUptime. That is two or three round trips before
 *     the request, and a handshake for the probe, the proxy and OneUptime's
 *     ingress, 150 to 350 times a minute for a probe with a few hundred
 *     one-minute monitors;
 *   - or directly on Node's own agent, which closes a connection after five
 *     idle seconds. That is shorter than most gaps between an idle probe's
 *     requests, so it shook hands again for nearly every one.
 *
 * They now go out on agents of their own (ProxyConfig.getControlPlaneAgents)
 * that keep connections open. An idle connection is closed after 55
 * seconds. OneUptime's ingress closes one after 65 seconds (nginx), and the
 * load balancers commonly in front of it after 60, so the probe closes it
 * first and never sends a request on a connection the far end is closing.
 * A monitor's checks are not sent on these agents: each check still opens
 * connections of its own, as its response time counts them.
 */
export const CONTROL_PLANE_IDLE_TIMEOUT_IN_MS: number = 55 * 1000;

// How long a connection is idle before TCP keep-alive probes it.
export const CONTROL_PLANE_TCP_KEEP_ALIVE_IN_MS: number = 30 * 1000;

// The most idle connections kept open after a burst of requests.
export const CONTROL_PLANE_MAX_IDLE_CONNECTIONS: number = 4;

export interface DirectControlPlaneAgents {
  httpAgent: http.Agent;
  httpsAgent: https.Agent;
}

export default class ControlPlaneAgents {
  /*
   * What a control-plane agent is built with. `idleTimeoutInMs` is for
   * tests, which cannot wait 55 seconds.
   */
  public static getOptions(
    idleTimeoutInMs: number = CONTROL_PLANE_IDLE_TIMEOUT_IN_MS,
  ): http.AgentOptions {
    return {
      keepAlive: true,
      // So a NAT or firewall on the way keeps an idle connection.
      keepAliveMsecs: CONTROL_PLANE_TCP_KEEP_ALIVE_IN_MS,
      // The connection used last goes first, so the others go idle and close.
      scheduling: "lifo",
      maxFreeSockets: CONTROL_PLANE_MAX_IDLE_CONNECTIONS,
      timeout: idleTimeoutInMs,
    };
  }

  // The agents a request goes out on when no proxy is in the way.
  public static createDirect(
    idleTimeoutInMs: number = CONTROL_PLANE_IDLE_TIMEOUT_IN_MS,
  ): DirectControlPlaneAgents {
    return {
      httpAgent: new http.Agent(ControlPlaneAgents.getOptions(idleTimeoutInMs)),
      httpsAgent: new https.Agent(
        ControlPlaneAgents.getOptions(idleTimeoutInMs),
      ),
    };
  }

  // The agent an http:// request goes out on through the probe's proxy.
  public static createHttpProxyAgent(
    proxyUrl: string,
    idleTimeoutInMs: number = CONTROL_PLANE_IDLE_TIMEOUT_IN_MS,
  ): HttpProxyAgent<string> {
    return ControlPlaneAgents.closeIdleConnectionsAfter(
      new HttpProxyAgent(
        proxyUrl,
        ControlPlaneAgents.getOptions(idleTimeoutInMs),
      ),
      idleTimeoutInMs,
    );
  }

  // The agent an https:// request is tunnelled on through the probe's proxy.
  public static createHttpsProxyAgent(
    proxyUrl: string,
    idleTimeoutInMs: number = CONTROL_PLANE_IDLE_TIMEOUT_IN_MS,
  ): HttpsProxyAgent<string> {
    return ControlPlaneAgents.closeIdleConnectionsAfter(
      new HttpsProxyAgent(
        proxyUrl,
        ControlPlaneAgents.getOptions(idleTimeoutInMs),
      ),
      idleTimeoutInMs,
    );
  }

  /*
   * Node reads the idle timeout of a connection a request has freed from
   * the agent's options (Agent#keepSocketAlive). https-proxy-agent swaps
   * those options for its own once it is built ({ path: undefined }), and
   * the idle timeout goes with them. An idle tunnel would then stay open
   * until the far end closed it, and a request sent on it as it closed would
   * fail. So the timeout is put back, for either proxy agent.
   */
  private static closeIdleConnectionsAfter<T extends http.Agent>(
    agent: T,
    idleTimeoutInMs: number,
  ): T {
    const agentOptions: http.AgentOptions | undefined = (
      agent as unknown as { options?: http.AgentOptions }
    ).options;

    if (agentOptions) {
      agentOptions.timeout = idleTimeoutInMs;
    }

    return agent;
  }
}
