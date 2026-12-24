# 서버 / VM 모니터

서버 / VM 모니터는 OneUptime 인프라 에이전트(`oneuptime-infrastructure-agent`)를 통해 머신 한 대를 감시합니다. 이 에이전트는 30초마다 CPU, 메모리, 디스크, 부하, 네트워크, 실행 중인 프로세스를 OneUptime에 보고하는 작은 서비스입니다. 이 페이지에서는 에이전트를 서버 / VM 모니터에 연결하는 방법, 에이전트가 보고하는 내용, 그리고 서버가 온라인인지 오프라인인지 판단하는 기준을 작성하는 방법을 설명합니다.

> [!IMPORTANT]
> **모니터 생성** 에서는 더 이상 **서버 / VM** 을 선택할 수 없습니다. 이미 있는 서버 / VM 모니터는 계속 작동하며, 이 페이지의 모든 내용이 적용됩니다. 새 서버를 감시하려면 대신 [호스트 모니터](/docs/monitor/host-monitor)를 만드세요. [호스트 OpenTelemetry 수집기](/docs/telemetry/host-otel-collector)가 보내는 호스트 메트릭으로 경고를 보냅니다.

:::cards
- [에이전트 연결](#에이전트-연결): 설치하고, 모니터의 비밀 키를 전달한 뒤 시작합니다.
- [에이전트가 보고하는 내용](#에이전트가-보고하는-내용): CPU, 메모리, 디스크, 부하, 네트워크, 프로세스.
- [모니터링 기준](#모니터링-기준): 서버를 온라인 또는 오프라인으로 볼 시점을 정합니다.
- [문제 해결](#문제-해결): 에이전트가 보고하지 않거나 모니터가 오프라인이 되지 않을 때.
:::

## 작동 방식

에이전트는 시스템 서비스로 실행됩니다. 30초마다 보고서를 수집해 모니터의 비밀 키로 서명한 뒤 OneUptime URL로 보냅니다. OneUptime은 수치를 모니터의 메트릭으로 저장하고 보고서를 모니터의 기준과 대조합니다.

무응답은 따로 확인합니다. OneUptime은 매분 3분 이상 보고가 없는 모든 서버 / VM 모니터의 **온라인 여부** 기준을 다시 평가하며, 기준이 허용하는 시간(기본값 3분)보다 오래 응답이 없는 서버를 오프라인으로 간주합니다. **온라인 여부** 기준이 없는 모니터는 에이전트가 응답하지 않는다는 이유만으로는 오프라인으로 표시되지 않습니다. 그동안 다른 기준이 연 것은 열린 채로 남습니다. 디스크가 가득 찬 것에 대한 인시던트는 무응답이 아니라 이후의 보고로 해결됩니다. 이 무응답에는 OneUptime이 데이터를 받고 있던 시간만 포함됩니다. OneUptime 자체가 재시작, 업그레이드, 밀린 작업 처리 중이던 시간은 포함되지 않으며, 자세한 내용은 [OneUptime이 데이터를 받지 못할 때](/docs/monitor/when-oneuptime-is-not-receiving)에서 설명합니다.

```mermaid title="Server / VM 모니터가 데이터를 받는 방식"
flowchart TB
    agent["인프라 에이전트"] -->|"30초마다 보고서"| oneuptime["OneUptime"]
    oneuptime --> criteria{"기준 충족?"}
    sweep["매분 확인"] -->|"3분간 보고서 없음"| criteria
    criteria -->|"예"| outcome["상태 변경, 경고 또는<br/>인시던트"]
```

## 시작하기 전에

- 프로젝트에 있는 서버 / VM 모니터.
- 모니터를 편집할 수 있는 권한. 비밀 키와 이를 포함한 설정 명령은 모니터를 편집할 수 있는 사람에게만 표시됩니다.
- 서버의 root 권한(Linux, macOS) 또는 관리자 권한(Windows). 에이전트는 자신을 시스템 서비스로 설치합니다.
- Linux (systemd, OpenRC, or SysV init), FreeBSD (x86-64), macOS, or Windows on the server, on x86-64 or ARM64 ([Supported systems](#supported-systems)).
- 서버에서 OneUptime URL로 나가는 HTTPS 연결(직접 또는 HTTP 프록시를 통해).

## 에이전트 연결

아래 명령은 `https://oneuptime.com`과 `YOUR_SECRET_KEY`를 사용합니다. 모니터 자체의 설정 명령에는 OneUptime URL과 모니터의 비밀 키가 이미 채워져 있으므로, 가능하면 모니터에서 복사하세요.

:::steps
### 모니터의 설정 명령 열기

**모니터** 로 이동해 서버 / VM 모니터를 열고 **문서** 를 선택합니다. **Set up your Server Monitor (Linux/Mac)** 및 **Set up your Server Monitor (Windows)** 카드에 이 모니터용 명령이 있습니다. 에이전트가 처음 보고하기 전까지는 모니터의 **개요** 에도 표시됩니다.

### 에이전트 설치

:::tabs
@tab Linux
Debian과 Ubuntu에서는 OneUptime apt 저장소를 추가하고 그 저장소에서 에이전트를 설치합니다.

```bash
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://packages.oneuptime.com/gpg.key -o /etc/apt/keyrings/oneuptime.asc
sudo chmod a+r /etc/apt/keyrings/oneuptime.asc
echo "deb [signed-by=/etc/apt/keyrings/oneuptime.asc] https://packages.oneuptime.com/deb stable main" | sudo tee /etc/apt/sources.list.d/oneuptime.list
sudo apt-get update
sudo apt-get install oneuptime-infrastructure-agent
```

RHEL, Rocky Linux, AlmaLinux, Fedora, Amazon Linux에서는 OneUptime yum 저장소를 추가하고 그 저장소에서 에이전트를 설치합니다. `dnf`가 없는 곳에서는 `yum`을 사용하고, 물어보면 OneUptime 서명 키를 수락하세요.

```bash
sudo curl -fsSL https://packages.oneuptime.com/rpm/oneuptime.repo -o /etc/yum.repos.d/oneuptime.repo
sudo dnf install oneuptime-infrastructure-agent
```

그 밖의 배포판에서는 설치 스크립트를 사용합니다.

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab macOS
Homebrew로 에이전트를 설치합니다.

```bash
brew install oneuptime/tap/oneuptime-infrastructure-agent
```

또는 설치 스크립트를 사용합니다.

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab Windows
관리자 권한으로 연 **명령 프롬프트** 에서 winget으로 에이전트를 설치합니다.

```shell
winget install --id OneUptime.InfrastructureAgent --exact --scope machine
```

그런 다음 **명령 프롬프트** 를 관리자 권한으로 다시 열면 `oneuptime-infrastructure-agent`가 경로에 있습니다.

winget 없이 설치하려면 에이전트를 직접 내려받습니다.

1. [최신 GitHub 릴리스](https://github.com/OneUptime/oneuptime/releases/latest)에서 에이전트를 내려받습니다. x64는 `oneuptime-infrastructure-agent_windows_amd64.zip`, ARM64는 `oneuptime-infrastructure-agent_windows_arm64.zip`입니다.
2. zip 파일의 압축을 풉니다. 안에 `oneuptime-infrastructure-agent.exe`가 있습니다.
3. 압축을 푼 폴더에서 **명령 프롬프트** 를 관리자 권한으로 엽니다.

Intune, Configuration Manager 또는 그룹 정책으로 에이전트를 배포하려면 같은 릴리스의 `oneuptime-infrastructure-agent-amd64.msi`(또는 `oneuptime-infrastructure-agent-arm64.msi`)를 사용합니다. 에이전트는 `C:\Program Files\OneUptimeInfrastructureAgent`에 설치되며, 새 MSI는 그 자리에서 업그레이드하고 에이전트를 다시 시작합니다. 이전 릴리스의 MSI는 업그레이드할 수 없으므로 먼저 한 번 제거하세요.
:::

어느 방법이든 사용 중인 운영 체제와 프로세서(x86-64 또는 ARM64)에 맞는 최신 릴리스를 설치합니다. apt와 yum 저장소에는 각 GitHub 릴리스에 첨부된 `.deb`와 `.rpm` 패키지가 `https://packages.oneuptime.com/gpg.key`의 키로 서명되어 있고, 패키지는 바이너리를 `/usr/bin`에 둡니다. `sudo`로 실행하면 설치 스크립트는 `oneuptime-infrastructure-agent` 바이너리를 `/usr/local/bin`에 두고(`sudo` 없이 실행하면 `$HOME/bin`), `curl` 또는 `wget`으로 내려받습니다. 자체 호스팅에서는 스크립트가 사용자의 OneUptime URL에서 제공됩니다.

### 모니터에 연결

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab Windows
```shell
oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
:::

`configure`는 비밀 키와 URL을 에이전트의 구성 파일에 저장하고 에이전트를 시스템 서비스로 설치합니다. 두 플래그 모두 필수입니다. 자체 호스팅에서는 `https://oneuptime.com`을 사용자의 URL로 바꾸세요.

서버가 프록시를 통해 인터넷에 연결된다면 `--proxy-url`을 추가합니다.

```bash
sudo oneuptime-infrastructure-agent configure --proxy-url=http://proxy.example.com:8080 --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```

### 에이전트 시작

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent start
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent start
```
@tab Windows
```shell
oneuptime-infrastructure-agent start
```
:::

에이전트는 시작할 때 OneUptime에서 비밀 키를 확인하고 바로 첫 보고서를 보냅니다. OneUptime에 연결할 수 없는 동안에는 계속 다시 시도합니다. 5초 뒤에 다시 시도하고, 그다음부터는 매번 두 배씩 간격을 늘려 마지막에는 약 일 분마다 시도합니다.

### 보고되는지 확인

`sudo oneuptime-infrastructure-agent status`를 실행합니다(Windows에서는 `sudo` 없이). `Service is running`이 출력됩니다. OneUptime에서는 첫 보고서가 도착하면 모니터의 **개요** 에 설정 명령이 더 이상 표시되지 않고, **메트릭** 탭에서 서버 차트가 그려지기 시작합니다.
:::

## 에이전트 참조

### Supported systems

The agent runs as a service on Linux (systemd, OpenRC on Alpine/Gentoo/Artix, or SysV init), FreeBSD (`rc.d`), OpenBSD (`rc.d`/`rcctl` when built from source), macOS (`launchd`), and Windows (Windows service), on x86-64 and ARM64 (x86-64 for FreeBSD prebuilt archives). Releases also publish `.apk` packages for Alpine Linux alongside `.deb` and `.rpm`. On any other system (such as Termux/Android or a container without an init system), the install script stops before it downloads anything, and `configure` before it saves anything, each saying why the agent does not run there.

Prebuilt archives are published for Linux (x86-64 and ARM64, static musl binaries plus `.deb`, `.rpm`, and `.apk`), FreeBSD (x86-64), macOS (x86-64 and ARM64), and Windows (x86-64 and ARM64). OpenBSD hosts can build `oneuptime-agent` from source and manage it natively with `rcctl`, while Termux/Android hosts can keep the agent of 18.7.0 (which gets no further fixes): see [Upgrading](/docs/installation/upgrading).

### 명령

| 명령 | 하는 일 |
| --- | --- |
| `configure --secret-key=<key> --oneuptime-url=<url>` | 설정을 저장하고 에이전트를 시스템 서비스로 설치합니다. 프록시를 통해 보고서를 보내려면 `--proxy-url=<url>`을 추가합니다. |
| `start` | 서비스를 시작합니다. `configure`를 실행하기 전에는 시작하지 않습니다. |
| `stop` | 서비스를 중지합니다. |
| `restart` | 서비스를 다시 시작합니다. |
| `status` | 서비스가 실행 중인지 중지되었는지 출력합니다. |
| `logs` | 에이전트 로그의 마지막 100줄을 출력합니다. `-n <lines>`는 다른 줄 수를 출력하고, `-f`는 새 줄을 계속 따라갑니다. |
| `uninstall` | 서비스를 제거하고 에이전트의 구성 파일을 삭제합니다. |
| `help` | 명령 목록을 보여 줍니다. |

Linux와 macOS에서는 `sudo`로, Windows에서는 관리자 권한의 **명령 프롬프트** 에서 실행합니다. 구성된 에이전트의 비밀 키, URL, 프록시를 바꾸려면 `stop`과 `uninstall`을 실행한 뒤 `configure`와 `start`를 다시 실행합니다. 각 명령은 무엇을 했는지, 또는 왜 실패했는지 출력하고 같은 내용을 에이전트 로그에도 기록합니다. 장애로 서비스가 멈추면 서비스 관리자가 서비스를 다시 시작하며, Linux와 Windows에서는 2분 뒤에 다시 시작합니다. 이전 에이전트의 `configure`로 설정한 Windows 서비스는 `uninstall`과 `configure`를 다시 실행해야 다시 시작됩니다.

### 파일

| 파일 | Linux 및 macOS | Windows |
| --- | --- | --- |
| 구성 | `/etc/oneuptime-infrastructure-agent/config.json` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\config.json` |
| 로그 | `/var/log/oneuptime-infrastructure-agent/oneuptime-infrastructure-agent.log` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\oneuptime-infrastructure-agent.log` |

에이전트가 이 디렉터리에 쓸 수 없으면 대신 `~/.oneuptime-infrastructure-agent/`를 사용합니다. 환경 변수 `ONEUPTIME_AGENT_CONFIG_PATH`와 `ONEUPTIME_AGENT_LOG_PATH`로 각 경로를 명시적으로 지정할 수 있습니다.

### 업그레이드와 제거

에이전트는 설치한 방법과 같은 방법으로 업그레이드합니다.

| 설치 방법 | 업그레이드 |
| --- | --- |
| apt | `sudo apt-get update && sudo apt-get install --only-upgrade oneuptime-infrastructure-agent` |
| dnf 또는 yum | `sudo dnf upgrade oneuptime-infrastructure-agent` |
| Homebrew | `brew upgrade oneuptime-infrastructure-agent` |
| winget | `winget upgrade --id OneUptime.InfrastructureAgent --exact` |
| MSI | 새 MSI를 설치합니다. |
| 설치 스크립트 | 설치 스크립트를 다시 실행합니다. |

업그레이드해도 실행 중인 에이전트는 다시 시작되지 않으므로, 그 뒤에 `restart`를 실행하세요. Windows에서는 `winget upgrade` 전에 `stop`을, 후에 `start`를 실행합니다. 서비스가 프로그램을 실행하는 동안에는 winget이 프로그램을 바꿀 수 없습니다.

에이전트를 제거하려면 먼저 `uninstall`을 실행한 다음, 설치에 사용한 도구로 패키지를 제거합니다. 예: `sudo apt-get remove oneuptime-infrastructure-agent`.

## 에이전트가 보고하는 내용

모든 보고서에는 서버의 호스트 이름과 다음 내용이 들어 있습니다.

| 영역 | 보고되는 내용 |
| --- | --- |
| CPU | 사용률(%), 코어 수, 코어별 사용률, user, system, idle, I/O 대기, steal, nice, IRQ, soft IRQ에 쓴 시간(이전 보고서 이후) |
| 메모리 | 전체, 사용 중, 여유, 사용 가능 메모리, 버퍼와 캐시, 사용률(%), 그리고 스왑의 전체, 사용 중, 여유, 사용률(%) |
| 디스크 | 읽기 전용 이미지(snap, ISO)와 `/dev`를 제외한 마운트된 각 디스크의 마운트 경로, 장치, 파일 시스템, 전체·사용 중·여유 공간, `df`와 같은 방식으로 센 사용률(%), 읽고 쓴 바이트와 작업 수, I/O 시간 |
| 부하 | 1분, 5분, 15분 부하 평균 |
| 네트워크 | 각 인터페이스의 송수신 바이트와 패킷, 들어오고 나가는 오류와 드롭, 그리고 연결된 연결과 대기 중인 연결 |
| 호스트 | 운영 체제, 플랫폼과 버전, 커널 버전과 아키텍처, 가동 시간, 부팅 시각, 가상화, 프로세스 수 |
| 프로세스 | CPU, 그다음 메모리를 가장 많이 쓰는 최대 100개 프로세스와 모니터의 프로세스 필터가 지정하는 그 밖의 프로세스의 이름, PID, 명령, CPU(%), 메모리, 상태, 스레드, 사용자, 시작 시각. 보호된 Windows 프로세스처럼 명령줄을 읽을 수 없는 프로세스는 명령 없이 보고됩니다 |

운영 체제가 제공하지 않는 값은 생략되며, 보고서에 없는 값에 대한 조건은 충족되지 않습니다. 빠진 값은 0이 아닙니다. 모니터의 **메트릭** 탭은 가용성, CPU, 메모리, 디스크 사용량과 디스크 I/O, 부하 평균, 스왑, 네트워크 트래픽과 오류, 연결, 가동 시간, 프로세스 수를 차트로 보여 줍니다.

macOS에서는 한 디스크의 볼륨들이 여유 공간을 함께 쓰므로, `/`와 같은 각 볼륨의 사용량은 디스크 전체의 사용량입니다. macOS의 `df`는 그 볼륨의 파일만 사용된 것으로 셉니다.

## 모니터링 기준

기준은 모니터가 언제 온라인, 성능 저하, 오프라인인지, 그리고 언제 경고나 인시던트를 여는지 정합니다. 기준의 각 필터에는 **필터 유형**, **필터 조건**, 그리고 대부분의 유형에서 값이 있습니다.

| 필터 유형 | 확인하는 내용 | 필터 조건 |
| --- | --- | --- |
| 온라인 여부 | 에이전트가 최근(기본값은 최근 3분 이내)에 보고했는지 | 참, 거짓 |
| CPU 사용률(%) | 전체 CPU 사용률 | 보다 큼, 보다 작음, 이상, 이하 |
| 메모리 사용률(%) | 사용 중인 메모리 | CPU와 같음 |
| 디스크 사용률(%) | **디스크 경로** 에 지정한 디스크의 사용률 | CPU와 같음 |
| 스왑 사용률(%) | 사용 중인 스왑 | CPU와 같음 |
| CPU IO 대기(%) | CPU 시간 중 I/O를 기다린 비율 | CPU와 같음 |
| 평균 부하(1분) | 최근 1분의 부하 평균 | CPU와 같음 |
| 평균 부하(5분) | 최근 5분의 부하 평균 | CPU와 같음 |
| 평균 부하(15분) | 최근 15분의 부하 평균 | CPU와 같음 |
| 서버 프로세스 이름 | 이 이름의 프로세스가 실행 중인지(대소문자 구분 없음) | 실행 중, 실행 중 아님 |
| 서버 프로세스 명령 | 정확히 이 명령줄의 프로세스가 실행 중인지(대소문자 구분 없음) | 실행 중, 실행 중 아님 |
| 서버 프로세스 PID | 이 PID의 프로세스가 실행 중인지 | 실행 중, 실행 중 아님 |

**디스크 경로** 에는 `/`, `/mnt/data`, `C:\`, `/dev/sda1` 같은 마운트 지점이나 장치를 넣습니다. 비워 두면 `/`입니다. `*`를 입력하면 에이전트가 보고하는 모든 디스크를 확인합니다. 임계값을 넘는 디스크마다 따로 경고가 생기므로, 두 번째 디스크가 차더라도 첫 번째 디스크의 열린 경고 뒤에 가려지지 않습니다. 대소문자와 끝에 붙은 `/` 또는 `\`는 상관없으며, 장치는 그 장치에서 마운트된 디스크를 뜻합니다. 에이전트가 보고하는 어떤 디스크도 가리키지 않는 경로는 일치하지 않습니다. 에이전트가 서버의 프로세스를 읽지 못하면 보고서에 프로세스 목록이 없으며, 프로세스가 실행 중인지 확인하는 필터든 실행 중이 아닌지 확인하는 필터든 어떤 프로세스 필터도 일치하지 않습니다.

프로세스 필터는 보고서에 나열된 100개만이 아니라 서버의 모든 프로세스를 확인합니다. 에이전트는 시작할 때와 그 후 5분마다 모니터의 프로세스 필터가 지정하는 이름, 명령줄, PID를 OneUptime에 묻고, 각 보고서에는 나머지 프로세스 중에서 찾은 값마다 프로세스 하나가 추가됩니다. 에이전트가 마지막으로 물은 뒤에 추가되거나 변경된 필터는 에이전트가 다시 물을 때까지 보고서에 나열된 프로세스만 확인합니다. 그중에 있는 프로세스는 실행 중이고, 그 밖의 프로세스는 실행 중인지 알 수 없으므로 두 조건 모두 충족되지 않습니다. 버전 18.3.0 이하의 에이전트는 묻지 않으며, 나열하는 100개 밖의 프로세스는 실행 중이 아닌 것으로 간주됩니다. 모든 프로세스를 확인하려면 에이전트를 업그레이드하세요.

### 일정 기간에 걸쳐 평가

**일정 기간에 걸쳐 이 기준을 평가** 는 기준 양식에 있는 별도의 체크박스이며 필터 조건이 아닙니다. **온라인 여부** 와 모든 숫자형 필터 유형에서 사용할 수 있습니다. 이를 켜면 최신 확인 값 대신, **지난** 으로 정한 기간에 대한 집계값(**평가** 에서 선택: 평균, 합계, 최댓값, 최솟값, 백분위수, 모든 값, 임의의 값, 개수, 백분율, 상태 변경, 이전 검사)을 비교합니다. **온라인 여부** 필터에서는 이 기간이 서버를 오프라인으로 보기 전까지 에이전트가 응답하지 않아도 되는 시간입니다.

**모든 값** 은 기간이 실제로 데이터로 채워졌을 때만 일치합니다. 방금 만든 모니터나 확인 기록이 끊긴 모니터에는 최근 N분에 대해 판단할 만큼의 기록이 없으므로, 기준은 가진 값 하나로 일치시키지 않고 기다립니다. **임의의 값** 은 "확인 한 번이라도 넘으면 바로 알려 줘"를 위한 설정이며, 여전히 즉시 작동합니다.

**데이터가 없는 경우** 는 기간이 기준을 뒷받침하지 못하는 동안 어떻게 할지 정합니다.

| 데이터가 없는 경우 | 동작 | 용도 |
| --- | --- | --- |
| **Ignore**(기본값) | 기준이 일치하지 않습니다. | 일반적인 임계값 경고. |
| **트리거** | 데이터가 없는 것 자체를 문제로 취급합니다. | 무응답 자체가 장애인 하트비트 방식의 확인. |
| **Treat As Zero** | 기간을 하나의 0으로 비교합니다. | "이벤트 없음"이 정말로 0을 뜻하는 카운터. |

> [!TIP]
> CPU와 부하는 항상 짧게 치솟습니다. 보고서 하나로 경고를 보내지 말고, **평균** 이나 **모든 값** 으로 몇 분에 걸쳐 평가하세요.

### 기준 예시

| 목표 | 필터 유형 | 필터 조건 | 값 |
| --- | --- | --- | --- |
| 에이전트가 보고를 멈추면 서버를 오프라인으로 표시 | 온라인 여부 | 거짓 | — |
| CPU 사용률이 90%를 넘으면 경고 | CPU 사용률(%) | 보다 큼 | `90` |
| 루트 디스크가 85% 넘게 차면 경고 | 디스크 사용률(%), **디스크 경로** `/` | 보다 큼 | `85` |
| 85% 넘게 찬 디스크마다 하나씩 경고 | 디스크 사용률(%), **디스크 경로** `*` | 보다 큼 | `85` |
| 메모리 사용률이 80%를 넘으면 경고 | 메모리 사용률(%) | 보다 큼 | `80` |
| nginx가 멈추면 경고 | 서버 프로세스 이름 | 실행 중 아님 | `nginx` |

## 문제 해결

:::details 에이전트가 보고하지 않음
- 서비스가 실행 중인지 확인합니다: `sudo oneuptime-infrastructure-agent status`.
- 로그를 읽습니다: `sudo oneuptime-infrastructure-agent logs -n 50`. `Metrics successfully pushed to OneUptime server` 줄은 OneUptime이 보고서를 받았다는 뜻일 뿐, 받아들였다는 뜻은 아닙니다. OneUptime은 비밀 키를 확인하기 전에 응답하기 때문입니다. 보고서가 받아들여졌는지는 모니터의 **메트릭** 탭에 서버 차트가 그려지는지로 알 수 있습니다.
- 에이전트는 시작할 때 비밀 키를 확인하고, OneUptime이 거부하면 `Secret key is invalid`를 로그에 남기고 종료합니다. 키를 모니터의 **설정** 페이지에 있는 **서버 모니터 비밀 키 재설정** 의 키와 비교하세요. OneUptime에 연결할 수 없는 동안에는 에이전트가 `The secret key could not be verified with OneUptime yet`를 로그에 남기고 다시 시도합니다.
- 서버가 HTTPS로 OneUptime URL에 닿을 수 있는지, 방화벽이 나가는 연결을 막지 않는지 확인합니다.
:::

:::details `sudo`가 명령을 찾을 수 없다고 함
패키지는 에이전트를 모든 경로에 있는 `/usr/bin`에 둡니다. `sudo`로 실행하면 설치 스크립트는 에이전트를 `/usr/local/bin`에 두는데, RHEL 같은 일부 시스템은 이 디렉터리를 sudo 경로에 넣지 않습니다. 이런 시스템에서는 스크립트가 `sudo /usr/local/bin/oneuptime-infrastructure-agent configure ...`처럼 에이전트의 전체 경로로 명령을 출력합니다. 예전 스크립트는 에이전트를 `$HOME/bin`, 즉 `sudo`에서는 `/root/bin`에 두었습니다. 그때 설치한 에이전트는 이 전체 경로로 실행하거나 다시 설치하세요. 대신 시스템 경로에 있는 디렉터리에 설치하려면 스크립트에 `-b`를 넘깁니다.

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash -s -- -b /usr/bin
```
:::

:::details `start`가 서비스 구성을 찾을 수 없다고 함
`configure`를 실행하지 않았거나 `uninstall`이 구성을 제거했습니다. 비밀 키와 URL로 `configure`를 실행한 다음 `start`를 실행하세요.
:::

:::details 서버가 꺼져도 모니터가 오프라인이 되지 않음
응답이 없는 서버를 오프라인으로 표시하는 것은 **온라인 여부** 기준뿐입니다. **필터 조건** 을 **거짓** 으로 설정한 기준을 추가하고, 바꿀 모니터 상태를 지정하세요.
:::

:::details 보고서가 프록시를 통과하지 못함
- `--proxy-url`에 넘긴 프록시 URL과 포트를 확인합니다.
- 프록시가 OneUptime URL로의 연결을 허용하는지 확인합니다.
- 프록시를 바꾸려면 `stop`과 `uninstall`을 실행하고, 새 `--proxy-url`로 `configure`를 실행한 다음 `start`를 실행합니다.
:::

## 다음 단계

:::cards
- [호스트 모니터](/docs/monitor/host-monitor): OpenTelemetry 호스트 메트릭을 기반으로 하는, 새 서버에 쓰는 모니터.
- [호스트 OpenTelemetry 수집기](/docs/telemetry/host-otel-collector): Linux, macOS, Windows에서 호스트 메트릭과 로그를 보냅니다.
- [인시던트 및 경고 템플릿](/docs/monitor/incident-alert-templating): CPU, 메모리, 디스크, 프로세스 정보를 인시던트 제목에 넣습니다.
:::
