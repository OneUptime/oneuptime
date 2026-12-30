# 리소스 관리

이 페이지는 첫 리소스가 실행된 뒤의 프로바이더 리소스를 다룹니다. kind와 필드의 이름이 정해지는 방식, 리소스가 서로를 참조하는 방법, 프로젝트에 이미 있는 것을 가져오는 방법, OneUptime이 만드는 시크릿, Kubernetes 밖에서 이루어진 변경이 어떻게 되는지, 그리고 리소스가 준비되지 않을 때 확인할 것입니다. 프로바이더를 설치하고 첫 리소스를 만들려면 [Crossplane 개요](/docs/crossplane/index)부터 시작하세요.

:::cards
- [kind와 필드](#kind와-필드): 바탕이 되는 Terraform 리소스와 이름을 짓는 방식.
- [다른 리소스 참조하기](#다른-리소스-참조하기): ID 대신 이름으로 참조하며, 모니터 단계의 어느 깊이에서든 쓸 수 있습니다.
- [이미 있는 것 가져오기](#이미-있는-것-가져오기): 레코드를 ID로 관찰한 다음 관리를 넘겨받습니다.
- [리소스 문제 해결](#리소스-문제-해결): 컨디션, 이벤트, 프로바이더 로그.
:::

## kind와 필드

[Terraform 프로바이더](/docs/terraform/index)의 각 리소스는 CamelCase로 이름을 붙인 kind가 됩니다. `oneuptime_status_page`는 `StatusPage`, `oneuptime_on_call_policy`는 `OnCallPolicy`입니다. Spec, Status, List로 끝나게 되는 이름에는 Definition이 붙으므로 `oneuptime_monitor_status`는 `MonitorStatusDefinition`입니다. 다음은 kind의 일부입니다.

| kind | 나타내는 레코드 | Terraform 리소스 |
| --- | --- | --- |
| `Monitor` | 모니터 | `oneuptime_monitor` |
| `StatusPage` | 상태 페이지 | `oneuptime_status_page` |
| `OnCallPolicy` | 온콜 정책 | `oneuptime_on_call_policy` |
| `Team` | 팀 | `oneuptime_team` |
| `Label` | 레이블 | `oneuptime_label` |
| `IncidentSeverity` | 인시던트 심각도 | `oneuptime_incident_severity` |
| `MonitorStatusDefinition` | 모니터 상태 | `oneuptime_monitor_status` |
| `TelemetryIngestionKey` | 텔레메트리 수집 키 | `oneuptime_telemetry_ingestion_key` |

`kubectl api-resources --api-group=crossplane.oneuptime.com`은 클러스터에서 활성화된 모든 kind를 나열합니다.

kind의 필드는 Terraform 리소스의 인수를 camelCase로 바꾼 것이며, `spec.forProvider` 아래에 둡니다. 예를 들어 `monitoring_interval`은 `monitoringInterval`입니다. Terraform에서 `jsonencode()`로 쓰는 필드는 JSON 문자열을 받습니다. `kubectl explain`은 각 필드를 Terraform 프로바이더와 같은 방식으로 설명하며, [Terraform 완전한 가이드](/docs/terraform/complete-guide)에서 사용 방법을 볼 수 있습니다.

```bash
kubectl explain monitors.spec.forProvider --api-version=crossplane.oneuptime.com/v1alpha1
```

`status.atProvider`는 OneUptime에 있는 그대로의 레코드를 `id`와 함께 보여 줍니다. 생략한 필드를 OneUptime이 기본값 등으로 채우면, 그 값은 레코드가 만들어진 뒤 `spec.forProvider`에 복사됩니다. 그래서 다음 확인에서 바꿀 것이 없습니다. 단, OneUptime이 직접 최신으로 유지하는 필드나 OneUptime도 바꾸는 필드는 절대 복사되지 않습니다. [OneUptime이 최신으로 유지하는 필드](#oneuptime이-최신으로-유지하는-필드)를 참고하세요.

## 다른 리소스 참조하기

다른 레코드의 ID를 담는 필드는 모두 그 레코드를 나타내는 리소스에 대한 참조도 받습니다. `<field>Ref`는 같은 네임스페이스의 리소스를 이름으로 지정하고, `<field>Selector`는 Kubernetes 레이블로 리소스를 고릅니다. `labels`처럼 ID 목록을 담는 필드는 `labelsRefs`와 `labelsSelector`를 받습니다. 프로바이더는 참조한 리소스가 OneUptime에 생길 때까지 기다린 다음 그 ID를 채웁니다.

```yaml title="selector.yaml"
spec:
  forProvider:
    labelsSelector:
      matchLabels:
        tier: production
```

참조는 모니터 단계 안에서도 쓸 수 있습니다. 기준의 상태(`monitorStatusIdRef`), 그리고 기준이 만드는 인시던트와 경고의 심각도, 소유 팀, 온콜 정책, 레이블(`incidentSeverityIdRef`, `alertSeverityIdRef`, `ownerTeamIdsRefs`, `onCallPolicyIdsRefs`, `labelIdsRefs`)이 그렇습니다. 사람을 위한 kind는 없습니다. 필드는 `ownerUserIds`처럼 사용자 ID로 사람을 지정하며, 많은 kind는 `TeamMember`의 `userEmail`처럼 그 옆에 이메일 주소도 받습니다([사용자와 팀](/docs/terraform/people-and-teams)).

## 이미 있는 것 가져오기

레코드를 관찰하는 리소스는 ID로 레코드를 읽기만 하고, 변경하거나 삭제하지 않습니다. ID를 리소스의 외부 이름으로 설정하고, 관리 정책은 `Observe` 하나만 설정하세요.

```yaml title="team.yaml"
apiVersion: crossplane.oneuptime.com/v1alpha1
kind: Team
metadata:
  name: sre
  namespace: team-a
  annotations:
    crossplane.io/external-name: "<the team's ID>"
spec:
  managementPolicies: ["Observe"]
  providerConfigRef:
    kind: ProviderConfig
    name: default
  forProvider: {}
```

대시보드에서 그 레코드의 **개발자 → Crossplane** 페이지가 레코드의 ID가 담긴 이 매니페스트와, 필드를 그대로 둔 채 레코드를 가져오는 매니페스트를 작성해 줍니다. [OneUptime CLI](/docs/cli/resource-operations#레코드-나열)의 `oneuptime <resource> list`로 한 종류의 레코드 ID를 나열할 수도 있습니다. 리소스가 준비되면 `status.atProvider`에 레코드가 표시됩니다. 그때부터 레코드를 관리하려면 필드를 `spec.forProvider`에 쓰고 `managementPolicies`를 `["*"]`로 설정하세요.

## 시크릿

### OneUptime이 만드는 시크릿

일부 레코드에는 텔레메트리 수집 키의 시크릿처럼 OneUptime이 만드는 시크릿이 딸려 있습니다. 프로바이더는 이 시크릿을 리소스에 절대 넣지 않습니다. 대신 리소스 네임스페이스에 있는, `writeConnectionSecretToRef`가 이름을 지정한 Secret에 기록하며, 키는 `attribute.` 뒤에 Terraform 속성 이름을 붙인 것입니다.

```yaml title="telemetry-key.yaml"
apiVersion: crossplane.oneuptime.com/v1alpha1
kind: TelemetryIngestionKey
metadata:
  name: collector
  namespace: team-a
spec:
  providerConfigRef:
    kind: ProviderConfig
    name: default
  writeConnectionSecretToRef:
    name: collector-telemetry-key
  forProvider:
    name: Collector
```

```bash
kubectl -n team-a get secret collector-telemetry-key -o jsonpath='{.data.attribute\.secret_key}' | base64 -d
```

리소스를 삭제하면 Secret도 함께 삭제됩니다.

### 직접 제공하는 시크릿

모니터 단계의 TLS 클라이언트 키 암호 문구처럼 시크릿을 담는 필드는 값 대신 리소스 네임스페이스의 Secret을 받습니다. `tlsClientKeyPassphraseSecretRef`에 Secret의 `name`과 `key`를 지정합니다.

## Kubernetes 밖에서 이루어진 변경

프로바이더는 10분마다 모든 리소스를 해당 레코드와 비교하고, 누군가 OneUptime에서 바꾼 것을 되돌립니다. 단, OneUptime도 바꾸는 필드(아래 참고)는 되돌리지 않습니다. 더 자주 확인하려면 프로바이더에 `--poll`을 넣은 런타임 구성을 지정하세요.

```yaml title="runtime-config.yaml"
apiVersion: pkg.crossplane.io/v1beta1
kind: DeploymentRuntimeConfig
metadata:
  name: oneuptime
spec:
  deploymentTemplate:
    spec:
      selector: {}
      template:
        spec:
          containers:
            - name: package-runtime
              args:
                - --poll=1m
---
apiVersion: pkg.crossplane.io/v1
kind: Provider
metadata:
  name: provider-oneuptime
spec:
  package: ghcr.io/oneuptime/provider-oneuptime:{{CROSSPLANE_PROVIDER_VERSION}}
  runtimeConfigRef:
    name: oneuptime
```

레코드가 만들어진 뒤 어떤 필드를 대시보드에 맡기려면, 그 필드를 `spec.forProvider` 대신 `spec.initProvider`에 쓰세요. 레코드는 그 값으로 만들어지고, 프로바이더는 그 값을 `spec.forProvider`에 복사하지도, 되돌리지도 않습니다. 이 방법은 선택 사항인 모든 필드에 쓸 수 있으며, 모니터의 `name`처럼 레코드에 꼭 필요한 필드는 `spec.forProvider`에 써야 합니다. 레코드 전체를 대시보드에 맡기려면 관리 정책에서 `Update`를 빼세요: `["Observe", "Create", "Delete", "LateInitialize"]`.

### OneUptime이 최신으로 유지하는 필드

일부 필드는 OneUptime이 최신으로 유지하거나 OneUptime도 바꾸는 것이며, 프로바이더는 OneUptime이 바꾼 내용을 건드리지 않습니다. 프로바이더는 이 필드들을 `spec.forProvider`에 복사하지도, 되돌리지도 않습니다.

- 텔레메트리 모니터가 마지막으로 실행된 시각(`telemetryMonitorLastMonitorAt`)이나 Kubernetes 클러스터의 노드 수(`nodeCount`)처럼 OneUptime만 쓰는 필드는 `status.atProvider`에만 표시됩니다.
- 모니터의 `currentMonitorStatusId`나 인시던트의 `currentIncidentStateId`처럼 레코드의 초기값을 지정할 수 있는 필드는 `spec.initProvider`나 `spec.forProvider`에 써서 레코드를 만들 수 있습니다. 그 뒤로는 모니터의 확인이 모니터 상태를 바꾸듯 OneUptime이 그 값을 바꾸며, 현재 값은 `status.atProvider`에 표시됩니다.
- 레이블 규칙이 레이블을 추가하는 레코드의 `labels`, 예외의 `isResolved`, 검색이 옮기는 네트워크 디바이스의 `siteId`처럼 사용자와 OneUptime이 모두 바꾸는 필드는 사용자가 직접 `spec.forProvider`에 씁니다. 프로바이더는 레코드를 만들 때, 그리고 매니페스트의 값이 바뀔 때마다 그 값을 보내며, 그 사이에 OneUptime이 바꾼 내용은 건드리지 않습니다. `labels` 같은 목록은 OneUptime이 추가한 항목을 유지하고, 매니페스트에 있는데 누군가 뺀 항목을 되찾으며, 매니페스트에서 뺀 항목은 목록에서 빠집니다.
- 도메인의 `isVerified`처럼 켜기만 할 수 있는 필드는, 먼저 `status.atProvider.domainVerificationText`의 텍스트를 담은 TXT 레코드를 도메인에 추가한 다음 `spec.forProvider`에 `true`를 쓰면 OneUptime이 도메인을 확인합니다. 레코드를 찾을 때까지는 리소스의 `Synced` 조건이 어떤 레코드가 없는지 알려 줍니다. 확인된 도메인은 매니페스트에 무엇이 적혀 있든 확인된 상태로 남습니다. 상태 페이지 구독자의 `isSubscriptionConfirmed`와 `isUnsubscribed`도 같은 방식으로 동작합니다.

`kubectl explain`은 초기값을 지정할 수 있는 각 필드와 OneUptime도 바꾸는 각 필드의 설명에서 이를 알려 줍니다. 이전 버전의 프로바이더가 `spec.forProvider`를 이 필드들로 채운 리소스도, 아무것도 수정하지 않아도 저절로 OneUptime과 충돌하지 않게 됩니다.

프로바이더는 OneUptime도 바꾸는 필드에 대해 매니페스트가 마지막으로 적용한 내용을 리소스의 `crossplane.oneuptime.com/last-applied` 주석에 보관합니다. `labels`처럼 이전 버전의 프로바이더가 채운 목록에서는 사용자가 뺀 항목이 OneUptime의 항목으로 레코드에 남습니다. 사용자가 목록을 처음 바꾼 뒤 매니페스트에 있는 항목은 사용자의 것이 되며, 사용자가 빼면 레코드에서도 빠집니다.

## 리소스 삭제하기

리소스를 삭제하면 OneUptime의 해당 레코드도 삭제됩니다. 레코드를 유지하려면 리소스를 삭제하기 전에 리소스의 관리 정책에서 `Delete`를 빼세요: `["Observe", "Create", "Update", "LateInitialize"]`. 관찰만 하는 리소스는 레코드를 절대 삭제하지 않습니다.

## 리소스 문제 해결

`kubectl -n team-a get managed`는 각 리소스의 `SYNCED`와 `READY`를 보여 줍니다. 둘 중 하나라도 `True`가 아니면 리소스의 컨디션과 이벤트가 그 이유를 알려 주며, API가 요청을 거부한 경우에는 OneUptime의 응답도 함께 보여 줍니다.

```bash
kubectl -n team-a describe monitors.crossplane.oneuptime.com homepage
```

| 표시되는 내용 | 확인할 것 |
| --- | --- |
| `cannot read the API key` | `ProviderConfig`가 지정하는 Secret 또는 그 안의 키. |
| `cannot get referenced ProviderConfig` | 리소스가 자신의 네임스페이스에 없는 `ProviderConfig`를 지정하고 있습니다. 클러스터의 것을 쓰려면 `kind: ClusterProviderConfig`를 사용하세요. |
| 해결할 수 없는 참조 | 참조하는 리소스가 네임스페이스에 없거나 아직 준비되지 않았습니다. |
| OneUptime API의 오류 | API 키의 권한, 그리고 오류가 가리키는 필드의 값. |

프로바이더의 로그에는 더 자세한 내용이 나오며, 위의 `--poll`처럼 `args`에 `--debug`를 추가하면 더욱 자세해집니다.

```bash
kubectl -n crossplane-system logs -l pkg.crossplane.io/provider=provider-oneuptime
```

## 패키지 검증하기

각 릴리스는 OneUptime의 이미지와 마찬가지로 Sigstore의 cosign을 사용해 키리스 방식으로 패키지에 서명합니다. 설치하기 전에 패키지를 확인하려면 다음을 실행하세요.

```bash
cosign verify ghcr.io/oneuptime/provider-oneuptime:{{CROSSPLANE_PROVIDER_VERSION}} \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```
