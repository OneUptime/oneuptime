# Matrix

Conecte o OneUptime a qualquer homeserver Matrix (Synapse, Dendrite, Conduit) e a ecossistemas soberanos como Element, Tchap e BwMessenger. Publique incidentes, alertas, episódios, manutenções programadas, monitores, SLOs e plantões em salas Matrix, crie salas privadas por incidente automaticamente e atue com comandos de bot ou reações.

:::cards
- [Conectar Matrix](#conectar-matrix): Crie uma conta de bot no seu homeserver e conecte o projeto.
- [Conectar sua conta](#conectar-sua-conta-matrix): Vincule seu ID de usuário Matrix para executar comandos em seu nome.
- [Regras de notificação](#regras-de-notificação): Publique em salas existentes ou crie uma sala dedicada por incidente.
- [Comandos de bot e Appservice](#comandos-de-bot-e-appservice): Configure Synapse ou Dendrite para `!ack`, `!resolve`, `!note` e reações.
- [Rede, CA interna e E2EE](#rede-ca-interna-e-e2ee): Rede auto-hospedada, CA personalizada e criptografia de salas.
:::

## Como funciona

```mermaid title="De um evento no OneUptime a uma sala Matrix"
flowchart TB
    event["Incidente, alerta ou evento<br/>criado ou atualizado"] --> rules{"Regras de notificação<br/>correspondentes"}
    rules -->|"Criar sala<br/>dedicada"| own["Sala privada de incidente<br/>com equipe convidada"]
    rules -->|"Publicar em salas<br/>existentes"| existing["Suas salas Matrix existentes"]
    own --> message["Mensagem formatada via<br/>API Cliente-Servidor v3"]
    existing --> message
    message -->|"Equipe envia !ack, !resolve,<br/>!note ou reage"| change["Appservice envia ação ao<br/>OneUptime como esse usuário"]
```

Duas conexões fazem a integração funcionar:

- **A conexão do projeto**, configurada uma vez: um bot Matrix dedicado (ex. `@oneuptime-bot:matrix.internal.gov`) com token criptografado em repouso no OneUptime. Ele publica mensagens, cria salas e convida responsáveis via `/_matrix/client/v3`.
- **A conexão pessoal**: cada membro vincula seu ID Matrix (`@alice:matrix.internal.gov`) por meio de um link de verificação de uso único enviado por mensagem direta. Comandos e reações executam com suas permissões do projeto.

## Antes de começar

- **Função necessária:** **Project Owner**, **Project Admin** ou **Project Member**. Desconectar exige **Project Owner** ou **Project Admin**.
- **Um homeserver Matrix** (Synapse, Dendrite, Conduit ou Element, Tchap ou BwMessenger) onde você possa criar um bot dedicado e obter um token de acesso.
- **Salas de incidente sem criptografia** (recomendado para salas controladas por bot) ou um proxy local como Pantalaimon caso sua política exija E2EE em todas as salas.

O OneUptime fala diretamente com seu homeserver Matrix sem relays externos na nuvem.

## Conectar Matrix

:::steps
### Criar uma conta de bot dedicada no homeserver

Registre um usuário bot dedicado (por exemplo `@oneuptime-bot:matrix.internal.gov`) e gere um token de acesso duradouro. Não reutilize uma conta pessoal.

### Convidar o bot para salas existentes

Convide o bot para todas as salas Matrix existentes onde o OneUptime deve publicar. Nas salas criadas automaticamente, o bot já é o criador e permanece nela.

### Testar e conectar no OneUptime

Abra **Configurações do projeto** > **Espaço de trabalho** > **Matrix**. Clique em **Testar conexão** para validar a URL do homeserver (`https://matrix.internal.gov`) e o token via `/_matrix/client/v3/account/whoami` sem salvar. Depois clique em **Conectar Matrix**, preencha URL e token e expanda **Mais campos** se desejar:

- **Visibilidade padrão das salas**: **Privada (somente com convite)** (padrão) ou **Pública** para salas de incidente automáticas.
- **URL do cliente web**: URL web do Element, Tchap ou BwMessenger (`https://element.internal.gov`) para que **Abrir no Matrix** abra seu cliente em vez de `matrix.to`.
- **Token HS do Appservice**: o `hs_token` do registro Appservice para habilitar comandos e reações recebidos.

Enquanto nenhum workspace estiver conectado, a seção **Espaço de trabalho** dos menus Incidentes, Alertas, Manutenção programada, Monitores e Plantão contém **Conectar um espaço de trabalho**, que também leva até aqui.

### Adicionar uma regra de notificação

Acesse **Incidentes** > **Espaço de trabalho** > **Matrix** (ou Alertas, Monitores, Plantão, Manutenções, Eventos de segurança ou SLOs) e crie uma regra. A seção **Espaço de trabalho** lista apenas os espaços de chat que o seu projeto conectou, então **Matrix** aparece ali assim que é conectado. Veja [Regras de notificação](#regras-de-notificação).
:::

O token do bot e o `hs_token` são armazenados criptografados apenas no servidor do OneUptime e nunca retornam ao navegador.

## Conectar sua conta Matrix

Para executar comandos (`!ack`, `!resolve`, `!note`) em seu nome e receber convites automáticos para salas de incidentes, vincule seu ID Matrix:

:::steps
### Solicitar um link de verificação

Acesse **Configurações do usuário** > **Espaço de trabalho** > **Matrix**, clique em **Conecte sua conta Matrix** e informe seu ID completo (`@alice:matrix.internal.gov`).

### Abrir o link nas mensagens diretas do Matrix

O OneUptime envia uma mensagem direta com um link de verificação. Abra-o no mesmo navegador em até 15 minutos.
:::

Cada link é de uso único, vinculado à sessão do navegador solicitante e expira em 15 minutos.

## Regras de notificação

As regras Matrix funcionam em todos os sete produtos sob **Espaço de trabalho** > **Matrix**: **Incidentes**, **Alertas**, **Manutenção programada**, **Monitores**, **Plantão**, **Eventos de segurança** e **SLOs**. Veja [Regras de notificação](/docs/workspace-connections/slack#regras-de-notificação).

- **Salas existentes**: informe nomes de sala, aliases (`#ops:matrix.internal.gov`) ou IDs canônicos (`!roomid:matrix.internal.gov`) separados por vírgulas.
- **Salas de incidente automáticas**: o OneUptime cria uma sala por incidente, alerta, episódio ou evento de manutenção, convida responsáveis vinculados e exibe o botão **Abrir no Matrix** e o cartão **Sala do Matrix**.
- **Mensagens formatadas**: o OneUptime envia texto simples (`body`) e HTML higienizado `org.matrix.custom.html` (`formatted_body`), neutralizando `@room` em textos citados.

## Comandos de bot e Appservice

Para permitir reconhecer, resolver ou comentar incidentes direto das salas Matrix, registre o OneUptime como Application Service (Appservice) no Synapse ou Dendrite.

### Comandos e reações suportados

Em qualquer sala Matrix vinculada a um incidente, alerta ou episódio:

| Ação no Matrix | O que o OneUptime faz |
| --- | --- |
| `!ack` / `!acknowledge` | Reconhece o incidente, alerta ou episódio vinculado como o remetente. |
| `!resolve` | Resolve o incidente, alerta ou episódio vinculado como o remetente. |
| `!note <message>` | Adiciona uma nota interna privada ao incidente, alerta ou episódio vinculado. |
| `!help` | Publica a lista de comandos suportados na sala. |
| 👀 / 👍 | Reconhece o incidente, alerta ou episódio vinculado. |
| ✅ | Resolve o incidente, alerta ou episódio vinculado. |

### Registro Appservice no Synapse

Gere `as_token` e `hs_token` aleatórios, salve o arquivo no servidor Synapse e informe o mesmo `hs_token` em **Mais campos** em **Configurações do projeto** > **Espaço de trabalho** > **Matrix**:

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Inclua o arquivo em `homeserver.yaml` sob `app_service_config_files` e recarregue o Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> O OneUptime valida `hs_token` em tempo constante em cada `PUT /_matrix/app/v1/transactions/:txnId`, deduplica transações, ignora eventos enviados pelo próprio bot e aplica as permissões do usuário vinculado.

## Rede, CA interna e E2EE

- **Redes privadas e ambientes isolados**: O OneUptime conecta-se diretamente via HTTPS ao homeserver Matrix. Para servidores internos RFC 1918, defina `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` ou adicione o host em `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI corporativa interna / CA personalizada**: Se o homeserver usa uma CA interna, configure `ssl.trustedCaBundle` no Helm ou `NODE_EXTRA_CA_CERTS` no Docker Compose. Veja [Instalação air-gapped](/docs/installation/air-gapped).
- **Criptografia de ponta a ponta (E2EE)**: A API padrão envia eventos `m.room.message` sem criptografia. Desative E2EE nas salas de incidentes do bot ou utilize [Pantalaimon](https://github.com/matrix-org/pantalaimon) como proxy E2EE entre o OneUptime e o homeserver.

## Solução de problemas

| O que você vê | O que fazer |
| --- | --- |
| **Testar conexão** falha com `401` / `M_UNKNOWN_TOKEN` | Regere o token do bot no homeserver e reconecte em **Configurações do projeto** > **Espaço de trabalho** > **Matrix**. |
| Envios falham com `403` / `M_FORBIDDEN` | Convide o bot para a sala e verifique os níveis de permissão para enviar mensagens e convidar usuários. |
| Erro de certificado TLS no homeserver interno | Adicione o certificado da CA interna em `ssl.trustedCaBundle` (Helm) ou `NODE_EXTRA_CA_CERTS` (Docker Compose) e reinicie o OneUptime. |
| Comandos (`!ack`, `!resolve`, `!note`) não respondem | Confirme que `url` e `hs_token` coincidem, que o Synapse alcança o OneUptime via HTTPS e que o usuário vinculou seu ID Matrix em **Configurações do usuário** > **Espaço de trabalho** > **Matrix**. |
| Mensagens não podem ser descriptografadas | Salas usadas diretamente pelo bot devem ficar sem criptografia ou usar um proxy E2EE como Pantalaimon. |

## Próximos passos

:::cards
- [Slack](/docs/workspace-connections/slack): Guia completo de condições e resumos de regras de espaço de trabalho.
- [Mattermost](/docs/workspace-connections/mattermost): Referência de integração de chat auto-hospedado.
- [Instalação air-gapped](/docs/installation/air-gapped): Executar o OneUptime offline com PKI interna e registros privados.
:::
