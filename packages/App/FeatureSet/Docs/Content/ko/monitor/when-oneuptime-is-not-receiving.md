# OneUptime이 데이터를 받지 못할 때

OneUptime이 재시작하거나, 업그레이드되거나, 밀린 데이터를 처리하는 동안에는 에이전트, 컬렉터, 프로브, 하트비트 발신자가 보내는 것이 모니터에 닿지 못합니다. OneUptime은 그런 일이 언제 일어났는지 기록하고, 그 시간을 서버, 호스트 또는 다른 어떤 리소스의 탓으로도 돌리지 않습니다. 그 시간은 모니터링되지 않았으므로 다운타임이 아닙니다.

## 작동 방식

데이터를 받는 모든 OneUptime 프로세스는 데이터를 저장하는 데이터베이스에 닿을 수 있는 한 30초마다 수신 중임을 기록합니다. OneUptime은 세 가지 시간을 제외합니다.

- 수신 중단: 어떤 프로세스도 90초 넘게 아무것도 기록하지 않은 시간. OneUptime이 중지, 재시작 또는 업그레이드 중이었거나 데이터베이스 중 하나에 닿지 못한 시간입니다.
- 재연결: OneUptime이 다시 수신하기 시작한 뒤 처음 2분. 에이전트가 다시 연결하고 보관해 둔 데이터를 보내는 시간입니다.
- 따라잡기: 처리를 기다리는 데이터 큐가 일 분 넘게 밀려 있는 동안, 큐에 아직 남아 있는 가장 오래된 데이터 이후의 시간.

```mermaid title="OneUptime이 제외하는 시간"
flowchart TB
    receiving["수신 중"] -->|"90초 동안 기록 없음"| down["수신 중단"]
    down -->|"프로세스가 다시 기록"| grace["2분 동안 재연결"]
    grace --> again["수신 중"]
```

90초 안에 끝나는 재시작은 공백이 아닙니다. 컬렉터는 전달하지 못한 데이터를 다시 보냅니다.

## 그 시간 동안 달라지는 것

| 대상 | OneUptime의 동작 |
| --- | --- |
| 서버 / VM 모니터 | **온라인 여부**는 OneUptime이 수신하던 분만 셉니다. 기본적으로 OneUptime이 들을 수 있었던 침묵이 3분 이어지면 서버는 오프라인이 됩니다. |
| 수신 요청 및 수신 이메일 모니터 | **분 이내 수신**과 **분 동안 미수신**은 OneUptime이 수신하던 분만 셉니다. 이런 조건이 충족되면 그 사유에 몇 분이 제외되었는지 나옵니다. |
| 호스트, Kubernetes, Docker, 메트릭, 로그, 트레이스 등 텔레메트리를 읽는 모니터 | 창에 수신하지 못한 시간이 들어 있는 검사는 그 시간이 창을 벗어날 때까지 기다리며, 그 시간이 끝난 뒤 15분을 넘겨 기다리지는 않습니다. 그때까지는 아무것도 바뀌지 않습니다. 상태 변경이 없고, 인시던트나 경고가 열리거나 해결되지도 않습니다. 큐가 밀려 있는 동안 검사는 지금까지가 아니라 큐가 있는 지점까지 읽습니다. |
| 호스트, 클러스터 및 나머지 인벤토리 | 리소스는 OneUptime이 수신하는 동안 침묵 임계값(대부분 15분)이 지난 뒤에만 **연결 끊김**이 됩니다. |
| 프로브와 AI 에이전트 | OneUptime이 수신하는 동안 3분 침묵하면 **연결 끊김**이 됩니다. |
| 호스트, Docker 및 Podman 호스트, Kubernetes 클러스터의 **가용성** 차트 | 그 시간은 **모니터링되지 않음**으로 음영 처리되고, 선은 다운으로 떨어지는 대신 그곳에서 끊깁니다. 가동률 배지는 그 시간을 제외하며, 데이터가 있는 구간은 여전히 업으로 셉니다. |
| 상태 페이지 가동률과 SLO | 둘 다 모니터 상태로 계산되므로, 잘못된 상태 변경이 없으면 잘못된 다운타임도 없습니다. |

