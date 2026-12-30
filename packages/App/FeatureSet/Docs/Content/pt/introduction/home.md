# Página inicial e atalhos

O Início é a primeira página que você vê em um projeto. Ele mostra num relance se algo precisa de você agora, e guia um projeto novo pela primeira configuração. Esta página explica o que o Início mostra, como encontrar qualquer produto, página ou ação no painel, e os atalhos de teclado que poupam idas e vindas pelos menus.

:::cards
- [O que o Início mostra](#o-que-o-início-mostra): Se algo está errado, o que precisa de você, o que o projeto contém e todos os produtos.
- [Encontrar o caminho](#encontrar-o-caminho): O menu Produtos e as barras no topo de cada página.
- [Pesquisar](#pesquisar-uma-página-uma-configuração-ou-uma-ação): Encontrar qualquer página, configuração ou ação digitando o nome.
- [Atalhos de teclado](#atalhos-de-teclado): Ir ao Início, aos Monitores ou aos Incidentes com duas teclas.
:::

## O que o Início mostra

Abra **Início** na barra do topo, ou pressione `g` e depois `h` de qualquer lugar. O Início é a visão geral do seu projeto, uma única página sem menu lateral. De cima para baixo, ele mostra:

1. Uma caixa de pesquisa, com **Declarar incidente** e **Criar** ao lado.
2. Uma faixa que diz se algo está errado, com cinco números que contam o que precisa de atenção.
3. **Boas-vindas ao OneUptime 👋**, uma lista para um projeto novo, até que esteja concluída, e depois **Mais para configurar** enquanto restar algo.
4. **Requer atenção**, cada problema aberto neste momento, pelo nome.
5. **Seu projeto**, do que o projeto é feito, e **Próximas manutenções** quando houver alguma programada.
6. **Explore o OneUptime**, todos os produtos, uma categoria por vez.

Enquanto a lista **Boas-vindas ao OneUptime 👋** de um projeto novo aparece, ela ocupa todo o Início: a primeira coisa que você vê é o que fazer primeiro. Um incidente aberto, ou qualquer outra coisa que precise de alguém, continua aparecendo acima dela. Oculte a lista, ou conclua-a, e o resto do Início volta.

### Pesquisar e criar

A caixa de pesquisa abre a pesquisa, assim como `Mod` + `K`: digite o nome de qualquer página, monitor, incidente, alerta, página de status ou política de plantão. Veja [Pesquisar](#pesquisar-uma-página-uma-configuração-ou-uma-ação). **Declarar incidente** abre o formulário que declara um incidente. **Criar** oferece **Criar monitor**, **Agendar manutenção** e **Criar anúncio**. Cada um só aparece para quem tem permissão para usá-lo.

### A manchete

A faixa do topo diz em palavras como estão as coisas. O que há de mais urgente em aberto decide, e dá à faixa a sua cor:

| Quando | O Início diz |
| --- | --- |
| Um incidente está aberto | **Seus usuários estão sendo afetados**, em vermelho |
| Nenhum incidente está aberto, mas há alertas abertos, monitores que não estão operacionais ou SLOs em risco | **Algo precisa de atenção**, em âmbar |
| Nada está errado e há manutenção em andamento | **Manutenção em andamento** |
| Há monitores em execução e nada está aberto | **Todos os sistemas estão operacionais** |
| O projeto ainda não tem monitores | **Nada está sendo monitorado ainda** |

Ao lado, o Início diz quando leu o projeto pela última vez, e **Atualizar** o lê de novo. O Início também acompanha o que conta à medida que muda: quando um incidente, alerta, monitor, evento de manutenção ou SLO é criado, alterado ou excluído, a linha, os números, **Requer atenção** e **Próximas manutenções** se atualizam sem recarregar: em segundos após uma mudança e, enquanto as mudanças continuarem chegando, com no máximo meio minuto de atraso. Quantos monitores e SLOs o projeto tem se atualiza em até cinco minutos, e na hora para o primeiro. Quando você volta a uma aba do Início depois de um minuto ou mais, ele se atualiza sozinho.

Enquanto nada está sendo monitorado, a linha termina com o botão **Crie seu primeiro monitor**, que abre a configuração guiada **Saber quando meu site ou API cair**, a menos que a lista abaixo já ofereça essa etapa. Só quem tem permissão para criar monitores o vê.

### Os cinco números

Ao lado da manchete, cada número conta algo e abre a lista por trás dele, no produto a que ela pertence. Um número acima de zero aparece em cores, e um zero, em cinza.

| Número | O que conta | Abre |
| --- | --- | --- |
| **Incidentes ativos** | Incidentes não resolvidos | **Incidentes → Incidentes ativos** |
| **Alertas ativos** | Alertas não resolvidos | **Alertas → Alertas ativos** |
| **Monitores não operacionais** | Monitores cujo status não é operacional. Monitores arquivados, e monitores com o monitoramento desligado, não entram. | **Monitores → Não operacional** |
| **Manutenção em andamento** | Eventos de manutenção em andamento | **Manutenção programada → Eventos de manutenção em andamento** |
| **SLOs em risco** | SLOs ativados que estão em risco ou esgotaram o orçamento de erro | **SLOs** |

Enquanto algum SLO estiver em risco, **SLOs em risco** abre a lista **SLOs** filtrada para esses SLOs. Um projeto sem monitores vê **Nenhum monitor ainda**, e um sem SLOs vê **Nenhum SLO ainda**: um projeto vazio não é o mesmo que um projeto saudável. Esses dois abrem então as listas **Monitores** e **SLOs**, onde você cria um.

### Filtrar o Início por proprietário

Quando várias equipes compartilham um projeto, o chip **Proprietário** acima da manchete limita o Início ao trabalho das pessoas e equipes que você escolher. É o mesmo chip das listas de incidentes, alertas, monitores, manutenções programadas e SLOs, e funciona da mesma forma: o que qualquer um deles possui, o que nenhum deles possui, o que não tem proprietário ou o que tem algum proprietário. A propriedade é direta: os registros de uma equipe são aqueles de que a equipe é proprietária, não aqueles de que apenas os seus membros são. **Eu** e **Minhas equipes** vêm primeiro nele, como em toda lista: escolha **Minhas equipes** para ver o que é das equipes das quais você é membro. Um link os mantém como estão, então quem o abre vê o que é seu.

Enquanto o Início está filtrado, a manchete, os cinco números, **Requer atenção** e **Próximas manutenções** contam apenas o que corresponde, e a linha abaixo da manchete diz isso. Eles continuam sendo atualizados quando algo muda, inclusive quando alguém adiciona um proprietário a um incidente ou alerta, ou remove um. Cada número e **Mostrar todos** abrem a sua lista com o mesmo chip **Proprietário**, então a lista mostra o que o Início contou. Quando nada em aberto corresponde, a manchete diz **Nada em aberto corresponde ao filtro de proprietário**. **Seu projeto** e **Explore o OneUptime** continuam mostrando o projeto inteiro, assim como a quantidade de monitores e SLOs que distingue um projeto vazio de um saudável. Casos de segurança, execuções de playbook, problemas de dados, exceções e insights de IA não têm proprietários, então **Requer atenção** os deixa de fora enquanto o Início está filtrado, e **Configuração** também. O filtro nunca mostra mais do que você podia ver antes: um incidente privado continua aparecendo apenas para as pessoas que podem vê-lo.

O filtro fica no endereço da página: salve nos favoritos ou compartilhe um Início filtrado, ou abra uma lista a partir dele e volte, e o Início continua filtrado. O Início também se lembra dele para você: ele continua definido na próxima vez que você abrir o Início. **Limpar tudo** mostra o projeto inteiro de novo. O chip é oferecido a quem pode ver quem é proprietário de incidentes, alertas, monitores, manutenções programadas e SLOs. Para os demais, o Início não tem o chip, e um link para um Início filtrado mostra o projeto inteiro.

### A lista de boas-vindas

Na primeira vez que um Proprietário do projeto ou um Administrador do projeto abre o Início de um projeto novo, o cartão o cumprimenta pelo primeiro nome e pergunta **O que você quer fazer primeiro?** Escolha um ou mais objetivos, como **Saber quando meu site ou API cair**, e clique em **Continuar**: a lista passa a ter as etapas de que esses objetivos precisam. Enquanto você escolhe, ela diz quantas etapas são e quanto tempo levam, mais ou menos. **Só estou dando uma olhada** leva você direto ao resto do Início e deixa uma linha para mostrar a lista de novo. Para responder de novo depois, clique em **Alterar** na lista. Um projeto que já usa monitores, telemetria ou plantão não é perguntado.

Cada etapa se marca sozinha quando a coisa funciona, não quando um registro existe, e todos que configuram o projeto veem a mesma lista, em todos os dispositivos:

| Etapa | Concluída quando | Abre |
| --- | --- | --- |
| **Importe da sua ferramenta atual** | Uma importação de outra ferramenta termina. | **Importar de outra ferramenta** |
| **Crie seu primeiro monitor** | Chega a primeira verificação. | A configuração guiada **Saber quando meu site ou API cair**, ou a lista **Monitores** para quem não pode criar monitores. |
| **Conecte um servidor ou cluster** | Chegam as primeiras métricas. | A configuração guiada **Conecte seus servidores, Kubernetes ou nuvem** |
| **Envie seus primeiros logs, métricas ou traces** | Chegam os primeiros logs, métricas, traces, exceções ou perfis do projeto. | A configuração guiada **Enviar registros, métricas e traços e receber alertas** |
| **Configure uma política de plantão** | Um acionamento de teste é reconhecido, um acionamento alcança alguém, ou uma regra de plantão ou um monitor executa uma política que pode alcançar alguém. | A configuração guiada **Acionar a pessoa certa quando algo quebrar** |
| **Publique uma página de status** | Uma página de status mostra um monitor. | A configuração guiada **Publique uma página de status**, ou a lista **Páginas de status** para quem não pode criar páginas de status. |
| **Convide sua equipe** | Alguém aceita seu convite. | **Usuários** |

A etapa a fazer primeiro é marcada com **Próxima etapa**. No plano Free do OneUptime Cloud, que tem uma pessoa, **Convide sua equipe** diz que precisa do plano Growth e abre **Cobrança**. Em um servidor auto-hospedado que ainda não está configurado, seus administradores veem, em vez disso, o cartão do próprio servidor acima da lista, com **Concluir a configuração**, que abre o painel de administração.

Cada etapa diz quanto tempo leva, mais ou menos, a lista diz quanto tempo falta, e a próxima etapa tem seu próprio botão **Iniciar**.

Uma etapa cujo registro existe, mas ainda não funciona, diz o porquê logo abaixo, com as palavras de **Saúde da configuração**: uma página de status que não mostra nenhum monitor, um monitor que nada verifica, uma política de plantão que nada executa ou que não alcança ninguém, um convite que ninguém aceitou. A etapa então abre a página que corrige isso e, quando é a próxima, o botão dela diz a correção, como **Adicionar monitores**.

Depois que **Configure uma política de plantão** estiver marcada, e enquanto só o e-mail puder acionar você, **Ser acionado por SMS ou ligação telefônica** fica abaixo dela: abre a configuração guiada **Acionar a pessoa certa quando algo quebrar**, para adicionar seu telefone ou o app móvel. Só quem pode criar políticas de plantão o vê.

Uma configuração guiada faz todo o trabalho em uma só página, uma etapa de cada vez, e termina com o que configurou e o que fazer em seguida. Para abri-la de novo mais tarde, pesquise pelo nome dela.

Ao lado das etapas, uma configuração guiada lista o que ela configura, marcado à medida que você avança, e diz quanto tempo leva, mais ou menos.

Abaixo das etapas, uma linha abre **Como o OneUptime funciona**: tudo o que o OneUptime faz, e como tudo se encaixa.

```mermaid title="Quando a lista de boas-vindas aparece"
flowchart TB
    open["O Início abre"] --> answered{"Objetivos escolhidos<br/>ou pulados?"}
    answered -->|"Não"| question["O que você quer<br/>fazer primeiro?"]
    answered -->|"Sim"| hidden{"Ocultada<br/>por você?"}
    hidden -->|"Sim"| line["Uma linha para<br/>mostrá-la de novo"]
    hidden -->|"Não"| done{"Todas as etapas<br/>concluídas?"}
    done -->|"Sim"| gone["Mais para configurar,<br/>enquanto restar algo"]
    done -->|"Não"| shown["A lista, com<br/>as etapas restantes"]
```

A lista some para todos quando todas as etapas estão concluídas. Para ocultá-la antes, clique em **Ocultar**: ela fica oculta só para você, em todos os dispositivos, e fica uma linha com **Mostrar** e **Como o OneUptime funciona**. Quem foi convidado ao projeto como membro não vê a lista. **Como o OneUptime funciona** continua a um clique, em qualquer projeto: abra-o em **Ajuda** ou com o botão ao lado de **Explore o OneUptime**.

Quando a lista é concluída, **Mais para configurar** ocupa o lugar dela abaixo da manchete, como um cartão entre os outros: as etapas essenciais que seus objetivos não trouxeram, como uma página de status e sua equipe, cada uma até funcionar, com **Ser acionado por SMS ou ligação telefônica** primeiro enquanto só o e-mail puder acionar você. O **Ocultar** dele o oculta para você, sem deixar nenhuma linha.

**Como o OneUptime funciona** abre em **Como tudo se encaixa**: as quatro etapas pelas quais um problema passa, **Detectar**, **Responder**, **Comunicar** e **Melhorar**, cada uma com os produtos que a realizam. Depois vêm as categorias do menu **Produtos**, cada uma com seus produtos e para que serve cada um: escolha uma, ou passe para a próxima com as setas do teclado ou **Próximo**. Clique em um produto para abri-lo. Os produtos que seu projeto oculta ficam de fora.

### Requer atenção

**Requer atenção** lista, pelo nome, o que os números contam: os incidentes abertos, os alertas abertos, os monitores que não estão operacionais, os SLOs em risco e as manutenções em andamento, os mais urgentes primeiro. Para os produtos que o seu projeto usa, também lista os casos de segurança abertos, as execuções de playbook aguardando aprovação, os problemas abertos de segurança e de observabilidade de dados, as exceções não resolvidas e os novos insights de IA. Cada linha mostra a severidade ou o status, diz quando um incidente ou alerta começou e quando a manutenção termina, e abre o registro. Cada tipo mostra até cinco, com **Mostrar todos** para o resto, que abre a mesma lista que o seu número. Quando nada está aberto, diz **Nada precisa da sua atenção**.

Entre os incidentes e os alertas, o que ninguém confirmou ainda vem primeiro, em negrito, como um e-mail não lido. Assim que alguém assume, a linha fica discreta. As linhas de incidentes, alertas, monitores, SLOs e manutenções também dizem de quem são, ou **Sem proprietário**. **Com você** marca o que cabe a você olhar: você ou uma das suas equipes é proprietária, você tem uma função nisso ou está de plantão em uma política de plantão que é acionada.

### Saúde da configuração

Quando algo na configuração do projeto impediria que as pessoas fossem avisadas, **Requer atenção** termina com **Configuração**: quantas coisas precisam de uma olhada. Ela abre **Saúde da configuração**, que começa com uma linha na cor da descoberta mais grave: quantos problemas impediriam que as pessoas fossem avisadas, quantos itens vale corrigir, ou **Nada para corrigir**. Abaixo dela, a página lista o que está mal configurado, o mais grave primeiro, em **Os acionamentos não chegarão**, **Vale corrigir** e **Sugestões**: um monitor que não aciona ninguém, uma política de plantão que nada executa, uma pessoa que não pode ser acionada, SMS desativado, um agendamento de plantão sem ninguém de plantão, uma página de status que não mostra nenhum monitor, um domínio personalizado cujo certificado SSL não pôde ser emitido, uma chave de ingestão com a qual nenhum dado chegou. Cada descoberta diz em uma frase o que está errado, com os nomes dos seus monitores, políticas e pessoas em negrito, os monitores ou políticas que ela afeta depois de **Afeta**, e logo abaixo o botão que abre a correção. Duas podem ser corrigidas ali mesmo, depois que uma caixa de diálogo diz exatamente o que vai mudar: **Ativar SMS** (ou as chamadas telefônicas, o WhatsApp ou o Telegram), para quem pode ativá-lo, e **Criar regra de plantão**, que aciona a política de plantão que você escolher para um monitor que não acionava ninguém. As descobertas de um monitor são as falhas que o cartão **Quando cair** dele aponta, e uma política de plantão que nada executa, ou um domínio personalizado que não abre sua página de status, também avisa no topo da página da política ou da página de status. Cada proprietário que, segundo o cartão, o e-mail de criação nunca alcança também é uma descoberta que vale corrigir, com a mesma página para resolver. A configuração do Twilio ou o servidor de e-mail do próprio projeto cujas mensagens falham é uma descoberta de que os acionamentos não chegarão, com desde quando falha e, para Proprietários do projeto e Administradores do projeto, o que o Twilio ou o servidor de e-mail disse em **Detalhes**: **Abrir a configuração do Twilio** ou **Abrir Configurações SMTP Personalizadas** abre a tabela dela. Uma conexão do Slack ou do Microsoft Teams que recusa as publicações do OneUptime, como um app desinstalado do Slack, é uma descoberta de que os acionamentos não chegarão, e uma regra de notificação cujo canal recusa as publicações dela, como um canal arquivado, vale corrigir: cada uma diz desde quando e, para quem pode ler a conexão ou a regra, o que o Slack ou o Microsoft Teams disse em **Detalhes**. **Conectar de novo** abre a página do espaço de trabalho, e **Abrir Regras de notificação**, as regras de notificação do projeto. Um host, cluster Kubernetes ou host Docker que envia dados ao OneUptime sem que nenhum monitor alerte sobre ele é uma sugestão à parte: **Adicionar monitores** abre suas **Recomendações**, onde os monitores recomendados são criados para ele, ou para todos do seu tipo de uma vez. Uma descoberta que sua equipe deixa assim de propósito pode ser dispensada com um motivo, para todos, e restaurada em **Dispensado**. A pesquisa encontra a página como **Saúde da configuração**, e Pergunte à IA responde "minha configuração está OK?" a partir dela.

### Seu projeto

**Seu projeto** conta os **Monitores**, as **Páginas de status**, as **Políticas de plantão**, os **SLOs**, os **Serviços**, os **Painéis** e os **Fluxos de trabalho** do projeto, sem contar os arquivados. Cada linha abre a sua lista. Quando o projeto não tem nenhum item de um tipo, a linha mostra **Configurar** em vez de um número.

**Próximas manutenções** lista as três próximas janelas de manutenção programada, a mais próxima primeiro. Não aparece quando não há nada programado.

### Explore o OneUptime

**Explore o OneUptime** mostra os produtos do menu **Produtos** uma categoria por vez, começando pelos essenciais. Cada produto diz para que serve e abre quando você clica nele. Os produtos que o seu projeto oculta ficam na última aba, **Mais produtos**, com uma nota de que continuam funcionando.

## Encontrar o caminho

Tudo no OneUptime fica em **Produtos**, na barra do topo. O menu lista seus grupos como as linhas de uma única lista, e sempre abre com o primeiro deles, os essenciais, expandido: Monitores, Incidentes, Alertas, Plantão, Páginas de status, Manutenção programada e SLOs. Cada um dos outros grupos (Observabilidade, Segurança, IA e código, Recursos, Infraestrutura, Nuvem, Painéis e automação e Configurações) fica recolhido em uma linha da mesma lista. Cada linha nomeia os produtos do grupo e diz quantos são. Clique em uma linha para expandi-la ou recolhê-la, ou chegue até ela com as setas e pressione **Enter**.

- **A pesquisa encontra tudo.** Digite na caixa de pesquisa do menu para encontrar qualquer produto pelo nome, pelo que ele faz ou por uma palavra conhecida como `k8s` ou `RUM`. A pesquisa procura também dentro dos grupos recolhidos.
- **Você começa onde está.** O grupo da página em que você está se expande sozinho, e os produtos que você abriu recentemente aparecem no topo.
- **Suas escolhas ficam.** O menu lembra, no seu navegador, quais dos outros grupos você expandiu ou recolheu. Os essenciais voltam a ficar expandidos cada vez que você abre o menu, mesmo que você os tenha recolhido.
- **No celular**, o botão do menu lista os produtos do mesmo jeito: os essenciais expandidos no topo, e cada um dos outros grupos como uma linha que abre com um toque.
- **Produtos que o projeto não usa.** Um Proprietário do projeto ou um Administrador do projeto pode ocultá-los em **Configurações do projeto → Básico → Produtos**. Um produto oculto vai para **Mais produtos**, a última linha do menu: a pesquisa ainda o encontra, suas páginas continuam funcionando e seus dados continuam chegando. Quando um deles começa a receber dados, o Início avisa quem pode mostrá-lo de novo.
- **Fixar.** Mantenha um produto na barra superior, ao lado de **Início** e **Produtos**: toque no alfinete do cartão dele no menu, ou em **Fixar** ao lado do título da página dele. Você pode fixar cinco, e eles acompanham você em qualquer navegador. No celular, seus produtos fixados vêm primeiro no menu.
- **O que está em uso.** Em cada grupo, exceto os essenciais e as configurações, os produtos que o seu projeto usa vêm primeiro, e um que você ainda não configurou diz **Não configurado**. No OneUptime Cloud, um produto que o seu plano não inclui nomeia o plano que o inclui.

### As barras do topo

Duas barras atravessam o topo de cada página.

| Onde | O que há |
| --- | --- |
| Canto superior esquerdo | O seletor de projetos: trocar para outro dos seus projetos, ou criar um novo. |
| Canto superior direito | **Pesquisar** e **Pergunte à IA**, **De plantão** enquanto você está de plantão, o sino de notificações com [o que aguarda você](#o-que-o-sino-conta), **Ajuda**, e sua foto, que abre o menu da sua [conta](/docs/introduction/your-account). |
| Abaixo delas | **Início** e **Produtos** à esquerda, **Configurações do usuário** à direita: como o OneUptime contata você neste projeto. |

**Ajuda** começa pelo que ajuda a aprender: **Início rápido**, **Como o OneUptime funciona**, **Glossário** e esta documentação (**Documentação**). Abaixo ficam a lista **Atalhos de teclado** e o suporte por e-mail e no Slack. Em um tablet ou em uma janela estreita, **Pergunte à IA** sai para ganhar espaço: ela está entre as ações de **Pesquisar**. Em um celular, **Pesquisar** e **Ajuda** passam para o topo da lista do botão de menu, **Ajuda** logo abaixo de **Pesquisar**; o sino e sua foto ficam.

Uma palavra com uma linha pontilhada embaixo, como **Sondas** no formulário de um novo monitor, diz o que significa quando você aponta para ela, chega a ela com Tab ou toca nela. O **Ler mais** dela abre a palavra no [Glossário](/docs/introduction/glossary).

### O que o sino conta

O sino conta os incidentes, alertas e episódios que ninguém confirmou ainda, em todos os projetos de que você faz parte, e separa os seus dos de todos os outros.

| No sino | O que significa |
| --- | --- |
| Um número vermelho | Tantos aguardam você: você ou uma das suas equipes é proprietária deles ou do episódio em que estão, você tem uma [função de incidente](/docs/incidents/settings#funções-de-incidente) neles, ou você está de turno em uma política de plantão que eles acionam. Um que não é de ninguém e não aciona ninguém aguarda todos, então também está no seu número. |
| Um ponto | Nada aguarda você, mas outros têm algo para confirmar, ou há algo em aberto em um produto que você usa. |
| Nada | Não resta nada para confirmar. |

Clique no sino para ver o que há por trás do número: **Aguardando você**, depois **Aguardando outras pessoas**. Cada linha abre a lista de exatamente o que ela contou, em todos os seus projetos: **Incidentes ativos**, **Alertas ativos** ou a lista dos episódios deles. Lá, **Todos**, **Não confirmado**, **Aguardando você** e **Aguardando outras pessoas** estão a um clique um do outro. O que alguém confirma sai do sino em segundos, e continua na lista até ser resolvido.

O sino também traz seus convites pendentes e, em **Neste projeto**, o que está em aberto nos produtos que você usa, como exceções não resolvidas. Nada disso entra no número vermelho.

### Páginas e listas

Acima do título de cada página, uma trilha como *Projeto › Docker › Configurações › Regras de proprietário* diz onde a página está. Cada passo antes do último abre a sua página.

- **As listas se mantêm atualizadas sozinhas.** Quando um incidente, alerta, monitor ou evento de manutenção é criado, alterado ou excluído em qualquer lugar, as listas de incidentes, alertas, episódios, monitores e eventos de manutenção o mostram em segundos, sem recarregar, e o mesmo fazem as contagens ao lado delas nos menus laterais. As contagens do sino, e as listas **Incidentes ativos**, **Alertas ativos**, **Episódios de incidente ativos** e **Episódios de alerta ativos**, acompanham todos os projetos de que você faz parte, não só o que está aberto. Enquanto você está no meio de algo em uma lista, como linhas marcadas ou uma caixa de diálogo aberta, ela espera e se atualiza quando você termina.
- **No celular, os chips de filtro se recolhem** atrás de **Filtro**, para que a lista comece mais acima. Os chips que você definiu continuam à vista, com **Limpar tudo**. Toque em **Filtro** para ver todos os chips, e de novo para recolhê-los.
- **As listas se lembram dos seus filtros.** O Início e as listas de incidentes, alertas, seus episódios, monitores, políticas de plantão, agendamentos de plantão e políticas de chamadas recebidas abrem com os últimos filtros que você definiu nelas, próprios de cada projeto. Os chips mostram o que está definido, e **Limpar tudo** limpa também para a próxima vez. Um link que define filtros próprios mostra esses e deixa os seus como estavam. Eles ficam neste navegador até você encerrar a sessão. Uma busca não é lembrada.
- **Eu** e **Minhas equipes** vêm primeiro no filtro **Proprietário** de toda lista com proprietários, como incidentes, alertas, monitores e políticas de plantão: **Eu** encontra o que é seu, e **Minhas equipes** o que é das equipes das quais você é membro. Um link ou uma visualização salva os mantém como estão, então quem o abre vê o que é seu, e **Minhas equipes** acompanha você conforme entra em equipes e sai delas. Enquanto você não estiver em nenhuma equipe, **Minhas equipes** não é oferecido.
- A opção **Colunas** no menu **⋯** de uma lista escolhe quais colunas a lista mostra e em que ordem, e as guarda para você neste navegador. Um Proprietário do projeto ou um Administrador do projeto também pode marcar ali **Mostrar estas colunas a todos neste projeto**: quem não escolheu as próprias colunas para essa lista vê essas, e **Redefinir para o padrão do projeto** volta as suas para elas.
- A opção **Linhas compactas**, no mesmo menu, deixa mais baixas as linhas de todas as listas, então uma lista longa mostra cerca de um quinto a mais delas. A escolha fica guardada neste navegador.
- **Criado por** e **Criado** dizem quem criou cada registro de uma lista, e quando. São mais duas colunas em **Colunas**, desativadas até você ativá-las, em toda lista de coisas que as pessoas criam, como monitores, páginas de status e fluxos de trabalho. **Criado por** nomeia a pessoa, a chave de API ou o fluxo de trabalho, ou o **OneUptime** para o que ele mesmo adicionou. Uma lista com o botão **Filtro** filtra também por **Criado por**, até por alguém que saiu do projeto.
- **No celular, ou em um cartão estreito demais para as suas linhas, uma lista aparece como cartões, um por linha.** A faixa acima deles diz em que ordem estão, como **Ordenado por Nome**: toque nela para escolher a coluna da ordenação, e **Crescente** ou **Decrescente**.
- **As páginas de um incidente começam pelo número dele.** O título, o passo dele na trilha e a aba do navegador mostram `INC-42 Checkout is down`, assim como as caixas de diálogo que o nomeiam, para que incidentes com o mesmo título se distingam. Alertas, eventos de manutenção e episódios fazem o mesmo.

## Pesquisar uma página, uma configuração ou uma ação

Pressione **Cmd+K** (Mac) ou **Ctrl+K** (Windows e Linux), ou clique no ícone de pesquisa na barra do topo, e comece a digitar. A pesquisa encontra:

- **Todas as páginas dos menus**, pelo nome que o menu dá a elas: Chaves de API, Excluir projeto, Agendamentos de plantão, Severidade do incidente, seus próprios Métodos de notificação. Cada resultado diz onde fica, por exemplo *Configurações do projeto › Avançado*, para que páginas com o mesmo nome (Campos personalizados em Incidentes, Alertas e Monitores) sejam fáceis de distinguir.
- **As configurações de uma página**, pelo nome que o cartão ou o botão delas mostra: *Exigir SSO para entrar* encontra SSO, e *Configurações SMTP Personalizadas* encontra Canais de notificação. Digite o nome em inglês ou no seu idioma.
- **Ações**, pelo que você quer fazer: Declarar incidente, Criar monitor ou Delete Project, que abre a Zona de perigo. Criar página de status, Criar política de plantão, Criar agendamento de plantão, Criar painel, Criar fluxo de trabalho e Convidar Usuário abrem o formulário na lista deles. Uma ação que muda algo só é oferecida a quem tem permissão para fazê-la.
- **Seus monitores, incidentes, alertas, páginas de status e políticas de plantão**, pelo nome, e incidentes e alertas também pelo número, como `INC-42`. Cada resultado de incidente ou alerta começa pelo número dele, para que dois com o mesmo título se distingam.
- **As pessoas do seu projeto**, pelo nome ou e-mail, em Usuários: cada uma abre a página dessa pessoa. Você encontra as pessoas que a página Usuários mostra a você.
- **As páginas de um registro**: em uma página de status, *sso* abre a página Login único dela. Em qualquer outro lugar, acrescente o nome do registro ou o tipo dele: *status page sso*, ou *acme subscribers* para os assinantes de uma página de status chamada Acme. Só aparecem os registros que você pode ver, e uma página renomeada ainda é encontrada pelo nome antigo, como *advanced settings*.
- **A documentação**, em um grupo *Documentação* abaixo de todo o resto: as páginas e seções cujas palavras correspondem ao que você digitou, no seu idioma, mesmo com um erro de digitação. Cada uma abre em uma nova aba, para você não perder seu lugar.

A pesquisa lê o que você digita do jeito que você quer dizer:

- Maiúsculas, acentos, espaços e hífens não importam: *on-call*, *on call* e *oncall* encontram as mesmas páginas, e as palavras podem vir em qualquer ordem.
- Ela conhece outras palavras para muitas páginas, em inglês: *pager* ou *escalation* para Políticas de plantão, *rota* para Agendamentos de plantão, *2fa* para a autenticação de dois fatores, *remove project* para Excluir projeto.
- Acrescente o nome do produto para restringir uma pesquisa: *incident custom fields* encontra a página Campos personalizados de Incidentes.
- Um pequeno erro de digitação, como *incidnet*, ainda encontra o que você queria quando nada corresponde do jeito que foi digitado.

Com a caixa de pesquisa vazia, a pesquisa lista as páginas que você abriu recentemente, as ações e os produtos.

## Atalhos de teclado

Pressione `?` em qualquer lugar do painel para ver todos os atalhos, ou abra **Ajuda** e escolha **Atalhos de teclado**. No Mac, `Mod` é a tecla Command; no Windows e no Linux, é Ctrl.

| Teclas | O que fazem |
| --- | --- |
| `Mod` + `K` | Abrir a paleta de comandos: pesquisar qualquer página, configuração ou ação. |
| `Mod` + `I` | Perguntar à IA sobre o que você está vendo. |
| `/` | Pesquisar na lista desta página. |
| `?` | Mostrar os atalhos de teclado. |
| `Esc` | Fechar uma caixa de diálogo ou um painel. |

### Ir a um produto

Pressione `g` e depois uma letra para ir direto a um produto. Pressione a letra em até 1,5 segundo depois de `g`.

| Teclas | Vai para |
| --- | --- |
| `g` depois `h` | Início |
| `g` depois `m` | Monitores |
| `g` depois `i` | Incidentes |
| `g` depois `a` | Alertas |
| `g` depois `o` | Plantão |
| `g` depois `s` | Páginas de status |
| `g` depois `e` | Manutenção programada |
| `g` depois `d` | Painéis |
| `g` depois `l` | Registros |
| `g` depois `t` | Traços |
| `g` depois `p` | Configurações do projeto |

Os atalhos não atrapalham. `?`, `/` e `g` não fazem nada enquanto você digita em um campo, e nada tira você da página enquanto uma caixa de diálogo está aberta, então uma tecla sem querer não faz você perder um formulário preenchido pela metade. Qualquer outro produto está a uma pesquisa de distância com `Mod` + `K`.

### Em um incidente, um alerta ou um episódio

Estas teclas funcionam na página de um incidente, de um alerta ou de um dos episódios deles. Elas fazem o mesmo que os botões do cabeçalho e perguntam antes de mudar qualquer coisa.

| Teclas | O que fazem |
| --- | --- |
| `a` | Confirmar. |
| `n` | Levar ao próximo estado. |
| `r` | Resolver. |
| `u` | Publicar uma atualização. |

## Próximos passos

:::cards
- [Início rápido](/docs/introduction/quickstart): Seguir a lista de boas-vindas, etapa por etapa.
- [Sua conta](/docs/introduction/your-account): Seu perfil, a segurança do seu login, o idioma e o tema.
- [Pergunte à IA](/docs/ai/ask-ai): O que a IA pode responder e fazer por você.
- [Conceitos básicos](/docs/introduction/core-concepts): O que são monitores, incidentes, alertas e plantão.
:::
