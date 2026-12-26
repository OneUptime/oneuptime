# Prometheus Alertmanager

Envie os alertas do [Prometheus Alertmanager](https://prometheus.io/docs/alerting/latest/alertmanager/) para o OneUptime, para que cada alerta disparado vire um incidente que chama a sua equipe de plantão e seja resolvido quando o alerta se recuperar. O Alertmanager publica as notificações em um receptor webhook, então não há nada a instalar em nenhum dos lados.

:::cards
- [Escolher como o OneUptime recebe os alertas](#escolher-como-o-oneuptime-recebe-os-alertas): Um monitor de requisições recebidas ou um workflow próprio.
- [Receber alertas com um monitor](#receber-alertas-com-um-monitor): Um incidente por alerta, resolvido na recuperação.
- [Configurar o Alertmanager](#configurar-o-alertmanager): Um receptor webhook e a rota que o usa.
- [Solução de problemas](#solução-de-problemas): Quando os alertas não chegam ou os incidentes continuam abertos.
:::

## Como funciona

```mermaid title="De um alerta disparado a um incidente"
flowchart TB
    rule["Uma regra do<br/>Prometheus dispara"] --> group["O Alertmanager<br/>agrupa os alertas"]
    group --> post["O receptor os<br/>publica no OneUptime"]
    post --> status{"O status de<br/>cada alerta"}
    status -->|"firing"| open["Incidente aberto,<br/>plantão acionado"]
    status -->|"resolved"| resolve["Incidente resolvido"]
```

O Prometheus avalia as suas regras de alerta e envia ao Alertmanager os alertas que disparam. O Alertmanager os agrupa pelos rótulos do `group_by` da sua rota e publica cada grupo no receptor webhook como uma notificação JSON. A lista `alerts` da notificação contém todos os alertas do grupo, cada um com o próprio `status`, `firing` ou `resolved`, seus rótulos e anotações, e um `fingerprint` que o identifica.

## Antes de começar

- Um Alertmanager cujo `alertmanager.yml` você possa editar e que consiga alcançar o seu OneUptime por HTTPS.
- No OneUptime, permissão para criar monitores, ou workflows se escolher esse caminho.

## Escolher como o OneUptime recebe os alertas

Configure primeiro o OneUptime: ele lhe dá a URL para a qual o Alertmanager envia.

| Caminho | Use quando |
| --- | --- |
| Um monitor de requisições recebidas (recomendado) | Você quer que cada alerta seja um incidente que chama o plantão e é resolvido quando o alerta se recupera. Não há nada a construir. |
| Um workflow com um gatilho Webhook | Você precisa de uma lógica própria: filtrar alertas, remodelá-los ou chamar outros sistemas antes. Um workflow abre um incidente por notificação, não por alerta, e não o resolve na recuperação. |

Os dois recebem o mesmo JSON do mesmo receptor, então você pode começar com um e trocar depois mudando uma URL no `alertmanager.yml`.

## Receber alertas com um monitor

Um [monitor de requisições recebidas](/docs/monitor/incoming-request-monitor) lhe dá uma URL, e os critérios dele decidem o que cada notificação faz.

:::steps
### Criar o monitor

Vá em **Monitores** e clique em **Criar monitor**. Escolha **Requisição recebida** em **Tipo de monitor**, dê o nome `Alertmanager` e clique em **Próximo**.

### Declarar um incidente para cada alerta disparado

Na etapa **Critérios**, abra o primeiro critério, o que marca o monitor como offline. Defina o filtro dele como **Corpo da Requisição**, **Contém**, `"status":"firing"`. Esse critério já declara um incidente quando o filtro corresponde. Preencha o incidente:

- **Título do Incidente**: `{{requestBody.commonLabels.alertname}} on {{requestBody.commonLabels.instance}}`.
- **Gravidade**: a gravidade de incidente que esses alertas devem ter.
- **Políticas de plantão**, em **Plantão**: as políticas a acionar.
- **Resolver incidente automaticamente**, em **Mais campos**: deixe ativado, como já vem. Sem isso, as recuperações são ignoradas e os incidentes continuam abertos.

### Abrir um incidente por alerta

No mesmo critério, abra **Configurações** e ative **Agrupar incidentes e alertas por um campo da carga útil**. Preencha como abaixo, para que cada alerta tenha o próprio incidente e a recuperação dele o resolva:

| Campo | Valor |
| --- | --- |
| **Abrir um incidente separado para cada…** | `requestBody.alerts[*].fingerprint` |
| **Campo que sinaliza a recuperação** | `requestBody.alerts[*].status` |
| **Valor que significa recuperado** | `resolved` |

### Colocar o monitor online de novo

Abra o segundo critério, o que marca o monitor como online, e defina o filtro dele como **Corpo da Requisição**, **Contém**, `"status":"resolved"`.

### Copiar a URL

Clique em **Criar monitor**. A página **Visão geral** do monitor mostra o **Heartbeat URL** dele. Copie-o para o Alertmanager:

```text
https://oneuptime.com/heartbeat/<secret key>
```

Uma instalação auto-hospedada tem o próprio host no lugar de `oneuptime.com`.
:::

`[*]` lê cada alerta de uma notificação, então uma notificação de três alertas pode abrir três incidentes. De uma notificação são lidos no máximo tantos alertas quantos **Máximo de incidentes por requisição** permite (`100`, a menos que você o mude). Quando mais de 50 deles precisam de um incidente novo ao mesmo tempo, os 50 primeiros recebem o seu, e mais um incidente é aberto para o restante: a descrição os nomeia, e ele se resolve com o último deles. O `status` de cada alerta decide o que acontece com o incidente dele: quando um alerta de uma notificação é resolvido e dois continuam disparando, só o incidente do alerta resolvido é fechado. Veja [Receber alertas de outro sistema](/docs/monitor/incoming-request-monitor#receber-alertas-de-outro-sistema) para o que cada configuração faz.

> [!WARNING]
> Agrupe por um valor que seja só de cada alerta. O `fingerprint` do Alertmanager é assim: é um hash do conjunto inteiro de rótulos de um alerta. Alertas que compartilham um valor, como `requestBody.alerts[*].labels.alertname`, compartilham um incidente. Ele continua aberto enquanto um deles ainda estiver disparado na notificação. Mas o OneUptime avalia cada notificação sozinha: com a rota abaixo, que envia cada `instance` em uma notificação própria, a recuperação em um servidor resolve o incidente enquanto o alerta ainda está disparado em outro. Agrupe por um rótulo assim só quando a sua rota puser todos os alertas que o compartilham em uma mesma notificação.

Em uma nuvem OpenStack, vincule o monitor também à nuvem. As configurações de um monitor de requisições recebidas não nomeiam nenhuma nuvem, então os incidentes dele chegariam a **Incidentes** e não à nuvem. Abra **Visão geral → Recursos Vinculados** do monitor e adicione a nuvem OpenStack: cada incidente passa a aparecer também na página **Incidentes** dessa nuvem. [OpenStack por ferramenta de implantação](/docs/telemetry/openstack-deployment-tools) traz o receptor de cada ferramenta que executa um Alertmanager, no lugar de onde essa ferramenta o lê.

## Dar nome aos incidentes

O título acima lê rótulos que todos os alertas da notificação compartilham: `commonLabels` contém esses rótulos, e `commonAnnotations` as anotações que eles compartilham. Com a rota abaixo, que agrupa por `alertname` e `instance`, os dois estão lá. Em **Descrição**, dê ao incidente uma **Descrição do incidente** como esta:

```text
{{requestBody.commonAnnotations.summary}}

{{requestBody.commonAnnotations.description}}
Severity: {{requestBody.commonLabels.severity}}
Alertmanager: {{requestBody.externalURL}}
```

- A chave de agrupamento também é uma variável, nomeada pelo último segmento do caminho dela: `{{fingerprint}}`. É um hash, então não diz nada a quem responde.
- `{{requestBody.alerts[0].annotations.summary}}` lê o primeiro alerta da notificação, que nem sempre é o alerta para o qual o incidente foi aberto.
- Uma referência a um campo que a notificação não tem fica como está escrita, com as chaves, em vez de ser esvaziada.

Veja [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating) para todas as variáveis que você pode usar.

## Configurar o Alertmanager

:::steps
### Adicionar um receptor webhook

No `alertmanager.yml`, adicione um receptor que envie para a URL que você copiou e torne-o o receptor da rota:

```yaml title="alertmanager.yml"
route:
  receiver: oneuptime
  group_by: ["alertname", "instance"]

receivers:
  - name: oneuptime
    webhook_configs:
      - url: "https://oneuptime.com/heartbeat/<secret key>"
        send_resolved: true
```

`send_resolved: true` é o padrão do Alertmanager, escrito para continuar ativado: sem ele, o OneUptime nunca fica sabendo que um alerta se recuperou. O Alertmanager envia `Content-Type: application/json`, de que o monitor precisa para ler os campos de uma notificação.

### Recarregar o Alertmanager

Recarregue a configuração ou reinicie o Alertmanager:

```bash
curl -X POST http://localhost:9093/-/reload
```
:::

A rota mantém os tempos padrão do Alertmanager. Ela espera `30s` antes de enviar um grupo novo (`group_wait`), `5m` antes de reenviar um grupo que contém alertas novos (`group_interval`) e `4h` antes de repetir uma notificação que não mudou (`repeat_interval`).

## Testar

Envie ao OneUptime uma notificação de dois alertas disparados, como o Alertmanager faria:

```bash
curl -X POST "https://oneuptime.com/heartbeat/<secret key>" \
  -H "Content-Type: application/json" \
  -d '{
    "version": "4",
    "status": "firing",
    "receiver": "oneuptime",
    "groupLabels": { "alertname": "DiskFull", "instance": "web-1" },
    "commonLabels": { "alertname": "DiskFull", "instance": "web-1", "severity": "critical" },
    "commonAnnotations": { "summary": "Disk almost full on web-1" },
    "externalURL": "http://alertmanager:9093",
    "alerts": [
      {
        "status": "firing",
        "labels": { "alertname": "DiskFull", "instance": "web-1", "severity": "critical", "device": "/dev/sda1" },
        "fingerprint": "a1b2c3d4e5f60001"
      },
      {
        "status": "firing",
        "labels": { "alertname": "DiskFull", "instance": "web-1", "severity": "critical", "device": "/dev/sdb1" },
        "fingerprint": "a1b2c3d4e5f60002"
      }
    ]
  }'
```

Dois incidentes são abertos, um por `fingerprint`, cada um com o título `DiskFull on web-1` e depois o que os distingue, como em `DiskFull on web-1 - Fingerprint: a1b2c3d4e5f60001`. Envie a mesma requisição com cada `status` em `resolved` e os dois são resolvidos.

Para testar o caminho inteiro a partir do Alertmanager, dispare um alerta com o `amtool`. O Alertmanager o envia depois do `group_wait` e depois envia a recuperação dele quando o alerta expira alguns minutos mais tarde:

```bash
amtool alert add test_alert severity=warning \
  --annotation=summary="Test from Alertmanager" \
  --alertmanager.url=http://localhost:9093
```

## Receber alertas com um workflow

Use um [workflow](/docs/workflows/index) quando precisar de etapas próprias entre o Alertmanager e o incidente.

:::steps
### Criar o workflow

Vá em **Fluxos de trabalho**, clique em **Criar fluxo de trabalho** e depois em **Começar do zero**. Dê o nome `Alertmanager alerts` e clique em **Criar fluxo de trabalho**.

### Adicionar o gatilho Webhook

Clique no bloco tracejado **Escolha o que inicia este fluxo de trabalho** e escolha **Webhook**. Clique no gatilho, depois em **Copiar URL**, e use essa URL no receptor do `alertmanager.yml`.

### Verificar que a notificação está disparando

Clique em **Adicionar componente**, adicione um bloco **Se / Senão** e ligue a ele o ponto **Saída** do gatilho. Defina **Valor a verificar** como `{{local.components.webhook-1.returnValues.request-body.status}}`, **Comparação** como **é igual a** e **Comparar com** como `firing`.

### Declarar o incidente

Adicione um bloco **Criar: Incidente (um registro)** e ligue a ele o lado **Sim** do bloco **Se / Senão**. Em **Modelo de incidente**, escolha um modelo que defina a gravidade e as políticas de plantão a acionar (veja [Modelos de incidentes](/docs/incidents/settings#modelos-de-incidentes)). Em **Objeto JSON**, defina o que vem do Alertmanager:

```json
{
  "title": "{{local.components.webhook-1.returnValues.request-body.commonLabels.alertname}}",
  "description": "{{local.components.webhook-1.returnValues.request-body.commonAnnotations.summary}}\nAlertmanager: {{local.components.webhook-1.returnValues.request-body.externalURL}}"
}
```

Sem modelo, **Objeto JSON** também precisa de `incidentSeverityId`, o ID de uma das gravidades de incidente do projeto.

### Ativar o workflow

Ative **Habilitado** no topo do **Construtor**. Um workflow desativado responde ao Alertmanager com `400`.
:::

Uma execução trata uma notificação, então declara um único incidente, não importa quantos alertas a notificação tenha. Uma notificação `resolved` segue pelo lado **Não** do bloco **Se / Senão**, onde nada está ligado, então a execução termina ali. Para um incidente por alerta, resolvido na recuperação, use o monitor.

## Vigiar o próprio Alertmanager

Nenhum dos dois caminhos percebe quando o Prometheus ou o Alertmanager param de funcionar: não receber alertas parece exatamente que está tudo bem. Então envie um alerta que dispara sempre para um segundo monitor, que declara um incidente quando esse alerta para de chegar. O [kube-prometheus-stack](https://github.com/prometheus-community/helm-charts/tree/main/charts/kube-prometheus-stack) vem com um alerta assim, chamado `Watchdog`. Em um Prometheus simples, adicione uma regra de alerta chamada `Watchdog` cuja expressão é sempre verdadeira, como `vector(1)`.

:::steps
### Criar o monitor watchdog

Crie um segundo monitor de requisições recebidas, chamado `Alertmanager watchdog`. Defina o filtro do primeiro critério dele, o que marca o monitor como offline, como **Requisição recebida**, **Não recebido em minutos**, `10`, e o filtro do segundo critério como **Requisição recebida**, **Recebido em minutos**, `10`. O painel escreve os dois assim. Copie o **Heartbeat URL** do novo monitor.

### Direcionar o alerta watchdog para ele

Adicione um receptor para a URL do monitor watchdog e uma rota que envie `Watchdog` para ele a cada cinco minutos. Uma rota filha é verificada antes do receptor da rota pai, então `Watchdog` vai para o monitor watchdog e todos os outros alertas continuam indo para o primeiro:

```yaml title="alertmanager.yml"
route:
  receiver: oneuptime
  group_by: ["alertname", "instance"]
  routes:
    - receiver: oneuptime-watchdog
      matchers:
        - alertname = "Watchdog"
      group_wait: 0s
      group_interval: 5m
      repeat_interval: 5m

receivers:
  - name: oneuptime
    webhook_configs:
      - url: "https://oneuptime.com/heartbeat/<secret key>"
        send_resolved: true
  - name: oneuptime-watchdog
    webhook_configs:
      - url: "https://oneuptime.com/heartbeat/<watchdog secret key>"
```
:::

Quando o alerta watchdog fica dez minutos sem chegar, o monitor watchdog fica offline e declara um incidente. A notificação watchdog seguinte coloca o monitor online de novo e resolve o incidente.

## Solução de problemas

:::details Nada chega ao OneUptime
- Procure no log do Alertmanager erros de entrega ao receptor.
- O monitor responde `200` na hora, antes de verificar qualquer coisa, mesmo com uma chave secreta errada. Veja a linha do tempo do monitor para saber se as notificações chegam.
- Um workflow desativado responde `400`. Ative **Habilitado** no topo do **Construtor** dele.
:::

:::details Os incidentes abrem mas nunca são resolvidos
- Verifique que nenhum receptor defina `send_resolved: false`: nesse caso o Alertmanager nunca envia uma recuperação.
- O incidente do critério precisa de **Resolver incidente automaticamente**, em **Mais campos**.
- **Campo que sinaliza a recuperação** deve ser `requestBody.alerts[*].status`, e **Valor que significa recuperado** exatamente `resolved`. A comparação diferencia maiúsculas de minúsculas.
- Uma recuperação pulada porque notificações demais estavam esperando (veja abaixo) deixa o incidente dela aberto para sempre: o Alertmanager repete os alertas disparados, mas nunca uma recuperação. Resolva esse incidente manualmente.
:::

:::details Nenhum incidente abre
Os caminhos de agrupamento devem começar com `requestBody.`, e só o primeiro `[*]` de um caminho lê uma lista. Um caminho que quebra qualquer uma das regras não corresponde a nada, sem nenhum erro.
:::

:::details Um único incidente para uma notificação cheia de alertas
Você agrupou por um rótulo que é igual para todos os alertas de uma notificação, quase sempre um rótulo do `group_by` da sua rota. Agrupe por `requestBody.alerts[*].fingerprint` em vez disso.
:::

:::details O incidente mostra uma referência em vez de um valor
Uma referência a um campo que a notificação não tem fica como está escrita, com as chaves. As regras definem anotações diferentes, então use os campos que as suas regras definem: em `commonAnnotations`, ou nas `annotations` de cada alerta.
:::

:::details Incidentes demais
Agrupe a sua rota por menos rótulos, ou aumente o `group_interval`, para que o Alertmanager envie juntos os alertas relacionados. Baixar **Máximo de incidentes por requisição** limita os incidentes de uma notificação, mas os alertas disparados acima do limite não abrem nenhum, então ninguém é avisado deles.
:::

:::details Uma rajada de notificações
Um monitor cujo critério agrupa por um campo, como este guia configura, avalia cada notificação que recebe, uma de cada vez e na ordem em que chegaram, então uma rajada de alertas disparados e resolvidos abre e resolve o incidente de cada alerta. Até 1.000 notificações, ou 16 MB delas, esperam para ser avaliadas; além disso, as mais antigas em espera são puladas, e o cartão **Resumo do monitor** diz quantas. Aumente `group_wait` e `group_interval` para enviar menos notificações, maiores. Um monitor sem agrupamento avalia apenas a notificação mais recente que o espera.
:::

## Segurança

- **Trate a URL como uma senha.** Quem a tiver pode abrir incidentes. Se ela vazar, redefina-a: **Redefinir chave secreta de requisição recebida** na página **Configurações** do monitor, ou **Redefinir URL** no gatilho **Webhook** do workflow. Depois atualize a `url` do receptor no `alertmanager.yml`.
- **Auto-hospedado?** Deixe o Alertmanager alcançar o seu OneUptime por HTTPS através do seu firewall.

## Próximos passos

:::cards
- [Monitor de requisições recebidas](/docs/monitor/incoming-request-monitor): Cada configuração do monitor que recebe os seus alertas.
- [Grafana](/docs/integrations/grafana): A mesma configuração, para os alertas do Grafana.
- [Regras de escalonamento](/docs/on-call/escalation-rules): Decida quem uma política de plantão aciona, e quando.
- [Visão geral das integrações](/docs/integrations/index): As outras ferramentas que você pode conectar.
:::
