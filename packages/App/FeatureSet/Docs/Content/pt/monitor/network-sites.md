# Sites de rede (resumo de saúde e tempo de atividade)

Um site de rede é um lugar: uma região, um mercado, um franqueado, um centro de distribuição, uma loja. Os sites se aninham uns dentro dos outros, os dispositivos de rede e os monitores se ligam a eles, e o OneUptime resume a saúde deles ao longo da árvore, para que um único status em uma região responda a "tem alguma coisa errada lá fora?".

Encontre-os em **Rede → Sites**, e em um mapa em **Rede → Mapa**. Esta página define como o status de um site é calculado a partir do que está abaixo dele, o que o tempo de atividade dele significa e como a manutenção programada muda os dois.

:::cards
- [Adicionar um site](#adicionar-um-site): Três etapas, ou um arquivo CSV para um parque inteiro.
- [Colocar monitores em um site](#monitores-em-um-site): O servidor e os caixas de uma loja também contam, não só a rede dela.
- [Definir padrões de monitoramento](#padrões-de-monitoramento): Uma sonda e credenciais para cada dispositivo de um site.
- [Escolher como a saúde é resumida](#como-a-saúde-do-pai-é-calculada): O pior status para uma loja, uma proporção para uma região.
- [Ler o tempo de atividade](#tempo-de-atividade): O que as porcentagens contam, dia a dia.
:::

## Como funciona

```mermaid title="A saúde sobe pela árvore de sites"
flowchart BT
    Devices1["Dispositivos<br/>e monitores<br/>da loja 1"]
    Devices2["Dispositivos<br/>e monitores<br/>da loja 2"]
    Devices3["Dispositivos<br/>e monitores<br/>da loja 3"]
    Store1["Loja 1<br/>pior<br/>status"]
    Store2["Loja 2<br/>pior<br/>status"]
    Store3["Loja 3<br/>pior<br/>status"]
    MarketA["Mercado A<br/>proporção<br/>fora do ar"]
    MarketB["Mercado B<br/>proporção<br/>fora do ar"]
    Region["Região<br/>proporção<br/>fora do ar"]
    Devices1 --> Store1
    Devices2 --> Store2
    Devices3 --> Store3
    Store1 --> MarketA
    Store2 --> MarketA
    Store3 --> MarketB
    MarketA --> Region
    MarketB --> Region
```

O status de cada site vem de todos os dispositivos e monitores da subárvore dele, avaliados pela [política de resumo](#como-a-saúde-do-pai-é-calculada) do próprio site. O tempo de atividade de um site vem da linha do tempo de status dele, e uma [janela de manutenção](#manutenção-programada-para-sites-de-rede) em um site tira do voto acima o que está nele.

## A hierarquia

Os sites formam uma árvore. Cada site tem um **Tipo de site** e, opcionalmente, um site pai. Os tipos de site são a lista do próprio projeto, em **Rede → Configurações → Tipos de site**, e um projeto novo começa com Account Type, Region, Franchisee, Market e Unit, nessa ordem de cima para baixo, mais Data Center e Other. Os tipos formam uma hierarquia própria (**Tipo de site pai**), que decide quais sites podem ser pai de um site. Um tipo marcado como **É o nível de unidade** é o nível folha do seu parque, a loja ou a filial individual: os sites dele contêm dispositivos e monitores, não outros sites.

O tipo, o nome, a descrição, o pai e a localização de um site são editados em um só lugar: o cartão **Configurações do site** na página **Configurações** do site. A visão geral do site os mostra com um link **Editar nas configurações**, e a lista **Sites** adiciona sites, mas não os edita.

Os sites que não contêm nada saem de uma vez: **Excluir sites vazios**, no menu no topo da lista **Sites**, lista cada site sem dispositivos nem monitores (arquivados incluídos), sem sites abaixo dele e sem endpoint, link, regra ou evento de manutenção que o use. Ele nomeia os dez primeiros e, quando você confirma, exclui exatamente os sites listados: um site que recebe um dispositivo ou um monitor nesse meio-tempo é mantido. É para quem pode excluir sites.

O cartão **Hierarquia** no topo da página **Sites** desenha a árvore. Ele fica recolhido até você clicar em **Mostrar a hierarquia**, e continua aberto na próxima vez se você o deixar aberto. Ele lista primeiro os sites do nível superior, cinquenta de cada vez, e os sites filhos de um site quando você o abre. **Pesquisar sites por nome** encontra um site em qualquer lugar da árvore e abre os sites acima dele, e **Ocultar os sites sem dispositivos nem monitores** deixa de fora cada site que não tem nenhum dos dois, nele ou abaixo dele.

Um dispositivo ou um monitor está em um só site por vez. A subárvore de um site é o próprio site mais cada site abaixo dele, e os dispositivos e monitores da subárvore são de onde a saúde dele é resumida, então uma região sem nada próprio ainda tem um status, porque as unidades abaixo dela têm.

> [!NOTE]
> Um resumo é recalculado quando o status de um dispositivo ou de um monitor muda, quando um deles vai para outro site, quando um site muda de lugar na árvore, e por uma passada a cada cinco minutos que pega os casos em que só a passagem do tempo mudou a resposta.

## Adicionar um site

:::steps
### Começar um site novo
Acesse **Rede → Sites** e clique em **Adicionar: Site**.

### Dizer o que o site é
Na etapa **Detalhes do site**, escolha o **Tipo de site** (que tipo de lugar é: uma região, uma loja, um data center) e digite um **Nome**. O **Código do site**, a descrição, o endereço e a latitude e a longitude que posicionam o site no mapa ficam recolhidos em **Mais campos**: preencha agora ou depois. Um código de site é um código curto, como o número de uma loja ou de uma unidade (`1216`); as [regras de nomenclatura](/docs/monitor/network-device-monitor#nomear-dispositivos-pela-sua-convenção-de-nomenclatura) o colocam nos nomes dos dispositivos com `{site.code}`.

### Posicioná-lo na árvore
Na etapa **Hierarquia**, escolha o **Site pai** se o site fica abaixo de outro. Deixe vazio para manter o site no nível mais alto.

### Definir os padrões dele
Na etapa **Padrões de monitoramento**, escolha a [sonda e o perfil de credenciais padrão](#padrões-de-monitoramento) para os dispositivos adicionados ao site, e clique em **Adicionar: Site**.
:::

Na página **Sites filhos** de um site, **Adicionar: Site filho** pede só o tipo e o nome, em uma única página com a localização recolhida, e coloca o novo site abaixo daquele.

### Importar sites de um arquivo CSV

Para trazer um parque inteiro de uma vez, abra o menu no topo da lista **Sites** e clique em **Importar de CSV**. O arquivo precisa de uma linha de cabeçalho; as colunas podem vir em qualquer ordem e os nomes delas não diferenciam maiúsculas de minúsculas:

```csv title="sites.csv"
name,siteType,parentName,address,latitude,longitude
North,Region,,,,
Leeds,Market,North,,,
Store 0660,Unit,Leeds,"1 High Street, Leeds",53.7997,-1.5492
```

- `name` e `siteType` são obrigatórios. `siteType` precisa ser um dos tipos de site do projeto.
- `parentName` indica o site pai, que pode estar no mesmo arquivo: as linhas sem pai, ou com um pai que já existe, entram primeiro, e depois os filhos delas. Deixe vazio para um site de nível mais alto.
- Uma linha cujo pai não é encontrado é ignorada, e os resultados a listam. **Pré-visualizar importação** mostra o que o arquivo vai criar antes de qualquer coisa ser gravada.

## Alterar muitos sites de uma vez

Uma importação de uma organização Meraki adiciona um site para cada uma das suas redes, todos no nível superior. Você não abre um por um: selecione-os na lista **Sites**, marcando linhas ou selecionando todos os sites que os filtros encontram, e abra **Ações em massa**.

| Ação | O que faz |
| --- | --- |
| **Definir o site pai** / **Remover o site pai** | Move cada site selecionado para baixo do site que você escolher, com todos os sites abaixo dele, onde ele conta para a saúde desse site. **Remover o site pai** os move para o nível superior. Um site precisa de um tipo para ficar sob outro, e um site que uma importação Meraki adiciona não tem: quando alguns dos sites selecionados não têm tipo, a caixa de diálogo pede o tipo que eles recebem, e os outros mantêm o seu. |
| **Definir a sonda padrão** / **Remover a sonda padrão** | Define a [sonda padrão](#padrões-de-monitoramento) de cada site selecionado, para os dispositivos adicionados a ele mais tarde. Os dispositivos que já estão nele mantêm as suas sondas. |
| **Adicionar rótulos** / **Remover rótulos** | Os rótulos agrupam os sites para que você possa filtrá-los e selecioná-los juntos. Eles não decidem quem pode ver um site. |
| **Adicionar proprietário** / **Remover proprietário** | Os proprietários de um site são os proprietários do alerta que ele gera quando não está íntegro. A página **Proprietários** de um site os lista. |

Cada ação é uma caixa de diálogo e um salvamento para a seleção inteira, e cada site passa pelas mesmas verificações de uma edição na própria página de Configurações. Quando uma ação termina, ela lista quantos sites mudaram, quais falharam e por quê (um site não pode ir para baixo de si mesmo nem de um site abaixo dele, nem de um site de um tipo que só contém dispositivos), e quais não mudaram e por quê: um site que já estava sob esse pai, ou o site escolhido como pai.

## Monitores em um site

Uma loja é mais do que a rede dela. O servidor sob o balcão, os caixas e o site na web têm cada um o seu monitor: coloque-os no site e o status deles conta ao lado dos dispositivos, para que uma loja cujo roteador responde enquanto o servidor está fora do ar não apareça mais em verde.

| Onde | O que você faz |
| --- | --- |
| A página **Monitores** do site | **Adicionar monitores** coloca no site monitores que você já tem, **Criar monitor** cria um novo ali, e **Remover do site** tira um dele. |
| O monitor | Escolha o **Site de rede** dele em **Mais campos** ao criá-lo, ou depois no cartão **Detalhes do monitor** da visão geral dele. |
| A lista **Monitores** | Selecione monitores e escolha **Definir site de rede** ou **Remover do site de rede** em **Ações em massa**. O filtro **Site de rede** mostra os monitores dos sites que você escolher. |

Um monitor de qualquer tipo pode estar em um site, em um só por vez. Um monitor que só diz se um dispositivo de rede responde não é contado ao lado desse dispositivo, para que uma interrupção valha um só voto: veja [O que vota](#o-que-vota).

A visão geral do site conta os monitores dele em um bloco ao lado dos dispositivos. Clique em quantos estão offline para ver quais são e o que definiu o status deles. A dica do mapa diz o mesmo em uma linha, como "2 dispositivos · 1 de 4 monitores offline". Quem não pode ler monitores vê o status do site sem eles.

As métricas que um monitor grava levam o site dele como `siteId`, `siteName` e `siteCode`, [como as de um dispositivo](/docs/monitor/network-device-monitor#dispositivos-por-site-nos-gráficos), então um gráfico pode reunir as duas.

> [!NOTE]
> **Site de rede** é oferecido nos projetos que usam Rede: os que têm um site ou um dispositivo de rede.

## O mapa

**Rede → Mapa** mostra os seus sites em um mapa, enquadrado onde quer que estejam; clique em um site para entrar nele. Um site com sites abaixo os mostra, no mapa e como um grafo dos enlaces entre eles. Um site sem sites abaixo, mas com dispositivos próprios, ou um site cujo tipo é de nível de unidade, abre a topologia ao vivo desses dispositivos.

A cor de um marcador diz como estão os sites que ele representa:

| Cor | Um site, ou vários próximos uns dos outros | Um grupo, como uma região |
| --- | --- | --- |
| Verde | Todos os sites que têm status estão operacionais. | Todas as unidades que têm status estão operacionais. |
| Âmbar | Pelo menos um está degradado e nenhum está offline. | Algumas unidades estão offline ou degradadas, mas menos da metade está offline. |
| Vermelho | Pelo menos um está offline. | Pelo menos metade das unidades que têm status está offline. |
| Cinza | Nenhum tem status ainda. | Nenhuma unidade tem status ainda. |

Um site ou uma unidade ainda sem status não foi verificado, e isso não é sinal de problema: ele nunca muda a cor de um marcador que também representa outros, e a dica do marcador diz quantos são. O [widget Mapa de rede](/docs/dashboards/widgets#network-map) de um painel colore os marcadores dele da mesma forma, cada um representando os sites próximos uns dos outros.

Um projeto ainda sem sites também tem um mapa: o Map mostra no lugar a topologia dos dispositivos dele, e agrupar os dispositivos em sites os coloca no mapa pela localização.

## Padrões de monitoramento

Um site também é onde você diz, uma única vez, como os dispositivos dele são monitorados. **Editar configurações** no cartão **Configurações do site** tem uma etapa **Padrões de monitoramento** com dois campos:

| Configuração | Efeito |
| --- | --- |
| **Sonda padrão** | A sonda que envia ping aos dispositivos deste site, e faz o walk SNMP deles quando têm credenciais. Um dispositivo criado no site sem sonda própria a assume, e o mesmo vale para um dispositivo movido para o site sem nenhuma. |
| **Perfil de credenciais SNMP padrão** | O [perfil de credenciais](/docs/monitor/network-device-monitor#credenciais-snmp-e-perfis-de-credenciais) com que os dispositivos deste site passam por walk quando nem o dispositivo nem o perfil dele têm credenciais. |

Defina os dois em um site e um dispositivo novo pode ser adicionado ali só com o endereço: ele recebe ping desde a primeira sondagem e walk desde a primeira sondagem.

Os dois se comportam de forma diferente, de propósito:

- A sonda é copiada para o dispositivo quando o dispositivo é criado no site, ou movido para ele. Mudar depois a sonda padrão de um site não move os dispositivos que já têm uma: qual sonda consegue alcançar um dispositivo é um fato da rede, não uma preferência a reescrever em massa a partir de um formulário de site.
- O perfil de credenciais é lido ao vivo, a cada sondagem. Defina um em um site e cada dispositivo sem credenciais desse site começa a passar por walk na próxima sondagem, sem editar nenhum dispositivo; remova-o e eles voltam a receber só ping.

Eles também chegam a profundidades diferentes na árvore:

- A sonda alcança a árvore inteira. Um dispositivo que chega a um site sem sonda padrão assume a do ancestral mais próximo, então uma única sonda definida em uma região cobre cada mercado e cada unidade abaixo dela, e um mercado que indica a sua própria a substitui na subárvore dele.
- O perfil de credenciais só é lido do site do próprio dispositivo. Um dispositivo em uma unidade não assume um perfil definido na região dele, então defina-o nos sites aos quais os dispositivos realmente se ligam.

## Como a saúde do pai é calculada

Cada site escolhe uma de duas políticas de resumo, no cartão **Consolidação da integridade** da página **Configurações** dele (**Política de consolidação**).

### Pior status (padrão)

O pior status que qualquer dispositivo ou monitor da subárvore informa passa a ser o status do site. A gravidade de um status vem da prioridade dele como status de monitor: os status de um projeto novo são Operational (1), Degraded (2) e Offline (3), e mais alto é pior. Um único dispositivo ou monitor offline deixa o site offline, por mais que haja saudáveis ao lado dele.

É a resposta certa para uma unidade. Quatro switches e um firewall em um mesmo prédio não são independentes: um deles apagado é um problema naquele endereço, e tirar a média esconde uma interrupção real.

Normalmente é a resposta errada para uma região acima de quatrocentas lojas. Um switch apagado na loja 12.000 pinta a região inteira de Offline: verdade no sentido mais estrito e inútil em todo sentido prático, porque a região fica vermelha sempre que qualquer loja em qualquer lugar tem um problema, e deixa de dizer qualquer coisa a você.

### Porcentagem fora do ar

O status do site é decidido pela proporção dos dispositivos e monitores da subárvore, contados juntos, que informam e não estão em um status operacional:

| Proporção fora do ar | Status do site |
| --- | --- |
| 0% | Operational |
| Acima de 0%, abaixo do limite | Degraded: o status do projeto que não é nem operacional nem offline, ou Offline quando o projeto não tem nenhum |
| No limite ou acima dele | Offline |

O limite é definido por site, como **Limite de offline (%)**, e é 50 por padrão.

Sem nada fora do ar, o site é Operational por mais baixo que seja o limite: um limite de 0 significa "qualquer coisa fora do ar deixa isto offline", e não "uma região saudável está offline".

### O que vota

As duas políticas concordam aqui, e isso importa mais do que parece:

- Dispositivos arquivados nunca votam. Eles foram desativados: mantêm o site, mas ficam de fora.
- Dispositivos que nunca informaram nada nunca votam. Um dispositivo aguardando a primeira sondagem não é prova de uma interrupção, então fica de fora dos dois lados da proporção, e uma região na metade da implantação é avaliada pela metade que respondeu.
- Um dispositivo que ninguém consulta, porque a sondagem dele está desativada ou ele não tem sonda, também não vota: o que a última sondagem dele viu não diz nada sobre agora. Ele volta a votar depois da primeira sondagem, assim que algo o consultar de novo.
- Um dispositivo consultado pela sonda, o tipo normal, vota com o resultado da última sondagem: acessível por ping ou SNMP, e não há quanto tempo ele teve sucesso pela última vez. Um dispositivo que responde ao ping enquanto o walk SNMP dele falha está acessível e vota assim; o site diz que ele está ativo, e a linha do dispositivo diz **SNMP failing** para que alguém corrija as credenciais.
- Um dispositivo baseado em monitor, um que passou para a substituição por monitor vinculado na página de Configurações dele, vota com o status do monitor vinculado a ele, porque nada o consulta. Sem nada vinculado, ele nunca informou, então não vota.
- Um dispositivo baseado em monitor cujo monitor não é verificado, porque o monitoramento dele está desligado ou ele está arquivado, também não vota: o status desse monitor é só o que a última verificação dele viu. O dispositivo fica **Pendente**, com **Monitoramento desligado** ou **Monitor arquivado** ao lado, até que o monitoramento do monitor seja ligado novamente ou ele seja desarquivado.
- Um monitor do site vota com o próprio status. Um que está arquivado, ou com o monitoramento desligado, não vota: o status dele é só o que a última verificação viu.
- Um monitor que só diz se um dispositivo de rede responde não vota onde esse dispositivo conta, para que uma interrupção valha um só voto. É o monitor vinculado a um dispositivo, um monitor de dispositivo de rede que o vigia, e um monitor de Ping ou de IP adicionado ou criado para ele. Um monitor de uma porta ou de um site na web no mesmo dispositivo vota por si: ele pode estar fora do ar enquanto o dispositivo responde.
- Um monitor coberto por um evento de manutenção em andamento não vota até o evento terminar.

Um monitor de dispositivo de rede em um dispositivo consultado pela sonda não muda como o dispositivo vota. Um monitor com um critério "interface fora do ar, então Offline" carimbaria Offline em um switch que responde a todo ping, e uma única porta apagada deixaria um site inteiro vermelho enquanto cada linha de dispositivo abaixo dele mostra Up: o site discordaria da lista que ele resume. Para um dispositivo consultado, a sondagem é a fonte da saúde dele; o monitor está lá para abrir incidentes.

### Escolher uma política

Um começo razoável para um parque de franquias:

| Nível | Política | Por quê |
| --- | --- | --- |
| Unidade ou loja | Pior status | Um dispositivo ou um monitor fora do ar é um site com problema. |
| Mercado | Porcentagem, limite em torno de 50% | Um mercado com metade das lojas fora do ar está fora do ar. |
| Região | Porcentagem, limite de 25% a 50% | A falha de uma única loja deixa a região em Degraded, não em Offline, e ela passa a Offline quando acontece algo sistêmico. |

A política é definida por site, então você pode dar a política de porcentagem às linhas de região e deixar tudo abaixo delas no padrão.

## Tempo de atividade

Todo site tem uma linha do tempo de status: uma linha por mudança do status resumido dele, aberta quando o status muda e fechada quando ele muda de novo. O tempo de atividade é calculado a partir dela:

- O tempo em um status não marcado como operacional é tempo de inatividade.
- Linhas que se sobrepõem são mescladas, então nenhum segundo conta duas vezes.
- O tempo não coberto por nenhuma linha conta como ativo. A linha do tempo só ganha linhas depois que um resumo rodou, e ausência de evidência não é uma interrupção.
- Uma linha ainda aberta vai até o fim da janela medida.

Degraded não é operacional, então também conta como fora do ar. Com qualquer uma das políticas, portanto, o tempo de atividade de um site é a proporção do tempo em que nada do que informa abaixo dele estava fora do ar: a política muda o status que uma interrupção parcial mostra, Degraded ou Offline, e não se ela conta.

Um site sem nenhuma linha na linha do tempo mostra `—` em vez de 100%: um site que nunca teve nada resumido não está monitorado, não está perfeito.

### Tempo de atividade diário

Ao lado do número de 30 dias, a visão geral de cada site mostra **Tempo de atividade (24h)**, e a página **Linha do tempo de status** dele mostra as últimas 24 horas, 7, 30 e 90 dias, e uma barra por dia para os últimos 30.

Uma média de 30 dias não consegue mostrar um dia ruim. Um dia inteiro de interrupção em uma janela de 30 dias custa 3,3 pontos, então um site que ficou apagado durante uma terça-feira inteira ainda informa 96,7% no mês, um número que parece arredondamento. As barras diárias colocam os mesmos dados onde um dia ruim é uma barra ruim.

Os dias são fatias móveis de 24 horas que terminam agora, e não dias do calendário: os dispositivos, quem está olhando e o servidor podem estar cada um em um fuso horário diferente, e não existe um único "dia" com que todos concordariam.

### O tempo de atividade do pai não é a média do tempo de atividade dos filhos

O tempo de atividade de um pai vem da linha do tempo do próprio pai, produzida pela política de resumo dele, e não da média das porcentagens dos filhos.

Uma média sobre os filhos dá à loja com dois dispositivos o mesmo peso de um centro de distribuição com duzentos. A linha do tempo do próprio pai dá, em vez disso, uma leitura que se pode enunciar em uma frase: a proporção do tempo em que absolutamente nada na região estava fora do ar. Ela é rigorosa de propósito, então, em uma região grande, leia-a junto com as barras diárias, e com o status, que diz se uma interrupção parcial foi Degraded ou Offline.

## Manutenção programada para sites de rede

Ligue sites a um evento de manutenção em **Outros recursos afetados**, na etapa **Recursos afetados** do evento, como faria com um host. A página **Manutenção programada** de um site lista os eventos ligados a ele, e o **Criar evento de manutenção** dela abre o formulário com o site já escolhido.

Uma janela em um pai cobre tudo abaixo dele: uma janela em uma região cobre cada mercado e cada unidade dela, incluindo sites criados depois de a janela ser agendada, então uma troca de operadora regional não precisa listar quatrocentas lojas.

A cobertura só desce. Uma janela em uma unidade não coloca a região dela em manutenção: espera-se que a região continue ativa, e uma falha real em outra unidade nas mesmas horas continua contando contra ela.

### O que uma janela de manutenção muda

| Durante a janela | O que acontece |
| --- | --- |
| O status ao vivo do site | Não muda. Uma unidade desligada para um trabalho planejado continua aparecendo como Offline no mapa e na árvore, com um selo "Em manutenção" ao lado: quem olha precisa saber que ela está desligada. |
| O tempo de atividade do site | A janela é retirada tanto do tempo de inatividade quanto do período medido. Duas horas de manutenção deixam o dia com 22 horas, e nada dentro dessas duas horas conta para um lado ou para o outro. |
| O resumo de saúde dos ancestrais dele | Os dispositivos e monitores da subárvore em manutenção param de votar, então a região não fica vermelha por uma troca que estava no calendário. |
| O tempo de atividade dos ancestrais dele | Não é afetado, sem nada a corrigir, porque a interrupção planejada nunca chegou às linhas do tempo deles. |

Essa última linha é o motivo pelo qual os ancestrais são tratados retendo votos, e não retirando a janela do tempo de atividade deles: retirá-la do período da região também apagaria uma falha real em outro ponto da região nas mesmas horas.

O tempo de atividade é corrigido com o início e o fim declarados do evento, e não com o momento em que um processo o moveu entre estados, então o número pode ser conferido à mão contra o calendário. Um dia que cai inteiro dentro de uma janela é desenhado como manutenção nas barras diárias em vez de como um dia perfeito, e não acrescenta nada à média.

### Interação com os monitores

Ligar um monitor ao mesmo evento continua fazendo o que sempre fez: o monitoramento ativo desse monitor pausa durante a janela, e ele não vota no site dele até o evento terminar. As duas coisas são independentes: ligue o site para mantê-lo fora do resumo e do tempo de atividade dele, e ligue os monitores para que parem de alertar. Uma janela só no site não pausa os monitores que estão nele.

## Alertas em um site

O cartão **Alertas** na página **Configurações** de um site tem **Alertar quando não estiver íntegro**: um alerta é aberto quando o resumo do site passa para um status que não é operacional, e se resolve sozinho quando o site se recupera. **Severidade do alerta** define a severidade dele; deixado em branco, é a mais grave do projeto. Os proprietários do site, na página **Proprietários** dele, são os proprietários do alerta.

Ele só alerta na mudança: ativá-lo em um site que já não está saudável arma a próxima mudança em vez de alertar sobre o passado. Degraded não é operacional, então um site com a política de porcentagem alerta assim que um dos dispositivos ou monitores que informam fica fora do ar, como faz um site com a política do pior status; o alerta continua aberto, sem um segundo, enquanto o site passa entre Degraded e Offline, e o título dele indica o status a que o site chegou primeiro.

Quando nada em um site informa mais um status, porque a sondagem dos dispositivos dele está desativada, eles não têm sonda, os monitores do site ou os que estão por trás dos dispositivos dele estão com o monitoramento desligado, estão arquivados ou foram excluídos, ou tudo foi movido para outros sites, o site volta a não ter status em vez de manter o último, e o alerta aberto dele é resolvido com esse motivo como causa. Um dispositivo ou um monitor que volta a informar um problema abre um novo alerta. Excluir um site também resolve o alerta aberto dele.

## Solução de problemas

:::details Uma região está sempre vermelha
O site está na política do pior status, então um único dispositivo ou monitor offline em qualquer ponto abaixo dele o deixa offline. Mude a região para **Porcentagem fora do ar** no cartão **Consolidação da integridade** dela, com um limite que corresponda a quanto da região precisa estar fora do ar para você considerá-la fora do ar.
:::

:::details Um site mostra — em vez de um tempo de atividade
Nenhum resumo jamais rodou para o site, então ele não tem linhas na linha do tempo: não está monitorado, não está perfeito. Adicione dispositivos ou monitores ao site, ou aos sites abaixo dele, e o próximo resumo começa a linha do tempo dele.
:::

:::details Um dispositivo não conta para o seu site
Dispositivos arquivados, e dispositivos que ainda não informaram, nunca votam. Um dispositivo baseado em monitor sem monitor vinculado também nunca informou. Confira o status do dispositivo: um dispositivo **Pendente** começa a votar depois da primeira sondagem. Um com **Monitoramento desligado** ou **Monitor arquivado** ao lado volta a votar assim que o monitoramento do monitor dele é ligado novamente ou ele é desarquivado. Um com **Consulta desativada** ou **Nenhuma sonda** ao lado volta a votar depois da primeira sondagem, assim que a sondagem dele é ativada de novo ou ele tem uma sonda.
:::

:::details Um monitor não conta para o seu site
Um monitor arquivado, um com o monitoramento desligado e um coberto por um evento de manutenção em andamento não votam. Também não vota um monitor que só diz se um dispositivo de rede responde, onde esse dispositivo conta por si: [O que vota](#o-que-vota) diz quais são.
:::

:::details Um site não tem mais status
Nada no site informa um status: os dispositivos dele estão com a sondagem desativada ou sem sonda, os monitores do site ou os que estão por trás dos dispositivos dele estão com o monitoramento desligado, estão arquivados ou foram excluídos, ou tudo foi movido para outros sites, então o último status do site foi removido e o alerta dele, resolvido. Ative de novo a sondagem desses dispositivos, atribua uma sonda a eles, ou ligue novamente o monitoramento desses monitores ou desarquive-os, e o status do site volta a ser calculado.
:::

:::details O alerta de um site não disparou
**Alertar quando não estiver íntegro** dispara em uma mudança de um status operacional para qualquer outro, então um site que já não estava saudável quando você o ativou alerta na próxima mudança, depois de se recuperar. Confira também se o que está nele vota: dispositivos e monitores arquivados, dispositivos aguardando a primeira sondagem, dispositivos que ninguém consulta e monitores com o monitoramento desligado nunca votam, e nada do que está em um site em manutenção vota nos resumos acima dele.
:::

## Próximos passos

:::cards
- [Monitor de dispositivos de rede](/docs/monitor/network-device-monitor): Adicione, consulte e receba alertas sobre os dispositivos ligados a estes sites.
- [Dispositivos por site nos gráficos](/docs/monitor/network-device-monitor#dispositivos-por-site-nos-gráficos): Compare a latência, a perda de pacotes ou o tráfego das portas entre os seus sites.
- [Tráfego de rede](/docs/monitor/network-traffic): Veja o tráfego de um site a partir dos registros de fluxo dos dispositivos dele.
- [Inventário](/docs/inventory/overview): Os dispositivos de rede ao lado de todos os seus outros ativos.
:::