> [!NOTE]
> 시간을 제외하는 것은 그 시간을 채우는 것이 아닙니다. OneUptime이 들을 수 없었던 시간 동안 리소스가 업으로 표시되는 일은 없습니다. 그 시간은 그저 판정되지 않을 뿐입니다. OneUptime이 다시 수신하면, 정말로 다운된 리소스는 그때부터 보내는 것 또는 보내지 않는 것으로 판정됩니다.

## 자체 호스팅 설치

### 시작하는 동안

OneUptime 프로세스는 시작하는 동안 상태 검사를 제외한 모든 요청에 `503 Service Unavailable`과 `Retry-After: 5`로 응답하고, 브라우저는 스스로 다시 로드되는 페이지를 받습니다. OpenTelemetry 컬렉터와 SDK는 이런 응답을 받으면 데이터를 버리지 않고 요청을 다시 보냅니다. `/status/ready`는 프로세스가 준비될 때까지 실패하므로, Kubernetes는 그전까지 트래픽을 보내지 않습니다.

### 워커 레플리카

프로세스는 수신 트래픽이 닿을 수 있을 때만 OneUptime이 수신 중임을 기록합니다. 앞단에 ingress 없이 큐만 처리하는 레플리카를 실행한다면, 그 레플리카에서 `RECEIVES_INGRESS_TRAFFIC`을 `false`로 설정하세요. 그렇지 않으면 트래픽을 받는 레플리카가 모두 다운된 동안에도 기록을 계속하고, 그 장애가 다시 리소스에 불리하게 계산됩니다. Helm 차트는 워커 파드에 이미 이를 설정하며, 단일 OneUptime 컨테이너에는 아무것도 필요하지 않습니다.

```yaml title="워커 컨테이너"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### 기록되는 내용

OneUptime은 이 기록이 들어 있는 버전으로 업그레이드할 때부터 기록을 시작하며, 그 이전의 시간은 늘 하던 대로 판정됩니다. 수신 중임을 기록하는 프로세스가 없는 동안에는 마지막 기록 이후의 시간을 최대 한 시간까지만 공백으로 봅니다. 그 뒤에는 침묵이 다시 계산되므로, 더 이상 쓰이지 않는 기록이 리소스의 장애를 오래 숨길 수 없습니다. 기록은 400일 동안 보관되며, OneUptime이 기록을 읽지 못하면 계속 수신하고 있었던 것처럼 침묵을 판정합니다.

OneUptime also records telemetry it accepted and then lost, and why: ClickHouse refused it until OneUptime gave up, it waited in the queue longer than OneUptime keeps it, the queue's Valkey lost what it held, or its project's scrub rules could not be read. That time is left out like the rest. When the queue's Valkey lost what it held, the record also names the queues that held jobs then, with how many, such as the notifications not yet sent and the workflow runs. OneUptime Health in the Admin Dashboard shows both records for the last week, each time with when it started and ended, how long it lasted and why. Its list of what needs attention, `npm run doctor` and `diagnose.sh` name each one for a day after it, and the support bundle holds the last month of both.

## 다음 단계

:::cards
- [호스트 모니터](/docs/monitor/host-monitor): 호스트의 메트릭으로 경고합니다.
- [서버 / VM 모니터](/docs/monitor/server-monitor): 서버의 에이전트가 보고를 멈추면 알 수 있습니다.
- [수신 요청 모니터](/docs/monitor/incoming-request-monitor): 하트비트를 데드맨 스위치로 바꿉니다.
- [업그레이드](/docs/installation/upgrading): 자체 호스팅 설치를 업그레이드합니다.
:::
