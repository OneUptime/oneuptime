# Servidor MCP

O servidor MCP do OneUptime permite que um assistente de IA trabalhe diretamente com o seu projeto do OneUptime. Conecte o Claude, o Cursor, o VS Code com GitHub Copilot ou qualquer outro cliente do Model Context Protocol (MCP) e peça que ele analise um incidente, consulte logs e traces, reconheça um alerta ou configure um monitor: ele chama as ferramentas do OneUptime com as suas permissões, ou com as de uma chave de API.

:::cards
- [Conectar um cliente](#conectar-um-cliente): Dê ao seu cliente o endereço do servidor e faça login.
- [Fazer login com o OneUptime](#fazer-login-com-o-oneuptime): O que um cliente conectado pode fazer, e como desconectá-lo.
- [Obter a sua chave de API](#obter-a-sua-chave-de-api): Para um agente que roda sem supervisão.
- [Solução de problemas](#solução-de-problemas): Problemas de login, de permissão e de conexão.
:::

Esta página trata dos assistentes de IA que se conectam ao OneUptime. Para o OneUptime AI usar as ferramentas de outros servidores MCP, como os da AWS ou do GitHub, veja [Servidores MCP externos](/docs/ai/external-mcp-servers).

## Como funciona

O servidor MCP faz parte de toda instância do OneUptime, em `/mcp` no mesmo endereço do painel, e usa o transporte streamable HTTP. Não há nada para instalar.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Auto-hospedado**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Como um cliente chega ao seu projeto"
flowchart TB
    C["O seu cliente MCP:<br/>Claude,<br/>Cursor,<br/>VS Code"] -->|"HTTP para /mcp"| M["O servidor MCP<br/>do OneUptime"]
    M --> W{"Como o cliente<br/>se identifica?"}
    W -->|"fez login"| P["Como você, no<br/>projeto<br/>escolhido"]
    W -->|"uma chave<br/>de API"| K["Como a<br/>chave, no<br/>projeto<br/>da chave"]
    W -->|"nenhum<br/>dos dois"| U["Só ferramentas de<br/>páginas<br/>de status<br/>públicas"]
    P --> A["A API do<br/>OneUptime,<br/>com exatamente<br/>essas permissões"]
    K --> A
```

O servidor não guarda estado: ele não emite ids de sessão e cada requisição é independente, então funciona atrás de balanceadores de carga e com várias réplicas.

## O que as ferramentas cobrem

- **Monitores**: criar e configurar monitores, verificar o status deles e revisar o histórico.
- **Resposta a incidentes**: criar, reconhecer e resolver incidentes, adicionar notas internas ou públicas e acompanhá-los até a resolução.
- **Alertas**: reconhecer e resolver alertas, adicionar notas e gerenciar estados e severidades de alertas.
- **Equipes e plantão**: gerenciar equipes e políticas de plantão.
- **Páginas de status**: gerenciar páginas de status e publicar anúncios.
- **Manutenção programada**: criar e gerenciar eventos de manutenção.
- **Telemetria**: consultar logs, métricas, traces, exceções, logs de monitores, eventos de segurança e mais, somente leitura.

Há ferramentas de criar, obter, listar, atualizar, excluir e contar para 68 tipos de registro, ferramentas de listar e contar para 9 tipos de telemetria e ferramentas feitas para a resposta a incidentes. Um tipo de registro sem nenhum campo que você possa alterar depois de criado, como o vínculo de um incidente com um alerta, não tem ferramenta de atualizar. As ferramentas somente leitura levam `readOnlyHint` e toda ferramenta que altera algo leva `destructiveHint`, então um cliente pode executar sozinho as chamadas somente leitura e perguntar a você antes de qualquer alteração. `openWorldHint` marca as ferramentas que vão além do seu projeto: as ferramentas de páginas de status públicas; as alterações exibidas em uma página de status e enviadas aos seus assinantes, como um novo incidente, uma mudança do seu estado ou uma nota pública; os convites, enviados por e-mail a pessoas que ainda não precisam estar no seu projeto; e as ferramentas que criam ou alteram um monitor, um armazenamento de dados ou uma ferramenta de BI, já que depois o OneUptime acessa o endereço que você informa. Uma chamada de ferramenta que falha volta como resultado da ferramenta (`isError: true`) com um `statusCode`, os detalhes e uma sugestão, não como um erro do protocolo MCP, então o agente consegue ler a falha e se corrigir. Por padrão, `tools/list` retorna o conjunto selecionado `core` (até 60 ferramentas) para que clientes de IDE permaneçam dentro dos seus limites; adicione `?toolsets=core,incidents,monitors,telemetry` ou `?toolsets=all` para escolher quais grupos são listados. Campos de data e cor aceitam strings ISO-8601 simples (`"2026-07-04T00:00:00Z"`) e cores hexadecimais (`"#ff0000"`) além de objetos tipados.

## Antes de começar

- Uma instância do OneUptime: OneUptime Cloud ou auto-hospedada.
- Um cliente MCP, como Claude Code, Claude, VS Code com GitHub Copilot ou Cursor.
- Uma conta do OneUptime para fazer login, ou uma chave de API do OneUptime para um agente que roda sem supervisão. As ferramentas de páginas de status públicas não precisam de nenhum dos dois.
- No OneUptime Cloud, o plano Growth ou superior: conectar um cliente MCP está disponível nos mesmos planos que as chaves de API.

## Conectar um cliente

Dê ao cliente o endereço do servidor e nada mais. Na primeira vez que precisar dos seus dados, ele abre o OneUptime no seu navegador para você fazer login (veja [Fazer login com o OneUptime](#fazer-login-com-o-oneuptime)). Em uma instância auto-hospedada, use `https://your-oneuptime-domain.com/mcp` no lugar de `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Depois execute `/mcp` dentro do Claude Code e escolha **oneuptime** para fazer login.
@tab Claude
No Claude, abra **Customize → Connectors**, escolha **Add custom connector** e informe `https://oneuptime.com/mcp`. O Claude pede que você faça login no OneUptime na primeira vez que precisa dos seus dados.
@tab VS Code
Adicione isto à sua configuração de MCP (veja [VS Code com GitHub Copilot](#vs-code-com-github-copilot) para saber onde ela fica). O VS Code abre o OneUptime para você fazer login quando inicia o servidor:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
No ChatGPT, abra Configurações > Aplicativos e conectores, escolha Criar e informe `https://oneuptime.com/mcp`. O ChatGPT pede que você entre no OneUptime na primeira vez que precisar dos seus dados.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Depois execute `codex mcp login oneuptime` para entrar.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Qualquer outro cliente que suporte a autorização do MCP funciona do mesmo jeito: dê a ele o endereço e ele descobre todo o resto. Veja [Fazer login (OAuth 2.1)](#fazer-login-oauth-21) para o protocolo.

O painel também tem estes passos, com o endereço da sua instância já preenchido: **Configurações do projeto → IA → Servidor MCP**. E a partir de qualquer recurso (um monitor, um incidente, uma página de status e assim por diante), expanda **Desenvolvedores** no menu lateral dele e escolha **Assistentes de IA**: essa página também sugere prompts que citam o recurso e o ID dele, para o assistente encontrá-lo na hora. Para um recurso para o qual o servidor MCP ainda não tem ferramentas, como um grupo de monitores, a página mostra como um assistente capaz de executar comandos pode trabalhar com ele pela API REST.

## Fazer login com o OneUptime

A forma mais simples de conectar é dar ao seu cliente MCP o endereço do servidor e nada mais. Na primeira vez que o cliente precisa dos seus dados, ele abre uma página do OneUptime no seu navegador:

:::steps
1. Faça login no OneUptime, se ainda não estiver conectado.
2. Escolha o projeto em que o cliente deve trabalhar.
3. Escolha **Leitura e gravação** ou **Somente leitura**.
4. Clique em **Autorizar**.
:::

O cliente então age como você nesse projeto. Não há chave de API para criar, copiar ou rotacionar, e nada secreto é guardado em um arquivo de configuração.

O que um cliente conectado pode fazer:

- **Ele tem as suas permissões, e nunca mais.** O que as suas equipes permitem que você faça no projeto é o que o cliente pode fazer. Se o seu papel muda ou você sai do projeto, isso vale a partir da próxima requisição do cliente. Sair do projeto também desconecta o cliente: a autorização dele é excluída, e você o conecta de novo se voltar ao projeto.
- **Somente leitura significa somente leitura.** Um cliente autorizado como somente leitura pode usar as ferramentas `get_`, `list_` e `count_`. Ferramentas que criam, atualizam, excluem, reconhecem ou resolvem são recusadas, pelo servidor MCP e pela API do OneUptime por trás dele. Você nunca pode dar a um cliente mais acesso do que ele pediu.
- **Ele vale para um projeto.** Para usar um segundo projeto, conecte o cliente de novo e escolha esse projeto.
- **Ele só funciona pelo servidor MCP.** O token de acesso do cliente é aceito pelo endpoint MCP e em nenhum outro lugar. Ele não pode ser usado para chamar diretamente a API REST do OneUptime.
- **Administradores da instância não recebem tratamento especial.** Um cliente conectado por um administrador master tem o que as equipes dessa pessoa concedem no projeto, não acesso à instância inteira.

### Gerenciar os clientes conectados

Todo cliente conectado por login aparece em **Configurações do projeto → IA → Servidor MCP**, em **Clientes MCP conectados**, com quem o conectou, o que ele pode fazer e quando foi usado pela última vez. Você vê os clientes que você conectou; os Proprietários do projeto e Administradores do projeto veem os de todos.

Clique em **Desconectar** para desconectar um cliente. Ele para de funcionar na hora.

Um cliente continua conectado enquanto for usado. Um que não é usado há 30 dias precisa fazer login de novo.

### Controlar quem pode conectar clientes

Por padrão, todo membro do projeto pode conectar um cliente MCP. Para impedir os membros de uma equipe, abra a página **Permissões** da equipe, abra **Mais configurações** no fim e adicione a permissão **Authorize MCP Client** em **Bloquear permissões**. Os clientes que esses membros já tinham conectado param de funcionar na hora.

Se o projeto exige login único, faça login no projeto com SSO no seu navegador antes de autorizar um cliente. A conexão do cliente dura tanto quanto esse login SSO; quando ele expira, ou o provedor de SSO com que você fez login é desativado ou excluído, conecte o cliente de novo.

No OneUptime Cloud, conectar um cliente MCP está disponível nos mesmos planos que as chaves de API (Growth e superiores).

Na Enterprise Edition, toda mudança feita por um cliente conectado fica registrada no log de auditoria em nome da pessoa que o conectou, com o nome do cliente. Mudanças feitas com uma chave de API mostram o nome da chave.

## Obter a sua chave de API

Use uma chave de API para um agente que roda sem supervisão, como um job agendado ou um pipeline de CI, em que não há ninguém para fazer login.

:::steps
### Crie a chave

Vá para **Configurações do projeto → Avançado → Chaves de API** e clique em **Criar: Chave de API**. Dê um nome a ela, como "MCP Server".

### Escolha o que ela pode fazer

Em **Acesso**, escolha **Visualizador** para um agente que só lê, ou **Administrador do projeto** para um que também cria, atualiza e exclui (veja [Permissões das chaves de API](#permissões-das-chaves-de-api)).

### Copie a chave

Clique em **Criar: Chave de API**. O OneUptime mostra a chave uma única vez, na caixa de diálogo **Copie sua chave de API**: copie-a antes de clicar em **Concluído**.
:::

As chaves de API pertencem a um projeto: o servidor MCP pega o projeto da chave, então as ferramentas de criação nunca precisam de um argumento `projectId`.

> [!WARNING]
> Nunca dê uma chave master a um agente de IA. Uma chave de API master do OneUptime também é aceita neste cabeçalho e concede acesso de administrador à instância inteira. Use sempre uma chave de API de projeto com o mínimo de que o agente precisa: uma chave somente leitura basta para todas as ferramentas `get_`, `list_` e `count_`.

## Conectar com uma chave de API

Envie a chave no cabeçalho `x-api-key`. Uma requisição que leva uma chave de API nunca é solicitada a fazer login. Em uma instância auto-hospedada, use o seu próprio domínio no lugar de `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Adicione isto a `claude_desktop_config.json`, em `~/Library/Application Support/Claude/` no macOS, `%APPDATA%\Claude\` no Windows ou `~/.config/Claude/` no Linux:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
A variável de entrada com `"password": true` pede a chave quando o servidor inicia, em vez de guardá-la em texto simples:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code com GitHub Copilot

O VS Code 1.99 e versões posteriores suportam servidores MCP nativamente no GitHub Copilot Chat.

:::steps
### Verifique o que você precisa

VS Code 1.99 ou posterior, com a extensão GitHub Copilot instalada e conectada, e o GitHub Copilot Chat ativado.

### Abra a configuração de MCP

Pressione `Ctrl+Shift+P` (`Cmd+Shift+P` no macOS), digite "MCP: Open User Configuration" e pressione Enter. Isso abre, ou cria, o arquivo `mcp.json`. Para um único workspace, crie em vez disso `.vscode/mcp.json` dentro dele.

### Adicione o OneUptime

Cole a configuração do VS Code acima: a sem chave, para fazer login, ou a com uma chave de API.

### Inicie o servidor

Pressione `Ctrl+Shift+P` (`Cmd+Shift+P` no macOS), digite "MCP: List Servers" e escolha **oneuptime** para iniciá-lo. O VS Code pede na primeira vez que você confie no servidor e depois que faça login ou informe a sua chave de API.

### Pergunte ao Copilot

Abra o GitHub Copilot Chat no modo agente e pergunte, por exemplo, "Quais monitores eu tenho no OneUptime?", "Mostre os incidentes recentes" ou "Crie um novo monitor para https://example.com".
:::

## Autenticação

O servidor MCP funciona de três formas.

### Ferramentas públicas (sem autenticação)

Sem uma chave de API nem um login, um cliente pode usar as ferramentas públicas:

- **`oneuptime_help`**: ajuda e orientação sobre as ferramentas MCP do OneUptime
- **`oneuptime_list_resources`**: os recursos e o que você pode fazer com cada um
- **`oneuptime_describe_resource`**: os campos de um recurso e como filtrar, ordenar e selecionar por eles
- **`search_docs`**: pesquisar na documentação integrada do OneUptime
- **`read_docs`**: ler uma página de documentação completa em Markdown
- **`get_public_status_page_overview`**: a visão geral de uma página de status pública
- **`get_public_status_page_incidents`**: os incidentes de uma página de status pública
- **`get_public_status_page_scheduled_maintenance`**: os eventos de manutenção dela
- **`get_public_status_page_announcements`**: os anúncios dela

As ferramentas de páginas de status públicas recebem o ID de uma página de status (um UUID) ou o nome de domínio dela. Para usar só essas, conecte com o endereço e sem credenciais:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

Os proprietários de uma página de status podem desativar o acesso MCP para essa página: na página de status, abra **Compartilhamento e relatórios** na seção **Avançado** do menu lateral dela, abra a aba **MCP** e desative **Habilitar servidor MCP**. A chave é salva assim que é acionada. O acesso MCP vem ativado por padrão. Enquanto ele estiver desativado, as quatro ferramentas `get_public_status_page_*` retornam um erro para essa página de status; o site da página de status, o feed RSS dela e a API JSON pública dela não são afetados, e as ferramentas de página de status que exigem login (`get_status_page`, `list_status_pages` e assim por diante) continuam funcionando para o próprio projeto da página.

### Fazer login (OAuth 2.1)

Todas as outras ferramentas precisam saber quem está chamando. Um cliente que não envia credenciais e chama uma delas recebe `401 Unauthorized` com um cabeçalho `WWW-Authenticate` que aponta para os metadados de recurso protegido do servidor. Esse é o sinal a que um cliente MCP reage para fazer o seu login; `initialize`, `tools/list` e as ferramentas públicas nunca pedem isso.

O servidor implementa a [especificação de autorização do MCP](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Fluxo**: authorization code do OAuth 2.1 com PKCE (somente `S256`). Os tokens de acesso são enviados como `Authorization: Bearer`.
- **Descoberta**: metadados de recurso protegido (RFC 9728) e metadados do servidor de autorização (RFC 8414). O emissor e o recurso são ambos `https://<host>/mcp`.
- **Identidade do cliente**: um Client ID Metadata Document (o ID do cliente é uma URL `https` que o servidor busca) ou o registro dinâmico de clientes (RFC 7591). Nenhum cliente precisa ser registrado por um administrador.
- **Escopos**: `mcp:read` para as ferramentas `get_`, `list_` e `count_`; `mcp:write` adiciona toda ferramenta que muda algo e inclui `mcp:read`. Um token somente leitura que chama uma ferramenta de escrita recebe `403` com `error="insufficient_scope"`.
- **Duração dos tokens**: um token de acesso dura uma hora. Um token de atualização dura 30 dias e é substituído a cada uso; usar um token de atualização que já foi substituído encerra a conexão.
- **Indicadores de recurso** (RFC 8707): um token é emitido para `https://<host>/mcp` e não é aceito em nenhum outro lugar.
- **Revogação** (RFC 7009): revogar qualquer um dos dois tokens encerra a conexão.

### Chave de API

Um agente que roda sem supervisão envia uma chave de API do OneUptime em um destes cabeçalhos:

- `x-api-key`: a sua chave de API do OneUptime
- `Authorization`: um token bearer com a sua chave de API (por ex. `Bearer your-api-key-here`)

O esquema `Bearer` não diferencia maiúsculas de minúsculas. Uma requisição que leva uma chave de API nunca é solicitada a fazer login.

No OneUptime Cloud, as chaves de API só funcionam enquanto o projeto está no **Growth** ou acima. Abaixo disso, toda ferramenta que precisa da chave responde `402` com uma mensagem que cita o plano, e o agente é orientado a não tentar de novo. Nada é excluído: a chave volta a funcionar como está assim que o projeto volta ao Growth, sem nada para reconectar. Um cliente conectado por login age como uma pessoa e continua funcionando ([Chaves de API e SCIM abaixo do plano](/docs/api-reference/api-reference#chaves-de-api-e-scim-abaixo-do-plano)).

## Endpoints disponíveis

| Endpoint | Método | Descrição |
| --- | --- | --- |
| `/mcp` | POST | Requisições JSON-RPC para chamadas de ferramentas e outras operações |
| `/mcp` | GET | Sem um cabeçalho SSE `Accept`: uma descrição JSON curta do servidor. Com um: `405`, porque o servidor sem estado não oferece um stream SSE independente (clientes que seguem a especificação continuam sem ele) |
| `/mcp` | DELETE | Não faz nada: o servidor não guarda estado, então não há sessão para encerrar |
| `/mcp/health` | GET | Verificação de saúde |
| `/mcp/tools` | GET | A lista de ferramentas, como REST simples |

Os clientes MCP que fazem login também usam os endpoints OAuth abaixo. Um cliente os encontra sozinho; eles estão listados para quem escreve um cliente ou configura um proxy.

| Endpoint | Método | Descrição |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Metadados de recurso protegido (RFC 9728). Também em `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Metadados do servidor de autorização (RFC 8414). Também em `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Endpoint de autorização: para onde o cliente envia o seu navegador para fazer login |
| `/mcp/oauth/token` | POST | Endpoint de token: troca um código de autorização ou um token de atualização |
| `/mcp/oauth/register` | POST | Registro dinâmico de clientes (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Revogação de tokens (RFC 7009) |

Para verificar se o servidor está rodando e listar as ferramentas dele:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Ferramentas para a resposta a incidentes

Além das ferramentas para cada tipo de registro, o servidor tem ferramentas feitas para responder a incidentes e alertas:

- **`acknowledge_incident`** / **`resolve_incident`**: mover um incidente para o estado Acknowledged ou Resolved do projeto, como faz o botão do painel
- **`acknowledge_alert`** / **`resolve_alert`**: o mesmo para alertas
- **`add_incident_note`**: adicionar uma nota a um incidente com `visibility: "internal"` (só quem pode ver o incidente, o padrão) ou `visibility: "public"` (publicada na página de status). Markdown é suportado
- **`add_alert_note`**: adicionar uma nota interna a um alerta

Um ciclo típico: `list_incidents` → `acknowledge_incident` → investigar com `list_logs` → `add_incident_note` (pública) → `resolve_incident`.

A ferramenta **`oneuptime_whoami`** retorna o projeto a que pertencem as suas credenciais (o ID e o nome dele). Para um cliente que fez login, ela também diz com qual usuário ele está conectado e se pode fazer alterações. É uma boa primeira chamada para um agente se situar, e como as ferramentas de criação pegam `projectId` das credenciais, o agente nunca precisa passar um ID de projeto.

A ferramenta **`get_setup_health`** verifica o que está mal configurado ou faltando no projeto (monitores sem política de plantão, métodos de notificação não verificados, sondas desconectadas, páginas de status sem monitores) e retorna a correção recomendada para cada item. Ela não altera nada. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

A ferramenta **`oneuptime_call_read_tool`** executa qualquer ferramenta de projeto somente leitura descoberta via `oneuptime_list_resources` — como `list_security_events`, `get_runbook` ou `get_data_table_lineage` — mesmo quando não está listada diretamente no conjunto padrão `core`. Passe `tool` e um objeto opcional `arguments`. Ela não altera nada e recusa ferramentas de gravação; conecte-se com `?toolsets=all` ou um conjunto de domínio para chamar ferramentas de gravação fora de `core`.

A ferramenta **`get_data_table_freshness`** diz a um agente se uma tabela que o Data Observability vigia está atualizada antes de usar os dados: atualizada ou atrasada pelo ritmo da própria tabela, quando mudou pela última vez, os alertas abertos e como foi a última execução de cada pipeline que a escreve. Passe `table` como `schema.table`, só o nome da tabela ou o ID. Ela não altera nada.

A ferramenta **`get_data_table_lineage`** diz a um agente a partir do que uma tabela observada é construída e o que é construído a partir dela, antes de alterar a tabela ou confiar nos dados: as tabelas a montante e a jusante que estão atrasadas, foram removidas, têm alertas abertos ou cujo pipeline falhou na última execução, as mais próximas primeiro, cada uma com quantos passos a separam, depois as demais, os pipelines que carregam as fontes dela de fora e os painéis de BI construídos sobre ela. Ela vai três passos em cada direção, ou até cinco com `depth`. Passe `table` como para `get_data_table_freshness`. Ela não altera nada.

A ferramenta **`oneuptime_move_in_list`** move uma linha de uma lista ordenada, como uma severidade de incidente, um estado de incidente ou um status de monitor, para o lugar de outra linha, como faz arrastá-la no painel: as linhas entre elas se deslocam um lugar, e ela responde com cada linha cujo número mudou. Passe `resource` (como `Incident Severity`), o `id` da linha e `placeOfId`, o ID da linha cujo lugar ela ocupa. Escrever o número de uma linha com a ferramenta `update_` dela posiciona só essa linha, ao lado de qualquer linha que já tenha esse número.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## Ferramentas para configurar

O servidor também tem as ações de configuração do Pergunte à IA, uma chamada cada: o que você configura, em vez de um registro por vez. Cada uma cria os registros que o Pergunte à IA e as configurações guiadas criam para as mesmas respostas, com as mesmas verificações:

- **`set_up_website_monitoring`**: um monitor de site ou de API para um endereço, que abre um incidente quando o endereço não responde ou responde com um erro. Ele é seu, e um endereço que um monitor já verifica não ganha um segundo
- **`set_up_service_monitor`**: um dos monitores que a configuração guiada de telemetria recomenda para um serviço que envia telemetria: para solicitações com falha, solicitações lentas, exceções não tratadas ou um pico de logs de erro. Ele abre um alerta para a sua equipe, e um monitor que o serviço já tem não ganha um segundo
- **`set_up_paging`**: em um projeto que ainda não aciona ninguém, sua primeira política de plantão, que aciona você e as pessoas e equipes que você nomear a cada novo incidente e a cada novo alerta
- **`add_to_on_call_policy`**: membros e equipes adicionados a uma política de plantão que o projeto já tem, em um dos seus níveis ou como um novo nível que os aciona quando ninguém confirma. Quem um nível já aciona não é adicionado duas vezes. Quem foi convidado e ainda não entrou é adicionado pelo endereço para o qual foi convidado, e acionado assim que entrar. Um endereço sem convite para o projeto não é adicionado
- **`invite_people`**: pessoas convidadas para o projeto por e-mail. Cada uma recebe um e-mail de convite em seu nome, e um endereço que já está no projeto não é convidado de novo. Só são acionadas assim que entrarem, e `add_to_on_call_policy` pode adicioná-las antes disso a uma política de plantão pelo endereço
- **`set_how_to_reach_me`**: como os acionamentos chegam até você, por exemplo um SMS na hora e uma ligação depois de cinco minutos. Ele substitui as suas configurações de Como me contatar e usa só os métodos que você verificou. Um número de SMS ou de chamada telefônica que um administrador adicionou para você conta aqui como verificado se o seu servidor envia acionamentos a ele antes de você verificá-lo
- **`publish_status_page`**: uma página de status pública que mostra os monitores que você nomear
- **`add_monitors_to_status_page`**: monitores adicionados a uma página de status que o projeto já tem
- **`who_is_told`**: quem é avisado quando um monitor cai, e o que impediria que alguém fosse alcançado. Não muda nada

Elas agem como você, conectado com OAuth: uma chave de API de projeto não pode usar as oito que criam algo. Seu cliente pergunta a você antes de cada uma, e a resposta diz o que foi criado. O que falta, como uma permissão, um endereço ou espaço no plano, é dito antes de qualquer coisa ser criada.

## Ferramentas para Segurança de dados

O servidor também tem [as ações de Segurança de dados do Pergunte à IA](/docs/data-security/integrations#pergunte-à-ia), uma chamada cada. Cada uma faz exatamente a alteração que o seu botão faz na Segurança de dados, como você e com as suas permissões, depois das mesmas verificações:

- **`query_data_security_proposals`**: o que o OneUptime AI propõe e aguarda uma pessoa, as mais arriscadas primeiro. Com `which: "data-types"`, os tipos de dados que ele encontrou e que as varreduras ainda não procuram: o nome, a categoria e a sensibilidade de cada um, como foi comprovado e os repositórios e campos em que está, nunca um valor. Não muda nada
- **`draft_data_security_rule`**: uma regra de residência, de proprietário ou de rótulos redigida a partir de uma frase, como «os dados pessoais da UE devem ficar na UE», com os repositórios que ela abrange hoje. Não muda nada
- **`scrub_data_security_finding`**: **Limpar** em uma descoberta na telemetria
- **`judge_data_security_finding`**: **Confirmar**, ou **Não sensível** com um motivo, e o mesmo para as descobertas parecidas
- **`change_data_security_issue`**: **Reabrir**, **Atribuir**, **Aceitar o risco** ou **Não é um problema**
- **`set_data_store_owners`**: os proprietários de um repositório, adicionados ou removidos
- **`save_data_security_rule`**: uma regra que `draft_data_security_rule` redigiu
- **`respond_on_data_store`**: uma ação de resposta pela conexão de nuvem do repositório, como **Bloquear acesso público**
- **`fix_data_security_issue_with_ai`**: **Corrigir com IA**, um pull request que alguém revisa e mescla
- **`decide_data_security_proposal`**: **Aprovar** ou **Dispensar** uma proposta

Pergunte à IA pergunta a uma pessoa antes de algumas delas em todos os modos, em um cartão que diz o que muda, o que para de funcionar e quanto custa: responder em um repositório, **Não sensível**, **Aceitar o risco**, **Não é um problema**, mudar os proprietários de um repositório, salvar uma regra, decidir uma proposta, uma limpeza que algo lê e **Confirmar** em um projeto que aciona alguém por um problema crítico. Este servidor não pode mostrar esse cartão a você, então as recusa, diz por quê e nomeia a página do OneUptime em que você faz a alteração. Nada é executado sem ele.

O mesmo vale para as ferramentas de criação, atualização e exclusão, tanto para um cliente conectado com OAuth quanto para uma chave de API, quaisquer que sejam as suas permissões: uma escrita que faz uma dessas alterações é recusada com as mesmas palavras, e a resposta nomeia a mesma página. `update_data_security_issue` não muda `status` para `Accepted` nem para `Not an issue`, `update_data_store_finding` não ativa `isSuppressed`, nem `isConfirmed` onde alguém é acionado por um problema crítico, e `create_residency_rule` não salva nenhuma regra. Elas também não fazem o que o OneUptime AI só faz depois de perguntar a uma pessoa, digam o que disserem as regras dele: um tipo de dados desativado em `disabledDataTypeIds`, um local deixado fora das varreduras de um repositório em `scanExclusions`, ou uma etapa de playbook de segurança que contém uma ameaça, ou responde em um repositório de dados, sem a aprovação de ninguém. E `update_label` não renomeia um rótulo que diz produção, como `Production` ou `env: prod`, para um nome que não diz, nem `delete_label` exclui um assim: um rótulo desses mantém os recursos de nuvem em que está fora dos agendamentos fora do horário e das regras de IA que agem sem perguntar, e a recusa nomeia **Configurações do projeto → Básico → Rótulos**, onde você faz a alteração.

Qualquer outra escrita é feita como antes: um problema reaberto, atribuído ou resolvido, uma descoberta marcada de novo como sensível, uma regra renomeada ou desativada, um tipo de dados reativado, qualquer outro rótulo renomeado ou excluído. `oneuptime_describe_resource` diz quais escritas de um recurso são recusadas, e o agente é orientado a não tentar nenhuma de novo, nem a fazê-la de outro jeito.

As outras agem como você, conectado com OAuth: uma chave de API do projeto não pode usá-las e só usa as duas que não mudam nada. Em um servidor auto-hospedado, `MCP_READ_ONLY=true` deixa só as ferramentas que não mudam nada, e `MCP_ALLOW_DESTRUCTIVE=false` recusa remover os proprietários de um repositório, o que os exclui.

## Consultar a telemetria

Logs, métricas, traces (spans), exceções, logs de monitores e os outros tipos de telemetria vêm como ferramentas `list_` e `count_` somente leitura (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` e as gêmeas `count_` delas). A telemetria chega pelo OpenTelemetry, então não há ferramentas de criação.

Consulte sempre a telemetria com um intervalo de tempo. Um campo de consulta recebe um valor, ou um objeto de operador:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Os operadores são `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` e `Includes`. Os valores de ordenação são `"ASC"` ou `"DESC"`.

As ferramentas `list_` e `count_` aceitam qualquer campo, o que mantém a lista de ferramentas pequena o bastante para um cliente carregá-la de uma só vez. Para ver os campos de um recurso, o que cada um significa e quais operadores aceita, um agente chama `oneuptime_describe_resource` com o recurso ou uma de suas ferramentas, como `Incident` ou `list_incidents`.

As outras ferramentas `list_`, de incidentes, monitores e todo outro tipo de registro, ordenam como a API faz: um campo recebe uma direção, ou `{ "direction": "DESC", "nulls": "LAST" }` para pôr por último os registros sem valor nele, e uma relação com um registro ordena por um campo do registro que ela cita, como em `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` marca cada uma dessas relações com `sort` e cita os campos pelos quais ela ordena em `sortBy`.

## Seleção de campos e paginação

As ferramentas `get_` e `list_` recebem um array `select` opcional de nomes de campos. Por padrão, todo campo legível volta, exceto os pesados (colunas JSON, de texto muito longo e HTML), que precisam ser pedidos em `select`. Um estado, um status ou uma severidade volta com o nome ao lado do ID: o `currentIncidentState` de um incidente como `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, o seu `incidentSeverity` com o seu `name`, o estado e a severidade de um alerta da mesma forma, e o `currentMonitorStatus` de um monitor dizendo se ele está operacional ou offline. Assim um agente consegue dizer, só com `list_incidents`, quais incidentes ainda estão abertos e qual a severidade de cada um.

As ferramentas de listagem paginam com `limit` (10 por padrão, 100 no máximo) e `skip`, e toda resposta de listagem diz exatamente o que retornou:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Exemplos de uso

### Perguntas do dia a dia

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitores e incidentes

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Páginas de status

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Consultas a páginas de status públicas (sem chave de API)

Estas funcionam sem credenciais, só com as ferramentas de páginas de status públicas:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Vários passos de uma vez

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Permissões das chaves de API

| O que o agente faz | Escolha em **Acesso** |
| --- | --- |
| Só lê | **Visualizador**, ou adicione permissões de leitura na página da chave |
| Também cria, atualiza e exclui | **Administrador do projeto**, ou adicione o papel Administrador do projeto na página da chave |

Dê a cada chave o mínimo de que ela precisa, rotacione as chaves com regularidade, mantenha uma chave separada para cada ambiente e acompanhe no OneUptime o que cada chave faz.

## Configuração auto-hospedada

O login funciona de imediato em uma instância auto-hospedada. Duas configurações o alteram:

| Variável de ambiente | Valor do Helm | O que faz |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Defina como `true` para desligar o login. Os endpoints OAuth deixam de ser servidos e o servidor MCP passa a aceitar só chaves de API. Nada é excluído; os clientes conectados voltam a funcionar quando ele é religado. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Defina como `true` em uma instância que não alcança a internet. Um cliente pode se identificar com uma URL que o OneUptime busca; com esta configuração, os clientes se registram diretamente na sua instância, o que não precisa de nenhuma requisição de saída. |

Se você usa o seu próprio proxy reverso na frente do OneUptime, encaminhe `/.well-known/oauth-protected-resource` e `/.well-known/oauth-authorization-server` (e tudo abaixo deles) para o OneUptime junto com `/mcp`. O ingress incluído já faz isso.

O servidor monta toda URL OAuth a partir das configurações `HOST` e `HTTP_PROTOCOL`, então elas precisam corresponder ao endereço que as pessoas usam para chegar à sua instância.

## Solução de problemas

### Problemas de login

- **O cliente nunca me pede para fazer login**: talvez o cliente não suporte a autorização do MCP, ou esteja configurado com um cabeçalho de chave de API, que tem prioridade. Remova o cabeçalho para fazer login em vez disso.
- **Meu projeto aparece em cinza na página de autorização**: a página diz o motivo ao lado do nome do projeto: o plano do projeto não inclui conectar clientes MCP, o projeto exige SSO e este navegador não fez login nele com SSO, ou a sua equipe está bloqueada para conectar clientes.
- **Uma ferramenta é recusada como "read-only"**: o cliente foi autorizado como somente leitura. Conecte-o de novo e escolha **Leitura e gravação**.
- **O cliente parou de funcionar**: ele foi desconectado, não foi usado por 30 dias, você foi removido do projeto, ou o login SSO do projeto expirou ou o provedor dele foi desativado. Conecte-o de novo.
- **Auto-hospedado - o cliente diz que não encontra o servidor de autorização**: verifique se `HOST` e `HTTP_PROTOCOL` correspondem ao seu endereço público e se o seu proxy encaminha os caminhos `/.well-known/oauth-*`.

### Erros de permissão

A chave de API, ou a sua própria conta no caso de um cliente que fez login, precisa das permissões certas: acesso de leitura para listar registros, acesso de escrita para criá-los e atualizá-los, e acesso de exclusão para removê-los.

### Problemas de conexão

Verifique se o endereço do OneUptime está certo e acessível, se a chave de API é válida e se o endpoint de saúde responde (veja [Endpoints disponíveis](#endpoints-disponíveis)).

### Chave de API inválida

- Verifique a chave de API nas suas configurações do OneUptime, sem espaços ou caracteres a mais
- Verifique se a chave não expirou
- No OneUptime Cloud, um `402` dizendo que as chaves de API precisam do plano Growth significa que o projeto está abaixo dele: faça upgrade do projeto em **Configurações do projeto → Cobrança e faturas → Cobrança**, e a mesma chave volta a funcionar

### Erros de sessão

O servidor MCP não guarda estado: ele nem emite nem rastreia ids de sessão, então toda requisição funciona em qualquer réplica. Um cliente que envia um cabeçalho `mcp-session-id` de uma versão anterior do servidor pode omiti-lo; ele é ignorado. Atualize uma configuração de cliente antiga que espere que o servidor retorne um id de sessão.

## Recursos disponíveis

| Área | Registros com ferramentas de criar, obter, listar, atualizar, excluir e contar |
| --- | --- |
| Monitoramento | Monitor, Monitor Status, Monitor Status Event |
| Incidentes | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Alertas | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Páginas de status | Status Page, Status Page Announcement |
| Manutenção programada | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Equipes e plantão | Team, On-Call Policy, On-Call Schedule |
| Rótulos | Label |
| Serviços, SLOs e hosts | Service, Service Level Objective, Host |
| Fluxos de trabalho e runbooks | Workflow, Runbook |
| Segurança | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Segurança de dados | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Observabilidade de dados | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Nuvem | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Área | Telemetria só com ferramentas de listar e contar |
| --- | --- |
| Observabilidade | Log, Metric, Span, Exception Instance, Monitor Log |
| Segurança | Security Event, Threat Intel Indicator |
| Mudanças e custos | Change Event, Kubernetes Cost Allocation |

As ferramentas têm nomes em snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` e `count_incidents`, ou `list_logs` e `count_spans` para a telemetria. `create_incident` e `create_alert` também recebem `ownerUsers` e `ownerTeams`: os ids dos usuários e equipes que são donos do registro desde o início, que são avisados de que ele foi criado.

## Próximos passos

:::cards
- [Pergunte à IA](/docs/ai/ask-ai): Pergunte sobre o seu projeto dentro do próprio OneUptime.
- [Referência da API do OneUptime](/docs/api-reference/api-reference): A API REST por trás de cada ferramenta.
- [Permissões](/docs/permissions/index): O que um papel, uma equipe ou uma chave de API pode fazer.
:::
