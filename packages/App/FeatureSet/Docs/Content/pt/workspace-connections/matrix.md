# Matrix

Conecte o OneUptime a qualquer homeserver Matrix (Synapse, Dendrite, Conduit) e a ecossistemas Matrix soberanos como Element, Tchap e BwMessenger. Publique incidentes, alertas, episódios, manutenções programadas, monitores, SLOs e atualizações de plantão em salas Matrix, crie salas privadas por incidente automaticamente, convide responsáveis e atue sobre incidentes diretamente do Matrix com comandos de bot ou reações.

:::cards
- [Conectar Matrix](#conectar-matrix): Crie uma conta de bot no seu homeserver e conecte o projeto.
- [Conectar sua conta](#conectar-sua-conta-matrix): Vincule seu ID de usuário Matrix para executar comandos de bot em seu nome.
- [Regras de notificação](#regras-de-notificação): Publique em salas existentes ou crie uma sala dedicada por incidente.
- [Comandos de bot e Appservice](#comandos-de-bot-e-appservice): Configure Synapse ou Dendrite para `!ack`, `!resolve`, `!note` e reações com emoji.
- [Rede, CA interna e E2EE](#rede-ca-interna-e-e2ee): Rede auto-hospedada, confiança em CA personalizada e orientações sobre criptografia de salas.
:::

## Como funciona

```mermaid title="De um evento no OneUptime a uma sala Matrix"
flowchart TB
    event["Incidente, alerta ou evento<br/>criado ou atualizado"] --> rules{"Regras de notificação<br/>cujas condições correspondem"}
    rules -->|"Criar uma sala<br/>para cada um"| own["Sala privada de incidente<br/>com responsáveis convidados"]
    rules -->|"Publicar em salas existentes"| existing["Suas salas Matrix existentes"]
    own --> message["Mensagem formatada via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"O responsável envia !ack,<br/>!resolve, !note ou reage"| change["Appservice envia o evento<br/>ao OneUptime como esse usuário"]
```

Duas conexões fazem a integração funcionar:

- **A conexão do projeto**, configurada uma vez: um usuário bot Matrix dedicado (ex. `@oneuptime-bot:matrix.internal.gov`) com seu token de acesso armazenado criptografado em repouso no servidor do OneUptime. Ele publica mensagens, cria salas de incidente e convida responsáveis pela API Cliente-Servidor padrão do Matrix (`/_matrix/client/v3`).
- **A conexão pessoal**: cada responsável vincula seu ID de usuário Matrix (`@alice:matrix.internal.gov`) por meio de um link de verificação de uso único enviado por mensagem direta. Comandos e reações recebidos são executados com as próprias permissões de projeto desse responsável no OneUptime.

## Antes de começar

- **Uma função que possa conectar o projeto:** **Proprietário do projeto**, **Administrador do projeto** ou **Membro do projeto**. Desconectar exige **Proprietário do projeto** ou **Administrador do projeto**.
- **Um homeserver Matrix** (Synapse, Dendrite, Conduit ou um servidor Element, Tchap ou BwMessenger gerenciado) onde você possa criar uma conta de bot dedicada e obter seu token de acesso.
- **Salas de incidente sem criptografia** (recomendado para salas de incidente controladas por bot) ou um proxy de criptografia local como Pantalaimon caso a política do seu homeserver exija E2EE em todas as salas.

O OneUptime fala diretamente com seu homeserver Matrix sem relays externos na nuvem nem dependências de terceiros.

## Conectar Matrix

:::steps
### Criar uma conta de bot dedicada no homeserver

Registre um usuário bot dedicado no seu homeserver Matrix (por exemplo `@oneuptime-bot:matrix.internal.gov`) e gere para ele um token de acesso duradouro. Não reutilize a conta pessoal de um usuário humano.

### Convidar o bot para salas existentes

Convide o usuário bot para todas as salas Matrix existentes onde o OneUptime deve publicar. Nas salas que o OneUptime cria automaticamente por incidente ou alerta, o bot já é o criador da sala e permanece nela.

### Testar e conectar no OneUptime

Abra **Configurações do projeto** > **Espaço de trabalho** > **Matrix**. Clique em **Testar conexão** para validar a URL do seu homeserver (por exemplo `https://matrix.internal.gov`) e o token de acesso do bot via `/_matrix/client/v3/account/whoami` sem salvar. Depois clique em **Conectar Matrix**, preencha a URL do homeserver e o token de acesso do bot e, se desejar, expanda **Mais campos** para definir:

- **Visibilidade padrão das salas**: **Privada (somente com convite)** (padrão) ou **Público** para salas de incidente automáticas.
- **URL do cliente web**: a URL web do seu Element, Tchap ou BwMessenger (por exemplo `https://element.internal.gov`) para que os botões **Abrir no Matrix** abram as salas no seu próprio cliente em vez de `matrix.to`.
- **Token HS do Appservice**: o `hs_token` do seu registro Appservice do Matrix se quiser comandos de bot e reações com emoji recebidos.

Enquanto nenhum workspace estiver conectado, a seção **Espaço de trabalho** dos menus Incidentes, Alertas, Manutenção programada, Monitores e Plantão contém **Conectar um espaço de trabalho**, que também leva até aqui.

### Adicionar uma regra de notificação

Acesse **Incidentes** > **Espaço de trabalho** > **Matrix** (ou Alertas, Monitores, Plantão, Manutenção programada, Eventos de segurança ou SLOs) e crie uma regra. A seção **Espaço de trabalho** lista apenas os espaços de chat que o seu projeto conectou, então **Matrix** aparece ali assim que é conectado. Veja [Regras de notificação](#regras-de-notificação).
:::

O token de acesso do bot e o `hs_token` do Appservice são armazenados criptografados apenas no servidor do OneUptime e nunca retornam ao navegador.

## Conectar sua conta Matrix

Para executar comandos de bot (`!ack`, `!resolve`, `!note`) em seu nome e permitir que o OneUptime convide você para salas de incidente criadas automaticamente, vincule seu ID de usuário Matrix:

:::steps
### Solicitar um link de verificação

Acesse **Configurações do usuário** > **Espaço de trabalho** > **Matrix**, clique em **Conecte sua conta Matrix** e informe seu ID de usuário Matrix completo (por exemplo `@alice:matrix.internal.gov`).

### Abrir o link nas mensagens diretas do Matrix

O OneUptime convida você para uma sala de mensagens diretas e envia um link de verificação lá, cada link em uma sala nova. Abra-o no mesmo navegador em até 15 minutos.
:::

Cada link de verificação é de uso único, vinculado à sessão do navegador solicitante e expira em 15 minutos. Ninguém pode vincular a conta Matrix de outra pessoa sem controlar tanto a sessão do OneUptime quanto a conta Matrix.

## Regras de notificação

As regras de notificação Matrix funcionam em todos os sete produtos sob **Espaço de trabalho** > **Matrix**: **Incidentes** (incluindo Episódios de incidentes e Resumos), **Alertas** (incluindo Episódios de alertas e Resumos), **Manutenção programada**, **Monitores**, **Plantão**, **Eventos de segurança** e **SLOs**. Veja [Regras de notificação](/docs/workspace-connections/slack#regras-de-notificação) para todos os detalhes de condições e regras.

- **Salas existentes**: informe nomes de sala, aliases (`#ops:matrix.internal.gov`) ou IDs canônicos (`!roomid:matrix.internal.gov`) separados por vírgulas.
- **Salas de incidente automáticas**: o OneUptime cria uma sala Matrix por incidente, alerta, episódio ou evento de manutenção usando a visibilidade padrão das salas do projeto (por padrão, privada e somente com convite), convida os responsáveis que vincularam suas contas Matrix e adiciona um botão **Abrir no Matrix** e um cartão de membros **Sala do Matrix** na página do registro.
- **Tópicos de sala**: uma sala que o OneUptime cria para um incidente, um alerta, um episódio ou um evento de manutenção diz no seu tópico em que ponto está o registro, e muda com ele, como faz o tópico de um canal do Slack: veja [Tópicos de canal](/docs/workspace-connections/slack#tópicos-de-canal). Para deixar o tópico com as pessoas, desative **Manter o tópico do canal atualizado** em **Mais campos**, na etapa **Destino** da regra.
- **Descrições longas**: a mensagem que anuncia um registro traz a descrição inteira dele. Para manter as longas fora de uma sala, escolha **Primeiras linhas** ou **Sem descrição** em **Descrição nas mensagens** na regra: veja [Descrições nas mensagens](/docs/workspace-connections/slack#descrições-nas-mensagens).
- **Mensagens formatadas**: o OneUptime publica cada atualização tanto em texto simples (`body`) quanto em HTML higienizado `org.matrix.custom.html` (`formatted_body`), neutralizando `@room` em títulos ou descrições de incidentes citados para que um texto não confiável nunca notifique uma sala inteira.

## Comandos de bot e Appservice

Para permitir que os responsáveis confirmem, resolvam ou comentem incidentes diretamente das salas Matrix, registre o OneUptime como Application Service (Appservice) do Matrix no Synapse ou Dendrite.

### Comandos e reações suportados

Em qualquer sala Matrix criada por ou vinculada a um incidente, alerta, episódio de incidentes ou episódio de alertas:

| Ação no Matrix | O que o OneUptime faz |
| --- | --- |
| `!ack` ou `!acknowledge` | Confirma o incidente, alerta ou episódio vinculado como o remetente. |
| `!resolve` | Resolve o incidente, alerta ou episódio vinculado como o remetente. |
| `!note <message>` | Adiciona uma nota interna privada ao incidente, alerta ou episódio vinculado. |
| `!help` | Publica a lista de comandos suportados na sala. |
| Reagir com 👀 ou 👍 | Confirma o incidente, alerta ou episódio vinculado. |
| Reagir com ✅ | Resolve o incidente, alerta ou episódio vinculado. |

### Registro Appservice no Synapse

Gere `as_token` e `hs_token` aleatórios, salve o arquivo de registro no servidor Synapse e informe o mesmo `hs_token` em **Mais campos** em **Configurações do projeto** > **Espaço de trabalho** > **Matrix**:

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

Inclua o arquivo no `homeserver.yaml` do Synapse sob `app_service_config_files` e recarregue o Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> O OneUptime valida o `hs_token` do Appservice em cada requisição `PUT /_matrix/app/v1/transactions/:txnId` usando comparação em tempo constante, deduplica IDs de transação, ignora eventos enviados pelo próprio bot para evitar loops e aplica as permissões de projeto do usuário do OneUptime vinculado ao remetente antes de alterar qualquer incidente ou alerta.

## Rede, CA interna e E2EE

- **Redes privadas e ambientes isolados**: O OneUptime conecta-se diretamente via HTTPS ao seu homeserver Matrix. Em instalações auto-hospedadas que apontam para homeservers internos / RFC 1918, defina `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` ou adicione o host do seu homeserver em `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI corporativa interna / CA personalizada**: Se o seu homeserver Matrix usa certificados emitidos por uma autoridade certificadora interna, configure `ssl.trustedCaBundle` no Helm ou `NODE_EXTRA_CA_CERTS` no Docker Compose. O cliente Matrix de saída do OneUptime confia automaticamente no pacote de CA configurado. Veja [Instalação air-gapped](/docs/installation/air-gapped).
- **Criptografia de ponta a ponta (E2EE)**: A API Cliente-Servidor padrão do Matrix envia eventos `m.room.message` sem criptografia. Para salas de incidente, desative a criptografia nas salas de incidente criadas para o OneUptime, para que o bot possa ler e publicar nativamente sem gerenciar chaves de dispositivo. Se sua política de segurança exigir E2EE em todas as salas (por exemplo em espaços rigorosos do Tchap ou BwMessenger), coloque o [Pantalaimon](https://github.com/matrix-org/pantalaimon) como proxy reverso compatível com E2EE entre o OneUptime e seu homeserver e aponte a **URL do homeserver** do OneUptime para o Pantalaimon.

## Solução de problemas

| O que você vê | O que fazer |
| --- | --- |
| **Testar conexão** falha com `401` / `M_UNKNOWN_TOKEN` | Gere novamente o token de acesso do bot no seu homeserver e reconecte em **Configurações do projeto** > **Espaço de trabalho** > **Matrix**. |
| Envios falham com `403` / `M_FORBIDDEN` | Convide o usuário bot para a sala Matrix de destino, ou verifique os níveis de permissão da sala para que o bot possa enviar eventos `m.room.message` e convidar usuários. |
| Erro de certificado TLS no homeserver interno | Adicione o certificado da CA interna em `ssl.trustedCaBundle` (Helm) ou `NODE_EXTRA_CA_CERTS` (Docker Compose) e reinicie o OneUptime. |
| Comandos de bot (`!ack`, `!resolve`, `!note`) não respondem | Verifique se a `url` e o `hs_token` do Appservice coincidem com **Configurações do projeto** > **Espaço de trabalho** > **Matrix**, garanta que o Synapse consiga alcançar o OneUptime via HTTPS e confirme que o responsável vinculou seu ID de usuário Matrix em **Configurações do usuário** > **Espaço de trabalho** > **Matrix**. |
| Mensagens não podem ser descriptografadas | Salas de incidente nas quais o bot publica diretamente devem ficar sem criptografia, ou o tráfego deve passar por um daemon E2EE como o Pantalaimon. |

## Próximos passos

:::cards
- [Slack](/docs/workspace-connections/slack): Guia completo das condições das regras de notificação do espaço de trabalho e dos resumos.
- [Mattermost](/docs/workspace-connections/mattermost): Referência de integração de chat auto-hospedado.
- [Instalação air-gapped](/docs/installation/air-gapped): Executar o OneUptime offline com PKI interna e registros privados.
:::
