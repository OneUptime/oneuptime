# Dados sensíveis na telemetria

A telemetria guarda tudo o que o seu código grava: um endereço de e-mail em uma linha de log, um número de cartão em um atributo de span, um token em um stack trace, a pergunta de um cliente em um prompt, o endereço IP de um usuário no rótulo de uma métrica. A Segurança de dados trata os logs, traces, métricas, exceções e conversas de IA de cada serviço, e as sessões de cada aplicação RUM, como repositórios de dados próprios. Ela coleta amostras deles a cada hora, encontra dados sensíveis neles como faz em um bucket, e **Limpar** transforma uma descoberta em uma regra que passa a ocultar esses dados na ingestão daí em diante, no serviço em que foram encontrados.

Não há nada a configurar: a telemetria de cada serviço é varrida a cada hora, a menos que **Varrer telemetria** esteja desativado nas configurações do projeto. Para deixar de fora os logs, os traces ou outro sinal de um serviço, desative **Varrer conteúdo** nas **Configurações** desse repositório: a partir da próxima varredura, nada dele é lido.

:::cards
- [O que é lido](#o-que-é-lido): Os atributos, corpos, mensagens e prompts de cada sinal.
- [Como uma varredura coleta amostras](#como-uma-varredura-coleta-amostras): Os registros mais recentes de cada serviço, a cada hora.
- [Limpar](#limpar): Oculte uma descoberta na ingestão, no serviço em que foi encontrada.
- [Contido por conta própria](#contido-por-conta-própria): Um segredo oculto sem que ninguém pressione nada, quando isso está comprovadamente seguro.
- [Corrigir no código](#corrigir-no-código): Um só pull request que impede um serviço de escrever todos os seus vazamentos.
- [Descartar esta métrica](#descartar-esta-métrica): Pare de armazenar as métricas cujos nomes contêm dados sensíveis.
- [O que conta como limpo](#o-que-conta-como-limpo): Quando uma regra de limpeza já cobre uma descoberta.
:::

## Como funciona

```mermaid title="De uma linha de log a uma regra de limpeza"
flowchart TB
    code["O seu código grava um<br/>e-mail em uma linha de log"] --> stored["O OneUptime armazena<br/>o log"]
    stored --> scan["A varredura horária<br/>amostra os logs"]
    scan --> finding["Uma descoberta: endereço de e-mail<br/>em attributes.user.email"]
    finding --> issue["Um problema no repositório<br/>de logs do serviço"]
    finding --> scrub["Limpar cria uma regra<br/>de limpeza de logs"]
    scrub --> ingest["Os logs novos são mascarados<br/>antes de serem armazenados"]
```

Uma descoberta coberta por uma regra de limpeza é marcada como limpa: o que o OneUptime armazena desses dados são dados antigos aguardando o fim da retenção. Mas o código ainda os grava, então as duas verificações de telemetria a contam como contida, não corrigida: o problema delas se resolve como **Contido na ingestão** assim que toda descoberta estiver limpa, e como **Corrigido no código** só quando a nova versão de uma correção de código parar de gravar os dados (veja [O que acontece com um problema](/docs/data-security/checks-and-issues#o-que-acontece-com-um-problema)).

## O que é lido

| Repositório | O que é lido | Para onde uma descoberta aponta |
| --- | --- | --- |
| Logs | Todo atributo, e o corpo | `attributes.<key>`, `body` |
| Traces | Todo atributo de span, e os atributos de todo evento de span | `attributes.<key>`, `events.<event>.<key>` |
| Exceções | A mensagem, o stack trace e os atributos | `message`, `stackTrace`, `attributes.<key>` |
| Conversas de IA | Os prompts e as respostas de toda chamada de IA, nas chaves em que as convenções GenAI os colocam, e todos os outros atributos | A chave em que estão, como `gen_ai.input.messages` ou `gen_ai.prompt[].content` |
| Replays de sessão | Os atributos dos spans e logs de uma aplicação RUM, os atributos das sessões dela, as tags que `setTags()` e `addTag()` deram às sessões dela, os traits que `identify()` deu aos usuários dela e a referência de usuário que lhe foi informada | `spans.attributes.<key>`, `logs.attributes.<key>`, `sessions.attributes.<key>`, `sessions.tags.<key>`, `sessions.identifiedUserTraits.<key>`, `sessions.identifiedUserLabel` |
| Métricas | Todo atributo de um ponto de dados, entre eles os do seu recurso, e os nomes das métricas | `attributes.<key>`, `attributes.resource.<key>`, `name` |

As chaves numeradas são reunidas em um único local: `gen_ai.prompt.3.content` é `gen_ai.prompt[].content`, então as vinte mensagens de um chat são uma descoberta, não vinte. Os atributos que o próprio OneUptime adiciona, que começam com `oneuptime.`, não são lidos. As tags de uma sessão são lidas qualquer que seja a chave, já que o gravador de sessões não adiciona nenhuma própria. Uma tag é armazenada como foi enviada, em todos os modos de mascaramento, e todos que podem listar sessões a leem: mais pessoas do que as que podem ler o usuário e os traits de uma sessão.

### Métricas

Os atributos de uma métrica são os rótulos das suas séries. Eles são os mesmos em todos os pontos de dados de uma série, então uma métrica que grava mil pontos por minuto pode ter só três valores, e um rótulo que vaza o e-mail de um usuário acrescenta uma série, não um ponto. Por isso uma métrica é amostrada pelas suas séries, não pelos seus pontos:

- **Um ponto de cada série.** Cada métrica é lida no minuto mais recente em que gravou na última hora: um ponto de dados de cada uma de até 100 séries desse minuto, seja qual for a frequência com que a métrica é enviada, de modo que uma série movimentada nunca toma o lugar de uma tranquila. Um valor é classificado uma vez, por mais séries que o repitam, então uma descoberta conta os valores distintos no seu local.
- **As métricas novas primeiro, depois as outras em revezamento.** As métricas que um serviço gravou, e quando cada uma gravou pela primeira vez no último dia, são conhecidas pelo agregado por minuto que a tabela de métricas mantém, nunca pelos pontos dela. Cada varredura lê as métricas mais movimentadas de um serviço, as mais propensas a ter muitas séries. Depois vêm as métricas que ele começou a gravar nas últimas 2 horas, já que um vazamento novo costuma vir de código novo, e então as próximas das outras métricas dele, em uma ordem fixa, a partir de onde a última varredura parou. As métricas novas ocupam no máximo metade dessas vezes, então as outras sempre mantêm as delas.
- **Cada métrica dentro de um tempo definido.** Uma varredura dá a cada serviço 10 das suas leituras, menos quando o projeto tem mais de 10 serviços. As leituras que um serviço deixa sem usar, por ter menos métricas, vão uma a uma para os serviços que ainda têm métricas esperando a vez, então nenhuma se perde e nenhum serviço recebe menos que a sua parte. As 5 métricas mais movimentadas de um serviço ocupam 5 das suas leituras, e o resto lê as outras métricas em revezamento: em um serviço de M métricas que recebe r leituras em revezamento, cada uma é lida pelo menos uma vez a cada M ÷ r horas, arredondado para cima. São 60 horas para um serviço de 300 métricas que recebe só as suas 5, e 11 horas quando outros dois serviços de 300 métricas compartilham o seu projeto, pois cada um recebe então 28 ou 29. Enquanto ele continuar começando métricas novas a cada hora, esse tempo é no máximo o dobro.
- **O intervalo próprio de cada métrica.** As métricas são lidas juntas, cada uma pelo seu próprio intervalo da chave primária da tabela. Uma métrica cujo minuto mais recente contém mais de 16.384 pontos, como uma rotulada com o e-mail de cada usuário, é lida à parte, e a leitura para nos primeiros pontos dela, então ela não custa mais do que qualquer outra métrica.

Uma descoberta nomeia o atributo, como `attributes.user.email`, ou `name` para dados no nome de uma métrica. As entradas dela são os pontos de dados em que foi encontrada: cada uma mostra a sua métrica e o valor do atributo, mascarado, e abre em **Métricas** nessa métrica, agrupada por esse atributo. Quando o nome de uma métrica contém dados sensíveis, o nome também é mascarado, e a entrada abre as métricas do serviço em vez disso.

### Por que a gravação de um replay nunca é lida

A gravação de um replay de sessão guarda o texto das páginas que as pessoas viram. Assisti-la exige uma permissão própria, e uma descoberta lida dela mostraria texto mascarado da página a todos que podem ler a Segurança de dados. Por isso um replay é lido só pelos seus atributos: os spans, os logs e os detalhes da sessão ao lado da gravação. O gravador já mascara no navegador o que grava, e as regras de limpeza de logs também rodam sobre as gravações (veja [Replay de sessão](/docs/telemetry/session-replay)).

### Conversas de IA

O prompt de uma chamada de IA carrega o chat inteiro anterior à mensagem mais recente da pessoa, então até 16.384 caracteres de cada valor de uma chamada de IA são lidos. Quando as conversas de IA contêm dados sensíveis, mais duas coisas acontecem: o provedor de IA para o qual as chamadas foram é um fluxo desses dados, e [Dados sensíveis estão sendo enviados a um provedor de IA](/docs/data-security/checks-and-issues#ia) falha no repositório.

As conversas de uma [ferramenta de IA da empresa](/docs/telemetry/ai-company-tools) ficam de fora. Só Proprietários do projeto e Administradores do projeto podem lê-las, e uma descoberta fica onde todos que leem a Segurança de dados podem lê-la, então os spans desses serviços nunca são lidos, e as conversas de IA deles são informadas como não lidas.

## Como uma varredura coleta amostras

A cada hora, os registros mais recentes de cada sinal na última hora são lidos e classificados campo a campo, como os de qualquer outro repositório (veja [Campos e colunas](/docs/data-security/data-types#campos-e-colunas)):

| Limite | Valor |
| --- | --- |
| Registros de cada serviço e sinal | **Tamanho da amostra de telemetria**, 500 por padrão, nunca mais de 1.000 |
| Serviços ou aplicações RUM lidos por sinal | Os 200 mais movimentados |
| Registros em uma leitura | 5.000, divididos entre os serviços; 500 para chamadas de IA |
| Caracteres do corpo de um log, da mensagem de uma exceção ou de um stack trace | 8.192 |
| Caracteres do valor de um atributo | 4.096 |
| Caracteres de um valor de uma chamada de IA | 16.384 |
| Atributos de um registro | 128; 64 para uma chamada de IA |
| Eventos de um span, e atributos de um evento | 16 e 32 |
| Locais de um repositório | 500 |
| Métricas lidas em uma varredura | 100, divididas entre os serviços, pelo menos uma de cada; 10 de cada serviço, metade entre as mais movimentadas dele e metade entre as novas e as outras, em revezamento, e as leituras que um serviço deixa sem usar vão para os outros, em revezamento |
| Uma métrica nova | Uma cujo primeiro ponto das últimas 24 horas chegou nas últimas 2 horas |
| Séries de uma métrica | Um ponto de dados de cada uma, do seu minuto mais recente, no máximo 100 |

Todo valor é encurtado dentro do banco de dados, então nenhum valor longo sai dele, e cada leitura para depois de 30 segundos. Uma leitura que falha vira um aviso nos repositórios a que se destinava; a varredura continua com a próxima.

Para deixar algo de fora, adicione-o às **Exclusões da varredura** do repositório: um local com o nome completo (`attributes.http.url`), tudo o que está abaixo de um local (`attributes.http`), ou uma chave de atributo com o nome sozinho (`http.url`).

## Limpar

**Limpar** em uma descoberta cria a regra que passa a ocultar esse tipo de dados nesse local daí em diante, ou aponta para a regra habilitada que já faz isso:

:::steps
### Abra a descoberta

Abra o problema - **Onde foi encontrado** lista cada descoberta por trás dele - ou **Segurança de dados > Na sua telemetria**, onde **Mostrar entradas** abre, ao lado da lista, as entradas em que uma descoberta foi encontrada.

### Pressione Limpar

Clique em **Limpar**. Uma caixa de diálogo diz o que a regra faria antes de qualquer coisa ser criada: de quem são os registros que ela altera, o que faz com o que encontra e o que lê os valores que ela ocultaria. Clique em **Limpar** nela para criar a regra. O OneUptime cria uma regra de limpeza de logs para os logs e para os logs de uma aplicação RUM, uma regra de limpeza de traces para spans, exceções e chamadas de IA, na parte do registro em que a descoberta está, e uma regra de pipeline de métricas para o atributo de uma métrica.

### Corrija o código também

A regra oculta os dados novos antes que sejam armazenados. Os dados já armazenados ficam até o fim da retenção, então corrija o código que os grava: a descoberta nomeia o serviço e o atributo, e na página do problema **Mostrar as entradas em que foram vistos** mostra as linhas de log, os spans, as exceções, as sessões ou os pontos de dados de métricas em que foi encontrada, com os dados destacados em cada um (veja [Onde os dados de um problema de telemetria foram encontrados](/docs/data-security/checks-and-issues#onde-os-dados-de-um-problema-de-telemetria-foram-encontrados)). **Corrigir com IA** no problema abre um só pull request para todos os vazamentos do serviço: veja [Corrigir no código](#corrigir-no-código).
:::

A regra recebe o nome do que oculta, como "Data Security: Email address in log attributes of checkout", ou "Data Security: Password or secret in db.password of checkout" para uma regra que nomeia o seu atributo, e aparece junto com as suas outras regras de limpeza (veja [Filtros de descarte e regras de limpeza](/docs/telemetry/drop-filters-and-scrub-rules#mascarar-dados-sensíveis)). É a regra mais estreita que oculta os dados da descoberta, a primeira destas que serve:

| Descoberta | Regra que Limpar cria |
| --- | --- |
| Endereço de e-mail, número de cartão, número de Seguro Social dos EUA, número de telefone, endereço IP, código postal ou localização precisa | O padrão integrado desse tipo, mascarado. Um endereço IP é suprimido, ou passa por hash onde os [Eventos de segurança](/docs/telemetry/security-events) leem esses registros, para que ainda possam dizer qual endereço bloquear. |
| Qualquer outro tipo de dados que um padrão encontra sozinho, como um token do GitHub | Uma regra **Regex personalizado** feita a partir dos próprios padrões do tipo de dados. Um segredo é suprimido. Quando alguns valores da descoberta só foram encontrados ao lado das palavras que nomeiam o seu tipo, ou sob uma chave que o nomeia, como nove dígitos ao lado de ITIN, esses padrões os mantêm: em vez disso é criada a regra que nomeia o atributo, e no corpo de um log, onde nenhuma regra pode nomeá-los, a descoberta continua sem ser limpa. |
| Um dos seus próprios tipos de dados, com um padrão | Esse padrão, só no atributo em que foi encontrado |
| Um tipo de dados que se distingue pelas palavras ao redor, como um número de roteamento bancário | O formato dele, só no atributo em que foi encontrado |
| Um tipo de dados encontrado pelo nome do campo, como o nome de uma pessoa sob `customer_name` ou sob o parâmetro `full_name` de uma URL, ou um valor sob uma chave que nomeia um segredo | Uma regra **Atributos nomeados**, que oculta o valor inteiro desse atributo |
| Um valor sob uma chave que parece sensível, quando nada mais estreito o oculta | Uma regra **Chaves de atributos sensíveis**, que suprime o valor inteiro de todo atributo desse tipo |
| Qualquer tipo de dados no atributo de uma métrica | Uma regra de pipeline de métricas **Ocultar Atributo** para o serviço, que substitui por `[REDACTED]` os valores do atributo que contêm o tipo de dados. Para um endereço IP, um endereço de e-mail, um número de cartão, um número de telefone, um número de Seguro Social dos EUA, um código postal ou uma localização precisa, o filtro dela é **Corresponde ao tipo de padrão** com esse tipo, que encontra o que uma regra de logs ou de traces desse **Tipo de padrão** encontra, incluindo endereços IPv6, valores com codificação percentual, noutra escrita ou digitados em largura total, e um número ao lado da palavra que o nomeia, ou sozinho sob um atributo cuja chave o nomeia. Para outro tipo de dados, é o próprio padrão do tipo, e quando nenhum padrão encontra o tipo de dados, ou alguns valores da descoberta só foram encontrados ao lado das suas palavras, a regra substitui todo valor do atributo |

### Comprovada nos registros em que foi vista

Antes de o diálogo dizer o que a regra faria, o OneUptime executa cada regra que poderia criar nos registros em que a descoberta foi vista, e nos registros mais recentes do serviço dela com um valor nesse lugar, com o mesmo código que a ingestão executa, e pergunta ao scanner o que sobrou. A primeira regra que oculta os dados em cada valor que os continha, e altera no máximo 5 em cada 100 dos outros valores ali, é a escolhida. O diálogo diz em quantos registros ela foi executada, quantos valores continham os dados e quantos outros ela alterou. Um padrão que alteraria mais nunca é oferecido: a regra que nomeia o atributo é, dizendo o que mais ela altera.

A prova fica guardada com a regra, e a lista de regras de limpeza mostra **Comprovada** na linha dela até que a regra seja alterada. A regra de uma exceção é executada nas exceções em que os dados foram vistos, como a ingestão limpa a exceção que um span registra. A regra de um replay de sessão é executada nas sessões, nos logs do navegador ou nos spans do navegador em que os dados foram vistos, e nos mais recentes da aplicação RUM dele com um valor nesse lugar: as tags de uma sessão como a ingestão de replays de sessão as limpa, como os atributos de um log. Quando não resta nenhum registro em que executar uma regra, como registros que já passaram da retenção, a regra é criada como foi planejada, e o diálogo diz isso. Para um segredo, é a regra que oculta o valor inteiro do atributo dele, onde houver uma: nenhum registro provou que o padrão do tipo o encontra por inteiro.

Uma regra de logs ou de traces vale para o serviço em que a descoberta foi encontrada: ela limpa os logs ou spans desse serviço, e os dos outros serviços ficam como estão, então nada do que lê os deles muda. A coluna **Escopo** da lista de regras de limpeza diz para qual serviço uma regra vale. Uma descoberta nas gravações de sessão de uma aplicação RUM cria uma regra para todos os serviços e aplicativos do projeto, já que as regras de logs também limpam as gravações e as tags das sessões, e a caixa de diálogo diz isso. Se o serviço não existir mais, **Limpar** diz isso e não cria nenhuma regra.

A caixa de diálogo nomeia, cada um como um link, os monitores, os painéis com seus widgets, as visualizações salvas, as regras de gravação e os SLOs que leem os valores que a regra ocultaria, e o que acontece com eles: um filtro em um valor oculto deixa de corresponder, e um agrupamento por ele não mostra mais os valores reais. Ela também diz o que os [Eventos de segurança](/docs/telemetry/security-events) perderiam ao ler esses registros: com os endereços IP ocultos, seus eventos não conseguem indicar o endereço a bloquear. O que você não pode ver é contado, nunca nomeado. A caixa de diálogo nunca impede a regra: ela diz, e você decide. Os formulários das regras de limpeza mostram o mesmo antes de uma regra ser salva ou ativada.

Algumas descobertas não podem ser limpas por uma regra, e **Limpar** diz por quê. O atributo de uma métrica sempre pode ser limpo, já que a regra dele pode ocultar todo valor do atributo:

- Um tipo de dados encontrado só pelos nomes de campo no corpo de um log, como o nome de uma pessoa: nenhuma regra consegue distingui-lo do resto da mensagem. Envie-o como atributo, que uma regra **Atributos nomeados** oculta, ou pare de enviá-lo.
- Cada regra testada ocultou muito mais do que os dados: cada uma foi executada nos registros em que eles foram vistos e alterou demais o resto. Pare de enviá-los no código que os escreve.
- Uma marcação de documento: ocultar a palavra não ocultaria o documento.
- O usuário de uma sessão, os traits dele e os atributos da sessão (`sessions.identifiedUserLabel`, `sessions.identifiedUserTraits.*`, `sessions.attributes.*`): a ingestão de replays de sessão não executa regras de limpeza sobre eles. As tags de uma sessão (`sessions.tags.*`) podem ser limpas: a ingestão executa sobre elas as regras de limpeza de logs, como sobre os atributos de um log.
- O nome de uma métrica (`name`): quem o define é o código que cria a métrica, e uma regra de pipeline só consegue renomear uma métrica por inteiro. Renomeie a métrica e envie como atributo o que varia no nome dela. Até lá, **Descartar esta métrica** pode parar de armazenar essas métricas.

**Limpar** cria a regra em seu nome, com as suas próprias permissões: Proprietários do projeto e Administradores do projeto podem pressioná-lo, assim como uma equipe que pode criar regras de limpeza de logs, regras de limpeza de traces para spans, exceções e chamadas de IA, e regras de pipeline de métricas para métricas.

## Contido por conta própria

Enquanto o OneUptime AI trabalha nos problemas de Segurança de dados (veja [OneUptime AI na Segurança de dados](/docs/data-security/ai)), um problema de telemetria é contido sem que ninguém pressione nada, quando isso está comprovadamente seguro. Para cada lugar que o problema conta, o OneUptime AI planeja a regra que **Limpar** criaria, comprovada da mesma forma, e só a cria por conta própria quando tudo isto vale:

- **Os dados são um segredo**, como uma senha, um token ou uma chave.
- **A regra está comprovada** nos registros em que os dados foram vistos: ela ocultou os dados em cada valor que os continha.
- **Ela não altera mais nada ali**: nenhum dos outros valores no lugar dela.
- **Nada lê o que ela oculta**: nenhum monitor, painel, visualização salva, regra de gravação ou SLO, e nada de que os Eventos de segurança precisem.
- **Ela vale para o serviço** em que os dados foram vistos. Uma regra não pode valer para uma única aplicação RUM, então a regra de um replay de sessão vale para todos os serviços e aplicativos do projeto, e nada em todo o projeto pode ler o que ela oculta.

Todo o resto é proposto, em **Segurança de dados → IA** e na página do problema, dizendo como a regra foi comprovada e o que lê o que ela ocultaria: dados pessoais, uma regra que algo lê, uma que altera outros valores, uma sem nenhum registro em que ser executada, uma para todos os serviços quando os dados foram vistos na telemetria de um só serviço, e qualquer lugar cuja regra anterior uma pessoa desfez ou dispensou. Uma regra de IA de Segurança de dados que define **Conter** como **Automaticamente** para um problema permite que dados pessoais comprovados também sejam ocultados por conta própria. Nenhuma regra permite que uma mudança que não está comprovadamente segura seja feita por conta própria.

O atributo de uma métrica segue as mesmas condições. A regra dele é executada nos pontos de dados em que a descoberta foi vista, e nos mais recentes do serviço dela com um valor nesse atributo, pelo pipeline de métricas que a ingestão executa, e o que a lê é todo monitor, painel, regra de gravação e SLO que lê uma das métricas do serviço que tiveram esse atributo no último dia.

Quando nenhuma das regras do **Limpar** consegue ocultar os dados, como um dos seus próprios tipos de dados sem padrão, o OneUptime AI escreve uma: um padrão para os dados, ou o atributo a ocultar por inteiro. Ele recebe o tipo de dados, onde ele está, os nomes dos atributos ao lado e as formas dos valores, como `AA-9999` para `AB-1234`, nunca um valor, e o que ele escreve é comprovado nos registros como qualquer outra regra antes de ser proposto ou criado. Ele é consultado uma vez para cada lugar: o que escreveu, ou que não conseguiu escrever nada, fica guardado com a descoberta, então, quando o problema é trabalhado de novo, o que ele escreveu é comprovado de novo nos registros mais recentes e nenhum crédito de IA é gasto. Ele é consultado de novo quando o que lhe seria informado muda: o tipo de dados, onde os dados estão, os nomes ao lado ou as formas dos valores. Uma chamada que falha não guarda nada, então o lugar é consultado da próxima vez.

Uma mudança que o OneUptime AI fez por conta própria:

- **Fica na linha do tempo do problema**, com as regras que criou, como cada uma foi comprovada e **Desfazer**, que as exclui. **Segurança de dados → IA** tem o mesmo **Desfazer**. Um lugar cuja regra você desfaz nunca mais é contido por conta própria: o OneUptime AI o propõe.
- **É enviada por e-mail** aos proprietários do repositório de dados e aos proprietários do serviço.
- **Diz para rotacionar um segredo.** Ocultar um segredo só impede novas cópias: o segredo continua funcionando, e os registros armazenados antes da regra o mantêm até o fim da sua retenção. A linha do tempo e o e-mail dizem onde ele foi visto.

Novas descobertas em um serviço cujo problema já está aberto são contidas da mesma forma, assim que a varredura de hora em hora as encontra.

## Corrigir no código

Uma regra de mascaramento oculta os dados novos na ingestão, mas o código continua a gravá-los. **Corrigir com IA** em um problema de telemetria pede ao OneUptime AI um só pull request que impede o serviço de gravar todos os vazamentos que o OneUptime ainda vê na sua telemetria: o deste problema e os outros do serviço, inclusive os contidos na ingestão. Uma caixa de diálogo mostra o que o pull request vai fazer antes que qualquer coisa comece, e **Abrir pull request** pede exatamente isso.

:::steps
### Encontrar onde cada vazamento é escrito

Antes que o OneUptime AI comece, a Segurança de dados lê de novo, dentro do OneUptime, os registros em que cada vazamento foi visto, e guarda apenas onde o código os escreveu:

- **Um span ou uma chamada de IA**: o arquivo, a linha e a função que seus atributos `code.*` nomeiam, e o nome do span.
- **Uma exceção**: seus próprios frames do topo, os do código do serviço.
- **Uma linha de log**: o arquivo, a linha e a função que seus atributos nomeiam, quando os tem, seu logger, e a linha como modelo, com cada valor substituído pelo nome do seu tipo, como `User <Email address> signed up`, e cada palavra que não seja uma das que o código usa para escrever linhas de log, como o nome de uma pessoa ou um nome de usuário, por `<value>`, não importa quantos dos seus registros compartilhem a palavra: `Payment declined for Maria Gonzalez` passa a ser `Payment declined for <value>`, e `Ticket assigned to jdoe`, lida de todos os registros da linha, passa a ser `Ticket assigned to <value>`. Uma linha escrita em alemão, francês, espanhol, português, italiano, neerlandês ou japonês também mantém as palavras dessa língua que o código usa para escrever linhas de log: `Zahlung für Maria Gonzalez abgelehnt` passa a ser `Zahlung für <value> abgelehnt`, e `田中さんの注文が失敗しました`, com as palavras escritas juntas, passa a ser `<value>の注文が失敗しました`. Uma linha em outra língua não mantém nenhuma das suas palavras, e o OneUptime AI encontra onde ela é escrita pelo resto: o seu arquivo e linha, a sua função ou o seu logger. O nome de um span e o nome de uma métrica são lidos da mesma forma.
- **Uma métrica**: o nome da métrica.
- **Qualquer vazamento**: sua chave de atributo, como `user.email`, que o código costuma escrever como está.

### Escolher o repositório

O pull request vai para o repositório que contém os arquivos que os registros nomeiam, encontrados como os arquivos de um stack trace. Um vazamento cujos registros não nomeiam nenhum arquivo vai para onde estão os outros vazamentos do serviço, senão para o repositório com o nome do serviço, ou para o único do projeto. Em um repositório com vários serviços, o OneUptime AI trabalha na pasta do serviço: a que esses arquivos compartilham, senão a que as revisões de produção do serviço usam. Quando nada decide, você escolhe, entre os repositórios em que pode pedir ao OneUptime AI que trabalhe.

### Abrir o pull request

A caixa de diálogo diz como o código vai mudar, lista cada vazamento com onde é escrito e nomeia o repositório, por que é esse, e os arquivos pelos quais o OneUptime AI começa. **Abrir pull request** pede exatamente esse plano: se um vazamento foi encontrado ou corrigido desde que você o abriu, nada começa, e o plano é mostrado de novo.
:::

Como o código muda depende de quantos lugares escrevem os dados:

| Onde os dados são escritos | O que o pull request faz |
| --- | --- |
| Em três lugares ou menos | Altera o código em cada lugar: omite o valor, ou o mascara ou gera um hash dele antes que seja enviado |
| Em mais de três lugares | Adiciona uma etapa de ocultação, com um teste, onde o serviço configura sua telemetria, em vez de alterar cada lugar |
| Onde suas regras de mascaramento já os ocultam na ingestão | Adiciona essa etapa de ocultação também para essas chaves, para que o código faça o que a ingestão faz |

Um pull request corrige um serviço em um repositório: um serviço cujos vazamentos são escritos em dois repositórios recebe um em cada. Enquanto ele é escrito, **Corrigir com IA** em qualquer problema do serviço aponta para ele, e nenhum segundo é iniciado.

O OneUptime AI recebe os lugares, as chaves, os tipos de dados e os modelos, nunca um valor dos seus dados, uma amostra mascarada ou um registro, e o agente de código não lê nada da sua telemetria enquanto trabalha. A descrição do pull request lista os vazamentos e vincula os problemas que corrige, e nunca cita um registro.

Cada problema que o pull request corrige o mantém: seu cartão **Como corrigir** diz se ele está sendo escrito, aberto, mesclado ou fechado, com links para o pull request e a tarefa, e, depois de mesclado, o que a produção mostrou. A linha do tempo do problema diz quando ele foi aberto. O problema é resolvido como **Corrigido no código** assim que a nova versão do serviço deixa de gravar os dados (veja [O que acontece com um problema](/docs/data-security/checks-and-issues#o-que-acontece-com-um-problema)).

Um segredo precisa de mais que uma correção no código: o código só impede novas cópias, e o segredo continua funcionando. O pull request, a linha do tempo do problema e seu cartão **Como corrigir** dizem para fazer a rotação dele, e o cartão lista onde ele foi visto.

Com **Trabalhar em problemas novos** ativado, o OneUptime AI também propõe por conta própria a correção de cada serviço, o serviço mais arriscado primeiro, em **Segurança de dados → IA** e no problema mais arriscado do serviço. Por padrão, ela espera por você. Uma regra de IA da Segurança de dados que define **Correção** como **Automaticamente** para o problema mais arriscado do serviço abre o pull request sem perguntar, em um repositório que algo decidiu. **Máximo de pull requests de correção abertas** do repositório limita os dois: no limite, um pull request que uma regra abriria espera por você, e nenhum pull request de correção novo é aberto até que um seja mesclado ou fechado.

### O front-end de uma aplicação RUM

**Corrigir com IA** em um problema de replay de sessão faz o mesmo para uma aplicação RUM: um só pull request que faz o código front-end dela parar de enviar cada vazamento que o OneUptime ainda vê nos registros do navegador, nos spans do navegador e nos detalhes das sessões dela. Onde cada vazamento é escrito vem dos registros em que ele foi visto, lidos dentro do OneUptime:

- **Um registro ou span do navegador**: o arquivo, a linha e a função a que a pilha JavaScript dele se resolve pelos source maps que seus builds enviaram (veja [Source Maps](/docs/telemetry/source-maps)), senão os atributos `code.*` dele; a linha do registro ou o nome do span como modelo; e a página em que ele foi escrito, só pelo caminho, com cada ID e cada valor mascarados.
- **Os detalhes de usuário de uma sessão**: a chamada `identify()` do gravador de sessões que os deu, e a página em que a sessão começou.
- **As tags de uma sessão**: a chamada `setTags()` ou `addTag()` que as deu, e a página em que a sessão começou.

O pull request vai para o repositório que contém esses arquivos; senão, para o que contém a maioria dos arquivos que os source maps da versão mais recente nomeiam; senão, para o repositório com o nome do **Identificador do app** da aplicação, ou para o único do projeto; quando nada decide, você escolhe. Ele muda o código do navegador em cada lugar, onde o usuário de uma sessão é identificado por um ID opaco e nunca por um e-mail, e uma tag tem um valor opaco ou é omitida, ou adiciona uma etapa de ocultação onde a aplicação configura a telemetria do navegador. A gravação de uma sessão nunca é lida, e o agente de código não lê nada da sua telemetria. Cada problema é resolvido como **Corrigido no código** assim que a nova versão da aplicação deixa de enviar os dados. O OneUptime AI ainda não propõe sozinho a correção de uma aplicação: peça-a com **Corrigir com IA**.

## Descartar esta métrica

Nenhuma regra tira os dados do nome de uma métrica, então, até que o código que dá nome à métrica seja corrigido, os dados continuam chegando. **Descartar esta métrica** em uma descoberta no nome de uma métrica para de armazenar as métricas cujos nomes os contêm, ao custo dos dados delas, por isso só acontece quando você pede:

- **As métricas de um serviço.** Cria uma regra de pipeline de métricas **Descartar** para o serviço da descoberta: cada ponto de dados novo de uma métrica cujo nome contém esse tipo de dado é descartado antes de ser armazenado. O filtro dela é o próprio padrão do tipo de dado, aplicado ao nome da métrica, então um tipo que nenhum padrão consegue encontrar, como o nome de uma pessoa, ou uma descoberta encontrada só ao lado das palavras que nomeiam o seu tipo, não pode ser descartado, e a caixa de diálogo diz por quê.
- **Dito antes de ser feito.** A caixa de diálogo diz que esses pontos de dados se perdem para sempre, quantas das métricas do serviço gravadas no último dia têm um nome assim, o que as lê e por isso deixa de receber dados novos, que o que já está armazenado permanece até o fim da sua retenção, e como desfazer. Nada é descartado até você marcar que entende.
- **O que as lê, e o que acontece com isso.** A caixa de diálogo nomeia, cada um como um link, cada monitor, cada painel com os widgets dele que leem essas métricas, cada SLO de métrica do serviço e cada regra de gravação de métricas que as lê. Os monitores não podem mais alertar sobre os valores delas, os widgets deixam de mostrar dados novos, os SLOs deixam de contar eventos novos delas, e as métricas de saída das regras de gravação não as incluem mais. Sob cada regra de gravação, ela também nomeia o que lê a métrica de saída da regra, e o que lê as deles por sua vez, até três métricas de saída adiante na cadeia. O link de um widget abre o painel dele nesse widget. O que você não pode ver é contado, nunca nomeado.
- **Em seu nome, e registrado.** A regra é criada com a sua própria permissão de criar regras de pipeline de métricas: Proprietários do projeto e Administradores do projeto podem criá-la, assim como uma equipe que pode criar regras de pipeline de métricas. Os registros de auditoria guardam quem a criou.
- **Desfeito ao excluir a regra.** A regra recebe o nome do que descarta, como "Data Security: drop metrics named with Email address", e aparece junto às suas outras regras de pipeline de métricas em **Métricas → Configurações → Regras de pipeline**. Exclua-a ou desative-a, e essas métricas voltam a ser armazenadas a partir de então. O que foi descartado nesse meio-tempo não volta.

A descoberta passa então a ser marcada como **Descartadas**, e conta como limpa: nada mais desses dados é armazenado.

## O que conta como limpo

Uma descoberta só é marcada como limpa quando a ingestão executaria sobre ela uma regra habilitada e a regra encontraria o tipo de dados dela:

- **Os registros certos.** As regras de logs cobrem os logs, os logs de uma aplicação RUM e as tags das sessões dela. As regras de traces cobrem spans, exceções e chamadas de IA: uma exceção é uma cópia do evento de exceção do seu span, então as regras que limpam eventos também a limpam.
- **A parte certa.** Os **Campos a depurar** da regra incluem a parte do registro em que a descoberta está, ou a regra os deixa no padrão.
- **O serviço certo.** Uma regra de logs ou de traces para um serviço cobre apenas as descobertas desse serviço. Uma regra sem serviço cobre as de todos os serviços.
- **Um padrão que encontra o tipo.** Um **Tipo de padrão** integrado encontra o próprio tipo de dados: **Endereço de e-mail** encontra endereços de e-mail, **Número do cartão de crédito** números de cartão, **SSN (Número de Seguro Social)** números de Seguro Social dos EUA, **Número de telefone** números de telefone, **Endereço IP** endereços IP, **Código postal** códigos postais e **Coordenadas** localizações precisas. Uma regra de **Número de telefone**, de **SSN (Número de Seguro Social)**, de **Código postal** ou de **Coordenadas** lê um valor sob a chave de um atributo como a Segurança de dados lê o campo, então também cobre um número nacional, nove dígitos, um código ZIP dos EUA ou uma coordenada avulsa encontrados sozinhos sob uma chave que os nomeia, como `user.phone`, `customer.ssn`, `address.zip` ou `location.lat`. **Chaves de atributos sensíveis** cobre todo valor sob uma chave que parece sensível, seja qual for o valor.
- **Uma regra comprovada nos registros da descoberta.** Uma regra que o OneUptime criou e comprovou nos registros em que uma descoberta foi vista cobre essa descoberta, qualquer que seja o padrão dela, enquanto for a regra que foi comprovada: altere o padrão, os atributos, a ação, os campos ou o serviço dela, e ela deixa de cobrir.
- **Uma regra Atributos nomeados** cobre uma descoberta em um atributo que ela nomeia, ou em um aninhado sob ele.
- **Fora isso, os seus próprios padrões personalizados nunca contam.** Um **Regex personalizado** que você escreveu só cobre uma descoberta quando é exatamente o padrão que **Limpar** cria para o tipo dela, e só quando esse padrão encontrou todos os valores da descoberta: uma descoberta com valores encontrados só ao lado das palavras que nomeiam o seu tipo, ou sob uma chave que o nomeia, como nove dígitos ao lado de ITIN ou um `123` sob `cvv`, ou pelo modelo de nomes e endereços, contém valores que o padrão mantém. Uma descoberta feita antes de o OneUptime passar a guardar como cada descoberta foi encontrada conta como encontrada assim, quando o seu tipo pode ser encontrado assim, até a sua próxima varredura. Uma regra de **Regex personalizado** que **Limpar** criou para um código postal ou uma localização precisa passa para o tipo de padrão **Código postal** ou **Coordenadas** quando você atualiza, então também oculta os códigos ZIP e as coordenadas avulsas ao lado das suas palavras ou sob as suas chaves, e cobre a sua descoberta. Uma descoberta guarda só amostras mascaradas, nas quais nenhum padrão pode ser testado, então o OneUptime não conseguiria provar que o seu padrão oculta os dados, e uma descoberta dada como limpa por engano é um vazamento que ninguém olha.
- **O atributo de uma métrica.** Uma regra de pipeline de métricas **Ocultar Atributo** ou **Remover Atributo** da chave desse atributo, para o serviço da descoberta ou para o projeto inteiro, cobre a descoberta quando não tem filtro, ou quando tem exatamente o filtro que **Limpar** cria. Um filtro escrito por você nunca conta, pelo mesmo motivo. Uma regra que **Limpar** criou para um endereço IP, um endereço de e-mail, um número de cartão, um número de telefone, um número de Seguro Social dos EUA, um código postal ou uma localização precisa antes de o filtro dela ser **Corresponde ao tipo de padrão** passa para esse filtro quando você atualiza, então também oculta endereços IPv6, números digitados em largura total e números ao lado da palavra que os nomeia, e cobre a sua descoberta.
- **O nome de uma métrica.** Uma regra de pipeline de métricas **Descartar** para o serviço da descoberta ou para o projeto inteiro cobre a descoberta quando tem exatamente o filtro que **Descartar esta métrica** cria, ou nenhum filtro, caso em que não armazena nenhuma métrica do serviço. Uma regra assim sem filtro cobre todas as descobertas nessas métricas.

Uma regra desativada, ou que não limpa nada, nunca conta. A cobertura é calculada de novo depois de cada varredura, então uma regra que você adiciona ou remove manualmente muda o que está marcado como limpo em até uma hora.

## Próximos passos

:::cards
- [Filtros de descarte e regras de limpeza](/docs/telemetry/drop-filters-and-scrub-rules): Cada opção das regras de limpeza, e as regras que você mesmo escreve.
- [Verificações e problemas da Segurança de dados](/docs/data-security/checks-and-issues): As duas verificações de telemetria e as verificações de IA.
- [Fluxos de dados, acesso e residência](/docs/data-security/flows-access-residency): Os provedores de IA e os hosts para os quais os seus serviços enviam dados.
:::
