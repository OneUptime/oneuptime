# Referência da API OneUptime

Tudo o que você pode fazer no painel do OneUptime também pode fazer pela sua API REST: automatizar trabalho repetitivo, conectar o OneUptime às suas outras ferramentas ou criar as suas próprias integrações. Esta página mostra como fazer a sua primeira requisição e as regras que toda requisição segue. Cada endpoint e cada campo estão na [referência completa da API](/reference).

:::cards
- [Faça a sua primeira requisição](#faça-a-sua-primeira-requisição): Uma chave de API, um cabeçalho e um comando curl.
- [Requisições e respostas](#requisições-e-respostas): As seis requisições que todo recurso tem e o que cada código de status significa.
- [Os planos e a API](#os-planos-e-a-api): O que um plano vende e o que continua funcionando abaixo dele.
- [Nomear e gravar registros](#nomear-e-gravar-registros): IDs, referências, chaves liga/desliga e os campos que o OneUptime define.
- [Estados e episódios](#estados-e-episódios): O estado em que um registro começa e os que ele percorre.
- [O que uma requisição alcança](#o-que-uma-requisição-alcança): Leituras, alterações e exclusões, um projeto por vez.
:::

## Como uma requisição é respondida

A API é organizada segundo o REST: métodos e códigos de status HTTP padrão, JSON na entrada e na saída. Cada requisição leva uma chave de API e passa por algumas verificações. A primeira verificação em que ela falha responde com um código de status e `{ "message": "..." }`, então a mensagem diz o que a impediu.

```mermaid title="As verificações por que uma requisição passa"
flowchart TB
    R["Uma requisição com<br/>um cabeçalho ApiKey"] --> K["A chave de API é<br/>válida? Se não: 400"]
    K --> P["O projeto tem o<br/>plano? Se não: 402"]
    P --> A["A chave pode fazer isso?<br/>Se não: 404 ou 422"]
    A --> V["Cada registro citado é<br/>seu? Se não: 400"]
    V --> OK["A resposta, com 200"]
```

## Faça a sua primeira requisição

Todas as requisições à API são autenticadas com uma chave de API. Uma chave pertence a um projeto e faz o que as suas permissões permitem.

:::steps
### Criar uma chave de API

Abra **Configurações do projeto → Avançado → Chaves de API** e clique em **Criar: Chave de API**. Dê a ela um **Nome** e, em **Acesso**, escolha o que ela pode fazer: **Administrador do projeto**, **Membro do projeto**, **Visualizador**, ou **Escolher as permissões depois** para adicionar permissões avulsas na página da chave. A chave expira daqui a um ano, a menos que você escolha outra data em **Avançado**.

### Copiar a chave

O OneUptime mostra a chave uma única vez, na caixa de diálogo **Copie sua chave de API**: copie-a antes de clicar em **Concluído**, pois nenhuma página a mostra de novo. Mantenha-a fora do seu código:

```bash
export ONEUPTIME_API_KEY="your-api-key"
```

### Enviar uma requisição

Liste os dez primeiros monitores. A chave lê o próprio projeto, então a requisição não cita nenhum projeto:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list?skip=0&limit=10' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "select": { "name": true } }'
```

A resposta é `{ "data": [...], "count": ... }`: os monitores e quantos existem no total. Em uma instalação auto-hospedada, use o seu próprio endereço do OneUptime no lugar de `https://oneuptime.com`.
:::

### Exemplos para cada recurso

Cada recurso do painel do OneUptime tem uma seção **Desenvolvedores** no menu lateral, recolhida até você abri-la. A página **API** dela traz comandos `curl` prontos para usar com esse recurso, apontados para o seu OneUptime e preenchidos com dados do seu próprio projeto: ler, alterar e excluir o recurso na página dele, ou listar, contar e criar em uma página de lista (por exemplo **Monitores**). Os comandos leem a sua chave de API da variável de ambiente `ONEUPTIME_API_KEY`.

Os exemplos são escritos para o recurso. Na lista **Incidentes**, por exemplo, a requisição de lista mostra a resposta com o seu primeiro incidente, os filtros encontram incidentes não resolvidos, de uma gravidade, sobre um monitor ou dos últimos sete dias, usando os seus próprios estados, gravidades e monitores, e a requisição de criação declara um incidente com uma das suas gravidades, com uma linha sobre para que serve cada campo. A página de um incidente o lê com a resposta real, o move para outra das suas gravidades e traz as tarefas comuns: reconhecê-lo e resolvê-lo (com os estados do seu projeto) e adicionar notas internas ou públicas. Cada página de API termina com os endpoints do recurso.

## Requisições e respostas

Todo recurso tem as mesmas requisições, em `https://oneuptime.com/api` e no caminho do recurso, como `/monitor` ou `/incident`:

| Requisição | Método e caminho | O que vai no corpo |
| --- | --- | --- |
| Listar | `POST /api/<resource>/get-list` | `query`, `select` e `sort` |
| Contar | `POST /api/<resource>/count` | `query` |
| Ler um | `POST /api/<resource>/<id>/get-item` | `select` |
| Criar | `POST /api/<resource>` | `{ "data": { ... } }` |
| Alterar um | `PUT /api/<resource>/<id>` | `{ "data": { ... } }`, os campos a alterar |
| Excluir um | `DELETE /api/<resource>/<id>` | Nada |

`POST /api/<resource>/<id>/update-item` e `POST /api/<resource>/<id>/delete-item` também alteram e excluem um registro, para clientes que só enviam `POST`.

### Filtrar, ordenar e paginar

Uma lista ou uma contagem recebe uma `query`. Um campo com um valor corresponde a esse valor; um objeto com um `_type` compara:

| `_type` | Corresponde a |
| --- | --- |
| `Search` | Texto que contém `value` |
| `NotEqual` | Tudo menos `value` |
| `GreaterThan`, `LessThan` | Datas posteriores ou números maiores, ou anteriores e menores |
| `InBetween` | Datas ou números entre `startValue` e `endValue` |
| `Includes` | Qualquer um dos valores em `value` |
| `IsNull`, `NotNull` | Nenhum valor, ou qualquer valor |

Um campo de um registro que o recurso cita é filtrado sob a sua relação: `"user": { "name": { "_type": "Search", "value": "ada" } }` encontra os membros da equipe cujo usuário tem um nome que contém “ada”. Filtrar por um campo exige permissão para lê-lo, por uma relação como no próprio recurso: um filtro em um campo que você não pode ler é recusado com um `422` que cita o campo. Por uma relação, um campo que só a própria pessoa pode ler, como o fuso horário de um usuário ou os métodos de notificação e os registros de plantão dele, é recusado para todos, tanto em um filtro quanto em uma ordenação, porque a relação pode citar o registro de qualquer pessoa.

Um recurso com proprietários - um monitor, um incidente, uma política de plantão e qualquer outro com proprietários usuários e equipes - também é filtrado por quem o possui, sob `owners`: `"owners": { "_type": "OwnedBy", "userIds": ["..."], "teamIds": ["..."] }` encontra os registros dos quais uma ou mais dessas pessoas e equipes são proprietárias. `match` é `AnyOf`, a menos que você o defina: `NoneOf` encontra os registros dos quais nenhuma delas é proprietária, incluindo os registros sem proprietários, e `AnyOwner` e `NoOwner` encontram os registros com algum proprietário ou sem nenhum, sem citar ninguém. Os membros de uma equipe não são proprietários do que a equipe possui. Um filtro cita no máximo 1.000 pessoas e equipes no total, um recurso sem proprietários o recusa com um `400`, e filtrar por proprietários sem permissão para lê-los é recusado com um `422`.

Um filtro também pode citar a pessoa que o envia, e as equipes dela, em vez de IDs: `"me": true` representa você, e `"myTeams": true` as equipes das quais você é membro no projeto, então `"owners": { "_type": "OwnedBy", "me": true, "myTeams": true }` encontra os registros dos quais você ou uma das suas equipes são proprietários. Eles são lidos a cada requisição, então uma consulta guardada e enviada de novo por outra pessoa encontra os registros dela, e `myTeams` acompanha você conforme entra em equipes e sai delas. Eles são usados com `userIds`, `teamIds` e `NoneOf` como os IDs. Uma chave de API não é uma pessoa e não tem equipes: um filtro com qualquer um dos dois, enviado com uma chave de API, é recusado com um `400`.

`select` cita os campos a devolver, e `_id` sempre volta. `sort` os ordena, `ASC` ou `DESC`; sem ordenação, os mais recentes vêm primeiro. Uma lista devolve 10 registros, a menos que você defina `limit`, até 10.000, e `skip` pula essa quantidade antes: continue aumentando `skip` por `limit` até ter `count` deles. Em uma lista longa, contar cada correspondência leva tempo: adicione `countUpTo`, por exemplo `10000`, e a contagem para ali, ou no fim da página, se ele estiver mais adiante. Quando mais registros correspondem, `count` é onde ela parou e a resposta também traz `"isCountCapped": true`: com `"countUpTo": 1`, isso diz se há mais registros depois da página. Adicione `?output-type=csv` a uma requisição de lista para receber CSV em vez de JSON. Um `select` que cita um campo que suas permissões não deixam você ler é recusado com um `422` que cita o campo; adicione `"readableColumnsOnly": true` a uma requisição de lista ou `get-item`, e esses campos ficam de fora da resposta.

A ordem de um campo também pode dizer para onde vão os registros sem valor nele: `{ "declaredAt": { "direction": "DESC", "nulls": "LAST" } }` coloca os mais recentes primeiro e os que não têm nenhum por último, e `FIRST` os coloca primeiro. Uma relação com um registro ordena por um campo do registro que ela cita: `{ "incidentSeverity": { "order": "ASC" } }` lista os incidentes na ordem das suas gravidades. Uma relação que recebe só uma direção, como em `{ "incidentSeverity": "DESC" }`, é recusada com um `400` que cita um campo pelo qual ordenar em vez disso, e o mesmo acontece com uma relação com muitos registros, como as `labels` de um incidente: cada incidente tem uma lista delas, e uma lista não tem um único valor pelo qual pôr os incidentes em ordem. Ordenar por um campo também exige permissão para lê-lo, por uma relação como no próprio recurso: uma ordenação por um campo que você não pode ler é recusada com um `422`.

Por exemplo, os monitores cujo nome contém “checkout”, criados desde o início de 2026, os mais recentes primeiro:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "query": {
      "name": { "_type": "Search", "value": "checkout" },
      "createdAt": { "_type": "GreaterThan", "value": "2026-01-01T00:00:00.000Z" }
    },
    "select": { "name": true, "createdAt": true },
    "sort": { "createdAt": "DESC" },
    "limit": 100
  }'
```

Datas e IDs que não sejam `_id` voltam embrulhados, como `{ "_type": "DateTime", "value": "..." }` e `{ "_type": "ObjectID", "value": "..." }`: leia-os de `value`.

Cada ID pelo qual uma solicitação filtra ou que ela escreve - `_id`, um campo como `monitorId` e cada registro que uma relação lista, como `"labels": [{ "_id": "..." }]` - é um UUID, enviado como texto ou embrulhado do jeito que volta. Qualquer outra coisa, como um texto que não é um UUID ou um objeto no lugar de um ID, é recusada com um `400` que nomeia o campo e diz se ele estava em `query` ou em `data`, e nada é lido nem escrito:

```text
Invalid ID for "currentIncidentStateId" in the query: "resolved". An ID is a UUID, such as "550e8400-e29b-41d4-a716-446655440000".
```

### Contar por grupo

`POST /api/<resource>/count-by-group` diz, em uma só requisição, quantos dos registros que uma `query` encontra têm cada valor de um a três campos: os monitores de cada status, por exemplo, e quantos deles estão pausados. Nomeie os campos em `groupBy`, cada um uma vez:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/count-by-group' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "query": {}, "groupBy": ["currentMonitorStatusId", "disableActiveMonitoring"] }'
```

A resposta é `{ "groups": [{ "values": { ... }, "count": 12 }], "hasMore": false }`: o valor de cada grupo em cada campo, e quantos registros o têm. Um valor é JSON: um ID como texto, uma data como texto ISO, `null` para nenhum. Os maiores grupos vêm primeiro, no máximo 1.000 deles, e `hasMore` é `true` quando havia mais.

Um campo com poucos valores pode ser agrupado: o ID de outro registro, uma chave liga/desliga, um texto curto como um status ou um tipo, ou um número. O próprio `_id` do registro, um campo único de cada registro, um segredo e uma data não podem, e um `groupBy` que cite um deles é recusado com um `400`, assim como um que não cite nenhum campo, mais de três ou um campo duas vezes. Um campo que você não pode ler é recusado com um `422`, como seria uma lista que o selecionasse. Como `/count`, conta só os registros que você pode ler: um incidente privado só para quem pode vê-lo. Alguns recursos recusam uma contagem por grupo com um `400`, entre eles os alertas: as leituras deles escondem registros de alguns leitores de formas que uma contagem por grupo não consegue seguir. Conte-os com `/count`, um valor de cada vez. A [referência completa da API](/reference) lista os campos pelos quais cada recurso pode ser agrupado.

### Códigos de status

| Código | O que significa | Saiba mais |
| --- | --- | --- |
| `200` | Deu certo. Uma lista ou uma contagem responde com os registros que você pode ler, nenhum quando não há. | [Ler um registro pelo seu ID](#ler-um-registro-pelo-seu-id) |
| `400` | A requisição está errada: a chave de API é inválida, um valor não é permitido, um campo não pode ser gravado, um registro citado não é seu, ou ela altera vários projetos de uma vez. A mensagem diz o que está errado. | [Os registros que uma requisição cita](#os-registros-que-uma-requisição-cita) |
| `402` | O plano do projeto não inclui o que a requisição usa. A mensagem cita o plano. | [Recursos que o seu plano não inclui](#recursos-que-o-seu-plano-não-inclui) |
| `404` | O registro não existe, está em outro projeto ou é um que você não pode ler: a mesma resposta em cada caso. | [Alterar ou excluir um registro que você não pode ler](#alterar-ou-excluir-um-registro-que-você-não-pode-ler) |
| `413` | O corpo é maior do que o OneUptime aceita na requisição: 1 MB com no máximo 100.000 valores JSON na maioria das requisições, e 50 MB em uma que envia um arquivo, um painel ou uma página de status. A mensagem diz o limite. Em um servidor que você mesmo opera, `REQUEST_BODY_MAX_BYTES` e `REQUEST_BODY_MAX_JSON_VALUES` aumentam o limite da maioria das requisições. | [Requisições e respostas](#requisições-e-respostas) |
| `422` | Você não pode fazer isso: a chave de API não tem permissão para esse tipo de registro, você pode ler o registro mas não alterá-lo, ou os rótulos de uma permissão o deixam de fora. A mensagem diz por quê. | [Alterar ou excluir um registro que você não pode ler](#alterar-ou-excluir-um-registro-que-você-não-pode-ler) |
| `500` | Algo falhou no servidor. Quando o proprietário de um novo registro não pode ser gravado, o registro é removido de novo, então a criação pode ser tentada outra vez. | [Os registros que uma requisição cita](#os-registros-que-uma-requisição-cita) |

## Os planos e a API

### Recursos que o seu plano não inclui

No OneUptime Cloud, alguns recursos são vendidos em um plano: provedores de login único e conexões SCIM no **Scale**; chaves de API, escalas de plantão, e regras de notificação e resumos do Slack e do Microsoft Teams no **Growth**, entre outros. Criar um, alterá-lo ou ativá-lo exige esse plano. Abaixo dele, a requisição é recusada com `402 Payment Required`, e a mensagem cita o plano.

Algumas configurações de um recurso são vendidas em um plano da mesma forma. Por exemplo: uma página de status privada, que oculta uma das suas listas ou que tem HTML, CSS ou JavaScript personalizados, relatórios por e-mail, assinantes de SMS, Slack, Microsoft Teams ou webhook, ou uma lista de IPs permitidos; um painel compartilhado publicamente, ou a sua lista de IPs permitidos; a lista de IPs permitidos de um formulário; os registros de auditoria de um projeto. O guia de cada um, e o painel ao lado da configuração, citam o plano necessário. Uma configuração assim exige o seu plano sempre que é gravada - quando o recurso é criado com ela e quando ela é alterada depois -, então uma criação que ativa uma delas abaixo do plano também é recusada com `402`. Uma configuração deixada no padrão, ou devolvida a ele, funciona em todos os planos: uma criação que não mexe nessas configurações passa, e o mesmo vale para uma configuração do Terraform que não as define.

O que um projeto já tem continua gerenciável seja qual for o plano, por exemplo depois que um período de teste termina ou o plano cai:

- você pode excluir esses registros;
- você pode desativar um, em um recurso com um campo `isEnabled`, enviando `"isEnabled": false` e mais nada;
- você pode listar e ler os que um projeto precisa encontrar depois que o plano cai - para desativá-los, ou para ver o que parou: provedores de login único, conexões SCIM, chaves de API e as suas permissões, escalas de plantão, e regras de notificação e resumos do Slack e do Microsoft Teams.

As permissões de sempre continuam decidindo quem pode fazer cada coisa, exatamente como no plano. Ler os outros recursos que um plano vende, como modelos, campos personalizados, grupos de monitores, registros de plantão e envios de formulários, continua exigindo o plano: lê-los é usar o recurso. As permissões de uma chave de API não são excluídas uma a uma abaixo do **Growth**, porque excluir uma permissão de bloqueio daria mais acesso à chave; exclua a chave em vez disso.

### Chaves de API e SCIM abaixo do plano

No OneUptime Cloud, as chaves de API de um projeto só funcionam enquanto o projeto está no **Growth** ou superior, e as suas conexões SCIM - as do próprio projeto e as das suas páginas de status - só funcionam por completo enquanto ele está no **Scale** ou superior. Quando o projeto fica abaixo desse plano:

- Toda requisição feita com uma das chaves de API do projeto é recusada com `402 Payment Required`, seja qual for o pedido: a API REST e tudo o que a chama com uma chave de API - o Terraform, a CLI `oneuptime`, clientes MCP conectados com uma chave de API, workflows que enviam uma em um cabeçalho de requisição e os seus próprios scripts. A mensagem cita o plano: `API keys need the Growth plan. This project's plan does not include them, so its API keys stopped working. The keys are kept: upgrade the project to Growth in Project Settings > Billing and Invoices > Billing and they work again.`
- As suas conexões SCIM só removem pessoas. Desativar e excluir pessoas, e tirá-las de grupos, continua funcionando, então quem sai ainda perde o acesso; toda requisição SCIM que adicionaria ou alteraria pessoas ou grupos é recusada com `402`, no formato de erro do SCIM, para que o seu provedor de identidade mostre o motivo ([SCIM abaixo do plano Scale](/docs/identity/scim#abaixo-do-plano-scale)).

Nada é excluído ou desativado. As chaves e as conexões são mantidas e voltam a funcionar por completo, como estão, assim que o projeto volta ao plano: nenhuma chave nova para criar, nada para configurar de novo no seu provedor de identidade. Uma mudança de plano entra em vigor em até um minuto.

Abaixo do **Growth**, **Configurações do projeto** > **Avançado** > **Chaves de API** lista as chaves que o projeto ainda tem e diz que elas pararam, então qualquer uma delas pode ser excluída (revogada) em qualquer plano. Criar ou alterar chaves exige o **Growth**. **Configurações do projeto** > **Cobrança e faturas** > **Cobrança** informa quantas chaves de API um plano inferior para e quantas conexões SCIM ele limita, em cada plano que você pode escolher, e o que o plano do projeto parou; os Proprietários do projeto recebem um e-mail quando uma mudança de plano as para. Os proprietários de projetos que já estavam abaixo desses planos quando isso começou recebem um único e-mail dizendo o que parou e como reativar.

Só as chaves de API e as conexões SCIM de um projeto são afetadas. As pessoas não: entrar no painel, e os clientes MCP conectados por login, funcionam como antes. Chaves de ingestão de telemetria, chaves de sonda e chaves de agente não são chaves de API e continuam funcionando. As instalações auto-hospedadas não têm planos, então nada muda para elas.

## Nomear e gravar registros

### Encontrar o ID de um recurso

As requisições que leem, alteram ou excluem um recurso o citam pelo seu ID, um UUID. Na página do recurso, o cartão de detalhes termina com uma pequena linha **ID** que mostra o começo do ID: clique no ID, ou no botão de copiar ao lado, para copiar o ID inteiro. As listas que oferecem isso têm **Mostrar ID** no menu **⋯** de uma linha, e o ID também é a última parte do endereço da página. O ID do seu projeto é a primeira coisa no cartão **Detalhes do projeto** em **Configurações do projeto → Projeto**.

### Os registros que uma requisição cita

Muitos recursos citam outros registros: um monitor os seus rótulos e sondas, um assinante de uma página de status a sua página de status, um dispositivo de rede o seu site, um membro de um incidente o incidente e a função. Cada regra abaixo vale igualmente para a API, o Terraform e os workflows:

| Quando uma requisição | ela precisa | Senão |
| --- | --- | --- |
| cita um registro pelo seu ID | citar um registro do seu projeto | `400` |
| cria um registro que é lido por meio de outro, como uma nota | criá-lo sob um que você pode ler | `400`, ou `422` sem permissão para ler esse tipo de registro |
| move um registro para baixo de outro | movê-lo para baixo de um que você pode ler | `400` |
| lista registros, ou cita um em um campo próprio | citar registros que a sua permissão de leitura alcança | `400` |
| cita uma configuração que guarda credenciais | vir de alguém que pode ler esse tipo de configuração | `400` |
| cria ou rerrotula um registro com uma permissão restrita a rótulos | dar ao registro um desses rótulos | `422` |
| cita um registro de duas formas | citar o mesmo registro nas duas vezes | `400` |

#### Todo ID precisa ser do seu projeto

Todo ID que você envia para um registro que um recurso cita precisa ser um registro do seu projeto — os seletores do painel não oferecem outra coisa — e as requisições do Terraform e dos workflows seguem a mesma regra. Um ID de um registro de outro projeto e um ID que não existe são recusados da mesma forma, com um `400` que cita o campo e o ID:

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

As pessoas são verificadas pela participação: alguém que não é membro do projeto é recusado da mesma forma. Uma sonda global, que qualquer projeto pode usar, conta como do seu projeto. Alterar um recurso só verifica os IDs que a alteração acrescenta, então um recurso que cita algo que já não existe ainda pode ser salvo.

#### Registros lidos por meio de outro

Um registro lido por meio de outro - as notas e a linha do tempo de estados de um incidente ou de um alerta, os anúncios, domínios e grupos de uma página de status - também precisa citar um que você pode ler, pela regra que a leitura dele segue: um incidente fora dos rótulos ou proprietários que a sua permissão de ler incidentes alcança, com um rótulo que um bloqueio de leitura de incidentes retira, ou marcado como privado sem que você esteja entre os seus proprietários, diretamente ou por uma equipe (os Proprietários do projeto e Administradores do projeto veem todo incidente, alerta e episódio privado), é recusado com o mesmo `400`, e nada é gravado. Cada página de status que um anúncio cita precisa ser uma que você pode ler, e uma chave cuja permissão de ler páginas de status alcança só algumas precisa citar pelo menos uma. Uma permissão para criar um registro assim exige uma para ler o registro sob o qual ele é criado; sem ela, a criação é recusada com um `422` que cita as permissões que a permitiriam:

```text
You do not have permissions to create Incident Internal Note. It is read through its Incident, and you need one of these permissions to read Incidents: …
```

Uma alteração que move um registro assim segue a mesma regra: cada registro que ela acrescenta como pai - outra página de status para um anúncio, outro serviço para um registro lido por meio do seu serviço - precisa ser um que você pode ler, senão a alteração é recusada com o mesmo `400` e nada é gravado. Os pais que um registro já tem não são verificados de novo, e uma alteração que o deixa sem nenhum exige uma permissão de leitura desse tipo de registro que alcance todos eles, como uma criação que não cita nenhum.

#### Proprietários

Os proprietários de um recurso - os registros de proprietários usuários e equipes de um monitor, de uma política de plantão, de um painel e de qualquer outro recurso com proprietários - são lidos por meio do recurso que possuem da mesma forma: listá-los, lê-los, adicioná-los e removê-los exige uma permissão para ler esse recurso, sob os seus rótulos e proprietários, e um registro de proprietário de um recurso que você não pode ler é respondido como se não existisse. Adicioná-los e removê-los também segue o escopo da permissão que o permite: uma com o escopo `Owned` só alcança os proprietários dos recursos dos quais você ou uma das suas equipes são proprietários, e adicionar um proprietário a qualquer outro recurso é recusado com um `422` que diz isso.

#### Registros que uma gravação lista ou cita

Os registros que uma criação ou alteração lista - os monitores e as políticas de plantão de um incidente, os serviços de um alerta, as páginas de status de um evento de manutenção, os runbooks de uma regra - respeitam a sua permissão de ler esse tipo de registro quando você tem uma, e em todo caso um bloqueio com rótulos sobre a leitura dele: um que fique de fora é recusado com o mesmo `400`. Uma alteração só verifica os registros que acrescenta a uma lista, então os que a lista já contém permanecem.

O único registro que uma criação ou alteração cita em um campo próprio - o monitor de um alerta, o monitor que um recurso de página de status mostra, o serviço de um orçamento de custos, o incidente a que uma execução de runbook está ligada - segue a mesma regra, com qualquer um dos seus dois nomes: um fora da sua permissão de ler esse tipo de registro, ou com um rótulo que um bloqueio de leitura retira, é recusado com o mesmo `400`. Uma alteração só o verifica quando cita um registro diferente do que o campo já contém. As sondas globais e os agentes de IA do OneUptime, que qualquer projeto pode usar, continuam abertos a todos os projetos. Os registros que um modelo preenche para você são verificados da mesma forma depois de preenchidos, antes de qualquer coisa ser salva: os monitores, as páginas de status e as políticas de plantão que um modelo de incidente acrescenta a um incidente declarado a partir dele precisam ser registros que você pode ler, como se você os tivesse escolhido.

#### Configurações que guardam credenciais

Uma configuração que guarda credenciais - um servidor SMTP, um provedor de chamadas e SMS, credenciais SNMP, uma conexão de videochamada, uma chave de API, um servidor MCP externo - só é citada por quem pode ler esse tipo de configuração: `smtpConfig` e `callSmsConfig` de uma página de status, `projectCallSMSConfig` de uma política de chamadas recebidas, `snmpCredentialProfile` de um dispositivo de rede ou de um site, a conexão de videochamada `videoCallConnection` de um incidente ou alerta, `apiKey` de uma permissão de chave de API e `externalMcpServers` de uma regra de IA. Citar uma sem permissão para ler esse tipo de configuração - ou com uma que um bloqueio sem rótulos retira - é recusado com o mesmo `400`, com qualquer um dos seus dois nomes; uma alteração que mantém a configuração que um registro já cita não é questionada. A busca de números e a lista de números próprios de uma política de chamadas recebidas exigem a mesma leitura da configuração de chamadas e SMS que citam.

#### Rótulos e proprietários na criação

Uma permissão de criação restrita a rótulos só cria registros que tenham um dos seus rótulos - para um registro sem rótulos próprios, registros sob um que tenha um -, a menos que outra permissão para criar esse tipo de registro alcance o projeto inteiro, e um bloqueio com rótulos sobre uma permissão de criação recusa um registro que tenha um dos seus rótulos. Uma criação fora deles é recusada com um `422` que cita os rótulos:

```text
Your access lets you create Status Pages only with one of these labels: Production. Add one of them and try again.
```

Uma permissão de criação com escopo **Owned** cria um monitor, uma página de status ou outro registro com proprietários próprios só para uma pessoa, que se torna um dos seus proprietários, e uma nota ou outro registro que herda os proprietários do registro a que pertence só sob um que você ou uma das suas equipes possuem.

O criador passa a ser proprietário logo depois que o registro é salvo, antes que qualquer outra coisa aconteça com ele. Se a linha do proprietário não puder ser gravada, o registro é removido de novo e a criação é recusada com um `500`, para que não sobre nenhum registro que o seu criador não consiga alcançar.

#### Uma mudança de rótulos

Uma mudança dos rótulos que um registro tem - os seus próprios rótulos ou, para um registro sem rótulos próprios, os registros que ele cita - respeita da mesma forma a sua permissão de alterar esse tipo de registro: com uma restrita a rótulos, o registro mantém pelo menos um deles, a menos que outra permissão para alterá-lo alcance o projeto inteiro, e um bloqueio com rótulos sobre uma permissão de alteração recusa dar a ele um dos seus rótulos. Uma mudança assim é recusada com um `422` que cita os rótulos:

```text
Your access lets you change Monitors only with one of these labels: Production. Keep one of them and try again.
```

#### Citar um registro de duas formas

Um registro pode ser citado de duas formas: pelo seu campo de ID (`monitorId`), ou pela relação (`"monitor": { "_id": "…" }`), que é o que os formulários do painel enviam. Envie uma delas. Se uma requisição enviar as duas, elas precisam citar o mesmo registro: uma requisição em que as duas não coincidem — dois IDs diferentes, ou um ID e um valor vazio — é recusada com um `400` que cita os dois campos:

```text
Conflicting Monitor references were provided. monitorId and monitor are names for the same field and must hold the same value: send only one of them, or the same id in each.
```

Os dois nomes são verificados da mesma forma. As regras sobre o registro que você cita valem com qualquer nome que você usar: o grupo pai de um grupo de página de status precisa estar na mesma página de status, uma página de status aceita no máximo três links de cabeçalho, e o nome de um grupo precisa ser único na sua página de status.

#### Nomes que outro registro já tem

Cada equipe, rótulo, política de plantão e escala de plantão tem um nome só seu em um projeto, sem diferenciar maiúsculas de minúsculas nem espaços: `Primary`, ` primary` e `PRIMARY` são um só nome. Uma criação, ou uma atualização que renomeia um deles, para um nome que outro do mesmo tipo já tem é recusada com um `400` que diz isso:

```text
There is already an on-call policy called Primary in this project. Pick another name.
```

Muitos outros tipos também têm um nome só seu, como severidades de incidentes, status de monitor, páginas de status e workflows, e recusam um nome já usado da mesma forma, tanto ao criar quanto ao renomear:

```text
Incident Severity with the same name already exists.
```

Ao lado da mensagem, cada recusa desse tipo traz um `refusalCode` que diz o que tem o nome. Reconheça a recusa por esse código, não pela frase, que pode ser reescrita:

- `"refusalCode": "name_taken"`: um registro em serviço tem o nome. Nada foi gravado, então a mesma requisição pode ser enviada de novo assim que esse registro liberar o nome: o provider do Terraform tenta de novo por até 30 segundos.
- `"refusalCode": "name_taken_by_archived"`: só um registro arquivado tem o nome. Desarquive esse registro ou escolha outro nome: enviar a requisição de novo não adianta, e o provider do Terraform não faz isso.

Cada recusa desse tipo também traz `takenById`, o ID do registro que tem o nome, quando sua chave pode lê-lo, para que um programa possa abrir esse registro, ou importá-lo para o Terraform, em vez de procurá-lo. Se sua chave não puder ler o registro, a recusa diz apenas que o nome já está em uso.

Uma atualização que envia de novo o próprio nome de um registro, em maiúsculas ou minúsculas, não é uma renomeação, então registros que compartilhavam um nome antes ainda podem ser alterados, e renomeados para se diferenciarem, mas nunca para o nome de outro registro. Para equipes, rótulos, políticas de plantão e escalas de plantão, `GET /api/shared-names/team` (ou `label`, `on-call-policy`, `on-call-schedule`) responde quais compartilham um nome: `{"groups": [["<id>", "<id>"]]}`, cada grupo com os IDs, que a sua chave pode ler, dos registros cujos nomes se leem igual. Rótulos e políticas de plantão arquivados ficam de fora.

Um projeto que exige nomes únicos, como faz um projeto novo, aplica a mesma regra à maioria dos outros tipos que você nomeia, entre eles monitores, grupos de monitores, sondas, modelos, chaves de API e pipelines, com os mesmos códigos. O `requireUniqueNames` do projeto diz se ele faz isso, e um Proprietário do projeto ou um Administrador do projeto o muda nas configurações do projeto, no painel:

```text
Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.
```

Registros que compartilhavam um nome antes de o projeto exigir nomes únicos o mantêm até serem renomeados, e uma só atualização não pode dar o mesmo nome a vários registros do mesmo tipo. `GET /api/unique-names/check?tableName=Monitor&name=API%20Health%20Check` responde se um nome está em uso antes de você enviá-lo, e `GET /api/unique-names/duplicates` lista os nomes que o projeto tem mais de uma vez, tipo por tipo. `GET /api/shared-names/Monitor`, ou o nome da tabela de qualquer outro tipo que a configuração abrange, responde quais dos seus registros compartilham um nome, como as listas do painel os marcam: `{"groups": [["<id>", "<id>"]], "createdAt": {"<id>": "<date>"}}`, cada grupo com dois ou mais registros que sua chave pode ler, com o momento em que cada um foi criado. Registros arquivados são agrupados à parte dos registros em serviço.

#### Valores que outro registro já tem

Alguns valores que não são um nome também pertencem a um só registro cada: o domínio de uma página de status, de um painel ou de um formulário, um domínio do projeto, o identificador de um host ou de um cluster Kubernetes e a permissão de uma chave de API, entre outros. Uma criação, ou uma atualização que muda um deles, para um valor que outro registro já tem é recusada com um `400` que diz isso:

```text
Status Page Domain with the same fullDomain already exists.
```

Ao lado da mensagem, a recusa traz um `refusalCode` que diz o que tem o valor, e um `field` que nomeia o campo cujo valor já é usado, como `"field": "fullDomain"`. Um valor de vários campos juntos vem sem `field`. Reconheça a recusa pelo código, não pela frase, que pode ser reescrita:

- `"refusalCode": "value_taken"`: um registro em serviço tem o valor. Nada foi gravado, então a mesma requisição pode ser enviada de novo assim que esse registro liberar o valor: o provider do Terraform tenta de novo por até 30 segundos. O código também vale para uma chave que outro projeto já teve, como a chave secreta de um monitor: nesse caso, escolha outra.
- `"refusalCode": "value_taken_by_archived"`: só um registro arquivado tem o valor. Desarquive esse registro ou escolha outro valor: enviar a requisição de novo não adianta, e o provider do Terraform não faz isso.

Uma atualização que envia de novo o próprio valor de um registro, em maiúsculas ou minúsculas, não é uma alteração, então registros que compartilhavam um valor antes ainda podem ser alterados, e receber valores diferentes.

### Chaves liga/desliga

Um campo que está ligado ou desligado - `isEnabled`, `isVisibleOnStatusPage`, `isArchived` e qualquer outro campo `true` ou `false` - recebe `true` ou `false`. Texto e números que o banco de dados lê como um deles são tomados como esse valor, da mesma forma para a API, o Terraform e os workflows: `"true"`, `"yes"`, `"on"`, `"1"` e `1` são `true`, e `"false"`, `"no"`, `"off"`, `"0"` e `0` são `false`, em maiúsculas ou minúsculas. Tudo o que o OneUptime faz com o registro também o trata como esse valor: um evento de manutenção enviado com `"isVisibleOnStatusPage": "true"` mostra as suas imagens na página de status, e `"isEnabled": "false"` desativa um recurso abaixo do seu plano como `false` faz. Qualquer outro valor, como `"maybe"`, `""` ou `2`, é recusado com um `400` que cita o campo:

```text
isVisibleOnStatusPage must be true or false.
```

Uma atualização que grava os valores de um registro como eles já estão não muda nada: não inicia os workflows **On Update** do registro, não envia atualizações ao vivo nem adiciona uma entrada ao registro de auditoria. `false` gravado sobre `false` conta como o mesmo valor, assim como `"false"` gravado sobre `false`, um número escrito como texto, um horário escrito como o mesmo instante em outro formato e rótulos escritos como os mesmos rótulos em qualquer ordem. Quando uma atualização altera alguns valores e grava outros de volta como estão, a sua entrada no registro de auditoria lista só os valores que mudaram, e o **Campos a observar** de um workflow só ouve esses.

### Valores escritos como JSON

Alguns campos guardam um valor JSON com uma forma própria, como `rotation` e `restrictionTimes` de uma camada de uma escala de plantão; a referência da API mostra cada forma entre os seus tipos de dados. O OneUptime lê apenas as chaves dessa forma, então um valor que omite a chave que diz o que ele significa, escreve essa chave de outra maneira ou dá a ela um valor que o OneUptime não conhece é recusado com um `400` que nomeia a chave, em vez de ser salvo como um valor que não faz nada:

```text
restrictionTimes.value.restrictionType is missing. Set it to None (on call around the clock), Daily or Weekly.
```

Uma chave que é renomeada continua sendo lida pelo nome antigo: o tipo de restrição de uma camada é escrito em `restrictionType`, ou na grafia antiga `restictionType`, e uma resposta traz as duas. A grafia antiga está obsoleta nas respostas: elas a trazem até a primeira versão principal lançada em 1º de junho de 2027 ou depois. As escritas sempre a leem.

Um valor também tem de corresponder ao que diz. A janela semanal de uma camada fica de plantão nos dias que nomeia, então seus `startTime` e `endTime` devem cair em seus `startDay` e `endDay` no fuso horário da escala. Uma janela datada em outros dias é recusada com um `400` que nomeia a janela e dá um horário no dia nomeado para enviar no lugar:

```text
restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the schedule's time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

O `workingHours` de uma regra de plantão e o `activeHours` de um critério de monitor guardam janelas semanais com o mesmo formato, e têm de corresponder aos seus dias da mesma maneira: no `workingHoursTimezone` da regra, ou no `activeHoursTimezone` do critério. A recusa de um critério nomeia primeiro o critério. A de uma regra diz:

```text
workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the rule's time zone, but its startDay is Monday. A window of working hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

O `serviceHours` de um SLO e o de uma página de status guardam as mesmas janelas, e têm de corresponder aos seus dias no `serviceHoursTimezone`. `null` mede 24 horas por dia, e um horário que nunca abre é recusado.

### Onde um projeto foi comprado

O revendedor, o plano do revendedor e a licença do revendedor de um projeto (`resellerId`, `resellerPlanId`, `resellerLicenseId`, e as relações `reseller` e `resellerPlan`) são definidos só pelo OneUptime: quando um projeto é criado com o código promocional de um revendedor, e quando o revendedor muda o plano. Uma criação ou alteração de um projeto que envie um deles é recusada com um `400` que cita o campo, seja quem for que a envie:

```text
User is not allowed to create on resellerId column of Project. No permission allows it: the column is set by the server, not by a request.
```

### Quem criou um registro

O OneUptime registra quem criou um registro — e quem o arquivou, resolveu, reconheceu ou disparou — a partir da própria requisição: a pessoa que entrou, ou ninguém quando a requisição vem com uma chave de API ou de um workflow. Esses campos (`createdByUserId` e os outros campos que terminam em `ByUserId`, com as suas relações como `createdByUser`) são somente leitura, assim como o momento em que um registro foi arquivado ou resolvido (`archivedAt`, `markedAsResolvedAt`, `markedAsArchivedAt`): ligar `isArchived` ou `isResolved` registra quem fez isso e quando, e desligar apaga os dois. Enviar uma chave liga/desliga como ela já está mantém quem a mudou, e quando.

A referência da API marca esses campos como somente leitura. Um valor que uma requisição envia para um deles junto com outras alterações é ignorado, então o resto da alteração passa; uma atualização que não envia mais nada é recusada com uma mensagem que cita os campos. Os registros que o próprio OneUptime cria em nome de alguém — uma nota publicada pelo Slack ou pelo Microsoft Teams, uma conta criada por um convite — citam essa pessoa.

### Campos que só o OneUptime escreve

Alguns campos só o OneUptime escreve: quando um monitor de telemetria foi executado pela última vez e quando será executado da próxima vez, o que um agente informou por último, os prazos de um SLA, quando um segredo do cliente SCIM deixa de funcionar. A referência da API os marca como somente leitura e os deixa fora dos corpos de criação e de atualização. Uma criação que envie um deles, como faz a cópia de um registro que você leu, passa sem ele, e o novo registro recebe o valor do OneUptime. Uma atualização que envie um deles é recusada, e a resposta cita cada um desses campos que ela enviou:

```text
User is not allowed to update on telemetryMonitorLastMonitorAt column of Monitor. No permission allows it: the column is changed by the server, not by a request.
```

Deixe esses campos fora de uma atualização. Os poucos que uma pessoa altera têm uma requisição própria: trocar um segredo do cliente SCIM define quando ele deixa de funcionar, e `POST /api/host/:id/try-collector-config-again` envia de novo a um host a configuração do coletor que falhou nele. Um campo que você e o OneUptime alteram, como as `labels` de um registro, às quais as regras de rótulos acrescentam outros rótulos, você continua definindo como antes.

Uma criação que deixou um campo de fora o nomeia no cabeçalho `X-OneUptime-Fields-Left-Out` da resposta, com os campos separados por vírgulas; uma resposta sem nada deixado de fora não tem esse cabeçalho. A CLI mostra os campos em uma nota, a resposta do servidor MCP os lista em `fieldsLeftOut`, e o provider do Terraform os mostra em um aviso.

### Adicionar entradas a uma lista e retirá-las

Uma alteração pode adicionar registros a uma lista, ou retirar alguns, sem enviar a lista inteira: `addToList` e `removeFromList` citam os IDs a adicionar e a retirar, lista por lista. Toda entrada que a alteração não cita permanece, inclusive uma que outra pessoa ou uma regra de rótulos adicione no mesmo momento:

```json
{
  "data": { "name": "Checkout API" },
  "addToList": { "labels": ["<label-id>"] },
  "removeFromList": { "labels": ["<other-label-id>"] }
}
```

Enviado para `PUT /api/monitor/<id>`, isto renomeia o monitor, adiciona um rótulo a ele e retira outro. Deixe `data` de fora quando a alteração só adiciona e retira entradas. Uma entrada é o ID do registro, ou um objeto com o seu `_id`, como em `data`, e adicionar uma entrada que a lista já tem, ou retirar uma que ela não tem, não altera nada.

As listas que uma alteração pode citar são as que a referência completa da API lista em `addToList` para a requisição `PUT` do recurso. Uma alteração feita assim é verificada como seria a lista inteira que ela deixa, pelas regras acima: a sua permissão de alterar a lista, cada registro que ela adiciona ser um do seu projeto que você pode ler, e os rótulos que uma permissão restrita a rótulos mantém. Uma lista enviada inteira, em `data`, e também em `addToList` ou `removeFromList` é recusada com um `400`:

```text
labels is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList.
```

Os providers do Terraform e do Crossplane alteram assim os rótulos de um registro, de modo que um rótulo que uma regra adiciona enquanto eles rodam permanece: veja [Rótulos e outras listas às quais o OneUptime também adiciona](/docs/terraform/complete-guide#rótulos-e-outras-listas-às-quais-o-oneuptime-também-adiciona).

## Estados e episódios

### O estado em que um novo registro começa

Um incidente, um alerta, um episódio de incidente e um episódio de alerta podem ser criados em qualquer estado do seu projeto, como faz o campo **Estado Inicial** dos seus formulários de criação: envie `currentIncidentStateId` (incidentes e episódios de incidente) ou `currentAlertStateId` (alertas e episódios de alerta), ou a relação. O registro começa nesse estado e a sua linha do tempo de estados começa com ele. Se você o omitir, ele começa no estado de criação do seu projeto, o marcado com `isCreatedState` — ou, para um incidente declarado a partir de um modelo que tem um estado inicial, no do modelo. Um estado de outro projeto é recusado como qualquer outro registro. `current_incident_state_id` e `current_alert_state_id` do Terraform funcionam da mesma forma. Um registro criado no seu estado de reconhecido ou depois dele não aciona ninguém, e um criado já resolvido também não é agrupado, corrigido automaticamente nem investigado pela IA e não ganha canal no Slack ou no Microsoft Teams — veja [Declarado já reconhecido ou resolvido](/docs/incidents/declaring-incidents#declarado-já-confirmado-ou-resolvido).

### Mudar o estado de um registro

O estado de um registro muda por uma linha da sua linha do tempo de estados - `POST /api/incident-state-timeline`, `/api/alert-state-timeline`, `/api/incident-episode-state-timeline`, `/api/alert-episode-state-timeline` ou `/api/scheduled-maintenance-state-timeline` - ou por uma atualização que grava o seu estado atual (`currentIncidentStateId`, `currentAlertStateId`, `currentScheduledMaintenanceStateId`, ou a relação), que registra a mesma linha. De qualquer jeito, uma regra rege a mudança, para um episódio como para um incidente, um alerta ou um evento de manutenção: um estado anterior, na ordem do seu projeto, ao estado atual do registro é recusado antes que qualquer coisa seja salva, assim como o estado em que ele já está:

```text
Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.
```

Um estado definido por engano é corrigido excluindo a linha dele da linha do tempo de estados do registro. Veja [A ordem é uma restrição real](/docs/incidents/states-and-severities#a-ordem-é-uma-restrição-real-não-uma-preferência-de-exibição).

### O episódio em que um incidente ou alerta está

`incidentEpisodeId` de um incidente e `alertEpisodeId` de um alerta — e as suas relações `incidentEpisode` e `alertEpisode` — citam o episódio mais recente a que ele foi adicionado e do qual ainda é membro, ou nada. São somente leitura: o OneUptime os define a partir dos membros do episódio. Para colocar um incidente em um episódio, crie um Incident Episode Member (`POST /api/incident-episode-member` com `incidentEpisodeId` e `incidentId`); para tirá-lo, exclua esse membro, e o incidente passa a citar o episódio mais recente em que ainda está, ou nenhum. Os alertas funcionam da mesma forma por meio de Alert Episode Members (`/api/alert-episode-member`, com `alertEpisodeId` e `alertId`). As regras de agrupamento adicionam incidentes e alertas aos episódios da mesma forma. Uma criação ou atualização de um incidente ou alerta que envie o seu episódio é recusada, seja quem for que a envie — a API, o Terraform, as ferramentas MCP ou um workflow. No Terraform, `incident_episode_id` e `alert_episode_id` podem ser lidos, mas não definidos; os recursos `oneuptime_incident_episode_member` e `oneuptime_alert_episode_member` gerenciam a participação.

## O que uma requisição alcança

### Alterar ou excluir um registro que você não pode ler

Uma alteração ou exclusão só alcança os registros que a chave de API - ou a pessoa que entrou - pode ler. Um registro fora dos seus rótulos ou proprietários, atrás de um bloqueio de leitura, ou lido por meio de outro registro que ela não pode ler (a nota de um incidente, o anúncio de uma página de status) também não pode ser alterado nem excluído. Uma permissão para alterar ou excluir um tipo de registro funciona junto com a permissão para lê-lo, e uma para alterar as notas de um incidente junto com uma para ler incidentes.

Uma requisição que altera ou exclui um registro pelo seu ID - `PUT /api/<resource>/<id>` ou `POST /api/<resource>/<id>/update-item`, `DELETE /api/<resource>/<id>` ou `POST /api/<resource>/<id>/delete-item` - e não alcança nada responde:

- `404` quando o registro não existe, está em outro projeto ou é um que você não pode ler - a mesma resposta em cada caso:

```text
Incident not found.
```

- `422` quando você pode ler o registro mas não alterá-lo ou excluí-lo, com o motivo:

```text
You do not have permission to update this incident.
```

Uma exclusão que não alcançava nada respondia antes `200`. Atualizações e exclusões por consulta, como as etapas de atualizar e excluir de um workflow, respondem com quantos registros alteraram, `0` quando não alcançaram nenhum. O Terraform interpreta um `404` em `terraform destroy` como um recurso que já não existe.

A telemetria segue a mesma regra. Uma exclusão de logs, traces, métricas, exceções, perfis ou gravações de sessão alcança as linhas dos recursos - serviços, hosts, clusters e afins - cuja telemetria você pode tanto ler quanto excluir, e é feita em um projeto por vez: uma requisição em todos os seus projetos é recusada. Uma exclusão de uma linha pelo seu ID que não alcança nada responde `404` ou `422` como acima.

### As alterações são feitas em um projeto por vez

Uma atualização ou exclusão dos registros de um projeto é feita no projeto que a requisição cita: o cabeçalho `tenantid` ou, para uma chave de API, o próprio projeto da chave. Uma atualização ou exclusão de um usuário que entrou que não cita nenhum projeto, ou que pergunta em todos os seus projetos com o cabeçalho `is-multi-tenant-query`, é recusada com `400`:

```text
Changes to incidents are made in one project at a time. Please pass the project ID in the 'tenantid' header.
```

Uma requisição assim falhava antes com `500`. As leituras ainda podem perguntar em todos os seus projetos.

### Ler um registro pelo seu ID

Uma leitura de um registro pelo seu ID - `POST /api/<resource>/<id>/get-item` - responde `404` quando o registro não existe, está em outro projeto ou é um que você não pode ler, a mesma resposta em cada caso:

```text
Incident not found.
```

Antes respondia `200` com um corpo vazio. Uma lista (`get-list`) e uma contagem continuam respondendo `200` com os registros que você pode ler, nenhum quando não há. O provedor do Terraform interpreta um `404` na atualização do estado como um recurso que já não existe e o remove do state, então o próximo plan o cria de novo: dê à chave de API que ele usa as permissões, e os rótulos, para ler cada recurso que ele gerencia. As ferramentas MCP respondem a um `404` com um erro que aponta para a ferramenta de lista correspondente, e a CLI sai com o código `3`.

### Imagens no Markdown de um registro

Uma imagem colada no Markdown, como uma captura de tela na descrição de um incidente, num campo personalizado de Markdown ou numa nota, é um arquivo privado. O endereço dela (`/file/image/access-token/...`) só a abre para uma pessoa conectada ao projeto que pode ler um registro que a mostra, ou que a adicionou, por isso uma chave de API a lê pelo registro que a mostra:

```bash
curl 'https://oneuptime.com/api/incident/<incident ID>/markdown-files' \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

O registro é lido como a chave, como `get-item` o lê: a chave precisa da permissão para lê-lo, e dos seus rótulos. A resposta contém cada imagem que o Markdown do registro mostra, na ordem em que as mostra: o seu `name`, `mimeType`, `sizeInBytes`, os dados em `base64`, um `contentId` para um anexo incorporado num e-mail, as `urls` pelas quais o Markdown a mostra e os `fields` em que está. Em `leftOut` ficam os arquivos que o Markdown mostra e que não são entregues, cada um com um `reason`:

```json
{
  "files": [
    {
      "name": "screenshot.png",
      "mimeType": "image/png",
      "sizeInBytes": 48213,
      "base64": "iVBORw0KGgoAAAANSUhEUgAA...",
      "contentId": "image-3f9a1c0d5e7b2a4c6d8e0f12",
      "urls": ["https://oneuptime.com/file/image/access-token/9e1c..."],
      "fields": ["description"]
    }
  ],
  "leftOut": [
    {
      "name": "diagram.svg",
      "urls": ["https://oneuptime.com/file/image/access-token/4b7d..."],
      "fields": ["description"],
      "reason": "NotAPicture",
      "message": "Only pictures such as PNG, JPEG, GIF and WebP are handed out. An SVG can carry script, so it is left out."
    }
  ]
}
```

Só são entregues imagens enviadas para o projeto do próprio registro, até 20 e 10 MB no total, e nunca um SVG. Todo tipo de registro com Markdown tem a mesma requisição, como `/api/incident-public-note/<id>/markdown-files` ou `/api/alert/<id>/markdown-files`. Um registro que não existe, ou que a chave não pode ler, responde `404`, como `get-item` faz, e `422` quando a chave não pode ler aquele tipo de registro de forma alguma. Um fluxo de trabalho lê as mesmas imagens com [Obter arquivos do Markdown](/docs/workflows/components#get-files-from-markdown), e os arquivos que um registro contém, como os anexos de uma nota e os seus campos personalizados de arquivo, com [Obter anexos do registro](/docs/workflows/components#get-attachments-from-record).

## A referência completa de endpoints

Cada recurso, endpoint e campo está na [referência da API OneUptime](/reference). Ela está disponível em vários idiomas: o seu idioma vem do seu navegador, e você pode trocá-lo a qualquer momento com o seletor no topo da página.

## Solução de problemas

:::details Toda requisição responde 400 Invalid API Key
O cabeçalho `ApiKey` está vazio, não é uma chave ou cita uma chave que expirou ou foi redefinida. Encontre a chave em **Configurações do projeto → Avançado → Chaves de API** pelo jeito como ela termina, e confira a data dela em **Expira**. Uma chave que você não tem mais não pode ser mostrada de novo: redefina-a na página dela para obter uma nova.
:::

:::details Toda requisição responde 402 Payment Required
No OneUptime Cloud, as chaves de API só funcionam enquanto o projeto está no plano **Growth** ou superior. As chaves são mantidas e voltam a funcionar como estão assim que o projeto volta ao plano: veja [Chaves de API e SCIM abaixo do plano](#chaves-de-api-e-scim-abaixo-do-plano).
:::

:::details Toda requisição responde 422 You do not have permission
A chave de API não tem permissão para esse tipo de registro. Uma chave criada com **Escolher as permissões depois** não pode fazer nada até receber uma: abra-a em **Configurações do projeto → Avançado → Chaves de API** e clique em **Adicionar função** ou **Adicionar permissão**. A mensagem cita as permissões que deixariam a requisição passar e quem pode conceder uma.
:::

:::details Um registro que vejo no painel responde 404
A chave de API só lê o que as suas permissões, e os rótulos delas, alcançam, e uma chave pode alcançar menos que a sua própria conta. Dê à chave uma permissão que alcance o registro: veja [Ler um registro pelo seu ID](#ler-um-registro-pelo-seu-id).
:::

:::details Uma atualização responde 400 Invalid request body
Uma atualização envia os campos a alterar dentro de `data`, como `{ "data": { "name": "New name" } }`. Um corpo sem isso é recusado, em vez de responder `200` sem alterar nada:

```text
Invalid request body. The update payload should be an object of the form { "data": { ...fields to update... } }.
```
:::

:::details Uma gravação responde 400 e cita um campo e um ID
O ID cita um registro de outro projeto, um que não existe ou um que as suas permissões não alcançam. Veja [Os registros que uma requisição cita](#os-registros-que-uma-requisição-cita).
:::

## Próximos passos

:::cards
- [Usuários, equipes e permissões](/docs/permissions/index): O que as permissões e os rótulos de uma chave de API alcançam.
- [Provedor do Terraform](/docs/terraform/index): Gerenciar os recursos do OneUptime como código, pela mesma API.
- [CLI do OneUptime](/docs/cli/index): Chamar a API do seu terminal e dos seus scripts.
- [Servidor MCP](/docs/ai/mcp-server): Deixar assistentes de IA trabalharem com o seu projeto.
:::
