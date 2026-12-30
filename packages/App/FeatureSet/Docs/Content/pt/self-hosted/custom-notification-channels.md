# Canais de notificação personalizados

Um canal personalizado envia os acionamentos de plantão para um serviço que você mantém: o app da sua empresa, um sistema de pager ou um gateway que controla o que sai da sua rede. Você o adiciona uma única vez, para o servidor inteiro, e todos podem ser acionados por ele sem configurar nada. No Admin Dashboard eles se chamam **Canais personalizados**.

> [!NOTE]
> Os canais personalizados fazem parte da [Enterprise Edition do OneUptime](/docs/self-hosted/enterprise) e precisam de uma licença Enterprise que os inclua. A Community Edition não tem a página **Canais personalizados** e não envia nada a nenhum canal. Veja [Sem licença](#sem-licença).

:::cards
- [Adicionar um canal](#adicionar-um-canal): Um nome, uma URL e um segredo de assinatura.
- [O que o seu serviço recebe](#o-que-o-seu-serviço-recebe): Uma solicitação JSON assinada por pessoa e por acionamento.
- [Agir sobre um acionamento](#agir-sobre-um-acionamento): Confirmar, escalonar ou resolver pelo seu próprio app.
- [Entrega e novas tentativas](#entrega-e-novas-tentativas): O que acontece quando o seu serviço está fora do ar.
- [Outras notificações](#outras-notificações): Notificações de responsáveis, notas e turnos, para quem quiser.
- [Sem licença](#sem-licença): O que para e o que é mantido.
:::

## Como funciona

```mermaid title="Um acionamento por um canal personalizado"
flowchart TB
    OneUptime["OneUptime"]
    Service["Seu serviço"]
    App["Seu app"]
    OneUptime -->|"solicitação<br/>JSON assinada"| Service
    Service -->|"notificação"| App
    App -->|"Confirmar,<br/>Escalonar, Resolver"| Service
    Service -->|"POST para o link da ação"| OneUptime
```

Quando uma política de plantão aciona alguém e a regra de plantão dessa pessoa usa o canal, o OneUptime envia uma solicitação para a URL do canal. Ela diz para quem é o acionamento (o nome e o e-mail da pessoa) e do que se trata, e traz os links que o seu serviço chama quando a pessoa o confirma, escalona ou resolve no seu app.

## Adicionar um canal

1. No Admin Dashboard, abra **Configurações**, depois **Notificações > Canais personalizados** no menu lateral (**Notificações** começa recolhido), e selecione **Add**.
2. Na etapa **Channel**, preencha:
   - **Nome**: o que as pessoas veem nos seus métodos de notificação e nas suas regras de plantão, por exemplo `CorpoApp`.
   - **Webhook URL**: para onde o OneUptime envia cada acionamento. Pode estar na sua rede privada.
   - **Segredo de assinatura**: o OneUptime cria um para você. Copie-o para o seu serviço, que confere cada solicitação com ele. Você pode vê-lo de novo editando o canal.
3. Na etapa **Delivery**, salve e depois selecione **Enviar teste** para enviar ao seu serviço uma [solicitação de teste](#solicitações-de-teste).

Na etapa **Delivery**, **Page everyone through this channel** está ativado. O OneUptime então adiciona o canal às regras de plantão de todos em todos os projetos, e às regras de quem entrar em um projeto depois, e o usa para alcançar um plantonista que não tem regra para o que disparou. Desative-o para deixar que cada pessoa adicione o canal às próprias regras.

As pessoas veem o canal em **Configurações do usuário**, depois **Métodos de notificação**, depois **Canais personalizados**, com um botão **Enviar teste**, e o escolhem nas suas regras de plantão como `Custom Channel: CorpoApp`. Elas não configuram nada: o seu serviço fica sabendo para quem é cada acionamento.

Para parar de enviar sem mudar as regras de ninguém, escolha **Desativar** no menu ⋯ do canal, ou edite o canal e desative **Ativado**; **Ativar** no mesmo menu o liga de novo. Os acionamentos que iriam para ele são registrados no registro de plantão como não enviados. Ao ativá-lo de novo, quem entrou em um projeto enquanto ele estava desligado recebe o canal, se **Page everyone through this channel** estiver ativado; as regras de todos os outros ficam como estão. Excluir um canal exclui todas as regras de plantão que o usam.

## O que o seu serviço recebe

Cada acionamento é uma solicitação `POST` com um corpo JSON:

| Cabeçalho | O que contém |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | O evento, como `on-call.incident.created` |
| `X-OneUptime-Signature` | `sha256=` e o HMAC-SHA256 em hexadecimal do corpo bruto, feito com o segredo de assinatura do canal |

```json title="Um acionamento por um incidente"
{
  "version": 1,
  "event": "on-call.incident.created",
  "notificationId": "5f2c8a1e-6b1d-4c3a-9e7f-2a4b6c8d0e1f",
  "sentAt": "2026-10-27T03:14:15.000Z",
  "channel": { "id": "0b7e…", "name": "CorpoApp" },
  "title": "New Incident INC-42: API latency high",
  "message": "A new incident has been created: INC-42 (API latency high) in Agency A. Click to view details.",
  "project": { "id": "8d1f…", "name": "Agency A" },
  "team": { "id": "2c9a…", "name": "SRE" },
  "user": { "id": "4e6b…", "name": "Jane Tan", "email": "jane@example.com" },
  "recordType": "incident",
  "record": {
    "id": "9a3c…",
    "number": "INC-42",
    "title": "API latency high",
    "description": "p95 latency above 2 seconds for 5 minutes.",
    "severity": "Critical",
    "state": "Created",
    "url": "https://oneuptime.example.com/dashboard/8d1f…/incidents/9a3c…"
  },
  "onCallPolicy": { "id": "1d4e…", "name": "Primary" },
  "escalationRule": { "id": "7b2f…", "name": "Level 1" },
  "isPageAgain": false,
  "isObserverPage": false,
  "actions": {
    "acknowledge": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…",
    "escalate": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/escalate?token=…",
    "resolve": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/resolve?token=…"
  }
}
```

| Campo | O que é |
| --- | --- |
| `version` | `1`. Campos só são acrescentados a esta versão. |
| `event` | `on-call.incident.created`, `on-call.alert.created`, `on-call.incidentEpisode.created`, `on-call.alertEpisode.created`, `notification` para [outras notificações](#outras-notificações), ou `test` |
| `notificationId` | Um por pessoa e por acionamento. Use-o para descartar uma solicitação que você já tratou. |
| `title`, `message` | Prontos para exibir, como uma notificação push os exibiria |
| `user` | Para quem é o acionamento. Encontre a conta da pessoa no seu app por `email` ou `id`. |
| `team` | A equipe pela qual a pessoa foi acionada, ou `null` quando foi acionada diretamente |
| `recordType`, `record` | Do que trata o acionamento: um `incident`, `alert`, `incidentEpisode` ou `alertEpisode` |
| `onCallPolicy`, `escalationRule` | A política e o nível que acionaram a pessoa |
| `isPageAgain` | `true` quando o registro foi confirmado há algum tempo e ainda não está resolvido |
| `isObserverPage` | `true` quando a pessoa é acionada como observadora: mantida informada enquanto outras pessoas respondem. Confirmar o aviso só indica que o viu |
| `actions` | Os links que o seu serviço chama para [agir sobre o acionamento](#agir-sobre-um-acionamento) |

Um acionamento para várias pessoas é uma solicitação por pessoa, cada uma com os links da própria pessoa, para que o OneUptime saiba quem respondeu. O título, a mensagem e a descrição juntos são limitados a 16.384 caracteres; uma descrição mais longa é cortada e termina com "… (truncated — see OneUptime for the full text)".

### Verificar a assinatura

Calcule o HMAC do corpo bruto da solicitação, antes de interpretá-lo, e compare-o com o cabeçalho:

```javascript title="Node.js"
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" + crypto.createHmac("sha256", secret).update(rawBody).digest("hex");
  const received = String(signatureHeader || "");

  return (
    received.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(received), Buffer.from(expected))
  );
}
```

## Agir sobre um acionamento

Quando a pessoa aperta um botão no seu app, o seu serviço envia uma solicitação `POST` para o link correspondente em `actions`. Não é preciso chave de API: cada link carrega um token para aquele acionamento, válido por 7 dias, e a ação fica registrada como feita pela pessoa acionada.

| Ação | O que faz |
| --- | --- |
| `acknowledge` | Confirma o acionamento da pessoa e, com ele, o incidente, alerta ou episódio |
| `escalate` | A pessoa não pode atender: aciona agora o próximo nível da política de plantão e para de acionar a pessoa |
| `resolve` | Resolve o incidente, alerta ou episódio, se as permissões da própria pessoa permitirem |

```bash title="Confirmar um acionamento"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

A resposta diz o que aconteceu, em palavras que o seu app pode exibir como estão:

```json title="A resposta"
{
  "action": "acknowledge",
  "result": "acknowledged",
  "message": "Acknowledged."
}
```

`result` é um de `acknowledged`, `alreadyAcknowledged`, `escalated`, `notEscalated`, `resolved` e `alreadyResolved`. Um link expirado ou errado é recusado com um status 4xx e uma mensagem.

## Outras notificações

Os acionamentos não são as únicas notificações que as pessoas recebem: o OneUptime também avisa quando um incidente do qual são responsáveis muda de estado, quando uma nota é publicada, quando o turno de plantão delas começa, e mais. Cada pessoa escolhe para onde vai cada uma delas em **Configurações do usuário > Configurações de notificação**, que tem uma coluna **Canais personalizados** enquanto houver um canal ativado. Ela fica desativada para todos até que cada pessoa a ative.

Uma notificação vai para cada canal ativado, como uma solicitação por canal, com `event` definido como `notification`:

```json title="Uma notificação"
{
  "version": 1,
  "event": "notification",
  "notificationId": null,
  "sentAt": "2026-10-27T03:20:00.000Z",
  "channel": { "id": "0b7e…", "name": "CorpoApp" },
  "title": "Incident INC-42 acknowledged",
  "message": "Incident INC-42 (API latency high) was acknowledged in Agency A.",
  "project": { "id": "8d1f…", "name": "Agency A" },
  "team": null,
  "user": { "id": "4e6b…", "name": "Jane Tan", "email": "jane@example.com" },
  "recordType": null,
  "record": null,
  "onCallPolicy": null,
  "escalationRule": null,
  "isPageAgain": false,
  "isObserverPage": false,
  "actions": null,
  "notificationType": "Send incident state changed notification when I am the owner of the incident",
  "url": "https://oneuptime.example.com/dashboard/8d1f…/incidents/9a3c…"
}
```

`title` e `message` são o que a notificação push da pessoa diria. `notificationType` nomeia a configuração pela qual ela foi enviada, e `url` leva ao que ela se refere, ou é `null`. Não há nada a fazer, então `actions` é `null`.

## Entrega e novas tentativas

Uma solicitação conta como entregue quando o seu serviço responde com um status 2xx em até 10 segundos. Uma solicitação que ele não respondeu, ou respondeu com 408, 429 ou um status 5xx, é enviada de novo depois de 1 segundo e depois de mais 4 segundos: três tentativas no total. Nenhum outro status 4xx gera novo envio. O resultado de cada mensagem é contado nas [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics), pelo ID e pelo nome do canal.

O resultado de cada tentativa fica no registro de plantão da pessoa, com o nome do canal e o status que o seu serviço respondeu, nunca a URL. Um acionamento não entregue não interrompe a política de plantão: se ninguém confirmar, ele é escalonado como de costume. Mantenha uma regra de e-mail ou SMS mais adiante nas suas regras se o seu serviço for a única forma de alcançar as pessoas.

### Quando um canal para de entregar

Na página **Canais personalizados**, o **Status** de cada canal diz como andam os acionamentos dele. **Com falha** diz desde quando eles não passam, e por quê: o status que o seu serviço respondeu, como HTTP 503, ou que ele não respondeu a tempo, recusou a conexão, tem um nome de host que não é encontrado ou um certificado TLS que o OneUptime recusa. **Funcionando** diz quando um acionamento passou pela última vez, e **Não testado**, que nenhum acionamento ou teste passou por ele ainda. Ele nunca mostra a URL.

Enquanto um canal ativado está com falha, a Integridade do OneUptime no Admin Dashboard o lista, como algo a corrigir quando ele aciona todo mundo. Os administradores mestres são avisados pelas [Notificações de interrupção](/docs/emails/email-providers#ser-avisado-quando-o-e-mail-ou-as-sondas-param) deles, e mais uma vez quando os canais voltam a entregar.

O próximo acionamento ou **Enviar teste** que passar limpa isso. Salvar outra URL ou outro segredo de assinatura deixa o canal **Não testado** de novo.

## Solicitações de teste

**Enviar teste**, na página do Admin Dashboard ou nos métodos de notificação de uma pessoa, envia uma solicitação com `event` definido como `test`, a pessoa que o apertou como `user`, e `notificationId`, `record` e `actions` definidos como `null`. Use-o para experimentar o seu serviço antes que chegue um acionamento de verdade.

## MQTT Broker Transport

In addition to HTTP webhooks, a custom channel can publish directly to an internal **MQTT** broker (such as Mosquitto, EMQX, HiveMQ, or VerneMQ) without deploying an HTTP-to-MQTT sidecar bridge.

1. In **Admin Dashboard > Settings > Notifications > Custom Channels**, select **Add** and set **Transport** to **MQTT Broker**.
2. On the **MQTT Broker** step, configure:
   - **Broker URL**: `mqtt://`, `mqtts://`, `ws://`, or `wss://` address (private-network addresses follow OneUptime's private-network webhook allowlist).
   - **Topic Template**: defaults to `oneuptime/pages/{{user.email}}`. Supported variables are `{{user.id}}`, `{{user.email}}`, `{{project.id}}`, `{{event}}`, `{{recordType}}`, and `{{channel.id}}`. Interpolated values are automatically sanitized against MQTT wildcards (`+`, `#`), slashes (`/`), and control characters.
   - **Username** and **Password**: optional broker credentials, stored encrypted at rest.
3. Expand **More fields** to set **QoS Level** (`0`, `1` default, or `2`), **Retain Messages**, **Client ID Prefix**, **Client Certificate (PEM)** / **Client Private Key (PEM)** for mutual TLS (mTLS), and an optional per-channel **CA Certificate (PEM)** trusted alongside the cluster `ssl.trustedCaBundle` / `NODE_EXTRA_CA_CERTS`.

OneUptime publishes the exact same canonical JSON v1 payload (including the 7-day signed `actions.acknowledge`, `actions.escalate`, and `actions.resolve` URLs). On MQTT 5.0 brokers, `X-OneUptime-Signature` (`sha256=<hex>`) and `X-OneUptime-Event` are attached as MQTT 5.0 User Properties so subscribers can verify authenticity using the same HMAC-SHA256 check as HTTP webhooks. OneUptime automatically falls back to MQTT 3.1.1 for brokers that do not support MQTT 5.0.

For regulated or de-Googled Android devices where Google Play Services, Firebase/FCM, and cross-platform runtimes are prohibited, see the auditable, MDM-ready pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) (supports internal CA TLS/mTLS, `X-OneUptime-Signature` HMAC verification, `app_restrictions.xml` managed configuration, and 1-tap Acknowledge, Escalate, and Resolve notification actions without storing API keys on the device).

## Sem licença

Os canais personalizados funcionam durante o período de teste de 14 dias da Enterprise Edition e o período de carência de 30 dias depois que uma licença expira. Depois disso, ou com uma licença que não os inclua:

- **Nada é enviado a um canal personalizado.** Um acionamento que iria para um deles é registrado no registro de plantão da pessoa como não enviado, e um teste também.
- **Os canais deixam de ser oferecidos.** Eles saem dos métodos de notificação, das regras de plantão e das configurações de notificação das pessoas, e a prontidão e a alternativa deixam de contá-los.
- **A conformidade das equipes não verifica canais personalizados.** Uma regra de conformidade de uma equipe que exige um canal personalizado mostra **Não verificado**, e os membros não são verificados quanto a ela até que um canal personalizado possa voltar a levar um acionamento.
- **A página fica somente leitura.** Você pode ver e excluir canais, mas não adicioná-los nem alterá-los, e ninguém pode apontar uma regra ou uma configuração de notificação para um deles.
- **Nada é excluído.** Os canais, e as regras de plantão e as configurações que os usam, são mantidos.

Tudo volta a funcionar assim que uma licença é ativada, sem reiniciar. Quem entrou em um projeto enquanto os canais personalizados estavam parados não recebe nas suas regras um canal que aciona todos: pode adicioná-lo por conta própria.
