# 사용자 지정 프로브

사용자 지정 프로브는 자체 네트워크 안에서 실행하는 작은 에이전트입니다. 프로브를 추가한 모니터(내부 웹사이트, API, 방화벽 뒤의 서버 등)를 확인하고 결과를 OneUptime에 보냅니다. HTTPS로 나가는 연결만 열기 때문에 네트워크 안의 어떤 것도 인터넷에서 오는 연결을 받을 필요가 없습니다. 프로브, 에이전트, 컬렉터, Runner 중에서 고르려면 [무엇을 써야 할까요?](/docs/introduction/which-one#프로브-에이전트-컬렉터-또는-runner)를 참고하세요.

:::cards
- [작동 방식](#작동-방식): 프로브가 하는 일과 OneUptime이 프로브가 실행 중임을 아는 방법.
- [프로브 설치](#프로브-설치): OneUptime에서 만들고, Docker, Docker Compose 또는 Kubernetes로 실행한 뒤 모니터에 추가합니다.
- [환경 변수](#환경-변수): 프로브가 읽는 모든 설정과 기본값.
- [연결이 끊긴 프로브 진단](#연결이-끊긴-프로브-진단): 프로브가 OneUptime에 보내는 요청이 어디서 멈추는지 찾습니다.
:::

## 작동 방식

```mermaid title="사용자 지정 프로브가 하는 일"
sequenceDiagram
    participant P as 사용자 지정 프로브
    participant O as OneUptime
    P->>O: 실행 중입니다<br/>(1분마다)
    P->>O: 내 모니터 중<br/>확인할 차례인 것은?
    O-->>P: 확인할 모니터
    Note over P: 네트워크에서<br/>각각 확인
    P->>O: 결과 전송
    Note over O: 상태를 갱신하고<br/>인시던트나 경고를 엽니다
```

- **프로브는 바깥으로 연결합니다.** 모든 요청은 프로브에서 `ONEUPTIME_URL`(으)로 HTTPS를 통해 갑니다. 네트워크 밖에서 프로브에 닿아야 하는 것은 없습니다.
- **자신의 모니터만 확인합니다.** 프로브는 자신이 추가된 모니터를 OneUptime에 묻고, 차례가 된 모니터를 각각 확인한 뒤 결과를 돌려보냅니다. 모니터의 상태가 바뀌는지는 OneUptime이 결과를 바탕으로 판단합니다.
- **OneUptime은 프로브가 실행 중인지 지켜봅니다.** 프로브의 모든 요청은 살아 있다는 신호로 간주되며, 프로브는 최소 1분에 한 번 요청을 보냅니다. 약 3분 동안 아무 요청도 없으면 프로브는 **연결 끊김** 으로 표시되고 소유자에게 알림이 갑니다. 소유자가 없는 프로브는 프로젝트 소유자에게 알립니다. 다른 장애처럼 호출을 받고 돌아올 때까지 인시던트를 하나로 유지하려면 [프로브 상태 모니터](/docs/monitor/probe-status-monitor)를 추가하세요. 프로브 페이지의 **이 프로브 모니터링**으로 만들 수 있습니다.

## 시작하기 전에

- **OneUptime Cloud에서는 Growth 요금제.** 프로브를 만들려면 필요합니다. 자체 호스팅 설치에는 요금제 제한이 없습니다.
- **프로브를 만들 권한.** 프로젝트 소유자, 프로젝트 관리자, 프로젝트 구성원에게 있으며, 역할이 프로브 생성을 허용하는 사람에게도 있습니다.
- **모니터링할 네트워크 안의 머신.** Docker, Docker Compose 또는 Kubernetes, 프로브가 확인할 서비스까지의 경로, 그리고 `ONEUPTIME_URL`(으)로 나가는 HTTPS가 필요합니다. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## 프로브 설치

:::steps
### 프로브 만들기

**모니터 → 설정 → 프로브** 를 열고 **프로브 만들기** 를 클릭합니다. **이름** 과 **설명** 을 입력하세요. 둘 다 필수입니다. **추가 필드** 에는 **프로브 로고** , 새 모니터마다 이 프로브가 선택된 상태로 시작하게 하는 **새 모니터에 추가** , 그리고 **레이블** 이 있습니다.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### ID와 키 복사

프로브는 연결하려면 ID와 키가 필요합니다. 복사하려면 **사용자 지정 프로브** 표에서 프로브의 메뉴를 열고 **ID 및 키 표시** 를 선택합니다. 표를 볼 수 있는 사람은 누구나 프로브의 ID를 복사할 수 있지만, 키는 프로젝트 소유자와 프로젝트 관리자에게만 표시됩니다. 이들에게는 **ID 및 키 표시** 가 보이고, 다른 사람에게는 **ID 표시** 가 보입니다.

프로젝트 소유자와 프로젝트 관리자는 프로브를 클릭할 수도 있습니다. 해당 페이지의 **Set up your Custom Probe** 카드에 ID와 키가 이미 채워진 Docker 명령이 표시됩니다.

### 프로브 실행

선택한 머신에서 프로브의 ID와 키로 실행합니다. OneUptime을 직접 호스팅한다면 `ONEUPTIME_URL`을 `https://oneuptime.com` 대신 설치 URL로 설정하세요.

각 OneUptime은 자기 릴리스의 설치 스크립트를 제공합니다. 아래 명령은 `https://oneuptime.com`에서 내려받으므로, 자체 호스팅 OneUptime에서는 이 주소를 사용자의 URL로 바꾸세요. 설치 스크립트는 먼저 `install.sh`로 저장되므로, 실행하기 전에 읽어 볼 수 있습니다.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

그런 다음 `docker compose up -d`(으)로 시작합니다.
@tab Kubernetes
Put the probe's key in a Secret first, so that the Deployment does not hold it:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

그런 다음 `kubectl apply -f oneuptime-probe.yaml`(으)로 적용합니다.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

호스트 네트워킹(`--network host`, `network_mode: host`)을 쓰면 프로브가 IPv6를 포함한 호스트 자체의 네트워크를 사용합니다. 호스트 네트워킹 없이 실행하기 전에 [IPv6 대상 모니터링](#ipv6-대상-모니터링)을 읽어 보세요.

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

위의 Kubernetes Deployment나 브리지 네트워크의 Docker처럼 호스트 네트워크를 쓰지 않으면, 프로브의 검사는 호스트 자체의 주소로 머신을 나가지만 프로브는 컨테이너 안에서 그 주소를 볼 수 없습니다. `PROBE_HOST_IP_ADDRESSES`로 그 주소를 알려 주면 [보안 이벤트](/docs/telemetry/security-events)가 프로브의 폴링, 검색, 모니터 검사를 프로브 자신의 작업으로 알아봅니다. Kubernetes Deployment는 듀얼 스택 노드의 두 주소를 모두 담은 `status.hostIPs`에서 값을 가져옵니다. 1.29보다 오래된 Kubernetes에서는 `status.hostIP`를 사용하세요. Docker 브리지 네트워크에서는 `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`처럼 호스트의 주소를 직접 지정하세요.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### 연결 확인

1~2분 안에 **사용자 지정 프로브** 표에서 프로브의 **상태** 가 **연결됨** 으로 바뀝니다. 계속 **연결 끊김** 이면 프로브 로그에 이유가 나옵니다. [연결이 끊긴 프로브 진단](#연결이-끊긴-프로브-진단)을 참조하세요.

### 프로브로 모니터 확인하기

프로브는 자신이 추가된 모니터만 확인합니다. 새 모니터는 **모니터 생성** 의 **프로브 및 간격** 단계에서 프로브를 고릅니다. 기존 모니터는 모니터를 열고 **구성 → 프로브 및 간격** 으로 이동합니다. 이 페이지에는 카드가 세 개 있습니다.

- **모니터링 간격** : 모니터의 각 프로브가 얼마나 자주 확인하는지. 간격을 고르면 바로 저장됩니다. 합성, Custom Code, SSL 인증서 모니터에는 5분 이상의 간격이 제시되며, 이미 더 짧은 간격이나 API로 설정한 일정을 쓰는 모니터는 그 값을 유지하고 목록에 표시합니다.
- **프로브** : **프로브 추가** 를 클릭하고 사용자 지정 프로브를 고릅니다. 프로브가 이 모니터를 더 이상 확인하지 않게 하려면 행의 메뉴에서 **편집** 으로 끄거나 행을 삭제합니다.
- **프로브 합의** : 상태가 바뀌기 전에 모니터의 프로브 중 몇 개가 같은 결과를 봐야 하는지. "... 프로브가 동의하면 이 모니터의 상태 변경"이라는 문장에 입력합니다. 모든 프로브로 하려면 상자를 비워 두세요. 켜져 있고 연결된 프로브만 참여하므로, 그보다 큰 숫자도 모두를 뜻합니다. 숫자는 상자를 벗어나거나 **Enter** 를 누르면 저장됩니다.

프로브가 확인하지 않는 모니터(수동, 수신 요청, 수신 이메일, 서버, 네트워크 장치, 텔레메트리 모니터)에는 프로브 및 간격 페이지가 없습니다.
:::

> [!TIP]
> `http://10.0.0.5/health` 같은 사설 주소를 확인해야 하는 프로브에는 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`가 필요합니다. 허용하기 전까지 프로브는 사설 주소를 거부합니다. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참조하세요. 호스트 포트에서 수동 Syslog 또는 플로우 수집이 필요 없다면 `PROBE_SYSLOG_RECEIVER_ENABLED=false` 및 `PROBE_NETFLOW_RECEIVER_ENABLED=false`를 설정하세요(또는 이를 기본 비활성화하는 서버의 `/install/probe` 스크립트를 사용하세요).

## 프로브 업데이트

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

그런 다음 [프로브 실행](#프로브-실행)의 명령을 다시 실행하세요.
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

프로브 페이지의 **프로브 상태** 에 실행 중인 버전이 표시됩니다. 17.1.0보다 오래된 프로브는 [일회용 코드 시크릿](/docs/monitor/monitor-secrets#일회용-코드로-로그인)의 코드를 만들 수 없습니다. 프로브 페이지가 이를 알려 주며, 프로브가 검사하는 모니터의 양식도 마찬가지입니다. JSON 배열, 단일 값 또는 텍스트인 API 모니터의 요청 본문을 보내기에는 너무 오래된 프로브도 마찬가지입니다.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

프로브가 OneUptime보다 메이저 릴리스 하나 이상 뒤처지면, 소유자에게 프로브에 없는 기능과 이 섹션 링크가 한 번 알려집니다. 소유자가 없는 프로브는 프로젝트 소유자에게 알립니다. 다시 알림을 받는 것은 더 나중 메이저 릴리스에 뒤처지거나, 업데이트한 뒤 다시 뒤처질 때뿐입니다. 받는 방법은 각자 **사용자 설정 → 알림 설정**의 **프로브가 메이저 릴리스 하나 뒤처짐**에서 고르며, 처음에는 이메일로 받습니다. 마이너 릴리스만 뒤처진 프로브는 해당 페이지에 그렇게 표시될 뿐 아무에게도 알리지 않습니다.

## 체크인할 때 프로브가 보내는 것

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| 필드 | 전송 시점 | OneUptime이 하는 일 |
| --- | --- | --- |
| `probeVersion` | 모든 요청 | 프로브가 실행 중인 릴리스를 보관합니다. 프로브 페이지와 **사용자 지정 프로브**는 OneUptime보다 오래되었을 때 이를 표시하고, 메이저 릴리스 하나만큼 뒤처지면 소유자에게 한 번 알립니다. |
| `probeCapabilities` | 모든 요청 | 프로브가 할 수 있는 작업만 맡깁니다. 더 새로운 프로브가 필요한 검사는 프로브를 업데이트하라는 문장과 함께 실패합니다. |
| `probeInterfaceAddresses` | 1분에 한 번 | 프로브의 네트워크 인터페이스 주소와 `PROBE_HOST_IP_ADDRESSES`로 받은 주소를 보관합니다. [보안 이벤트](/docs/telemetry/security-events)는 이 주소로 네트워크 흐름에서 프로브 자신의 폴링, 검색, 모니터 검사를 알아보며, 차단 목록은 이 주소를 절대 차단하지 않습니다. 루프백, 링크 로컬, 멀티캐스트 주소는 제외됩니다. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime은 프로브가 체크인하는 주소도 OneUptime에 보이는 그대로 보관합니다. 네트워크에 NAT가 있으면 NAT의 주소입니다. 프로브 페이지는 프로브를 읽을 수 있는 사람에게 **프로브 상태** 아래에 **체크인 주소**와 **인터페이스 주소**로 두 가지를 모두 보여 주며, 아직 체크인하지 않은 프로브에는 둘 다 보여 주지 않습니다.

프로브가 자신의 주소에 대해 말하는 것은 프로브의 주장일 뿐이며, 키를 가진 사람은 누구나 어떤 주소든 말할 수 있습니다. 그래서 보안 이벤트는 주소만으로 트래픽을 따로 분류하지 않습니다. 도달한 각 호스트와 포트도 프로브가 도달하도록 설정된 것이어야 하며, 그 이상은 프로브 이름과 함께 보고됩니다.

## 프록시를 통해 연결

프로브가 OneUptime이나 확인하는 사이트에 닿으려면 프록시를 거쳐야 한다면, 프록시 주소를 알려 주세요.

| 변수 | 하는 일 |
| --- | --- |
| `HTTPS_PROXY_URL` | OneUptime 자체와 대부분의 사이트를 포함한 HTTPS 주소용 프록시. |
| `HTTP_PROXY_URL` | 일반 HTTP 주소용 프록시. |
| `NO_PROXY` | 프로브가 직접 연결하는 호스트로, 쉼표로 구분합니다. |

프록시 주소는 `http://proxy.example.com:8080`처럼 쓰고, 사용자 이름과 비밀번호를 요구하면 `http://username:password@proxy.example.com:8080`처럼 씁니다. 대부분의 프록시는 두 종류의 주소를 모두 처리하므로 두 변수를 같은 URL로 설정하세요.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

프록시를 거치는 것:

- **프로브가 OneUptime에 보내는 자체 요청.**
- **모니터의 HTTP 확인** : Website, API, 외부 상태 페이지, Custom Code, SSL 인증서, 합성, 도메인 모니터. SSL 인증서와 합성 모니터는 `HTTPS_PROXY_URL`을 쓰고, 그것만 설정되어 있으면 `HTTP_PROXY_URL`을 씁니다.
- **그 밖의 확인은 거치지 않습니다.** Ping, Port, DNS, SNMP 등 HTTP가 아닌 확인은 직접 연결합니다.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## IPv6 대상 모니터링

프로브는 자신의 네트워크에 IPv6가 있을 때만 IPv6 대상을 모니터링할 수 있습니다.

- **`--network host`를 쓴 Docker, 또는 `network_mode: host`를 쓴 Compose** (위의 구성): 프로브가 호스트의 네트워크를 공유하므로, 호스트에 IPv6가 있을 때에만 IPv6가 있습니다.
- **Docker 브리지 네트워크** (호스트 네트워킹 없이 얻는 것): 그 네트워크에 IPv6를 켜지 않는 한 IPv6가 없습니다(아래 참조).
- **Kubernetes** : 듀얼 스택 또는 IPv6 전용 클러스터에서만 Pod에 IPv6가 있습니다.

확인하려면 프로브 안에서 공개 IPv6 주소로 ping을 보냅니다.

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received`는 프로브가 IPv6 대상에 닿을 수 있다는 뜻입니다. 프로브에 쓸 수 있는 IPv6가 없으면 `ping`은 바로 실패하고, 오류가 그 이유를 알려 줍니다.

| 오류 | 의미 |
| --- | --- |
| `Network is unreachable` | 프로브의 네트워크에 IPv6 경로가 없습니다. IPv6가 없는 Docker 브리지 네트워크, IPv4 전용 Kubernetes 클러스터, 또는 IPv6 연결이 없는 호스트입니다. |
| `Cannot assign requested address` | 프로브의 네트워크 네임스페이스에서 IPv6가 꺼져 있습니다. `net.ipv6.conf.all.disable_ipv6`와 `net.ipv6.conf.lo.disable_ipv6`를 확인하세요. 프로브 안에서 `cat /proc/sys/net/ipv6/conf/all/disable_ipv6`를 실행하면 꺼져 있을 때 `1`이 출력됩니다. 호스트 네트워킹에서는 이것이 호스트의 설정입니다. |
| `Address family not supported by protocol` | 커널이 `ipv6.disable=1`로 부팅되어 머신에 IPv6가 전혀 없습니다. 커널 명령줄에서 제거하고 재부팅하거나, 다른 머신에서 프로브를 실행하세요. |

어느 경우든 대상에는 아무것도 보내지지 않았으므로, 프로브는 대상이 작동 중인지 알 수 없습니다. 확인은 그래도 실패하지만, Ping 모니터의 실패 이유는 대상이 응답하지 않았다고 하는 대신 프로브를 지목합니다.

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

실패와 함께 기록되는 네트워크 경로에는 `Traceroute could not run: this probe cannot send IPv6 traffic (...)`라고 나옵니다. 프로브의 네트워크를 고치거나, IPv6가 있는 프로브로 모니터를 옮기세요.

### 호스트 네트워킹 없는 IPv6

호스트 네트워킹을 쓸 수 없다면, IPv6를 켠 Docker 네트워크에 프로브를 연결하세요. 호스트 자체에는 여전히 IPv6가 필요합니다.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 이상은 네트워크에 쓸 IPv6 서브넷을 고르고, 프로브의 나가는 IPv6를 호스트 주소 뒤로 마스커레이드합니다. 그보다 오래된 버전에는 명시적인 IPv6 서브넷(예: `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`)과 `/etc/docker/daemon.json`의 `"ip6tables": true` 및 `"experimental": true`가 필요합니다. Docker Compose에서는 `network_mode: host`를 제거하고 프로브의 네트워크에 `enable_ipv6: true`를 설정합니다.

## 검색 스캔의 NetBIOS 이름 조회

**Windows 이름 조회(NetBIOS)** 를 켠 [네트워크 검색 스캔](/docs/monitor/network-device-monitor)은 SNMP 시스템 이름이 없는 모든 호스트에 프로브에서 NetBIOS 이름 조회(NBSTAT)를 보냅니다. 이를 사용하는 스캔에서는 다음 트래픽을 허용하세요.

- **조회 대상 호스트:** SNMP 시스템 이름도 역방향 DNS 이름(PTR)도 없는 검색된 호스트로, 사설 주소(`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`)나 캐리어급 NAT 주소(`100.64.0.0/10`)에 있는 것만 해당합니다. 공개 주소는 조회하지 않으며, 프로브에서 한 역방향 DNS 조회로 이름을 얻은 호스트에도 조회를 보내지 않습니다. 조회가 실패했거나, 시간이 초과됐거나, 조회 시간 예산이 바닥나 건너뛴 호스트는 PTR 레코드가 있어도 조회될 수 있습니다.
- **나가는 트래픽:** 프로브의 임시(무작위, 높은 번호) 원본 포트 하나에서 해당 호스트의 UDP 포트 137로 가는 UDP. 위의 프록시 설정은 적용되지 않습니다.
- **들어오는 트래픽:** 각 호스트의 UDP 포트 137에서 그 임시 포트로 돌아오는 응답. 상태 저장 방화벽은 자동으로 허용합니다. 응답이 없으면 호스트는 계속 IP 주소로 표시됩니다.

이 조회에는 추가 컨테이너 capability가 필요 없으며 Kubernetes Pod 네트워킹에서도 작동합니다. 스캔당 최대 2,000개 호스트를 조회하고(`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`로 4,000까지 늘릴 수 있음), 응답 없는 호스트마다 조회를 한 번 더 보내며, 조회를 초당 약 100개로 나누어 보내고, 그 작업량에 맞춘 시간 제한에서 멈춥니다 - 호스트 2,000개를 전부 조회하면 약 54초이며, 어떤 경우에도 2분을 넘지 않습니다. 글로벌 프로브는 스캔 설정과 관계없이 NetBIOS 조회를 보내지 않으므로, NetBIOS 이름이 필요한 스캔은 사용자 지정 프로브에서 실행하세요. 이 옵션은 새 스캔에서 켜져 있습니다. 많은 호스트에 대한 NBSTAT 조회는 침입 탐지 규칙에 걸릴 수 있으므로, 그것이 문제가 되는 네트워크의 스캔에서는 끄거나 먼저 보안 팀에 알리세요.

## 환경 변수

프로브는 시작할 때 환경에서 설정을 읽습니다. 설정을 바꾼 뒤에는 프로브를 다시 시작하세요. 프로브가 읽을 수 없는 숫자나 변수가 허용하는 범위를 벗어난 숫자는 무시되고 기본값이 쓰입니다. 패킷 캡처 한도만은 대신 범위 안으로 맞춰집니다.

### 필수

| 변수 | 내용 |
| --- | --- |
| `PROBE_KEY` | **ID 및 키 표시** 에서 얻는 프로브의 키. 없으면 프로브가 시작할 때 멈춥니다. |
| `PROBE_ID` | **ID 및 키 표시** 에서 얻는 프로브의 ID. 없으면 프로브가 시작할 때 멈춥니다. |
| `ONEUPTIME_URL` | OneUptime의 위치: `https://oneuptime.com` 또는 자체 설치의 URL. 없으면 프로브가 시작할 때 멈춥니다. |

### 모니터 확인

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | 프로브가 동시에 확인하는 모니터 묶음의 수. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | 한 묶음에 들어가는 모니터의 수. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | 실패한 모니터 확인의 첫 시도 뒤 재시도 횟수로, 단계가 자체 횟수를 정하지 않을 때 쓰이며 최대 4번 시도합니다. `0`이면 재시도를 끕니다. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | 모니터 하나를 확인하는 기한으로, 지나면 확인을 포기하고 다음 주기에 다시 시도합니다. 합성 스크립트 제한 시간을 늘리면 기본값도 늘어나므로 스크립트가 중간에 끊기지 않습니다. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | 합성 모니터 스크립트의 제한 시간(밀리초). |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | `true`로 설정하면 합성 모니터의 Chromium을 자체 샌드박스 안에서 실행합니다. 프로브의 컨테이너가 Playwright의 프로필처럼 샌드박스를 허용하는 seccomp 프로필로 실행될 때만 켜세요. 그런 프로필이 없으면 Chromium이 시작되지 않습니다. 꺼져 있는 동안에는 프로브가 시작할 때 경고를 로그에 남깁니다. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | 이 프로브가 더 이상 작업을 가져오지 않기 전까지 브라우저 슬롯을 기다릴 수 있는 합성 모니터 실행의 최대 수, 최소 1. 기본값은 프로브의 합성 모니터 동시 실행 수의 4배(최소 4)입니다. |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Custom Code 모니터 스크립트의 제한 시간(밀리초). |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | `true`로 설정하면 이 프로브의 Website, API, 외부 상태 페이지, Custom Code 모니터가 사설 주소에 닿을 수 있습니다. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참조하세요. |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | 이 프로브의 SSL 인증서, Website, API 모니터는 브라우저처럼 인증서 발급 기관에 인증서를 취소했는지 묻습니다. `false`로 설정하면 묻지 않습니다. 인터넷에 접근할 수 없는 프로브 등에 쓰세요. 프로브가 닿을 수 없는 발급 기관은 절대 취소로 간주되지 않습니다. 프로브는 닿을 수 없는 응답자마다 몇 초씩 기다리며, 이는 대략 5분에 한 번입니다. [SSL 인증서 모니터](/docs/monitor/ssl-certificate-monitor)를 참조하세요. |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | 이 프로브가 인증서 폐기 목록(CRL)을 보관하는 메모리(메가바이트), 최소 1. 각 CRL은 발급 기관의 다음 업데이트까지, 최대 1시간 동안 보관되며, 그 후에는 변경된 경우에만 다시 다운로드됩니다. 모니터가 사용하는 CRL이 다 들어가지 않으면 프로브는 그중 일부를 기한 전에 다운로드하고, 한 시간에 최대 한 번 경고를 로그에 남깁니다. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | 프로브가 한 번에 폴링하는 네트워크 장치의 수. 많은 장치를 폴링하는 프로브라면 값을 높이세요. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | 실패한 네트워크 모니터 확인 후 프로브가 동시에 실행하는 트레이스루트의 최대 수, 1에서 64까지. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

합성 모니터가 실행되는 한도(동시에 실행되는 수, 메모리, 디스크)는 [합성 모니터](/docs/monitor/synthetic-monitor) 페이지에 있습니다.

### OneUptime과의 통신

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | 없음 | 프록시 설정. [프록시를 통해 연결](#프록시를-통해-연결)을 참조하세요. |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | 프로브가 OneUptime에 보내는 각 요청의 기한. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | OneUptime에 보낸 요청이 이보다 느리면 경고를 기록합니다. |
| `PROBE_HOST_IP_ADDRESSES` | 없음 | 호스트 네트워크를 쓰지 않는 프로브를 위한 호스트의 IP 주소로, 쉼표로 구분합니다. 체크인할 때마다 프로브 자신의 주소와 함께 나열됩니다. [프로브 실행](#프로브-실행)을 참조하세요. |
| `PROBE_INGEST_BATCH_SIZE` | `50` | 프로브가 OneUptime으로 보내는 단일 배치 요청에 묶는 최대 점검 결과 수, 1에서 200까지. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | 프로브가 부분 배치를 전송하기 전에 기다리는 최대 시간(밀리초), 0에서 10000까지. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | OneUptime이 바쁠 때 프로브 메모리에 보관하는 미전송 점검 결과의 최대 수, 1에서 50000까지. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | 프로브가 OneUptime으로 보내는 단일 배치 요청에 묶는 최대 네트워크 장치 폴링 결과 수, 1에서 100까지. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | 프로브가 네트워크 장치 폴링 결과의 부분 배치를 전송하기 전에 기다리는 최대 시간(밀리초), 0에서 10000까지. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | OneUptime이 바쁠 때 프로브 메모리에 보관하는 미전송 네트워크 장치 폴링 결과의 최대 수, 1에서 20000까지. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#체크인할-때-프로브가-보내는-것). |

### 네트워크 검색

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90분) | 네트워크 검색 스윕 한 번의 기한으로, 지나면 포기하고 스캔을 실패로 보고합니다. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | 실행 중인 검색 스윕이 지금까지 찾은 호스트를 올리는 주기로, 긴 스캔도 진행 상황을 보여 주고 끝나기 전에 장치를 가져올 수 있습니다. 최소 `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | 검색 스윕이 동시에 살펴보는 주소의 고정된 수. 설정하지 않으면(또는 `0`) 스캔 대상에 맞춰 정해지며, 프로브 컨테이너가 아주 작거나 아주 크지 않다면 이것이 원하는 설정입니다. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | 스윕이 찾은 호스트의 역방향 DNS 이름(PTR)을 조회하는 시간 제한(밀리초). 아래를 참조하세요. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | 스캔 한 번의 NetBIOS 조회가 물어볼 수 있는 호스트 수. 아래를 참조하세요. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | 이 프로브에서 동시에 실행되는 독립적인 검색 스캔의 최대 수로, 1부터 16까지입니다. 아래를 참조하세요. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` : 설정하지 않으면(또는 `0`) 제한이 호스트 수에 맞춰 정해집니다. 약 860개 호스트까지는 60초이고, 늘어나서 최대 10분입니다. 1000부터 1200000까지 설정할 수 있습니다. 조회가 제시간에 닿지 못한 호스트는 역방향 DNS 이름을 얻지 못하고(SNMP나 NetBIOS가 이름을 주지 않으면 IP 주소로 표시됨), 스캔의 상태 메시지에 놓친 수가 나옵니다. 시간이 초과되거나 실패한 조회는 제한이 남아 있는 동안 한 번 다시 시도하며, 프로브의 네임서버에 차례로 묻습니다. 느린 DNS 서버 뒤의 큰 네트워크라면 값을 늘리세요.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` : NetBIOS 이름을 켠 스캔에서는 SNMP 시스템 이름이 없는 모든 호스트를 조회하며, 역방향 DNS 이름이 없는 호스트를 먼저 조회합니다. 설정하지 않으면(또는 `0`) 기본 상한 2,000을 유지하며, 1부터 4000까지 설정할 수 있습니다. 상한을 넘은 호스트는 조회하지 않고, 스캔의 상태 메시지에 그 수가 나옵니다. 값을 늘리면 조회 시간도 길어지고(시간 제한이 이 값으로 정해져 4,000개 호스트에서 약 104초), 네트워크에 NBSTAT 데이터그램도 늘어나 침입 탐지 규칙이 주목합니다.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` : 여유가 있는 동안 프로브는 매분 대기 중인 다른 스캔을 확인하므로, 긴 스캔이 다른 모든 스캔을 막지 않습니다. 모든 자리가 차 있으면 추가 스캔은 자리가 날 때까지 대기합니다. 스캔마다 자체 호스트 동시성이 있으므로 자원 사용량은 두 설정 모두에 따라 늘어납니다. 작은 컨테이너에서는 둘 중 한 한도를 낮추세요. 1로 설정하면 스캔을 하나씩 차례로 실행합니다.

동시 검색을 쓰도록 사용자 지정 프로브를 업그레이드하기 전에 OneUptime 서버를 업그레이드하세요. 서버가 프로브가 아직 실행 중인 스캔을 제외할 수 있어야 실행 중인 스캔을 편집할 때 새 구성이 안전하게 대기열에 들어갑니다. 업데이트된 프로브를 이전 서버에 연결할 때는 서버를 업그레이드할 때까지 `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1`을 설정하세요.

### 패킷 캡처

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | 꺼짐 | `true`로 설정하면 권한이 있는 사람이 대시보드에서 이 프로브의 패킷 캡처를 시작할 수 있습니다. 캡처에는 호스트 네트워킹과 `NET_RAW` capability도 필요합니다. [패킷 캡처](/docs/probe/packet-capture)를 참조하세요. |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | 이 프로브가 실행하는 가장 긴 패킷 캡처로, 5부터 1800까지입니다. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | 이 프로브가 만드는 가장 큰 캡처 파일로, 1부터 25까지입니다. |

### 프로브가 수신 대기하는 것

리스너를 켜거나 기본적으로 켜진 리스너를 그대로 두지 않는 한, 프로브는 나가는 연결만 만듭니다.

| 리스너 | 설정 | 기본값 | 자세히 |
| --- | --- | --- | --- |
| 수신 요청과 하트비트 | `PROBE_INGRESS_PORT` | 꺼짐 | [수신 요청 Ingress](/docs/probe/incoming-request-ingress) |
| SNMP 트랩 | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | 켜짐, UDP 162 | [네트워크 장치 모니터](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | 켜짐, UDP 및 TCP 5140 | [네트워크 이벤트](/docs/monitor/network-events) |
| NetFlow, IPFIX, sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | 켜짐, UDP 2055, 4739, 6343 | [네트워크 트래픽](/docs/monitor/network-traffic) |
| 상태 확인 | `PORT` | 켜짐, TCP 3874 | `/status/live` 및 `/status/ready` |

컨테이너 안에서는 호스트 네트워킹을 쓰거나 포트를 게시해야만 다른 머신에서 그 포트에 닿을 수 있습니다.

Syslog 수신기는 1분에 최대 `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE`개(기본값 `600`)의 메시지를 전달합니다. 그 한도를 넘어도 네트워크 이벤트로 읽은 메시지는 같은 수만큼 더 전달하고, 나머지는 버리며, 버린 개수를 로그에 남깁니다.

`PROBE_NAME`과 `PROBE_DESCRIPTION`은 `REGISTER_PROBE_KEY`로 스스로를 등록하는 프로브(자체 호스팅 설치가 모든 프로젝트를 위해 실행하는 프로브 등)만 읽습니다. 사용자 지정 프로브는 이름과 설명을 대시보드에서 가져옵니다.

## 문제 해결

### 연결이 끊긴 프로브 진단

프로브가 OneUptime에 보내는 요청이 성공하지 않게 되면 프로브는 `Disconnected`로 표시됩니다. 실패한 각 요청이 어디서 멈췄는지 프로브 로그에 나오므로 추측할 일은 거의 없습니다.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### 시작할 때 출력되는 환경 블록 읽기

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### 실패 보고서 찾기

OneUptime에 보낸 요청이 실패할 때마다 `stalledAt`과 `whatThisMeans`가 담긴 블록이 기록됩니다. `stalledAt`은 요청이 끝내 넘지 못한 단계입니다.

| `stalledAt` | 의미 |
| --- | --- |
| `SocketAssignment` | 머신에서 아무것도 나가지 않았습니다. 소켓 풀이 가득 찼거나, 설정된 프록시가 CONNECT 터널을 완성하지 못했습니다. |
| `TcpConnect` | 머신이 SYN을 보냈지만 아무것도 돌아오지 않았습니다. 방화벽이나 보안 장비가 패킷을 버리고 있거나, 호스트에 닿을 수 없습니다. |
| `TlsHandshake` | TCP는 연결됐지만 TLS가 끝나지 않았습니다. 대개 TLS를 검사하는 중간 장비 때문입니다. |
| `RequestSend` | 연결은 됐지만 요청이 끝까지 쓰이지 않았습니다. 상대편이 읽기를 멈췄습니다. |
| `WaitingForServerResponse` | 요청은 전달됐지만 서버가 아무것도 보내지 않았습니다. **프로브의 네트워크는 정상입니다** . OneUptime 서버, 로드 밸런서, 리버스 프록시를 확인하세요. |
| `ResponseBody` | 서버가 응답을 시작했다가 중간에 멈췄습니다. |
| `Unknown` | 프로브가 요청이 어디서 멈췄는지 알 수 없었습니다. 다음으로 아래의 연결 자체 테스트를 읽으세요. |

같은 블록에는 `deadlineOverrunInMs`도 나옵니다. 45000ms 기한이 실제 시간으로 45000ms보다 훨씬 오래 걸렸다면 프로브 프로세스 자체가 막혀 있었던 것입니다. 네트워크를 조사하기 전에 블록의 `probeProcess.eventLoopMaxDriftInMs`를 확인하세요.

#### 연결 자체 테스트 읽기

연속 세 번 실패하면 프로브는 같은 서버를 한 층씩(DNS, 그다음 TCP, 그다음 TLS, 그다음 실제 HTTP 왕복) 테스트하고 각 단계를 소요 시간과 함께 기록합니다. 처음 실패한 단계가 답입니다. 프록시가 설정되어 있으면 프로브는 프록시까지의 구간을 테스트합니다. 프로브가 실제로 거치는 구간은 그것뿐이기 때문입니다. 이 테스트는 최대 5분에 한 번 실행됩니다.

#### 실패가 되기 전에 느린 요청 지켜보기

성공했지만 `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`보다 오래 걸린 요청은 걸린 시간과 함께 기록됩니다. 20초짜리 요청을 기록하기 시작한 프로브는 45초 기한을 넘어가는 중입니다.
:::

OneUptime 서버 쪽에서도 느리게 응답한 프로브 요청이나, 응답을 보내기 전에 프로브가 포기한 요청이 프로브의 id와 함께 기록됩니다. 이 두 로그를 함께 보면 연결의 어느 쪽에 문제가 있는지 알 수 있습니다.

### 프로브가 지연됨

프로브의 모니터가 확인 시각을 1분 넘게 기다려 설정보다 덜 자주 확인되면 프로브는 **지연됨** 상태입니다. 이때 **사용자 지정 프로브** 테이블의 프로브 **상태**에 얼마나 지연되었는지가 15분처럼 표시됩니다. 가장 오래 기다린 모니터가 확인 시각이 지나고 기다린 시간입니다. 프로브 페이지의 **모니터 확인**에도 같은 내용과 언제부터인지 표시됩니다. 자체 호스팅 OneUptime이 직접 실행하는 프로브는 관리자 대시보드의 OneUptime 상태에도 얼마나 지연되었는지, 언제부터인지와 함께 표시됩니다. 프로브가 폴링하는 네트워크 디바이스도 마찬가지입니다. 디바이스가 폴링 시각을 1분 넘게 기다리면 프로브 **상태**도 **지연됨**으로 표시되고, 프로브 페이지에 **네트워크 디바이스 폴링**이 얼마나 지연되었는지, 언제부터인지와 함께 표시됩니다. 이때 차례를 기다리는 디바이스는 오프라인이 되지 않고 모니터의 상태를 유지하며, 프로브 소유자에게는 한 번 알립니다. [네트워크 장치 모니터](/docs/monitor/network-device-monitor#디바이스-하나씩)를 참고하세요. 글로벌 프로브가 지연되면 마스터 관리자에게 알리며, [프로브 상태 모니터](/docs/monitor/probe-status-monitor)는 사용자의 프로브가 지연되면 경고를 만들 수 있습니다.

OneUptime이 프로브에 작업을 넘기지 않아 프로브가 지연될 수도 있습니다. OneUptime의 App 레플리카가 프로브의 작업 요청 대부분에 사용 중이라고 응답하면 모든 프로브가 한꺼번에 지연됩니다. 이때 프로브 페이지에는 프로브에서 바꿀 것 대신 그 사실과 언제부터인지가 표시됩니다. 프로브에서 바꿀 것은 없으며, OneUptime이 다시 작업을 나눠 주면 곧 따라잡습니다. 자체 호스팅 OneUptime에서는 관리자 대시보드의 OneUptime 상태가 그 App 레플리카들의 이름을 보여 주고, 먼저 다시 시작하는 것부터 무엇을 해야 하는지 알려 줍니다. 마스터 관리자는 [중단 알림](/docs/emails/email-providers#이메일이나-프로브가-멈추면-알림-받기)으로 알림을 받으며, 그 레플리카들은 각각 로그에 `Probe alarm:` 줄을 남깁니다.

프로브는 한 번에 최대 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT`개(기본값으로 10개)의 모니터를 확인하고, 자리가 나는 대로 더 요청합니다. 프로브는 매분 같은 시점에 모니터를 요청하며, 차례가 된 것을 처리하는 데 다음 1분까지 걸리면 그때부터 1분 중 더 이른 시점에 요청하므로 모니터는 계속 매분 확인됩니다. 확인할 수 있는 것보다 많은 모니터의 확인 시각이 되면, 예를 들어 많은 확인이 시간 초과까지 걸리면 지연됩니다. 따라잡게 하려면:

- 프로브를 업데이트하세요. 이전 버전의 프로브는 1분에 한 번만 모니터를 요청하므로 1분에 최대 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT`개만 확인합니다.
- 한 번에 더 많은 모니터를 확인하게 하세요. `PROBE_MONITORING_WORKERS` 값을 높인 다음 프로브를 다시 시작하세요. 자체 호스팅 OneUptime이 실행하는 프로브라면 Docker Compose에서는 `config.env`의 `GLOBAL_PROBE_1_MONITORING_WORKERS`(`GLOBAL_PROBE_2_NAME`으로 이름을 정한 프로브는 `GLOBAL_PROBE_2_MONITORING_WORKERS`), Helm 차트에서는 값의 프로브 `monitoringWorkers`입니다.
- CPU와 메모리를 더 주거나, 같은 `PROBE_ID`와 `PROBE_KEY`로 프로브를 하나 더 실행하세요. 복사본끼리 모니터를 나눠 맡습니다.

프로브는 한 번에 최대 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`개(기본값으로 25개)의 네트워크 디바이스를 폴링하고, 자리가 나는 대로 더 요청합니다. 폴링할 수 있는 것보다 많은 디바이스의 폴링 시각이 되면, 예를 들어 많은 디바이스가 응답하지 않아 폴링이 시간 초과까지 걸리면 지연됩니다. 따라잡게 하려면:

- 프로브를 업데이트하세요. 이전 프로브는 1분에 한 번만 디바이스를 요청하므로 1분에 최대 `NETWORK_DEVICE_POLL_FETCH_LIMIT`개(기본값 250개)만 폴링합니다.
- 한 번에 더 많은 디바이스를 폴링하게 하세요. `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 값을 높인 다음 프로브를 다시 시작합니다. 자체 호스팅 OneUptime이 실행하는 프로브의 경우 Docker Compose에서는 `config.env`의 `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`(`GLOBAL_PROBE_2_NAME`으로 이름을 정한 프로브는 `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY`), Helm 차트에서는 프로브의 `networkDevicePollConcurrency` 값입니다.
- CPU와 메모리를 더 주거나, 같은 `PROBE_ID`와 `PROBE_KEY`로 프로브를 하나 더 실행하세요. 복사본끼리 디바이스를 나눠 맡습니다.
- 디바이스 일부를 다른 프로브로 옮기세요.

디바이스 폴링이 지연되는 동안 프로브 페이지에는 1분에 폴링하는 디바이스 수, 각 디바이스를 설정한 빈도로 폴링하는 데 필요한 수, 그리고 밀리지 않으려면 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 값을 얼마로 설정하고 복사본을 몇 개 실행해야 하는지가 표시됩니다. 소유자에게 가는 알림에도 같은 내용이 적혀 있습니다. 자체 호스팅 OneUptime이 직접 실행하는 프로브는 관리자 대시보드의 OneUptime 상태에 무엇을 설정해야 하는지가 표시됩니다.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### 그 밖의 문제

:::details 프로브가 시작하자마자 멈춥니다
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details 누군가 키를 재설정하기 전까지는 프로브가 작동했습니다
프로브 페이지의 **프로브 키 재설정** 은 새 키를 만들고, 이전 키는 즉시 작동을 멈춥니다. **ID 및 키 표시** 로 새 키를 복사해 `PROBE_KEY`로 설정하고 프로브를 다시 시작하세요.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details 모니터가 사설 주소에 닿을 수 없다고 합니다
허용하기 전까지 프로브는 사설 주소를 거부합니다. 프로브에 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`를 설정하고 다시 시작하세요. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참조하세요.
:::

그래도 문제가 계속되면 [GitHub](https://github.com/oneuptime/oneuptime)에 이슈를 만들거나 [지원팀에 문의](https://oneuptime.com/support)하세요.

## 다음 단계

:::cards
- [모니터 만들기](/docs/monitor/create-monitor): 무엇을 확인하고 어떤 프로브로 확인할지 고릅니다.
- [수신 요청 Ingress](/docs/probe/incoming-request-ingress): 인터넷에 접근할 수 없는 서비스가 프로브를 통해 하트비트를 보내게 합니다.
- [패킷 캡처](/docs/probe/packet-capture): 프로브가 보는 트래픽을 대시보드에서 캡처합니다.
- [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access): 프로브가 사설 주소를 확인하게 합니다.
:::
