# Notificações push

O OneUptime alerta as pessoas no celular pelo app **OneUptime On-Call**, e no navegador pelo Web Push. Os pushes móveis usam o **Expo Push**: uma instância auto-hospedada os envia por padrão pelo relay de push do OneUptime, então ela precisa de acesso de rede de saída ao relay e de nenhuma credencial própria do Expo, da Apple ou do Google.

:::cards
- [Escolha como os pushes são enviados](#configuração-auto-hospedada): O relay de push, ou o seu próprio token de acesso do Expo.
- [Abra o firewall](#acesso-de-rede): Os endereços que o seu servidor e os dispositivos da sua equipe alcançam.
- [Toque mesmo no modo silencioso](#alertas-críticos-de-plantão-ignorando-o-modo-silencioso): Faça os alertas de plantão tocarem num celular silenciado.
- [Corrija pushes que nunca chegam](#solução-de-problemas): O que significa cada erro do Expo.
- [Desative o push](#desativando-o-push-para-o-servidor-inteiro): Não envie nada pelo Expo, pelo relay nem pelos navegadores.
- [Alerte celulares sem Google](#push-em-redes-isoladas-com-o-unifiedpush): Por um app de push como o ntfy, na sua própria rede.
:::

## Como funciona

```mermaid title="Como um push chega a um celular ou navegador"
flowchart TB
    Server["Seu servidor<br/>do OneUptime"]
    Relay["Relay de<br/>push do<br/>OneUptime"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["App OneUptime<br/>On-Call"]
    PushService["O serviço<br/>de push<br/>do navegador"]
    Browser["Navegador"]
    Server -->|"sem EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN<br/>definido"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

O app móvel do OneUptime registra um token do Expo Push no backend. O backend envia as notificações pelo relay de push do OneUptime, ou diretamente ao Expo quando `EXPO_ACCESS_TOKEN` está configurado. O Expo encaminha as mensagens para o Apple APNs ou o Google FCM para entrega no dispositivo.

As notificações Web Push continuam usando chaves VAPID e o protocolo Web Push.

## Configuração auto-hospedada

Com o app móvel oficial e o relay padrão, o servidor não precisa de credenciais do Expo. Para entrega direta pelo Expo, configure `EXPO_ACCESS_TOKEN` com credenciais adequadas ao projeto do Expo do seu app. O Web Push exige um par de chaves VAPID, e o OneUptime cria o seu próprio.

| Variável | Valor do Helm | Padrão | O que faz |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Para onde vão os pushes móveis enquanto `EXPO_ACCESS_TOKEN` não está definido. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Vazio | Envia os pushes móveis diretamente ao Expo, com o token do seu projeto do Expo. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Vazio | Repassa os pushes móveis de outros servidores do OneUptime, com o `EXPO_ACCESS_TOKEN` deste servidor. Vazio significa desligado, a menos que `BILLING_ENABLED` seja `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Vazio | A metade pública do par de chaves com que os navegadores se inscrevem. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Vazio | A metade privada, que assina cada Web Push. |
| `VAPID_SUBJECT` | `vapid.subject` | Vazio | Um endereço de contato pelo qual os serviços de push dos navegadores podem falar com você: um endereço `https://`, ou `mailto:` e um endereço de e-mail. Vazio significa `https://` e o seu `HOST`. |

Enquanto as duas chaves estiverem vazias, o OneUptime cria o par sozinho: o `npm start` grava um no `config.env`, e em qualquer outro lugar, como no Kubernetes, o OneUptime cria um na primeira inicialização e o guarda no banco de dados, com a chave privada criptografada. Para usar um par próprio, defina as duas chaves. Guarde o par: navegadores que se inscreveram com um par de chaves deixam de receber pushes quando ele muda.

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details Guarde a chave privada em um Secret
`vapid.privateKey` mantém a chave privada nos valores da release, que o Helm armazena em cada revisão. Para deixá-la fora deles, coloque-a em um Secret do Kubernetes no namespace do OneUptime, em `privateKey`, e indique esse Secret no lugar dela:

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

Defina `vapid.privateKey` ou `vapid.existingSecret.name`, não os dois: o chart recusa os dois juntos. Se o seu Secret guarda a chave privada em outra chave, indique essa chave em `vapid.existingSecret.privateKeyKey`. A chave pública continua em `vapid.publicKey`: todo navegador a recebe.
:::
:::

## Acesso de rede

| Direção | Destino | Protocolo / porta | Quando é necessário |
| --- | --- | --- | --- |
| OneUptime → relay de push padrão | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Push móvel quando `EXPO_ACCESS_TOKEN` não está definido. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Push móvel direto quando `EXPO_ACCESS_TOKEN` está definido. |
| OneUptime → serviço de push do navegador | O endpoint HTTPS guardado na inscrição de push do navegador | HTTPS / normalmente TCP 443 | Web Push. |
| App móvel ou navegador → OneUptime | O seu nome de host do OneUptime | HTTPS / TCP 443 | Entrar, registrar o dispositivo e abrir os links das notificações. |
| OneUptime e os celulares → o seu servidor de push para o UnifiedPush | O endereço do servidor de push que você mantém | HTTPS ou HTTP / a porta do servidor de push | Push para celulares Android pelo UnifiedPush. |

Se você alterar `PUSH_NOTIFICATION_RELAY_URL`, libere o nome de host de destino e a porta configurada. Um relay personalizado precisa implementar a API de relay do OneUptime. Esses padrões e a troca entre relay e entrega direta são definidos na [configuração do OneUptime](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) e no [serviço de push](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). As requisições diretas ao Expo usam o endpoint documentado no [guia de envio do Expo](https://docs.expo.dev/push-notifications/sending-notifications/). O OneUptime lê os recibos de entrega do relay no mesmo endereço, com `/receipts` no lugar de `/send`. Um relay sem essa rota ainda entrega pushes; um dispositivo cujo app foi removido só é percebido quando um push posterior para ele é recusado.

Um servidor do OneUptime auto-hospedado repassa pushes de outros servidores só com `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` e um `EXPO_ACCESS_TOKEN` próprio; sem essa configuração, ele responde 404 nesse endereço. Ative-a só no servidor pelo qual seus outros servidores do OneUptime enviam, e deixe que só esses servidores cheguem a esse endereço.

Para o Web Push, libere os hosts reais dos endpoints de inscrição dos navegadores que a sua equipe usa. O OneUptime aceita `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` e `push.apple.com`, incluindo os subdomínios. Exemplos típicos são `updates.push.services.mozilla.com` e `web.push.apple.com`. A [inscrição de push do navegador](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) fornece o destino; liberar só o Expo ou o relay do OneUptime não habilita o Web Push.

Permita a resolução de DNS e o TLS de saída a partir do processo do OneUptime que envia as notificações. O repositório de confiança dele precisa validar o certificado do destino, e os proxies precisam deixar passar as requisições à API sem autenticação interativa. Os provedores de push não chamam nenhum webhook no seu servidor do OneUptime, então o servidor pode continuar privado se os dispositivos dos usuários o acessarem por VPN ou outra conexão privada. Um servidor sem acesso ao seu relay ou aos serviços de push externos não consegue entregar essas notificações.

A conectividade dos dispositivos é um requisito à parte. Dispositivos iOS precisam de acesso ao APNs, normalmente TCP 5223 com TCP 443 como alternativa; consulte os [requisitos de rede atuais da Apple](https://support.apple.com/en-us/102266) para as faixas de destino. Dispositivos Android precisam de acesso ao FCM em TCP 5228–5230 e 443; use as [orientações atuais do Google sobre hosts e firewall](https://firebase.google.com/docs/cloud-messaging/network-configuration). Essas portas dos dispositivos não precisam ser abertas como entrada no OneUptime, e o fluxo do servidor móvel usa o relay ou o Expo em vez de se conectar diretamente ao APNs/FCM.

:::steps
1. Verifique o DNS e o HTTPS a partir do contêiner ou pod que envia as notificações até o destino do seu modo de entrega: o relay, o Expo ou o serviço de push de um navegador.
2. Envie um teste em **Configurações do usuário > Métodos de notificação > Notificações push** com **Notificação de teste**, e confirme que ele chega a um dispositivo registrado. Para o Web Push, teste cada navegador separadamente.
3. Verifique os erros do relay, do Expo ou do Web Push nos logs do OneUptime; um envio bem-sucedido à API, sozinho, não confirma a entrega no dispositivo.
:::

Para os pushes móveis, o OneUptime também lê o recibo de entrega do Expo cerca de 15 minutos depois de cada push: um push que nunca chegou ao dispositivo aparece então como não entregue no log de push e, para um alerta de plantão, na linha do tempo do plantão.

## Enviando um push de teste

Um administrador master pode verificar o push do lado do servidor: **Enviar push de teste**, em **Admin Dashboard > Configurações > Notificações push**, envia um push de teste para os celulares e navegadores que ele registrou, e para mais ninguém. Quando nada pode sair, ele diz por quê: o push está desativado, nada está registrado ou o servidor não tem chaves VAPID para um navegador.

## Desativando o push para o servidor inteiro

Se nada pode sair da sua rede pelo Expo, pelo relay de push ou pelo serviço de push de um navegador, um administrador master pode desativar o push em **Admin Dashboard > Configurações > Notificações push**: desative **Send push notifications** e confirme.

Enquanto o push estiver desativado:

- Nada é enviado por push a celulares ou navegadores, em nenhum projeto. Isso vale também para os celulares que recebem os seus alertas pelo [UnifiedPush](#push-em-redes-isoladas-com-o-unifiedpush).
- Nenhum dispositivo pode ser registrado. A aba **Notificações push** de cada pessoa, em **Configurações do usuário > Métodos de notificação**, diz que o push está desativado, e “Como me contatar” não oferece dispositivos de push.
- Um alerta por uma regra de push não é enviado. O registro de plantão da pessoa diz `Push notification not sent: Push notifications are turned off on this server.`
- A prontidão do plantão conta os dispositivos de push como inutilizáveis, e a alternativa os ignora. Quem tem um dispositivo de push como único método verificado aparece como inacessível.

Para continuar alcançando as pessoas no celular, adicione um [canal personalizado](/docs/self-hosted/custom-notification-channels) para o seu próprio app ou gateway. Cada servidor do OneUptime lê o interruptor de novo em até 10 segundos depois de uma mudança. Quando o push é ativado de novo, os dispositivos são registrados de novo pelo app móvel na próxima vez que ele abrir, ou pelo navegador. Os canais personalizados da Enterprise Edition oferecem suporte tanto a webhooks HTTP quanto, de forma nativa, a [brokers MQTT](/docs/self-hosted/custom-notification-channels#transporte-por-broker-mqtt), para entregar pushes no celular em redes isoladas.

## Alertas críticos de plantão (ignorando o modo silencioso)

Por padrão, uma notificação push obedece ao aparelho: um celular no silencioso continua em silêncio, e o Não Perturbe segura a notificação. Para quem está de plantão esse é o padrão errado às 3 da manhã, então o app móvel oferece uma configuração por dispositivo – **Settings > Notifications > Critical On-Call Alerts** – que deixa *apenas os alertas de plantão* tocarem um som apesar dos dois.

O alcance é deliberadamente restrito. Só os alertas produzidos por uma regra de notificação de plantão se qualificam. Inscrições de proprietários, avisos de notas publicadas, atualizações de mudança de estado e notificações de monitores nunca são escalonados, diga o que disser essa configuração.

```mermaid title="Quando um alerta de plantão toca no modo silencioso"
flowchart TB
    Page["Um alerta de plantão"]
    Rule{"Sua regra de plantão está<br/>em “Alerta crítico”?"}
    Device{"Critical On-Call Alerts<br/>ligado neste dispositivo?"}
    OS{"O sistema do celular<br/>permite alertas críticos?"}
    Loud["Toca um som apesar do<br/>modo silencioso<br/>e do Não Perturbe"]
    Quiet["Entregue em silêncio,<br/>como qualquer outro push"]
    Page --> Rule
    Rule -->|"sim"| Device
    Rule -->|"não"| Quiet
    Device -->|"sim"| OS
    Device -->|"não"| Quiet
    OS -->|"sim"| Loud
    OS -->|"não"| Quiet
```

Quatro coisas precisam ser verdadeiras para um alerta ignorar o modo silencioso. Se faltar qualquer uma delas, o alerta ainda é entregue – só que em silêncio.

1. **A pessoa ligou a configuração nesse dispositivo.** Guardada por dispositivo, desligada por padrão, em `UserPush.isCriticalAlertEnabled`. O celular e o tablet de uma mesma pessoa são decisões separadas. Versões do app posteriores à 1.6.0 informam isso de novo sempre que são abertas, como desligado enquanto as configurações do próprio celular não permitirem alertas críticos, para que a lista de dispositivos mostre o que o celular vai realmente fazer.
2. **A regra de plantão que enviou o alerta pede isso.** Em **Configurações do usuário > Como me contatar**, cada regra que notifica um celular está em “Alerta crítico”, o padrão, ou em “Normal”, que segue as configurações de som do celular – assim uma pessoa pode ser acordada por um incidente crítico e avisada em silêncio por um menor. Guardada por regra em `UserNotificationRule.pushNotificationLevel`.
3. **O servidor marca o alerta como crítico.** Ele envia o payload de som crítico do APNs mais `interruptionLevel: critical` para iOS, e usa um canal de notificação crítico para Android: `oncall_critical`, ou o canal próprio do alarme escolhido (veja [Escolhendo o som do alarme](#escolhendo-o-som-do-alarme)).
4. **O sistema operacional permite**, e é aí que as duas plataformas diferem.

:::tabs
@tab iOS
Alertas críticos no iOS exigem o entitlement `com.apple.developer.usernotifications.critical-alerts`, que a Apple concede por conta de desenvolvedor, mediante solicitação, a apps que avisam as pessoas sobre eventos urgentes. Solicite-o no [formulário de solicitação de Critical Alerts da Apple](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

O app oficial **OneUptime On-Call** da App Store tem o entitlement a partir da **versão 1.5.0**. Versões anteriores não têm, e o iOS nunca oferece alertas críticos a elas; então atualize o app antes de ligar a configuração.

Se você mesmo compila o app, o entitlement é opcional. Um perfil de provisionamento não pode carregar um entitlement que não foi concedido à equipe, e um build que declara um que não pode carregar **falha na assinatura**. Só o perfil `production` em `packages/MobileApp/eas.json` o liga, porque a Apple o concedeu à equipe que publica o app oficial. Um fork que assina com a sua própria equipe da Apple precisa remover essa entrada `env` até que a Apple conceda o entitlement também a essa equipe. Depois disso, ligue-o ao compilar:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

ou adicione `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` ao bloco `env` do perfil de build em `packages/MobileApp/eas.json`.

No dispositivo, ligue **Settings > Notifications > Critical On-Call Alerts** no app e permita os alertas críticos quando o iOS perguntar. O iOS só adiciona um interruptor **Critical Alerts** para o app, em **Settings > Notifications > OneUptime On-Call** nos ajustes do iOS, depois que o app pede a permissão; então esse interruptor não existe antes de você ligar a configuração no app. Se recusar a solicitação, você pode permitir os alertas críticos depois com esse interruptor nos ajustes do iOS.

Num build sem o entitlement, o iOS não mostra solicitação nem interruptor, e a tela de configurações do app diz que esta versão do app não pode receber alertas críticos. Ela não manda a pessoa procurar um interruptor que o iOS não está mostrando.
@tab Android
O Android não tem etapa de aprovação do fabricante, mas a dispensa do Não Perturbe é concedida pelo usuário numa tela do sistema, e não por uma solicitação dentro do app. Quando alguém liga a configuração, o app abre **Settings > Notifications > Do Not Disturb access** para a pessoa e verifica de novo quando ela volta.

Nas versões posteriores à 1.8.0, o app toca um alerta crítico como um **alarme**, no volume de alarme do celular. Se ele é ouvido depende de como o celular foi silenciado:

| O celular está em | A maioria dos celulares Android | Celulares Samsung |
| --- | --- | --- |
| Não Perturbe, ou um modo que o ativa | Toca | Toca, com o celular em Som |
| Vibrar ou Mudo | Toca | Fica em silêncio |
| Não Perturbe que também silencia alarmes | Pode ficar em silêncio | Pode ficar em silêncio |

- **Samsung**: em Vibrar e em Mudo, o celular não toca nenhum som de notificação, então nenhum alerta toca. Para uma noite tranquila, deixe-o em Som e ative o Não Perturbe, ou um modo como o de dormir.
- O **Não Perturbe** deixa os alarmes passarem, a menos que alguém os tenha desativado nele. Onde estão desativados, um alerta ainda toca com o acesso descrito acima, desde que o celular esteja em Som e o modo não tenha a própria lista de apps permitidos.

A tela de configurações do app diz quando algo no celular deixaria um alerta mudo, e o que fazer. Até a versão 1.8.0, um alerta crítico só toca através do Não Perturbe, e fica em silêncio em Vibrar e em Mudo em todos os celulares.

O servidor não precisa ser atualizado para isso. Ele indica o canal de notificação `oncall_critical`, ou o do alarme escolhido, como antes, e o app toca o alerta no canal de alarme que mantém para ele. O Android congela o som de um canal quando ele é criado pela primeira vez, então a atualização traz canais novos e mantém a importância, a vibração e o som que alguém havia escolhido para os antigos.
:::

Para verificar se funciona, envie uma notificação de teste ao dispositivo em **Configurações do usuário > Métodos de notificação > Notificações push**. Quando o dispositivo tem os alertas críticos ativados, o teste também é enviado como alerta crítico – então silencie o celular antes, do jeito que ele fica à noite, e você vai ouvir se um alerta real chegaria até você. A mesma lista mostra se cada dispositivo tem os alertas críticos ativados e, para um celular que não tem, como ativá-los.

### Escolhendo o som do alarme

Um alerta crítico toca o som de alerta crítico do próprio celular, a menos que a pessoa escolha outro. No app, **Settings > Notifications > Alarm Sound**, que aparece quando Critical On-Call Alerts está ligado, oferece cinco alarmes mais altos feitos para acordar: Klaxon, Siren, Digital alarm, Smoke alarm e Rising alarm, que começa baixo e vai ficando cada vez mais alto. Cada um pode ser ouvido antes de ser escolhido. A escolha pertence ao dispositivo e é guardada em `UserPush.criticalAlertSound`, e a notificação de teste também a toca.

- **iOS**: o alerta indica o som, e o iOS o toca a partir do app apesar do modo silencioso, no volume escolhido na mesma tela: 25%, 50%, 75% ou 100%, o padrão. O volume é guardado em `UserPush.criticalAlertVolume`.
- **Android**: cada alarme tem seu próprio canal de notificação, porque o Android fixa o som de um canal quando o canal é criado. O servidor indica o canal do alarme escolhido (`oncall_critical_klaxon`, `oncall_critical_siren` e assim por diante), e o alerta toca no volume de alarme do celular.

Um dispositivo mantém o som do sistema até rodar uma versão do app que oferece a escolha, então um app mais antigo nunca recebe um alarme que não tem.

No Android, nas versões posteriores à 1.8.0, **Ring Until Answered**, abaixo de Alarm Sound, faz um alerta crítico tocar até a pessoa abri-lo ou dispensá-lo, por até 10 minutos. Fica desligado até a pessoa ligá-lo, e a escolha fica no celular: o servidor envia o alerta como antes. O iOS toca o som de um alerta uma vez.

### Repetindo um alerta até a confirmação

Uma regra de push pode enviar seu alerta de novo até alguém confirmá-lo. Em **Configurações do usuário > Como me contatar**, defina **Repetir até a confirmação** ao adicionar uma regra de push, ou altere depois na linha da regra: a cada minuto, ou a cada 2, 3, 5, 10, 15 ou 30 minutos. O alerta é enviado de novo nesse intervalo, no máximo mais 10 vezes, e para assim que o incidente, alerta ou episódio é confirmado. Um acionamento que continua depois de uma confirmação, como um novo acionamento, se repete até que alguém que ele acionou responda ou que o incidente, o alerta ou o episódio seja resolvido: [Quando várias políticas acionam](/docs/on-call/policies#quando-várias-políticas-acionam) os lista. Guardado por regra em `UserNotificationRule.repeatEveryMinutes`, onde 0, o padrão, envia o alerta uma única vez.

## Solução de problemas

### As notificações push não chegam

- Garanta que o app móvel foi compilado com o EAS Build (o Expo Go não oferece suporte a notificações push)
- Verifique se o dispositivo está registrado na tabela `UserPush` do seu banco de dados
- Procure erros da API do Expo Push nos logs do servidor do OneUptime
- Confirme que o dispositivo tem conexão ativa com a internet e as permissões de notificação ativadas
- Confira **Configurações do usuário > Métodos de notificação > Notificações push**: um dispositivo marcado como **Não está recebendo notificações** deixou de recebê-las e precisa ser registrado de novo (veja abaixo)

### Não há interruptor de Critical Alerts nos ajustes do iOS

- Atualize o OneUptime On-Call pela App Store. Versões anteriores à 1.5.0 foram compiladas sem o entitlement de alertas críticos da Apple, e o iOS não mostra nenhum interruptor Critical Alerts para elas
- Ligue **Settings > Notifications > Critical On-Call Alerts** no app. O iOS só adiciona o interruptor aos próprios ajustes depois que o app pede a permissão, e o app pede quando essa configuração é ligada
- Remover e adicionar de novo regras de notificação de plantão ou dispositivos de push não muda isso. A configuração pertence ao app no dispositivo, não a uma regra

### Os alertas críticos não ignoram o modo silencioso

- Verifique se o interruptor está ligado **nesse** dispositivo – a configuração é por dispositivo, e uma reinstalação ou um celular novo configurado do zero cria um novo registro de dispositivo (um celular configurado a partir de um backup do antigo assume o registro do celular antigo assim que este deixa de receber notificações, com a configuração que o app tinha)
- Verifique a regra de plantão dessa gravidade em **Configurações do usuário > Como me contatar**: uma regra de push em “Normal” segue as configurações de som do celular, seja qual for o interruptor do dispositivo
- **iOS**: confirme que o build tem o entitlement de alertas críticos da Apple (veja acima) e que Critical Alerts está permitido em iOS Settings > Notifications > OneUptime On-Call
- **Android**: atualize o OneUptime On-Call. Até a versão 1.8.0, um alerta crítico fica em silêncio num celular em vibração ou no mudo, sejam quais forem as configurações do app
- **Samsung**: deixe o celular em Som. Em Vibrar e em Mudo ele não toca nenhum som de notificação, sejam quais forem as configurações do app; o Não Perturbe, ou um modo como o de dormir, mantém a noite tranquila e deixa os alertas tocarem
- **Android**: confirme que o app tem acesso ao Não Perturbe em Settings > Notifications > Do Not Disturb access, e que os alarmes são permitidos no Não Perturbe e em cada modo que o ativa
- **Android**: se você escolheu um som de alarme, o canal de notificação próprio dele também precisa ter permissão para ignorar o Não Perturbe; a tela Alarm Sound do app avisa quando não tem
- A tela de configurações diz qual deles está faltando; ela lê o estado atual do sistema operacional em vez de confiar no que o app pediu por último, e informa ao servidor o que encontra

### Pushes marcados como "não entregues"

O Expo aceitar um push não significa que ele chegou ao dispositivo: a Apple ou o Google ainda podem recusá-lo. O OneUptime lê o recibo de entrega de cada push móvel cerca de 15 minutos depois do envio, pelo relay de push quando `EXPO_ACCESS_TOKEN` não está definido. Quando o recibo informa um erro, o log de push e a linha do tempo do plantão do alerta mudam de enviado para **Push notification not delivered**, com o código de erro do Expo:

- `DeviceNotRegistered`: o app móvel foi removido do dispositivo, ou o token de push dele não é mais válido. Veja a próxima seção.
- `MessageRateExceeded`: notificações demais foram enviadas ao dispositivo em pouco tempo. Os pushes seguintes para ele são enviados normalmente.
- `MessageTooBig`: a notificação era maior do que os serviços de push aceitam. O OneUptime encurta as notificações para caberem, então isso não deveria acontecer; avise-nos se acontecer.
- `InvalidCredentials` ou `MismatchSenderId`: as credenciais de push do projeto do Expo que enviou o push não são válidas. Com `EXPO_ACCESS_TOKEN`, verifique as credenciais de push do seu projeto do Expo; com o relay padrão, fale com o suporte do OneUptime. Todo push para esse tipo de telefone falha então, e por isso o Admin Dashboard também diz que o push está falhando.

Quando o Expo recusa um push de imediato, o log de push mostra o motivo na hora. Pelo relay de push isso também funciona: o relay repassa o código de erro do Expo em vez de responder com um erro de servidor.

### Erros "DeviceNotRegistered" nos logs

O Expo informa `DeviceNotRegistered` quando o app móvel foi removido do dispositivo ou o token de push do dispositivo não é mais válido. Normalmente isso aparece no recibo de entrega de um push, que o OneUptime lê cerca de 15 minutos depois do push, e às vezes o Expo recusa o push de imediato. Em qualquer caso, o OneUptime para de enviar para esse dispositivo. Ele é marcado como não recebendo notificações em vez de ser excluído, então as regras de notificação dele continuam, e o log de push e a linha do tempo do plantão do alerta que não chegou dizem o porquê. **Configurações do usuário > Métodos de notificação > Notificações push** o mostra como **Não está recebendo notificações**. Os outros dispositivos e métodos de notificação do dono dele continuam sendo alertados.

Para recuperar o dispositivo, abra o app móvel nele com a sessão iniciada. O app se registra de novo, o que renova o token de push dele no Expo, e o dispositivo volta a receber notificações com as suas regras. Se o app foi removido, instale-o de novo e entre. Um recibo de um push enviado antes de o app se registrar de novo não marca o dispositivo. Quando um app móvel atualizado é configurado num celular novo a partir de um backup do antigo, ele informa ao OneUptime o token de push que tinha antes; se o dispositivo do celular antigo não recebe mais notificações, o celular novo o assume com as suas regras.

Pelo relay de push (sem `EXPO_ACCESS_TOKEN`) funciona da mesma forma: o relay informa `DeviceNotRegistered` quando envia um push, e lê os recibos de entrega que a sua instância pergunta a ele.

Se nada disso ajudar, escreva para [hello@oneuptime.com](mailto:hello@oneuptime.com) com os erros dos seus logs do OneUptime.

### O Admin Dashboard diz que o push está falhando

O Admin Dashboard diz que o push está falhando quando as notificações push do próprio servidor deixam de sair: o relay de push, o Expo Push ou o Web Push as recusou, ou não pôde ser alcançado. Ele também diz isso quando um recibo de entrega diz que a Apple ou o Google recusou as credenciais de push, embora o Expo continue aceitando os pushes. Ele diz desde quando e o que foi respondido ou o que fazer. Um push que um único dispositivo recusou, como um para um app desinstalado, não conta. Assim que um push volta a sair, o push aparece como funcionando; depois de credenciais recusadas, só quando um recibo diz que um push para esse tipo de telefone, iPhone ou Android, foi entregue, cerca de 15 minutos depois de enviado. Envie um push de teste para conferir.

## Push em redes isoladas com o UnifiedPush

O Web Push do navegador (VAPID) ainda passa pelos servidores de push na nuvem dos fabricantes de navegadores (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` e `notify.windows.com`), então ele não é isolado da rede.

Um celular Android sem o Google Play Services, ou numa rede sem saída para a internet, pode receber os seus alertas pelo [UnifiedPush](https://unifiedpush.org). Um app de push no celular, como o [ntfy](https://docs.ntfy.sh), faz o trabalho do serviço de push do Google: ele fica conectado a um servidor de push que você mantém, e o OneUptime envia os alertas para esse servidor. O celular precisa de uma versão do OneUptime On-Call mais nova que a 1.8.0.

:::steps
1. Mantenha um servidor de push, como um `ntfy` auto-hospedado, que o OneUptime e os celulares alcancem. Informe o seu servidor OneUptime no `visitor-request-limit-exempt-hosts` dele, para que ele aceite muitos alertas de uma vez.
2. Se o acesso ao seu servidor `ntfy` for restrito, deixe qualquer um escrever nos tópicos que ele usa para o UnifiedPush: `ntfy access '*' 'up*' write-only`. Adicione um usuário para os celulares, que possa lê-los: `ntfy user add phones` e `ntfy access phones 'up*' read-only`.
3. Se o servidor de push tiver um endereço privado, permita que o OneUptime envie para ele: `webhooks.allowPrivateNetwork: true` no Helm ou `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` no Docker Compose. Se o certificado dele for assinado pela sua própria autoridade certificadora, defina também `ssl.trustedCaBundle` ou `TRUSTED_CA_CERTIFICATES_FILE`.
4. Em cada celular, instale o app `ntfy` e abra-o uma vez. Nas configurações dele, defina o seu servidor como o servidor padrão e adicione o usuário se o acesso for restrito. Desative a otimização de bateria para o app.
5. Instale o OneUptime On-Call, entre e permita as notificações. Num celular sem o serviço de push do Google, o app se registra sozinho no app de push. Um celular que tem o serviço de push do Google mas não consegue alcançá-lo precisa do app compilado sem o Google: `EXPO_ANDROID_DEGOOGLED=true`, veja `packages/MobileApp/RELEASING.md`.
6. Feche o app e envie um teste ao celular com **Notificação de teste**, em **Configurações do usuário > Métodos de notificação > Notificações push**.
:::

Os alertas aparecem e tocam como pelo Google, com alertas críticos e com botões para confirmar e escalonar. Um servidor OneUptime até a 19.0.0 os envia como notificações comuns, sem os botões. Depois de reiniciado, um celular não recebe alertas até ser desbloqueado uma vez.

Cada alerta é criptografado para o celular a que se destina (RFC 8291, `aes128gcm`), então o servidor de push e o app de push não conseguem lê-lo. O OneUptime não envia uma chave VAPID, e um servidor de push que exija uma não pode ser usado.

Se o servidor de push responder HTTP `404` ou `410`, o OneUptime marca o dispositivo como um que não recebe notificações e mantém as suas regras de plantão. Se o app de push for removido ou encerrar o registro do celular, o celular mostra uma notificação dizendo que os alertas não chegam mais a ele e o que fazer.

Para ambientes que proíbem por completo os runtimes móveis multiplataforma, combine os [canais de notificação personalizados](/docs/self-hosted/custom-notification-channels#transporte-por-broker-mqtt) da Enterprise Edition via MQTT com o [modelo Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), escrito em Kotlin puro, ou use um [gateway de SMS e chamadas](/docs/self-hosted/sms-and-call-gateway) interno.

## Próximos passos

:::cards
- [Apps móveis](/docs/mobile-desktop-apps/index): Instale o app OneUptime On-Call e entre.
- [Solução de problemas do app móvel](/docs/mobile-desktop-apps/faq-troubleshooting): Corrija problemas de login e de notificação no celular.
- [Regras de escalonamento](/docs/on-call/escalation-rules): Decida quem é alertado, e quando.
- [Acesso à rede privada](/docs/self-hosted/private-network-access): O que o seu servidor pode alcançar na sua própria rede.
- [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics): Contar as notificações push que a Apple e o Google aceitam e as que recusam.
:::
