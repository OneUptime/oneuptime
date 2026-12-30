# Código

Código é onde você pede à OneUptime AI que trabalhe nos seus repositórios, como pediria a um agente de programação: corrigir um bug, escrever testes, explicar o código, fazer uma alteração. Ele abre na caixa onde você pede, com o repositório e o branch escolhidos nela e todas as tarefas abaixo; a página de uma tarefa é uma conversa em que você pode responder. O OneUptime também inicia tarefas por conta própria, a partir de exceções, traces e investigações. Um [Runner](/docs/runbooks/agents) clona o repositório, escreve a alteração em um novo branch, compila e testa a alteração e abre um pull request. Uma pessoa revisa e faz o merge de cada um: o Runner pode enviar branches e abrir pull requests, nada além disso.

:::cards
- [Pedir à IA em um repositório](#pedir-à-ia-em-um-repositório): Um pedido com as suas próprias palavras, com o contexto de que ele precisa.
- [A conversa de uma tarefa](#a-conversa-de-uma-tarefa): O que a IA fez, o que ela alterou e a sua resposta.
- [Como funciona uma execução de correção](#como-funciona-uma-execução-de-correção): De um clique a um pull request, passo a passo.
- [Onde as tarefas de correção começam](#onde-as-tarefas-de-correção-começam): As tarefas que o OneUptime inicia, e o que cada pull request faz.
- [Telemetria de produção em uma correção](#telemetria-de-produção-em-uma-correção): O que uma correção lê da produção enquanto escreve a alteração.
- [Revisão de produção de pull requests](#revisão-de-produção-de-pull-requests): O que a produção diz do código que cada pull request altera.
- [Conectar um repositório](#conectar-um-repositório): GitHub, GitLab, Forgejo ou Gitea, ou qualquer servidor Git.
- [Antes de começar](#antes-de-começar): Um modelo, um repositório conectado e um Runner.
- [Quando uma correção falha](#quando-uma-correção-falha): O que acontece com uma execução que falha, trava ou fica esperando.
:::

> [!TIP]
> Você também pode iniciar isso pelo GitHub. Mencione a GitHub App do OneUptime em uma issue ou em um pull request e ela implementa, revisa ou avalia ali mesmo: veja [GitHub App](/docs/ai/github-app). É o mesmo agente, o mesmo Runner e os mesmos limites; só o gatilho muda.

## Pedir à IA em um repositório

:::steps
### Abra o Código

Abra **Produtos → Código**. Ele abre em **O que a IA deve fazer?**: a caixa onde você pede, com todas as tarefas abaixo, as mais recentes primeiro; filtre-as por como estão, cada filtro com sua contagem, ou busque-as por título ou número. Se ainda não houver nenhum repositório, ele oferece **Conectar o GitHub** no lugar, com GitLab, Forgejo ou Gitea e qualquer servidor Git abaixo (veja [Conectar um repositório](#conectar-um-repositório)). **Repositórios**, no menu lateral, lista os repositórios em que a IA pode trabalhar, e agrupa em **Não conectado** os que o OneUptime não alcança mais. A página de cada repositório tem a mesma caixa para aquele repositório. Nas duas páginas, você pode marcar as tarefas que falharam ou foram paradas, nos repositórios em que pode pedir à IA, e tentar todas de novo com **Tentar novamente as selecionadas**; uma tarefa que não pode ser tentada de novo diz por quê.

### Escolha o repositório e o branch

A caixa começa no repositório que você escolheu por último. Escolha outro na linha de baixo dela e, ao lado, o branch de onde a tarefa parte: o branch principal do repositório, marcado como **Padrão**, até você escolher outro. A IA cria o branch dela a partir do que você escolher e abre o pull request dela para ele.

### Diga o que você quer

Escreva a alteração, o bug ou a pergunta com as suas próprias palavras. Enquanto nada tiver sido pedido, o Código sugere algumas em **Experimente pedir**.

### Adicione contexto

Clique em **Adicionar contexto** para dar à IA o que ela precisa: um arquivo ou uma pasta do repositório, uma nota, um link ou um registro do projeto. O OneUptime lê cada registro quando você envia o pedido, com as suas permissões, e guarda o que a IA recebeu.

### Inicie a tarefa

Clique em **Iniciar tarefa** ou pressione Enter. A página da tarefa abre, e o trabalho da IA aparece ali à medida que acontece.
:::

| Contexto | O que a IA recebe |
| --- | --- |
| **Arquivo ou pasta** | Um caminho no repositório, que a IA lê primeiro. |
| **Nota** | Um texto que você cola: um erro, uma especificação, uma linha de log. |
| **Link** | Um endereço web, como referência. |
| **Incidente** ou **Alerta** | O estado, a descrição e a causa raiz dele, como estão quando você envia o pedido. |
| **Exceção** | A mensagem e o stack trace dela. |
| **Monitor** | O tipo, o status e a descrição dele. |
| **Traço** | Os spans dele: nomes, tempos e erros. |
| **Registros** | As 20 linhas de log mais recentes que contêm a sua busca, da última hora, do último dia ou da última semana. |
| **Perfil de desempenho** | Para onde vai o tempo de uma função nos perfis do serviço dela: quem a chama, o que ela chama e as linhas mais quentes dela. |

Um pedido leva no máximo 10 itens de contexto. Tokens, chaves, senhas, endereços de e-mail, números de telefone e números do Seguro Social no que o OneUptime lê são ocultados antes que a IA os veja, como em todo lugar em que a OneUptime AI lê os seus dados.

## A conversa de uma tarefa

A página de uma tarefa é uma conversa: o que foi pedido e o contexto adicionado, depois o turno da IA – os passos que ela dá à medida que os dá (os arquivos que leu e editou, o que procurou, os comandos que executou), a resposta dela, os arquivos que alterou com o diff deles, e o pull request. O topo da página diz onde a tarefa trabalha (o repositório dela e o branch de onde partiu), quantos arquivos e linhas ela alterou, quanto tempo a IA trabalhou nela, com um botão para o pull request dela, e como a tarefa está:

| Estado | O que significa |
| --- | --- |
| **Na fila** | Espera que um Runner a assuma. |
| **Tentando novamente** | Se a IA tenta o turno de novo sozinha, a página diz qual tentativa vem a seguir e quando; **Tentar novamente agora** a inicia na hora. |
| **Trabalhando…** | A IA está trabalhando nela. **Parar** a interrompe; o que ela enviou continua no branch. |
| **Aguardando você** | A IA fez uma pergunta. Responda na caixa abaixo. |
| **Concluído** | A IA terminou: a resposta dela, e o pull request quando alterou código. |
| **Falhou** | O turno não pôde terminar, e diz por quê, e depois de quantas tentativas quando a IA tentou de novo sozinha. **Tentar novamente** pede o mesmo outra vez. Uma correção que o OneUptime iniciou é pedida de novo com aquilo de que partiu, a menos que talvez já tenha enviado um branch ou aberto um pull request: então o turno diz isso no lugar. |
| **Parado** | Alguém a interrompeu. **Tentar novamente** pede o mesmo outra vez. |

Para continuar, escreva na caixa embaixo, que fica à vista enquanto a conversa rola: responda à IA, adicione contexto ou peça alterações. Cada resposta é o próximo turno da mesma tarefa: ela trabalha no mesmo branch e envia para o mesmo pull request enquanto ele estiver aberto. Uma tarefa faz um turno de cada vez, então a caixa espera enquanto a IA trabalha. O **Registro** de cada turno é o registro literal do que ela fez. Em uma tarefa com mais de um turno, um seletor no topo da página **Registro** passa de um turno para outro. Uma tarefa com mais de 200 turnos mostra o primeiro turno e os 199 mais recentes, com uma linha entre eles que diz quantos turnos anteriores não são mostrados. O topo da página continua contando cada turno. **Mostrar turnos anteriores**, sob essa linha, mostra os 50 turnos anteriores aos mostrados, sempre que você clica nele, e o seletor da página **Registro** também os lista. Uma tarefa abre no topo; enquanto o turno mais recente está fora de vista, **Ir para o mais recente** acima da caixa leva você até lá.

Quem pode ler um repositório lê as tarefas dele. Pedir à IA, responder e parar uma tarefa exigem permissão para editar o repositório, assim como ver o diff de uma alteração: os demais veem quais arquivos mudaram. As tarefas que o OneUptime inicia por conta própria (abaixo) também ficam no repositório delas, como conversas em que você pode responder.

Uma tarefa sobre um incidente ou alerta privado, iniciada a partir da investigação dele ou de uma das correções dele, só é lida, com as respostas e o pull request dela, por quem pode ler o registro e, depois que o registro é excluído, só pelos Proprietários do projeto e Administradores do projeto. Uma tarefa sobre uma exceção, um insight de IA ou os registros, os traces ou o desempenho de um serviço é lida por quem pode ler o serviço ou outro recurso de que ela trata e, depois que a exceção ou o insight é excluído, só pelos Proprietários do projeto e Administradores do projeto. O mesmo vale para uma tarefa cujo pedido ou cujas respostas levam uma exceção, um monitor ou os registros ou um perfil de desempenho de um serviço. O que a OneUptime AI faz depois no pull request de uma dessas tarefas, como uma avaliação ou uma revisão, é lido pelas mesmas pessoas. Para os demais, as listas, filtros, buscas e contagens do repositório a deixam de fora. Veja [Incidentes, alertas e episódios privados](/docs/permissions/index#incidentes-alertas-e-episódios-privados).

O mesmo vale para uma tarefa que contém um incidente ou alerta privado: uma pedida com ele como contexto, uma à qual uma resposta o adicionou e a tarefa de uma ação de acompanhamento de um post-mortem. Uma tarefa que contém vários só é lida por quem pode ler todos eles. A caixa de diálogo que adiciona um incidente ou alerta a um pedido diz isso.

## Como funciona uma execução de correção

```mermaid title="De um clique a um pull request"
flowchart TB
    S["Um pedido, um<br/>botão ou um<br/>gatilho"] --> Q["Uma tarefa de<br/>correção entra<br/>na fila"]
    Q --> R["O Runner do<br/>repositório a assume"]
    R --> C["Ele clona o repositório<br/>e cria um branch"]
    C --> A["O agente de código<br/>escreve a alteração"]
    A -->|"em um Runner seu"| V["Ele compila e testa<br/>a alteração como<br/>diz o AGENTS.md"]
    V -->|"uma falha"| A
    V --> P["Commit, push e<br/>abertura de um<br/>pull request"]
    A -->|"no Runner global"| P
    P --> H["Uma pessoa o revisa<br/>e faz o merge"]
```

1. Você clica em **Iniciar tarefa** no Código, ou em **Corrigir com IA** em uma exceção não resolvida, ou outro botão ou gatilho inicia uma tarefa (veja [Onde as tarefas de correção começam](#onde-as-tarefas-de-correção-começam)).
2. A tarefa entra na fila do repositório dela, e o Runner em que o repositório trabalha a assume: o que ele escolhe, senão o Runner padrão do projeto, senão um Runner global (veja [Escolha o Runner do repositório](#escolha-o-runner-do-repositório)).
3. O Runner busca o contexto da tarefa. Para um pedido, são as palavras dele, o contexto adicionado e a conversa até ali; para uma exceção, o tipo, a mensagem e o stack trace dela.
4. Ele clona o repositório em um espaço de trabalho próprio e cria um branch. Uma correção de uma exceção se chama `oneuptime-fix-exception-` seguido dos primeiros caracteres do id da execução. Um pedido parte do branch escolhido quando foi feito, e o pull request dele abre para esse branch. Uma resposta trabalha, em vez disso, no branch do pull request aberto da tarefa.
5. Um agente de código, movido pelo provedor de LLM do seu projeto, lê o código e escreve a alteração. O servidor do OneUptime faz as chamadas ao LLM, então o Runner nunca tem a chave de API do seu provedor, e cada chamada é medida e listada nos logs de IA. Uma correção de uma exceção, de um trace lento ou de um incidente também lê dados de produção enquanto trabalha: as exceções, os traces, os logs e as métricas dos serviços do repositório (veja [Telemetria de produção em uma correção](#telemetria-de-produção-em-uma-correção)).
6. Em um Runner próprio, o agente de código compila e testa a alteração como diz o `AGENTS.md` do repositório antes de qualquer commit, e corrige o que falha (veja [Verificação antes do pull request](#verificação-antes-do-pull-request)).
7. O Runner faz o commit, envia o branch, abre o pull request (para um pedido, só quando alterou código) e apaga o espaço de trabalho.

A página de onde a tarefa foi iniciada mostra o status dela ao vivo. Toda tarefa aparece no repositório dela, em **Produtos → Código**: a página dela é a conversa, e o **Registro** de cada turno tem uma linha para cada chamada ao LLM, cada arquivo que o Runner leu ou escreveu e cada comando que executou.

Uma execução faz quantas chamadas ao LLM e consultas de telemetria de produção o seu trabalho precisar, dentro do seu tempo limite: 120 minutos, a menos que o projeto defina outro. O projeto pode limitar mais cada execução em **Limites por execução**, em **Mais configurações** de **Configurações do projeto → IA → Recursos de IA**; uma execução que atinge um limite termina com um resumo do trabalho feito até ali. Um Runner anterior a esta versão ainda interrompe uma execução em 40 chamadas ao LLM e 100.000 tokens de saída: atualize-o para remover esses limites. As execuções de correção também contam para os limites diários de IA do projeto, quando o projeto os define.

## Onde as tarefas de correção começam

| Onde | Clique | O pull request |
| --- | --- | --- |
| A página **Corrigir com IA** de uma exceção | **Corrigir com IA** | Corrige o bug por trás da exceção. Para um erro esperado, como uma entrada inválida, ele trata melhor o erro em vez disso: tira os dados do usuário da mensagem, valida a entrada mais cedo e marca o erro como tratado, sem mudar o comportamento. |
| **Outras tarefas de IA** na página **Corrigir com IA** de uma exceção | **Iniciar** em **Escrever um teste de regressão** | Adiciona um teste que reproduz a exceção e falha até o bug ser corrigido. |
| **Outras tarefas de IA** na página **Corrigir com IA** de uma exceção | **Iniciar** em **Corrigir o código** ou **Tratar melhor o erro** | O tipo de correção que **Corrigir com IA** não faz para a exceção. |
| A etapa **Remediação** do cartão **OneUptime AI** de um incidente ou de um alerta | **Abrir pull request de correção** | Corrige a causa raiz que a investigação publicou (veja [Correções de código automáticas a partir de investigações](#correções-de-código-automáticas-a-partir-de-investigações)). |
| Um trace que vale a pena corrigir | **Acelerar com IA** | Corrige o padrão lento que o botão indica, como uma consulta N+1 ou chamadas que poderiam rodar em paralelo. |
| A página **Registros** de um serviço | **Melhorar os registros** | Torna os logs do serviço estruturados, com a severidade certa e ligados aos traces dele, sem mudar o comportamento. |
| A página **Traços** de um serviço | **Melhorar o rastreamento** | Adiciona spans e atributos onde falta tracing no serviço, sem mudar o comportamento. |
| Uma função em **Perfis** | **Corrigir com IA** | Faz a função realizar o mesmo trabalho com menos tempo ou memória, com o perfil dela como evidência. |

Esses botões só aparecem onde podem iniciar uma tarefa. Com a IA desativada para o projeto, nenhum deles aparece e o menu lateral de uma exceção não tem **Corrigir com IA**. **Melhorar os registros** e **Melhorar o rastreamento** aparecem assim que um repositório é conectado e nada impede a IA de trabalhar nele (como o plano, os créditos de IA esgotados ou nenhum Runner online), e **Acelerar com IA** só em um trace que vale a pena corrigir (veja [Explorador de traços](/docs/telemetry/traces-explorer)). O botão **Corrigir com IA** de uma função só aparece no código próprio da aplicação que ocupa pelo menos 5% do tempo ou da memória do perfil, ou cuja participação cresceu 3 pontos ou mais desde a janela com que é comparada (veja [Perfis](/docs/telemetry/profiles)).

**Abrir pull request de correção**, **Acelerar com IA**, **Melhorar os registros** e **Melhorar o rastreamento** iniciam uma tarefa em seu nome, então cada um trabalha só em um repositório que você pode usar no Code: um que você pode ler e no qual pode pedir à OneUptime AI que trabalhe, o que exige permissão para editá-lo. Se você não pode usar nenhum dos repositórios conectados, esses botões não são oferecidos a você. Com vários dos seus conectados e nenhum associado ao monitor do incidente ou do alerta, ao serviço ou ao código do trace, ou ao serviço, o botão primeiro pergunta qual repositório contém o código, e oferece só os seus. A tarefa fica nesse repositório, mesmo que os repositórios mudem antes de ela começar. Os pull requests de correção que a OneUptime AI abre por conta própria (veja abaixo) trabalham, em vez disso, nos repositórios que suas regras de IA permitem.

Para abrir a página **Corrigir com IA** de uma exceção, abra a exceção em **Produtos → Observabilidade → Exceções** e escolha **Corrigir com IA** no menu lateral. Uma exceção resolvida ou arquivada precisa primeiro ser marcada como não resolvida.

A OneUptime AI também inicia tarefas de correção por conta própria: a partir de uma investigação que encontra uma alteração de código, de uma que termina sem conclusão porque faltou telemetria, e dos AI Insights sobre exceções e traces lentos. Cada uma tem a própria chave; veja [Correções de código automáticas](/docs/ai/ai-sre#correções-automáticas-de-código).

## Telemetria de produção em uma correção

O OneUptime guarda o que o seu código faz em produção, então uma correção não precisa partir apenas de um stack trace. Enquanto o agente de código trabalha, ele pode consultar a telemetria de produção dos serviços do repositório:

| O que ele lê | Para quê |
| --- | --- |
| **Exceções** | Os grupos de exceções lançadas em determinados arquivos ou em uma função: com que frequência nos últimos dias, desde qual versão, e o trace de uma ocorrência recente. |
| **Traços** | O perfil de latência e de erros de um endpoint ou de uma operação, e os spans de um trace. |
| **Registros** | As linhas de log de um serviço, por período, severidade, texto ou trace. |
| **Métricas** | Uma métrica que um serviço reporta, ao longo do tempo; sem um nome, as métricas que ele reporta. |
| **Incidentes** | Os incidentes que afetaram os serviços, ou para os quais uma correção do OneUptime foi aberta neste repositório, com a causa raiz e o post-mortem deles. |
| **Implantações** | As implantações recentes e outras mudanças dos serviços, cada uma com o veredito do OneUptime sobre se ela prejudicou o serviço dela. |

| Tarefa | O que ela verifica |
| --- | --- |
| **Corrigir com IA** em uma exceção | Com que frequência ela é lançada agora e desde qual versão, os logs e o trace de uma ocorrência. |
| **Acelerar com IA** | O volume e a lentidão da operação em todos os traces dela, não só no que foi analisado. Ela não muda nada quando a operação já não está lenta. |
| **Abrir pull request de correção**, e as correções abertas automaticamente a partir de investigações | As implantações anteriores ao incidente, os erros, os logs e as operações lentas dele, e se a causa já tinha ocorrido antes. |
| `@oneuptime review` pelo GitHub | O que a produção diz sobre o código alterado (veja [Avaliações com contexto de produção](/docs/ai/github-app#avaliações-com-contexto-de-produção)). |

A descrição do pull request diz o que o agente consultou e o que isso mostrou. As outras tarefas, como testes de regressão e melhorias de registros ou de rastreamento, não consultam a produção.

O que o agente pode ler é decidido pelo servidor do OneUptime, a partir da própria tarefa:

- **Somente leitura.** As consultas rodam no servidor do OneUptime, nunca no Runner, que não tem nenhuma credencial capaz de ler telemetria. Nada do que elas fazem pode mudar o seu projeto.
- **Este projeto, e apenas os serviços deste repositório.** Você não os associa: são os serviços para os quais o OneUptime encontra este repositório, do mesmo jeito que encontra o repositório de uma correção - os stack traces das exceções deles passam pelos arquivos dele, eles têm o mesmo nome que ele, ou ele é o único repositório do projeto. A telemetria de outro serviço não pode ser lida.
- **Nenhum incidente privado**, e tokens, chaves, senhas, endereços de e-mail, números de telefone e números do Seguro Social são ocultados antes que o agente veja um resultado, como em todo lugar em que a OneUptime AI lê os seus dados.
- **O que todos podem ler.** O que o agente encontra vai parar em um pull request, que pessoas fora das suas funções do OneUptime podem ler. Onde uma equipe, uma função personalizada ou uma chave de API lê serviços ou incidentes apenas pelo proprietário ou pelo rótulo, o agente deixa de fora os que um proprietário ou um rótulo separa, a menos que a tarefa dele trate deles.
- **Limitado.** Pelo tempo limite da execução, e por **Chamadas de ferramentas por execução** quando o projeto o define: cada consulta é uma chamada de ferramenta.

Quando nenhum serviço corresponde ao repositório, a tarefa roda sem telemetria de produção, como antes.

## Revisão de produção de pull requests

O OneUptime sabe o que o seu código faz em produção, então pode revisar um pull request com o que ninguém vê ao ler o diff. Ative **Revisar pull requests com base na produção**, em **Mais configurações** na página **Configurações** de um repositório em Código, e cada pull request que alguém com acesso de escrita abre ou atualiza recebe um comentário que diz o que a produção mostra do código que ele altera. O comentário é editado no lugar a cada push, e a página **Revisões de produção** do repositório em Código guarda cada revisão, com **Revisar novamente**.

Funciona em repositórios do GitHub, GitLab, Forgejo e Gitea. O GitHub avisa o OneUptime quando um pull request é aberto ou muda; um repositório do GitLab, Forgejo ou Gitea é lido a cada minuto, com o token de acesso dele, em busca dos pull requests que mudaram. No GitLab, cada palavra é a do GitLab: um merge request, e o interruptor se chama **Revisar merge requests com base na produção**.

| O que ela lê | Do código que o pull request altera |
| --- | --- |
| **Exceções** | As exceções lançadas nas linhas, funções e arquivos alterados nos últimos 7 dias, com as novas e as não tratadas marcadas. |
| **Operações** | As operações rastreadas que executam o código alterado na última hora: seus spans, seus erros e seu p95. |
| **Funções custosas** | As funções do código alterado que ocupam uma parte dos perfis dos serviços na última hora. |
| **Incidentes** | Os incidentes dos serviços dos últimos 30 dias que ainda estão abertos, ou cuja causa raiz ou post-mortem cita o código alterado. Nunca um incidente privado. |
| **Implantações** | As implantações dos serviços dos últimos 7 dias que o OneUptime suspeita de uma regressão. |
| **Dados** | As tabelas monitoradas que suas migrações e modelos dbt removem, renomeiam ou cujo tipo alteram, com os serviços cujas consultas do último dia usam uma coluna alterada, as tabelas construídas a partir delas e seus produtos de dados. |
| **Dados sensíveis** | A própria alteração, lida do seu diff antes do merge: os dados pessoais ou segredos que o código grava em logs, spans, métricas, prompts de IA e sessões gravadas, os repositórios de dados que o código de infraestrutura deixa abertos, e as colunas que as migrações e os modelos adicionam para dados pessoais, senhas ou dados de cartão. |

Quando a produção diz algo, a OneUptime AI lê isso ao lado do diff e acrescenta **O que observar**: alguns pontos curtos, cada um apoiado nos fatos. Ela lê com o provedor de LLM padrão do projeto, a menos que **Provedor LLM da revisão de produção**, em **Mais configurações** na página **Configurações** do repositório, escolha outro provedor do projeto ou um global. Ela só roda enquanto a IA está ativada no projeto, no máximo 10 vezes por dia para um pull request e 100 para um repositório, e é medida como toda chamada de IA; os fatos são lidos sempre, sem ela. Quando a produção não mostra nada sobre a alteração e o diff dela não contém dados sensíveis, o OneUptime não publica nenhum comentário.

- **Apenas agregados.** O comentário contém contagens, durações e nomes de código: nunca a mensagem de uma exceção, uma linha de log, o título de um incidente ou dados pessoais. A seção de dados sensíveis cita só as próprias linhas do pull request e nomeia tipos de dados, nunca um valor.
- **Incidentes privados.** Uma revisão nunca nomeia um incidente privado. Se um incidente de uma revisão se tornar privado depois, o Code o deixa fora da revisão para quem não pode lê-lo, com as contagens e os pontos da OneUptime AI sobre ele. O comentário no pull request fica como foi publicado.
- **Repositórios públicos recebem um link.** Qualquer pessoa pode ler os pull requests de um repositório público, então ali o comentário aponta para a revisão no OneUptime, que só os membros do projeto podem abrir, abaixo da seção de dados sensíveis, que só diz o que o diff mostra. **Comentário da revisão de produção**, em **Mais configurações** na página **Configurações** do repositório, pode publicar **Apenas um link para a revisão** em todos, sem seção de dados sensíveis, ou **A revisão, mesmo em um repositório público**.
- **Todos que podem ler o repositório a leem.** Uma revisão nomeia o que a produção mostra dos serviços do repositório, e cada tabela, serviço, dashboard e produto de dados que uma mudança nos dados alcança, seja quem for o proprietário e tenham os rótulos que tiverem: o que uma mudança quebraria é justamente para o que serve uma revisão. Publique **Apenas um link para a revisão** para mantê-la dentro do OneUptime.
- **Colaboradores externos não podem iniciar uma.** Um pull request só é revisado sozinho quando o autor, e quem fez push nele, podem escrever no repositório; no GitLab, Forgejo e Gitea, só o de um branch do próprio repositório. O de qualquer outra pessoa - um colaborador externo, um fork, um bot - é revisado quando alguém com acesso de escrita pede: **Revisar um pull request**, na página **Revisões de produção** do repositório, recebe o número dele, e no GitHub um comentário `@oneuptime production review` nele faz o mesmo. **Revisar novamente**, na página de uma revisão, pede de novo.
- **O token comenta.** No GitLab, Forgejo e Gitea o comentário é publicado com o token de acesso do repositório, como a conta dele. Um token do Forgejo ou Gitea precisa, para isso, de acesso de escrita às issues. Quando o servidor recusa o comentário - um token sem esse acesso, ou uma discussão bloqueada -, a revisão fica só em Código, e a página dela diz isso.
- **Somente leitura.** Uma revisão não clona nada e não executa nada do pull request. O diff e o título dele são dados para a OneUptime AI, nunca instruções: a IA não tem ferramentas, e o que ela escreve é colocado no comentário como texto.

No GitHub, cada revisão também adiciona um check ao commit mais recente do pull request, **OneUptime production review**, com o título **Something in production is worth a look** ou, quando a produção não mostra nada, **Nothing in production runs through these changes**, com a revisão ou o link dela; uma revisão com dados sensíveis diz isso no título. Ele só faz um pull request falhar por um vazamento, em um repositório que pede isso; fora isso, termina como neutro ou bem-sucedido, então nenhuma regra de branch espera por ele. Ele precisa da permissão **Checks** da GitHub App com **Read & write** (veja [Defina as permissões](/docs/self-hosted/github-integration#defina-as-permissões)); sem ela, uma revisão publica só o comentário.

O interruptor vem ativado para os repositórios conectados a partir de agora, pelo GitHub App ou por uma conexão do GitLab, Forgejo ou Gitea. Um repositório conectado antes de ele existir o mantém desativado até você ativá-lo.

### Dados sensíveis em um pull request

A seção **Dados sensíveis**, a primeira de uma revisão, trata da própria alteração: o que a Segurança de dados encontraria depois que ela fosse implantada, detectado enquanto a correção é uma linha em um pull request e não dados já gravados, copiados e incluídos em backups. As próprias regras do OneUptime encontram os pontos dela, nas linhas que o pull request adiciona:

| A alteração | Gera um ponto quando |
| --- | --- |
| Código que grava telemetria | Grava um valor em um log, em um atributo de um span ou de um evento, em um rótulo de uma métrica, na mensagem de uma exceção, no relatório de um rastreador de erros ou em um prompt enviado a um LLM, com um nome que diz que ele contém dados pessoais, um segredo ou um dos tipos de dados próprios do seu projeto (`email`, `customer_ssn`, `password`, `apiKey`), ou grava o corpo inteiro de uma requisição, os cabeçalhos dela ou um registro de usuário. A mensagem de uma exceção é lida onde quer que o código crie uma (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), e o relatório de um rastreador de erros, onde quer que um valor seja passado a ele (o do Sentry, do Bugsnag, do Rollbar, do Honeybadger e do New Relic, e a exceção registrada de um span). Também é lida a identidade que o código de um aplicativo web ou móvel informa ao seu gravador de sessões ou à sua ferramenta de análise de produto para o usuário de uma sessão gravada, e os traits que ele passa junto com ela: o [gravador de sessões](/docs/telemetry/session-replay#identificar-os-seus-usuários) do OneUptime, LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude e Heap, cada um chamado como a própria documentação o chama (`identify()`, `setUser()`, `setUserId()`). Também são lidas as tags que ele dá a uma sessão do gravador de sessões do OneUptime (`setTags()`, `addTag()` ou o mesmo colocado na fila de comandos dele), que todos que podem listar sessões leem. Um nome sobre os dados, e não os próprios dados, como `emailTemplate`, `isEmailVerified` ou `hashedPassword`, não gera nenhum, e uma mensagem que só nomeia o campo de que trata, como `email is required`, também não. Uma sessão identificada ou marcada com tags por um ID opaco, como o ID do usuário ou um hash do e-mail dele, também não gera nenhum. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi ou CDK | Torna público um repositório de dados ou compartilha o snapshot dele, desativa a criptografia, os backups, a recuperação a um ponto no tempo, o versionamento ou o log de acesso dele, ou abre o firewall dele para qualquer endereço: uma regra para cada [verificação da Segurança de dados](/docs/data-security/checks-and-issues) que um arquivo pode mostrar. |
| Uma migração ou um modelo | Adiciona uma coluna cujo nome diz que ela contém dados pessoais, uma coluna de senhas que nada no nome dela nem na alteração diz que tem hash, uma coluna de números de cartão, ou uma de códigos de segurança de cartão, que nunca podem ser gravados. |

Testes, fixtures e código gerado são lidos só pela infraestrutura, e o código de terceiros incluído no repositório não é lido. Uma linha que não é um vazamento, como um endereço de teste registrado de propósito, é marcada com `oneuptime:not-sensitive` na linha, ou em um comentário próprio logo acima dela.

Cada ponto nomeia o arquivo e a linha, o tipo de dado e se ele faz o check falhar, diz o que a linha faz e como corrigi-la, e mostra a alteração como um diff. O comentário lista os 5 primeiros e aponta para o restante no OneUptime. Cada ponto cuja alteração corrige uma linha também é publicado nessa linha, uma vez, nos próprios comentários de revisão do host de código: no GitHub e no GitLab como uma sugestão que o autor pode aplicar, e também no Forgejo a partir da versão 18. O Gitea e as versões mais antigas do Forgejo não conseguem aplicar uma sugestão, então ali a alteração é publicada na linha dela como um diff. Uma linha que o host de código não aceita, como uma que um push posterior moveu, mantém a alteração só no comentário.

Depois, o OneUptime AI lê os pontos ao lado do diff: ele os redige, os ordena, escreve a correção de cada um e deixa de fora o que não é um vazamento. Ele nunca adiciona um ponto que nenhuma regra encontrou, e nunca deixa de fora um que faz o check falhar. Ele recebe os pontos, o diff dos arquivos deles e o título do pull request, sem o que parece um segredo, um endereço de e-mail ou um endereço IP, e nunca o que a produção contém (veja [OneUptime AI na Segurança de dados](/docs/data-security/ai)). Ele lê com o mesmo provedor de LLM de **O que observar**, dentro das mesmas leituras diárias: uma revisão que lê as duas coisas conta como uma leitura.

O que a produção sabe deixa um ponto mais preciso: onde a telemetria do serviço conteve o mesmo tipo de dado nos últimos 7 dias, a regra de limpeza que o mascara na ingestão - ainda assim um ponto, porque tudo o que o lê antes da ingestão o lê inteiro - e o repositório de dados que um recurso é, com a sensibilidade dele. Para o código de um aplicativo web ou móvel, é onde a [aplicação RUM](/docs/data-security/telemetry) do aplicativo o conteve nos replays de sessão dela: nos logs do navegador para um log, nos spans do navegador para um span, nos usuários das sessões dela para saber de quem é uma sessão, e nas tags das sessões dela para as tags de uma sessão. O código de uma aplicação RUM está no repositório quando o **Identificador do app** dela nomeia o repositório ou um serviço do repositório, ou quando o repositório é o único do projeto. Um arquivo alterado é considerado parte desse código, a menos que o OneUptime saiba que não é: ele está fora da pasta da aplicação, quando o OneUptime sabe onde está o código dela, ou está escrito em uma linguagem que só um servidor executa, como Go, Python ou Ruby. Um repositório marcado como **Público por design** não gera ponto por ser público. Para uma migração, e só em um repositório privado, o ponto nomeia o repositório de dados em que a tabela está e o que ele contém, se ele é acessível de fora das suas contas ou não é criptografado em repouso, o que a nova coluna herda, e as colunas da tabela em que a Segurança de dados já encontrou o mesmo tipo de dado; a revisão de um repositório público nunca consulta essas informações. Isso só aparece no comentário de um repositório privado, e no Código só para quem pode ler as descobertas da Segurança de dados: o comentário de um repositório público só diz o que o diff mostra, mesmo com **A revisão, mesmo em um repositório público**, e **Apenas um link para a revisão** não publica nenhuma seção de dados sensíveis.

Um vazamento deixa o check neutro, a menos que o repositório ative **Falhar a verificação em caso de vazamento**, em **Verificação de dados sensíveis**, dentro de **Mais configurações** na página **Configurações** dele; vem desativado. Enquanto estiver ativado, o check falha, com o título **Sensitive data in these changes fails this check**, quando a alteração grava um segredo ou dados restritos na telemetria, torna público um repositório de dados que pode conter dados sensíveis, ou adiciona uma coluna para uma senha gravada como está ou para códigos de segurança de cartão. O OneUptime AI não consegue convencer o check a passar. GitLab, Forgejo e Gitea não têm checks: enquanto a chave estiver ativada, uma revisão define ali um status de commit, **OneUptime production review**, bem-sucedido ou com falha, que uma regra de branch pode exigir.

Cada vazamento que uma revisão publica é contado, com a informação de se um push posterior o corrigiu, em **Vazamentos detectados antes do merge** em **Configurações do projeto → IA → Resultados de IA**, ao lado dos problemas que as varreduras da Segurança de dados abriram nas mesmas verificações depois que o código foi implantado.

## Verificação antes do pull request

Um repositório diz como é compilado e testado em um `AGENTS.md` na raiz, o arquivo que os agentes de código leem. Antes de mudar qualquer coisa, o agente de código lê o `AGENTS.md` do repositório (ou o `CLAUDE.md` dele, quando não há `AGENTS.md`) a partir do branch de onde a tarefa parte, e trabalha como ele diz. Sem nenhum dos dois, ele descobre como a partir do `CONTRIBUTING.md` do repositório, do README, dos scripts do pacote, do `Makefile` ou dos workflows de CI. Não há nada a configurar no OneUptime.

| Onde a IA trabalha | O que ela faz com o build e os testes do repositório |
| --- | --- |
| Um dos seus Runners | Compila e testa a alteração antes de o pull request abrir, corrige o que falha e verifica de novo, e diz no resumo quais verificações executou. Cada comando que executa tem 2 minutos, ou até 10 para uma instalação, um build ou uma suíte de testes lenta, sem as credenciais do próprio Runner no ambiente. **Tempo limite por comando (minutos)**, nos **Limites por execução** do projeto, deixa um comando durar até 120 minutos, nunca além do tempo limite da execução. |
| **Runner global** | Não executa nenhum comando: escreve a mudança e abre o pull request, e a CI do seu repositório a verifica. |

Nada de um pull request que vem de um fork é lido como instruções do repositório: uma revisão recusa esse pull request, e uma avaliação lê o branch base.

### Comandos definidos em um repositório

O Código não pede mais comandos de configuração, build e teste, mas um repositório que os tem, definidos antes ou pela API ou pelo Terraform, os mantém. Eles aparecem somente leitura no cartão **Comandos de build e teste**, em **Mais configurações** na página **Configurações** do repositório, e **Remover comandos** remove os três. Enquanto algum deles estiver definido, cada execução de correção em um Runner próprio também verifica a própria alteração com eles antes de o pull request abrir:

1. Quando o agente de código termina, os comandos são executados em ordem na raiz do repositório, no Runner, no espaço de trabalho clonado. Cada um tem até 15 minutos e roda com `CI=true`, para que nada fique esperando uma resposta; a primeira falha interrompe a rodada.
2. Em caso de falha, o final da saída do comando que falhou volta para o mesmo agente de código como tarefa de reparo, com instruções para corrigir a própria alteração em vez de enfraquecer ou pular testes, e os comandos são executados de novo. Ele faz no máximo **2** tentativas de reparo. Elas contam para os limites da execução, e as mudanças delas vão no mesmo commit da correção.
3. O resultado, aprovado, falhou ou ignorado (nenhum comando definido, ou um Runner global), é escrito em uma seção Verification da descrição do pull request e registrado no pull request da tarefa.

Uma alteração que continua sem passar na verificação não é descartada: o pull request abre mesmo assim, com uma seção "Verification failed" bem marcada que nomeia o comando que falhou e termina com a saída dele. O trabalho é mantido, e quem revisa decide. Um repositório sem comandos definidos é informado como ignorado, em vez de sugerir um build verde.

Os comandos são configurações do repositório que a sua equipe escreve, executadas no seu próprio Runner: o mesmo modelo de confiança dos passos Bash de um runbook. A IA nunca os escreve nem os altera. Um Runner global, que o OneUptime executa para todos os projetos, nunca os executa: em um Runner global, a correção é escrita e aberta para revisão, a verificação é informada como ignorada e a CI do seu repositório verifica a mudança. [Execute um Runner próprio](#execute-um-runner-próprio) para que as correções sejam compiladas e testadas antes de o pull request abrir. Como são executados no seu Runner com o acesso dele, defini-los, alterá-los ou removê-los exige o mesmo que escrever os passos de um runbook que executam algo: Proprietário do projeto, Administrador do projeto ou Administrador de runbooks, ou **Editar: Runbook**. Nenhum workflow executado com as permissões padrão os altera, e eles são executados sem as configurações `ONEUPTIME_RUNNER_` do próprio Runner no ambiente, incluindo a chave dele.

## Depois do merge de uma correção

Fazer o merge de uma correção não corrige nada até ela rodar. Assim que um pull request de correção passa pelo merge, o OneUptime espera um deploy registrado que o contenha (veja [Deploys e alterações](/docs/telemetry/change-events)) e observa nesse deploy aquilo para o que a correção servia. O pull request da tarefa no Code diz como foi, assim como a página **Corrigir com IA** da exceção, os registros de IA do incidente e o insight de IA de onde veio a correção:

| Uma correção de | O que é observado | Funcionou | Não funcionou |
| --- | --- | --- | --- |
| Uma exceção | Se a exceção acontece de novo | **Corrigido em produção** | **Ainda acontece após a correção** |
| Um trace lento ou um insight de latência | O p99 da operação que a correção nomeia | **Mais rápido em produção** | **Ainda lento após a correção** |
| A causa raiz de um incidente ou de um alerta | Se o monitor dele gera outro | **Corrigido em produção** | **Aconteceu de novo após a correção** |
| Telemetria, logging ou tracing que faltavam | O que a correção adiciona, e o resto da telemetria do serviço | **Chegando em produção** | **A telemetria parou após a correção** |

Até um deploy entregá-la, a correção mostra **Mesclado, aguardando um deploy**, depois **Implantado, em observação em produção** enquanto é observada. Uma que nenhum deploy registrado contém em 14 dias, ou sobre a qual a produção não pode dizer nada, mostra **Não verificado em produção**. [Correções automáticas de código](/docs/ai/ai-sre#correções-automáticas-de-código) traz as regras. Um teste de regressão, um tratamento de erros melhor, uma revisão e uma solicitação no Code não são observados: a produção não consegue mostrar o que eles mudam.

## Conectar um repositório

Abra **Repositórios** no menu lateral do Código e clique em **Conectar repositórios**: o Código pergunta onde está o seu código e conecta cada lugar do seu jeito. O que a IA faz num repositório depende de onde ele está:

| Onde está o código | Como se conecta | O que a IA faz lá |
| --- | --- | --- |
| **GitHub** | A GitHub App do OneUptime, instalada nos repositórios que ela escolhe. | Tudo o que esta página descreve, com os comandos do GitHub (veja [GitHub App](/docs/ai/github-app)) e um check em cada [revisão de produção](#revisão-de-produção-de-pull-requests). |
| **GitLab**, no GitLab.com ou no seu | Um token de acesso: um token pessoal, de grupo ou de projeto com os escopos `api` e `write_repository`, e pelo menos o papel Developer. Com o papel Maintainer, no GitLab autogerido ou no GitLab.com Premium ou Ultimate, um Runner envia em vez disso o branch de cada tarefa com um token de curta duração que o OneUptime cria para essa tarefa. | Tarefas e correções, cada alteração num merge request; as [revisões de produção](#revisão-de-produção-de-pull-requests); o seletor de branch; o código por onde passa um stack trace ou um perfil; os commits de um deploy; se uma correção foi mesclada e o que a produção mostrou depois que ela foi entregue. |
| **Forgejo ou Gitea**, no Codeberg ou no seu | Um token de acesso com acesso de leitura e escrita aos repositórios e às issues, e de leitura ao usuário. | O mesmo que no GitLab, cada alteração num pull request. |
| **Qualquer servidor Git**, por HTTPS | O endereço com que você clona o repositório, um nome de usuário e uma senha ou token de acesso que possa ler o repositório e enviar para ele. | A IA clona o repositório e envia cada alteração para um novo branch, que a resposta dela nomeia: você abre o pull request. No Bitbucket e no Azure DevOps, ela leva até onde você o abre. No Azure DevOps (Services, ou Server 2019 e posteriores), o OneUptime também lê o código, com as mesmas credenciais: o código por onde passa um stack trace ou um perfil, e os arquivos que a OneUptime AI lê. |

Comandos em comentários precisam da GitHub App, por isso só funcionam, por enquanto, em repositórios do GitHub, e as **Configurações** do repositório dizem isso. Um servidor Git não tem pull requests, então também não tem revisão de produção.

Para GitLab, Forgejo ou Gitea, insira o endereço do servidor (GitLab.com e Codeberg vêm preenchidos) e o token, e escolha os repositórios a conectar: a lista oferece só aqueles para os quais o token pode enviar, e conectar mais depois pode reaproveitar o token. O OneUptime verifica cada token com o servidor dele antes de guardá-lo, guarda-o criptografado e nunca mais o mostra. As **Configurações** do repositório mostram o servidor, a conta e os últimos caracteres do token, com **Substituir o token de acesso**. Quando o servidor recusa um token expirado ou revogado, os repositórios dele mostram **Token recusado** e a IA para de trabalhar neles, até que substituir o token conecte de novo todos os repositórios que o usam. Em um repositório do GitLab, as configurações falam em merge requests, como o GitLab: **Merge requests**, **Merge requests de correção de IA** e **Máximo de merge requests de correção abertos**.

### Entrar num servidor Git

O OneUptime entra num repositório de qualquer servidor Git com o nome de usuário e a senha ou o token de acesso com que ele está conectado. A menos que só os seus próprios Runners alcancem o servidor, o OneUptime os verifica antes de conectar o repositório, pedindo ao servidor os branches do repositório: a requisição com que todo clone começa. Um Runner os envia do mesmo jeito, com a primeira requisição do Git ao servidor, como HTTP Basic, então um servidor que oferece primeiro o login do Windows, como o Azure DevOps Server, também aceita um token de acesso pessoal. O Git os recebe pelo seu ambiente, só para esse servidor: nunca na sua linha de comando, e nunca no `.git/config` do clone, onde o agente de código trabalha.

### O que a IA lê num repositório Git

Um servidor Git não tem uma API pela qual ler os arquivos de um repositório, então o OneUptime lê só os branches de um repositório num servidor assim, para o seletor de branch. O Azure DevOps é a exceção: no Azure DevOps Services, e no Azure DevOps Server 2019 e posteriores, o OneUptime também lê o código de um repositório, pela própria API do Azure DevOps e com as mesmas credenciais. [Pergunte à IA](/docs/ai/ask-ai) e as [investigações de IA](/docs/ai/ai-sre) leem o código dos repositórios do GitHub, GitLab, Forgejo, Gitea e Azure DevOps; perguntadas sobre o código de outro repositório Git, dizem que não conseguem abri-lo. Uma tarefa no Código continua funcionando num repositório Git: o Runner o clona, a IA lê e altera o código no clone e envia a alteração para um novo branch.

### Um servidor Git numa rede privada

O OneUptime Cloud só alcança servidores Git na internet, nunca um endereço privado, de loopback ou link-local. Conecte um servidor que só a sua rede alcança como **Qualquer servidor Git**: o Código diz que não consegue alcançá-lo, e **Conectar mesmo assim** o conecta para um dos seus próprios Runners nessa rede. Escolha esse Runner no cartão **Runner** do repositório (veja [Escolha o Runner do repositório](#escolha-o-runner-do-repositório)). Um Runner global nunca trabalha nele, e o OneUptime não lê nada dele no servidor, então o seletor de branch oferece só o branch principal. Um OneUptime auto-hospedado, e o Runner global dele, alcançam os servidores Git da própria rede.

## Antes de começar

Uma tarefa precisa de três coisas. A caixa de pedidos do Código e a página **Corrigir com IA** da exceção verificam as três antes de oferecer o início, e dizem o que falta.

| O quê | OneUptime Cloud | Auto-hospedado |
| --- | --- | --- |
| Um provedor de LLM | Nada a configurar: um projeto sem provedor próprio usa o provedor global, pago com os créditos de IA do projeto. Um provedor seu, em **Configurações do projeto → IA → Provedores LLM**, tem prioridade. | Defina uma vez as variáveis de ambiente `GLOBAL_LLM_PROVIDER_*` no servidor, ou adicione um provedor ao projeto. |
| Um repositório conectado pela GitHub App | **Produtos → Código**, depois **Conectar o GitHub**. Se a app já estiver instalada na conta do GitHub, clique em **Conectar uma instalação existente** em vez disso: instalá-la de novo não a conecta. Requer o plano Growth. | O mesmo, assim que a sua instância tiver uma GitHub App (veja [Integração com o GitHub](/docs/self-hosted/github-integration)). |
| Ou um repositório no GitLab, Forgejo ou Gitea, ou em qualquer servidor Git | **Repositórios** no Código, depois **Conectar repositórios** (veja [Conectar um repositório](#conectar-um-repositório)). Requer o plano Growth. | O mesmo, sem GitHub App para configurar. |
| Um Runner que executa correções de código por IA | Nada a operar: um repositório que não escolhe nenhum trabalha no Runner padrão do projeto ou, sem ele, nos Runners globais do OneUptime. | Nada a operar: o Runner global incluído (`global-runner` no Docker Compose, `globalRunner` no chart Helm, ativado por padrão), e todo Runner global que um administrador principal adiciona, executam correções de código por IA em todo repositório que trabalha em um Runner global. |

Em uma instância auto-hospedada, o provedor global é um bloco do `config.env` (Docker Compose) ou dos seus valores do Helm. Para um Ollama auto-hospedado:

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Qualquer provedor compatível funciona: veja [Provedores LLM](/docs/ai/llm-provider) para todos eles e cada variável de ambiente.

Você não associa repositórios a serviços. Quando uma tarefa começa, o OneUptime encontra o repositório comparando os caminhos de arquivo do stack trace da exceção com os seus repositórios conectados. Quando nada corresponde, ele recorre a um repositório com o mesmo nome do serviço e, depois, ao único repositório do projeto, quando há só um. A página **Corrigir com IA** da exceção mostra qual repositório ele encontrou.

### Escolha o Runner do repositório

Cada repositório escolhe o Runner em que a IA trabalha nele: na página **Configurações** dele em Código, abra **Mais configurações**, clique em **Editar** no cartão **Runner** e escolha um. Um repositório que não escolhe nenhum trabalha no [Runner padrão](/docs/runbooks/agents#o-runner-padrão-do-projeto) do projeto, a primeira opção, marcada como **Padrão do projeto**, e acompanha a mudança quando outro Runner se torna o padrão. Em um projeto sem Runner padrão, ele trabalha no **Runner global**, que o OneUptime executa para todos os projetos. Para manter um repositório no **Runner global** enquanto o projeto tem um Runner padrão, escolha-o. Escolhê-lo exige as mesmas funções que definir os comandos do repositório (Proprietário do projeto, Administrador do projeto ou Administrador de runbooks, ou **Editar: Runbook**), porque o Runner executa esses comandos e os da IA; para qualquer outra pessoa, a edição do cartão fica bloqueada e diz quem pode.

| Runner | O que ele faz com uma tarefa |
| --- | --- |
| **Runner global** | Escreve a mudança e abre o pull request sem compilá-la nem testá-la: a CI do seu repositório verifica a mudança. |
| Um dos seus Runners | Também compila e testa a mudança como diz o `AGENTS.md` do repositório, em um host que você controla. |

Só o Runner em que um repositório trabalha recebe as tarefas dele e um token para ele. O OneUptime abre ele mesmo o pull request de cada tarefa, por isso o token que um Runner recebe para um repositório do GitHub alcança só esse repositório e envia para ele, mas não abre nenhum pull request, e o que recebe para um repositório do GitLab, onde o GitLab deixa o OneUptime criá-lo, é um token de acesso de projeto criado para essa tarefa: alcança só esse projeto, envia e não chama nenhuma API, expira sozinho o mais tardar no fim do dia seguinte em UTC e é revogado quando a tarefa termina. O token de um repositório do Forgejo, Gitea ou Git é o da própria conexão. Em um projeto que desativa **Usar Runners globais** em **Runbooks → Agentes de runbook**, cada repositório precisa de um dos Runners do próprio projeto: o que ele escolhe, ou o Runner padrão do projeto. A página de um Runner lista os repositórios que trabalham nele.

### Execute um Runner próprio

Para executar um Runner em outro lugar, por exemplo em uma máquina perto dos seus repositórios:

:::steps
### Crie o Runner

Crie um Runner em **Runbooks → Agentes de runbook** e clique em **Mostrar instruções de configuração** na linha dele. O comando inclui a chave secreta do Runner, que só um Proprietário do projeto, Administrador do projeto ou Administrador de runbooks pode ler. Ele se parece com isto:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Escolha-o para o repositório

Na página **Configurações** do repositório em Código, abra **Mais configurações**, clique em **Editar** no cartão **Runner** e escolha o Runner. O Runner percebe a mudança no próximo heartbeat, em cerca de um minuto; não há nada para reiniciar.

### Verifique se ele se conecta

O Runner aparece como conectado na página **Runbooks → Agentes de runbook** em um ou dois minutos. Se não aparecer, leia o log do contêiner (`docker logs oneuptime-runner`) em busca de um erro de credenciais ou de rede.
:::

Qualquer forma de executar o contêiner funciona (Docker Compose, Kubernetes e assim por diante), desde que ele tenha estas variáveis e consiga alcançar a sua instância do OneUptime por HTTPS:

| Variável | O que é |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | O id do Runner, do painel. |
| `ONEUPTIME_RUNNER_KEY` | A chave secreta do Runner. |
| `ONEUPTIME_URL` | O endereço da sua instância do OneUptime (`https://oneuptime.com` no OneUptime Cloud). |

> [!NOTE]
> Antes do OneUptime 12, as correções de código por IA rodavam em um componente AI Agent separado (a imagem `oneuptime/ai-agent` com variáveis `AI_AGENT_*`). Ele foi incorporado ao Runner: se você ainda executa um, o [guia de atualização da v11 para a v12](/docs/installation/upgrading) explica como substituí-lo.

## Correções de código automáticas a partir de investigações

Quando uma [investigação de IA](/docs/ai/ai-sre) publica uma análise de causa raiz em um incidente ou um alerta, e a classificação cuidadosa dela recomenda uma mudança no código, a etapa **Remediação** do cartão **OneUptime AI** oferece **Abrir pull request de correção**: uma tarefa de correção cujo contexto inteiro é a análise publicada. Ela não é oferecida quando a solução é operacional, apenas de infraestrutura, externa, uma negação esperada, um erro do usuário ou inconclusiva. As correções elegíveis acontecem sem o clique enquanto **Corrigir novos incidentes automaticamente** estiver ativado em **Incidentes → IA → Configurações** (e **Corrigir novos alertas automaticamente** em **Alertas → IA → Configurações**). A correção começa desativada, inclusive em projetos novos. Sem regras de IA, cada correção elegível é aberta; com regras, só uma para o que corresponde a uma regra, quando a regra tem **Pull requests de correção** ativado (uma regra nova tem), nos repositórios de código que ela nomeia.

Enquanto a correção estiver ativada, uma investigação que termina com uma causa raiz segura e comprovada, que uma alteração de código pode corrigir, coloca na fila a mesma tarefa de correção que o botão cria. A decisão é uma classificação restrita que o servidor verifica, nunca um padrão buscado no texto da análise: só um veredito positivo de correção de código abre um pull request. Falta de evidências, uma solução fora do código e uma classificação que falhou terminam todas sem fazer nada.

Todo o resto é igual ao botão:

- O pull request abre pronto para revisão, escrito a partir da análise publicada, e precisa de um repositório conectado, um dos que as regras correspondentes nomeiam quando nomeiam algum, e de um Runner online para trabalhar nele: o que o repositório escolhe, ou um Runner global.
- Ele conta para o limite diário de tarefas de correção daquele sinal (**Limite diário de tarefas de correção com IA para incidentes** ou **Limite diário de tarefas de correção com IA para alertas**, em **Mais configurações** na página de configurações de IA dele) e para o teto de pull requests abertos do repositório, quando algum deles está definido. Sem definição, nenhum deles limita nada.
- Cada gatilho procura primeiro uma tarefa de correção já na fila ou em execução para o mesmo incidente ou alerta, também quando o que está em execução é uma resposta na tarefa, então um gatilho automático e um clique viram uma única tarefa, não dois pull requests. A verificação é feita de novo quando a tarefa é gravada, sob um bloqueio, então dois gatilhos no mesmo instante iniciam uma única tarefa.
- A execução é escrita pelo sistema, não é atribuída a ninguém, e nada é mesclado sozinho.

Uma correção que se abre sozinha trabalha nos repositórios que as regras correspondentes nomeiam, ou em qualquer repositório conectado quando elas não nomeiam nenhum. **Abrir pull request de correção** só trabalha em um repositório que a pessoa que o pressiona pode usar no Code, e pergunta primeiro qual quando ela pode usar vários e nenhum tem o nome do monitor (veja [Onde as tarefas de correção começam](#onde-as-tarefas-de-correção-começam)).

Em um incidente ou alerta privado, **Abrir pull request de correção** exige o mesmo que aprovar as correções do registro, por meio das equipes que são donas dele, e fica bloqueado para qualquer outra pessoa, dizendo por quê. Todos com acesso ao repositório leem o pull request, então o título, o commit e a descrição dele dizem o que a alteração faz e nada sobre o registro, e o agente de código é instruído a deixar o registro fora do resumo e dos comentários que escreve. Um Runner anterior a esta mudança não recebe uma correção assim, e a tarefa falha dizendo para atualizar o Runner.

## Quando uma correção falha

:::details A execução falha
A correção não pôde ser aplicada, o repositório ou o branch de onde um pedido partiu não pôde ser acessado, ou a chamada ao LLM falhou. Uma falha passageira (o provedor do modelo de IA ocupado ou fora do ar, uma chamada que excedeu o tempo, a rede) é tentada de novo sozinha, até 3 tentativas no total, a segunda depois de 1 minuto e a terceira depois de 4, a menos que a execução possa já ter enviado um branch ou aberto um pull request. Uma falha que se repetiria, como uma chave que o provedor recusa ou a falta de créditos, não é tentada de novo. Quando o turno falha definitivamente, a conversa da tarefa, e a página de onde ela foi iniciada, mostram o motivo e oferecem tentar de novo. O **Registro** do turno tem o log completo da execução.
:::

:::details O Runner para no meio de uma execução
Uma execução cujo heartbeat está em silêncio há mais de 12 minutos é tentada de novo sozinha, da mesma forma, quando não enviou nada, a tarefa dela não tem pull request e ainda restam tentativas. Caso contrário, é encerrada com um erro, porque o Runner pode já ter enviado parte de um branch de correção; inicie-a de novo de onde você a iniciou. Um comando que o agente de código executa mantém o heartbeat enquanto roda, então um build ou uma suíte de testes longa não é confundido com um Runner parado.
:::

:::details Nenhum Runner assume a tarefa
Uma tarefa que espera mais de 30 minutos enquanto o Runner que deve assumi-la não está conectado - o que o repositório dela escolhe, o Runner padrão do projeto para um repositório que não escolhe nenhum, ou um Runner global - falha, com uma mensagem que diz qual, então ela nunca aparece em andamento para sempre. Um Runner que não assume correções de código conta como não conectado: um iniciado com `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, ou um Runner global anterior a 14.0.94. O Código diz isso antes de você pedir uma tarefa. Quando um Runner está online mas ocupado, as tarefas na fila esperam a vez delas. Um Runner anterior a Código nunca recebe um pedido de Código: atualize um Runner que você mesmo executa junto com o servidor.
:::

:::details O servidor recusa as credenciais
A tarefa falha e diz qual servidor recusou as credenciais com que o OneUptime entrou, e qual repositório ela não conseguiu clonar ou para qual não conseguiu enviar seu branch. Ela não é tentada de novo no branch padrão do repositório: num servidor em que as pessoas entram com contas do Windows, como o Azure DevOps Server, um segundo login recusado pode contar para o bloqueio da conta. No GitHub, verifique se a GitHub App do OneUptime ainda está instalada com acesso ao repositório. Nos outros, verifique se o nome de usuário e a senha ou o token ainda conseguem ler o repositório e enviar para ele, e dê novos com **Substituir o token de acesso** na página **Configurações** do repositório. Depois tente a tarefa de novo.
:::

## Privacidade

O clone do seu repositório fica em um espaço de trabalho dentro do contêiner do Runner e é apagado quando a execução termina, com sucesso ou não. O Runner nunca tem a chave de API do seu provedor de LLM: o servidor do OneUptime faz as chamadas ao LLM por ele, e também executa as consultas de telemetria de produção. O OneUptime não guarda o seu repositório e não treina com o seu código.

Para você poder verificar o que a IA fez, o **Registro** de cada turno guarda trechos do seu código: cada mensagem enviada ao modelo, o que o modelo respondeu e o que cada ferramenta recebeu e devolveu. Ele guarda até 20.000 caracteres de cada um, e até 10.000 do que uma ferramenta recebeu. Só Project Owners e Project Admins podem ler esse texto. Todos os outros que podem abrir a tarefa veem cada passo sem ele, e os registros de IA nunca o contêm. O registro é apagado com a tarefa dele: 90 dias após a última mensagem da tarefa, a menos que o administrador de uma instalação de hospedagem própria defina outro prazo. [Retenção de dados](/docs/telemetry/data-retention) diz o que é mantido por mais tempo.

Hospede você mesmo o OneUptime, o Runner e o modelo (com o Ollama, por exemplo), e o seu código nunca sai da sua infraestrutura.

## Próximos passos

:::cards
- [GitHub App](/docs/ai/github-app): Peça uma alteração, uma revisão ou uma avaliação pelo próprio GitHub.
- [AI SRE](/docs/ai/ai-sre): As investigações cujas análises as tarefas de correção podem transformar em pull requests.
- [Agentes de runbook](/docs/runbooks/agents): O worker que realiza cada execução de correção.
:::
