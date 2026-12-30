# Monitor de API

Um monitor de API chama um endpoint HTTP conforme um agendamento, com o método, os cabeçalhos e o corpo que você escolher, e verifica o que volta: o código de status, o tempo de resposta, os cabeçalhos e o corpo. Use-o para endpoints REST, JSON e GraphQL, verificações de saúde e qualquer chamada da qual os seus usuários dependam.

> [!TIP]
> Novo por aqui? Siga primeiro o guia: [Saber quando seu site ou sua API cai](/docs/guides/website-down).

:::cards
- [Criar o monitor](#criar-um-monitor-de-api): Seis etapas no painel.
- [Opções de configuração](#opções-de-configuração): Método, cabeçalhos, corpo, redirecionamentos, certificados, tempos limite e novas tentativas.
- [Critérios de monitoramento](#critérios-de-monitoramento): O que conta como no ar ou fora do ar, desde o início.
- [Solução de problemas](#solução-de-problemas): Quando falha uma verificação que deveria passar.
:::

## Como funciona

A cada verificação, uma sonda envia a requisição, segue os redirecionamentos e registra o código de status, o tempo de resposta, os cabeçalhos e o corpo. Uma requisição que falha, excede o tempo limite, responde com um status `4xx` ou `5xx` ou demora mais de 10 segundos é tentada de novo, até o número de novas tentativas que você permitir. Isso não acontece se os critérios do monitor aceitam essa resposta como ela é. Depois, o OneUptime passa o resultado pelos critérios do monitor.

```mermaid title="Uma verificação de uma API"
sequenceDiagram
    participant P as Sonda
    participant A as Sua API
    participant O as OneUptime
    P->>A: Requisição com o seu<br/>método, cabeçalhos e corpo
    A-->>P: Código de status,<br/>cabeçalhos e corpo
    Note over P: Repete uma falha,<br/>um 4xx ou 5xx,<br/>ou uma resposta<br/>mais lenta que 10 s
    P->>O: Resultado da verificação
    O->>O: Verificar os critérios,<br/>de cima para baixo
```

A sonda verifica o certificado da API como um navegador faz, incluindo se o emissor o revogou. Um certificado revogado faz a verificação falhar como um vencido: o monitor fica offline, e a causa da falha diz que o certificado foi revogado. **Permitir certificados autoassinados** desliga essas verificações para o próprio nome de host do monitor.

Uma sonda que perdeu a própria conexão de rede não informa nenhum resultado, então não pode marcar a sua API como offline.

## Antes de começar

- **Uma função que possa criar monitores**: Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de monitores ou Membro de monitores, ou uma função personalizada com a permissão Create Monitor.
- **Uma sonda que alcance a API.** As sondas padrão do seu projeto são escolhidas para cada monitor novo. Se um firewall protege a API, libere os [endereços IP das sondas do OneUptime Cloud](/docs/configuration/ip-addresses). As verificações levam o `User-Agent` `OneUptime-Probe/<version>`, a menos que o monitor defina um próprio, então um filtro de bots pode deixá-las passar pelo nome `OneUptime-Probe`. Qualquer cliente pode enviar esse nome, então guie-se pelos endereços onde você os conhece. Uma API em uma rede privada precisa de uma [sonda personalizada](/docs/probe/custom-probe) dentro dessa rede, com permissão para alcançar endereços privados: veja [Acesso à rede privada](/docs/self-hosted/private-network-access).
- **Credenciais como segredos de monitor.** Se a API precisa de uma chave ou de um token, guarde-o primeiro como [segredo de monitor](/docs/monitor/monitor-secrets), para que o monitor só guarde uma referência a ele.

## Criar um monitor de API

:::steps
### Começar um monitor novo

Acesse **Monitores** e clique em **Criar monitor**. Em **Tipo de monitor**, escolha **API**.

### Informar a requisição

Em **URL da API**, informe a URL completa do endpoint, como `https://api.example.com/health`.

### Dar um nome a ele

O **Nome** é preenchido com o que você informou, como `api.example.com/health`. Mantenha-o ou informe um seu, como `Orders API`, e clique em **Próximo**.

### Testá-lo

Em **Alvo do monitor**, escolha o **Tipo de requisição de API** (**GET**, a menos que você o altere). Para adicionar cabeçalhos ou um corpo, abra **Mais campos** e preencha **Cabeçalhos da Requisição** e **Corpo da Requisição**. Clique em **Testar monitor**: o teste começa em uma sonda que verifica o monitor. Se quiser, escolha outra em **Selecionar Sonda** e depois clique em **Executar teste**. **Resultado do Teste do Monitor** mostra o que a API respondeu. Ele também diz qual critério a resposta atende e o que viria a seguir: o status, o incidente ou alerta, e quem é avisado.

### Revisar os critérios

**Critérios** começa com os [critérios padrão](#critérios-padrão): offline quando a API não responde ou responde com um erro, online com qualquer status `2xx` ou `3xx`. Para verificar também o que a API retorna, adicione um filtro e clique em **Próximo**.

### Escolher as sondas e criar

Mantenha ou altere as **Sondas** e o **Intervalo de monitoramento** (começa em **A cada 5 minutos**) e clique em **Criar monitor**. A página do monitor abre.
:::

## Opções de configuração

### URL da API

O endpoint a chamar, como URL completa com o esquema, como `https://api.example.com/v1/health`. Você pode colocar um [segredo de monitor](/docs/monitor/monitor-secrets) na URL como `{{monitorSecrets.NAME}}`. O erro de uma verificação que falhou cita a URL apenas pelo esquema, host e porta, como `https://api.example.com`, então o segredo nunca aparece.

### Marcadores dinâmicos na URL

Quando um CDN ou um proxy de cache fica na frente da API, a sonda pode receber a resposta do cache em vez do seu servidor. Para passar pelo cache, adicione um marcador à URL; a sonda o substitui por um valor novo a cada verificação.

| Marcador | Substituído por | Valor de exemplo |
| --- | --- | --- |
| `{{timestamp}}` | O horário Unix atual, em segundos | `1719500000` |
| `{{random}}` | Uma string aleatória e única de 32 caracteres hexadecimais | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

Uma URL com um marcador:

```text
https://api.example.com/health?cb={{timestamp}}
```

O que a sonda requisita em duas verificações com cinco minutos de intervalo:

```text
https://api.example.com/health?cb=1719500000
https://api.example.com/health?cb=1719500300
```

Use `{{random}}` da mesma forma: `https://api.example.com/health?nocache={{random}}`.

### Tipo de requisição de API

O método HTTP a enviar. **GET** é o padrão; os outros são **POST**, **PUT**, **PATCH**, **DELETE** e **HEAD**. Se uma requisição **HEAD** recebe um status `4xx` ou `5xx`, a sonda a repete como `GET`. Depois que um servidor responde a `HEAD` com `405` ou `501`, esse monitor envia `GET` direto durante a hora seguinte.

### Mais campos

Estas configurações ficam recolhidas em **Mais campos**. O cabeçalho recolhido as lista e mostra quais você alterou.

| Campo | Padrão | O que faz |
| --- | --- | --- |
| **Cabeçalhos da Requisição** | Nenhum | Os cabeçalhos a enviar, como pares de nome e valor. Clique em **Adicionar: Cabeçalho da requisição** para cada um. |
| **Formato do Corpo da Requisição** | **JSON** | Como o corpo é lido. **JSON** aceita qualquer valor JSON, como um objeto, um array, uma string ou um número. **Texto** aceita todo o resto, como XML para um endpoint SOAP, texto simples ou campos de formulário escritos como `a=1&b=2`, e nunca é lido como JSON. |
| **Corpo da Requisição** | Nenhum | O corpo a enviar, geralmente com **POST**, **PUT** ou **PATCH**. Ele é enviado exatamente como você o escreve: um corpo **JSON** como `application/json`, um corpo **Texto** como `text/plain`, a menos que você defina um `Content-Type` em **Cabeçalhos da Requisição**. Com `application/x-www-form-urlencoded` ou `multipart/form-data`, um objeto **JSON** é enviado como campos de formulário. |
| **Não seguir redirecionamentos** | Desativado | Avaliar a primeira resposta em vez de seguir os redirecionamentos. Veja [abaixo](#não-seguir-redirecionamentos). |
| **Permitir certificados autoassinados** | Desativado | Pular a validação do certificado TLS para o próprio nome de host do monitor. |
| **Usar certificado de cliente (mTLS)** | Desativado | Apresentar um certificado de cliente e uma chave privada. Veja [Certificado de cliente (mTLS)](#certificado-de-cliente-mtls). |
| **Tempo Limite da Requisição (segundos)** | `60` | Quanto esperar por cada tentativa. O máximo é 60 segundos. |
| **Tentativas em caso de falha** | Padrão da sonda, geralmente `3` | Quantas vezes repetir uma tentativa que falhou. O máximo é 3. Veja [Novas tentativas e tempos limite](#novas-tentativas-e-tempos-limite). |

Os cabeçalhos e o corpo da requisição podem usar [segredos de monitor](/docs/monitor/monitor-secrets), por exemplo um cabeçalho `Authorization` com o valor `Bearer {{monitorSecrets.ApiKey}}`. Em um corpo **JSON**, um segredo entre aspas, como em `{"password": "{{monitorSecrets.Password}}"}`, é escapado para a sua string, então um valor com uma `"`, uma `\` ou uma quebra de linha continua sendo uma só string. Um segredo fora das aspas, como em `[{{monitorSecrets.Ids}}]`, é escrito como está, assim como todo segredo de um corpo **Texto**.

#### Não seguir redirecionamentos

Por padrão, a sonda segue os redirecionamentos (`301`, `302`, `303`, `307` e `308`), até 10, e avalia a resposta em que termina. Ative **Não seguir redirecionamentos** para avaliar a própria resposta de redirecionamento. Os [critérios padrão](#critérios-padrão) contam uma resposta de redirecionamento como online.

Quando ela segue um redirecionamento:

- Um `303`, ou um `301` ou `302` em resposta a um `POST`, transforma a requisição em um `GET` sem corpo, como fazem os navegadores.
- Os seus cabeçalhos de requisição vão apenas para a origem da própria URL (o mesmo esquema, host e porta). Um redirecionamento para outra origem é enviado sem eles.
- Um redirecionamento para outra origem faz a verificação falhar se a requisição ainda tiver um corpo, ou um método diferente de `GET` ou `HEAD`.
- **Permitir certificados autoassinados** segue os redirecionamentos que ficam no próprio nome de host do monitor. Um redirecionamento para outro nome de host é verificado normalmente.

#### Certificado de cliente (mTLS)

Se a API exige TLS mútuo, ative **Usar certificado de cliente (mTLS)** e preencha:

| Campo | O que informar |
| --- | --- |
| **Certificado do cliente (PEM)** | O certificado de cliente codificado em PEM a apresentar. |
| **Chave privada do cliente (PEM)** | A chave privada correspondente, codificada em PEM. |
| **Senha da chave privada do cliente** | Opcional. A senha, somente se a chave privada estiver criptografada. |

Equivale às opções `--cert` e `--key` do curl:

```bash
curl --cert client.crt --key client.key https://api.example.com/health
```

Para manter a chave fora das configurações do monitor, guarde o certificado e a chave como [segredos de monitor](/docs/monitor/monitor-secrets) e informe `{{monitorSecrets.NAME}}` nesses campos. Os segredos são preenchidos no servidor, e os valores deles nunca aparecem no painel.

O certificado de cliente só é apresentado enquanto a requisição permanece na origem da URL. Depois de um redirecionamento para outra origem, a sonda continua sem ele.

#### Novas tentativas e tempos limite

**Tentativas em caso de falha** conta as novas tentativas _depois_ da primeira, então `0` executa a verificação uma vez e `2` até três vezes. Em branco, usa o padrão da sonda: 3, a menos que `PROBE_MONITOR_RETRY_LIMIT` da sonda diga outra coisa. A sonda espera um segundo entre as tentativas. Uma verificação precisa caber em 90% do intervalo de monitoramento: cada tentativa recebe o **Tempo Limite da Requisição (segundos)** inteiro, ou o tempo que sobra quando é menor, e uma tentativa que falhou só é repetida quando sobra tempo para outra tão longa. Um monitor verificado a cada minuto, com o padrão de 60 segundos, recebe uma única tentativa de 54 segundos quando nada responde.

Estas falhas são repetidas: erros de conexão, tempos limite excedidos, respostas `4xx` e `5xx` e respostas mais lentas que 10 segundos. Estas não, porque tentar de novo não muda nada: uma URL inválida ou bloqueada, mais de 10 redirecionamentos e uma resposta maior que 512 KiB. Nem um status `4xx` ou `5xx` que seus critérios contam como online, como o `401` de uma página atrás de um login ou o `404` de um endereço que deve continuar inexistente. Uma resposta mais lenta que 10 segundos só é repetida quando um critério lê o tempo de resposta.

## Critérios de monitoramento

Os critérios decidem quando a API conta como online, degradada ou offline, e se isso declara um incidente ou cria um alerta. Cada critério verifica um ou mais filtros:

| Filtro | Condições | O que verifica |
| --- | --- | --- |
| **Online** | **Verdadeiro**, **Falso** | Se a API respondeu, seja qual for o código de status. |
| **Código de status da resposta** | **Igual a**, **Diferente de**, **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a** | O código de status HTTP. |
| **Tempo de resposta (em ms)** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a** | Quanto a requisição demorou, redirecionamentos incluídos. |
| **Corpo da Resposta** | **Contém**, **Não contém** | Texto no corpo da resposta. A comparação diferencia maiúsculas de minúsculas. |
| **Cabeçalho da resposta** | **Contém**, **Não contém** | Se a resposta tem um cabeçalho com este nome. Informe o nome em minúsculas, como `x-request-id`. |
| **Valor do cabeçalho da resposta** | **Contém**, **Não contém** | Se um cabeçalho tem exatamente este valor, comparado em minúsculas, como `application/json`. |
| **Expressão JavaScript** | **Resulta em verdadeiro** | Uma expressão sobre a resposta. Veja [Expressões JavaScript](/docs/monitor/javascript-expression). |
| **Tempo limite da requisição esgotado** | **Verdadeiro**, **Falso** | Se a requisição excedeu o tempo limite em todas as tentativas. |

Uma resposta JSON é verificada na forma compacta, sem espaços entre chaves e valores. Para encontrar `"status": "ok"` com **Corpo da Resposta**, informe `"status":"ok"`.

**Adicionar critérios** adiciona um critério que já leva o nome do filtro, por exemplo _Response Time (in ms) is above 3000_. O nome muda com os filtros até você digitar um nome seu. A descrição é opcional: para adicionar uma, abra as **Configurações** do critério.

Com dois ou mais filtros, **Condição de correspondência** decide se **Todos** precisam corresponder ou se basta **Qualquer** um. As **Ações** de um critério decidem o que ele faz: mudar o status do monitor, criar um alerta, declarar um incidente, ou várias dessas coisas.

### Critérios padrão

Um monitor de API novo começa com dois critérios, então funciona sem que você altere nada:

- **Offline** — a API não responde, ou responde com um código de status `400` ou maior (ou menor que `200`). O monitor é marcado como **Offline** e um incidente é criado. O incidente se resolve sozinho quando a API volta.
- **No ar** — a API responde com qualquer código de status `2xx` ou `3xx`, como `200`, `201`, `202` ou `204`. O monitor é marcado como **Operacional**.

Na lista de critérios, eles levam o nome do monitor: "Verificar se _nome do monitor_ está offline" e "Verificar se _nome do monitor_ está online".

Então um endpoint que responde `201 Created` ou `204 No Content` conta como no ar. Se para você só um código de status significa que está saudável, altere os dois critérios na página **Configuração → Critérios** do monitor: por exemplo **Código de status da resposta** / **Igual a** / `200` no critério online e **Diferente de** / `200` no critério offline, no lugar dos dois filtros de código de status que cada um tem. Para verificar também o que a API retorna, adicione um filtro **Corpo da Resposta** ou **Expressão JavaScript** ao critério offline.

Os critérios são verificados de cima para baixo, e o primeiro que corresponde decide o que acontece.

Quando nenhum corresponde, o monitor volta ao status padrão: **Operacional**, a menos que você escolha outro em **Mais campos**, abaixo dos critérios. O cabeçalho recolhido de **Mais campos** mostra qual é esse status.

Os monitores criados antes de o OneUptime mudar esses padrões mantêm os critérios com que foram criados, que contam apenas `200` como online. Os monitores criados pela API ou pelo Terraform usam os critérios que você envia.

### Avaliar durante um período de tempo

**Avaliar este critério durante um período de tempo** é uma caixa de seleção abaixo de um filtro, oferecida para **Online**, **Código de status da resposta**, **Tempo de resposta (em ms)**, **Corpo da Resposta**, **Cabeçalho da resposta**, **Valor do cabeçalho da resposta**, **Expressão JavaScript** e **Tempo limite da requisição esgotado**. Ative-a para avaliar uma janela de verificações anteriores em vez da última: escolha uma agregação em **Avaliar** e uma janela, de 2 minutos a 24 horas, em **No último período de**.

| Agregação | Corresponde quando |
| --- | --- |
| **Média**, **Soma**, **Valor máximo**, **Valor mínimo**, **Percentil** | Esse valor, na janela, atende à condição, como o tempo de resposta p95. Somente filtros numéricos. |
| **Todos os valores** | Cada verificação na janela atende à condição. |
| **Qualquer valor** | Pelo menos uma verificação na janela atende à condição. |
| **Contagem**, **Porcentagem**, **Mudanças de status** | Quantas verificações atenderam à condição, a proporção delas ou quantas vezes passaram de atendê-la para não atendê-la é comparado com o número definido abaixo. |
| **Verificação anterior** | Esta verificação, comparada com a verificação anterior da sonda conforme definido em **Variação em relação à verificação anterior**: um tempo de resposta mais de 50% acima dela, por exemplo. Um filtro verdadeiro ou falso corresponde na verificação que começou a atender à condição. |

A opção **Todos os valores** só corresponde quando a janela está realmente coberta por dados. Um monitor recém-criado, ou um cujas verificações deixaram de ser registradas, não tem histórico suficiente para dizer algo sobre os últimos N minutos, então o critério espera em vez de corresponder com a única leitura que tem. **Qualquer valor** é a configuração para "me avise no momento em que uma única verificação ultrapassar o limite" e continua disparando imediatamente.

Um corpo, um cabeçalho, um valor de cabeçalho ou uma expressão não é um número que o OneUptime registre, por isso, para esses filtros e para **Tempo limite da requisição esgotado**, ele registra se o filtro correspondeu em cada verificação e avalia a janela a partir desse registro com **Todos os valores** ou **Qualquer valor**. Também pode contá-lo com **Contagem**, **Porcentagem** ou **Mudanças de status**. É assim que um monitor atravessa uma reinicialização. Um app que está iniciando pode responder `200` com uma página provisória como `Application starting...`; com **Todos os valores**, um filtro **Corpo da Resposta** que procura o título do app só deixa o monitor offline quando a página provisória durou a janela inteira. Com **Verificação anterior**, o filtro corresponde na verificação em que começou a corresponder.

Escolha uma janela mais longa que o intervalo de monitoramento, para que ela contenha várias verificações: um monitor verificado a cada 5 minutos tem uma única verificação em qualquer janela de 5 minutos.

**Se não houver dados** decide o que acontece enquanto a janela não consegue sustentar o critério:

| Opção | O que acontece | Use para |
| --- | --- | --- |
| **Ignore** (padrão) | O critério não corresponde. | Alertas de limite comuns. |
| **Gatilho** | A falta de dados conta como o problema. | Verificações em que o silêncio é em si uma falha. |
| **Treat As Zero** | A janela é comparada como um único zero. | Contadores em que nenhum evento significa realmente zero. |

### Exemplos de critérios

| Objetivo | Filtro | Condição | Valor |
| --- | --- | --- | --- |
| Marcar a API como degradada quando estiver lenta | **Tempo de resposta (em ms)** | **Maior que** | `1000` |
| Offline quando a verificação de saúde relata um problema | **Corpo da Resposta** | **Não contém** | `"status":"ok"` |
| O mesmo, lido do JSON analisado | **Expressão JavaScript** | **Resulta em verdadeiro** | `"{{responseBody.status}}" !== "ok"` |
| Aceitar apenas `201` de um `POST` | **Código de status da resposta** | **Igual a** | `201` |

Para atravessar uma reinicialização, ative **Avaliar este critério durante um período de tempo** no filtro do corpo da resposta e escolha **Todos os valores** em 15 minutos.

## Solução de problemas

:::details A API responde às minhas requisições, mas o monitor está offline
A sonda recebeu uma resposta diferente da sua. A causa raiz do incidente, e **Registros de monitoramento** no monitor, mostram o que a sonda viu. Confira se a sonda envia o que a API espera: o método, o cabeçalho `Authorization`, o corpo. Um firewall ou um limitador de taxa na frente da API também pode bloquear as sondas: libere os [endereços IP das sondas do OneUptime Cloud](/docs/configuration/ip-addresses). Um filtro de bots também pode deixar as verificações passarem pelo `User-Agent` que elas levam, `OneUptime-Probe/<version>`.
:::

:::details O monitor envia `{{monitorSecrets.NAME}}` literalmente
O monitor não pode usar o segredo, ou o nome não corresponde. Veja [Segredos do monitor](/docs/monitor/monitor-secrets) para saber quem pode usar um segredo.
:::

:::details A verificação falha com "unsafe cross-origin redirect"
A API redirecionou uma requisição com um corpo, ou com um método diferente de `GET` ou `HEAD`, para outra origem, e a sonda não encaminha esse tipo de requisição. Aponte o monitor para a URL para a qual a API redireciona, ou ative **Não seguir redirecionamentos** e verifique o próprio redirecionamento.
:::

:::details A verificação falha com "Remote response exceeded the allowed size."
A sonda lê no máximo 512 KiB de uma resposta, e esta é maior. Chame um endpoint que retorne menos, por exemplo com um tamanho de página menor.
:::

:::details A verificação falha com "O corpo da requisição não é um JSON válido, então a requisição não foi enviada."
O corpo não é JSON depois que seus [segredos de monitor](/docs/monitor/monitor-secrets) são preenchidos, então a sonda não enviou a requisição. Corrija o corpo em **Mais campos**, ou o valor de um segredo fora das aspas, que é escrito como está. Para enviar um corpo que não é JSON, como XML ou campos de formulário, defina **Formato do Corpo da Requisição** como **Texto**.
:::

:::details A verificação diz que a sonda é antiga demais para enviar o corpo da requisição
O corpo do monitor é um array JSON, um único valor ou **Texto**, e a sonda personalizada que o verifica executa uma versão mais antiga, que envia apenas um objeto JSON, então a verificação não foi executada nela. O formulário do monitor e a página da sonda apontam uma sonda assim. [Atualize a sonda](/docs/probe/custom-probe#atualizar-uma-sonda) para a versão mais recente ou verifique o monitor a partir de outra sonda.
:::

## Próximos passos

:::cards
- [Expressões JavaScript](/docs/monitor/javascript-expression): Verificar campos profundos de uma resposta JSON.
- [Segredos do monitor](/docs/monitor/monitor-secrets): Manter chaves de API e tokens fora das configurações do monitor.
- [Monitor de site](/docs/monitor/website-monitor): Verificar uma página web em vez de um endpoint.
- [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating): Colocar detalhes da resposta nos títulos de incidentes e alertas.
:::
