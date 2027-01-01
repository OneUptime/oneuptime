# Expressões JavaScript

Um filtro de critério **Expressão JavaScript** decide se o critério de um monitor é atendido com uma linha de JavaScript em vez de uma comparação fixa. Use-o quando os filtros prontos não conseguem expressar a condição — um campo dentro de uma resposta JSON, dois valores comparados entre si, ou várias verificações combinadas com `&&` e `||`.

:::cards
- [Como funciona](#como-funciona): Os marcadores são preenchidos e depois a expressão é executada.
- [Variáveis](#variáveis-por-tipo-de-monitor): O que cada tipo de monitor oferece.
- [Exemplos](#exemplos): Expressões para APIs, requisições recebidas e bancos de dados.
- [Regras de aspas](#regras-de-aspas): O erro que quase todo mundo comete.
:::

## Como funciona

Antes de a expressão ser executada, cada marcador `{{variable}}` dentro dela é substituído pelo valor da última verificação do monitor — como texto puro. O resultado é então executado como JavaScript. Se resultar num valor verdadeiro (truthy), o filtro corresponde; qualquer outra coisa, incluindo um erro, significa que ele não corresponde.

```mermaid title="De uma verificação a um filtro que corresponde"
flowchart TB
    check["Resultado da verificação"] --> fill["Preencher os marcadores como texto"]
    fill --> run["Executar a expressão"]
    run --> result{"Truthy?"}
    result -->|Sim| match["O filtro corresponde"]
    result -->|"Não, ou um erro"| nomatch["O filtro não corresponde"]
```

Um marcador representa o seu valor. Entre aspas, ele vira parte da string; sem aspas, ele é o próprio valor, como um número ou um booleano — veja [Regras de aspas](#regras-de-aspas). As expressões são executadas no servidor do OneUptime, num sandbox isolado.

## Adicionar um filtro Expressão JavaScript

:::steps
### Abrir os critérios

No monitor, abra **Configuração → Critérios** e clique em **Editar critérios**, ou use o passo **Critérios** de **Criar monitor**. Trabalhe no critério que você quer mudar, ou clique em **Adicionar critérios** para um novo.

### Adicionar um filtro

Em **Filtros**, clique em **Adicionar filtro** e defina o **Tipo de filtro** dele como **Expressão JavaScript**. A **Condição do filtro** é **Resulta em verdadeiro**.

### Escrever a expressão

Digite a expressão em **Valor**, usando as [variáveis do tipo de monitor](#variáveis-por-tipo-de-monitor). O link abaixo do filtro, **Read documentation for using JavaScript expressions here.**, abre esta página.

### Salvar

Salve o monitor. O filtro é avaliado na próxima verificação do monitor.
:::

## Variáveis por tipo de monitor

As expressões JavaScript são oferecidas para monitores do tipo Site, API, Requisição recebida, E-mail recebido, Consulta SQL e Database Health.

### Monitores de site e de API

| Variável | Descrição | Tipo |
| --- | --- | --- |
| `responseBody` | O corpo da resposta. Se o corpo da resposta for JSON, ele é analisado; caso contrário, como em HTML ou XML, é uma string. | `string` ou `JSON` |
| `responseHeaders` | Os cabeçalhos da resposta, com os nomes em minúsculas. | `Dictionary<string>` |
| `responseStatusCode` | O código de status da resposta. | `number` |
| `responseTimeInMs` | O tempo de resposta em milissegundos. | `number` |
| `isOnline` | Se o monitor conta a resposta como no ar. | `boolean` |

### Monitores de requisições recebidas

| Variável | Descrição | Tipo |
| --- | --- | --- |
| `requestBody` | O corpo da requisição. | `string` ou `JSON` |
| `requestHeaders` | Os cabeçalhos da requisição, exceto `Cookie`, com os nomes em minúsculas. | `Dictionary<string>` |

### Monitores de consultas SQL

| Variável | Descrição | Tipo |
| --- | --- | --- |
| `rowCount` | O número de linhas que a consulta retornou. | `number` |
| `scalarValue` | A primeira coluna da primeira linha. | qualquer |
| `firstRow` | A primeira linha, como pares coluna/valor. | `JSON` |
| `executionTimeInMs` | Quanto tempo a consulta levou, em milissegundos. | `number` |
| `queryError` | O erro da consulta, se houve um. | `string` |
| `isOnline` | Se o banco de dados estava alcançável e a consulta deu certo. | `boolean` |

### Monitores de saúde de banco de dados

`isOnline`, `engineVersion`, `connectionError`, `collectedGroups`, `unavailableGroups` e `metrics`. Veja [Variáveis de expressão JavaScript](/docs/monitor/database-health-monitor#variáveis-das-expressões-javascript) na página do monitor de saúde de banco de dados.

### Monitores de e-mails recebidos

`emailSubject`, `emailFrom`, `emailTo`, `emailBody` e `emailHeaders` contêm o e-mail. A maioria das verificações não precisa de uma expressão: use os tipos de filtro de e-mail — veja [Monitor de e-mails recebidos](/docs/monitor/incoming-email-monitor#tipos-de-filtro-disponíveis).

## Exemplos

Cada linha abaixo é uma expressão completa. Para um corpo de resposta JSON como este:

```json
{
  "item": "hello",
  "count": 3,
  "items": [{ "name": "hello" }]
}
```

| Expressão | Corresponde quando |
| --- | --- |
| `"{{responseBody.item}}" === "hello"` | O campo `item` é `hello`. |
| `{{responseBody.count}} > 2` | O campo `count` é maior que 2. |
| `"{{responseBody.items[0].name}}" === "hello"` | O primeiro elemento de `items` tem o nome `hello`. |
| `{{responseStatusCode}} === 200 && {{responseTimeInMs}} < 500` | O status é 200 e a resposta levou menos de meio segundo. |
| `/hel+o/.test("{{responseBody.item}}")` | O campo `item` corresponde a uma expressão regular. |
| `"{{responseHeaders.content-type}}".startsWith("application/json")` | A resposta é JSON. Os nomes dos cabeçalhos ficam em minúsculas. |

Combine condições com `&&` e `||`, e agrupe-as com parênteses:

```javascript
({{responseStatusCode}} === 200 || {{responseStatusCode}} === 204) && {{responseTimeInMs}} < 1000
```

Para um monitor de requisições recebidas que recebe `{"status": "degraded", "region": "eu"}` como `Content-Type: application/json`:

```javascript
"{{requestBody.status}}" === "degraded" && "{{requestBody.region}}" === "eu"
```

Para um monitor de consultas SQL cuja consulta retorna uma contagem, alertar quando a contagem é alta ou a consulta é lenta:

```javascript
{{scalarValue}} > 50 || {{executionTimeInMs}} > 2000
```

Para um monitor de saúde de banco de dados, leia uma métrica escrevendo o nome da série, com os pontos, dentro das chaves, ou indexando o objeto `metrics` inteiro — as duas formas funcionam:

```javascript
{{metrics}}['oneuptime.monitor.database.connections.used.percent'] > 90
```

## Regras de aspas

`{{var}}` é substituído pelo valor. Para comparar uma string, coloque-a entre aspas, como em `"{{responseBody.item}}" === "hello"`; para comparar um número, deixe-o sem aspas, como em `{{responseStatusCode}} === 200`.

| Tipo de valor | Como escrever | Exemplo |
| --- | --- | --- |
| String | Entre aspas | `"{{responseBody.status}}" === "ok"` |
| Número | Sem aspas | `{{responseTimeInMs}} < 500` |
| Booleano | Sem aspas | `{{isOnline}} === true` |
| Objeto ou array | Sem aspas, depois indexado | `{{responseHeaders}}['content-type']` |

Três coisas para observar:

- **Um marcador sozinho entre aspas é sempre verdadeiro.** `"{{responseBody.healthy}}"` é a string não vazia `"false"` quando o campo é `false`. Compare-o: `"{{responseBody.healthy}}" === "true"`, ou deixe-o sem aspas: `{{responseBody.healthy}} === true`.
- **Os valores são escapados.** Aspas duplas ou uma quebra de linha em um valor não terminam a string antes da hora, então `"{{responseBody}}".includes("Sign in")` encontra texto em uma página HTML inteira. Sem uma expressão, o filtro **Corpo da Resposta** faz o mesmo.
- **Um caminho que não existe fica como está escrito.** Se a verificação não tiver esse campo, `{{responseBody.item}}` fica como está na expressão, o que normalmente é um erro de sintaxe — então o filtro não corresponde.

## Limites

Uma expressão que lança um erro não corresponde, e o erro é escrito no log do servidor do OneUptime.

Uma expressão tem 5 segundos para ser executada e 128 MB de memória, e com seus valores preenchidos pode ter 16 MB de texto. Uma que precisa de mais não dá resposta, então o critério dela não é julgado nessa verificação, a não ser que os outros filtros dele decidam: ele não abre nada, o que abriu continua aberto, e o status que definiu permanece. Os **Registros de monitoramento** dizem por quê. Se isso durar uma hora, os proprietários do monitor são avisados uma vez.

## Solução de problemas

:::details A expressão nunca corresponde
Confira primeiro o caminho: um marcador de um caminho que não existe no resultado da verificação não é preenchido, o que geralmente é um erro de sintaxe, e um erro nunca corresponde. Depois, confira as aspas: entre aspas um número é uma string, então `"{{responseStatusCode}}" === 200` nunca corresponde.
:::

:::details A expressão sempre corresponde
Um marcador sozinho entre aspas é uma string não vazia, que é sempre truthy. Compare-o com um valor.
:::

## Próximos passos

:::cards
- [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating): Usar os mesmos marcadores nos títulos e descrições dos incidentes.
- [Monitor de API](/docs/monitor/api-monitor): Verificar um endpoint HTTP e a resposta dele.
- [Monitor de requisições recebidas](/docs/monitor/incoming-request-monitor): Avaliar as requisições que outros sistemas enviam para você.
:::
