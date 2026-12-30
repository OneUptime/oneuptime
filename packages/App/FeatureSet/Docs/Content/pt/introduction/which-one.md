# Qual devo usar?

Algumas coisas no OneUptime se parecem. Esta página coloca cada conjunto lado a lado, com a finalidade de cada um, para que você escolha o certo logo na primeira vez. Cada tabela cabe em uma tela, e a primeira coluna abre a página que trata daquela escolha em detalhe.

:::cards
- [Incidente, alerta ou outro tipo de problema?](#incidente-alerta-ou-outro-tipo-de-problema): O que um problema se torna no OneUptime.
- [Fluxo de trabalho, runbook, playbook ou regra de IA?](#fluxo-de-trabalho-runbook-playbook-ou-regra-de-ia): Com o que automatizar.
- [Grupo de monitores, serviço ou rótulo?](#grupo-de-monitores-serviço-ou-rótulo): Como agrupar o que você monitora.
- [Sonda, agente, coletor ou Runner?](#sonda-agente-coletor-ou-runner): O que instalar, e a chave que cada um usa.
- [Painel, painel público ou página de status?](#painel-painel-público-ou-página-de-status): O que compartilhar, e com quem.
- [Monitor de Servidor / VM ou Hosts?](#monitor-de-servidor-vm-ou-hosts): Duas formas de vigiar uma máquina.
- [Monitor de Site, API, Sintético ou Real User Monitoring?](#monitor-de-site-api-sintético-ou-real-user-monitoring): Como acompanhar o que os usuários alcançam.
- [Filtro de descarte, regra de limpeza, pipeline de logs ou Scrub It?](#filtro-de-descarte-regra-de-limpeza-pipeline-de-logs-ou-scrub-it): Onde filtrar, mascarar ou transformar telemetria.
- [Qual recurso de IA devo usar?](#qual-recurso-de-ia-devo-usar): Todas as capacidades de IA do OneUptime lado a lado.
- [Cloud, App Platforms ou Serverless?](#cloud-app-platforms-ou-serverless): Qual visualização de nuvem abrir.
- [Qual produto de banco de dados devo usar?](#qual-produto-de-banco-de-dados-devo-usar): Observabilidade, saúde, consultas SQL, qualidade de dados e segurança.
:::

## Incidente, alerta ou outro tipo de problema?

A maioria dos problemas é um incidente ou um alerta: escolha por quem o problema afeta. Os outros são registros que o OneUptime mantém para você, e cada um deles pode levar a um incidente ou a um alerta.

| Registro | O que é | Use quando |
| --- | --- | --- |
| [Incidente](/docs/incidents/index) | Um problema que afeta seus usuários. Ele pode acionar quem está de plantão e aparecer nas suas páginas de status. | Os clientes percebem, ou logo vão perceber: uma queda, uma lentidão, um checkout que falha. |
| [Alerta](/docs/alerts/index) | Um problema para a sua equipe. Ele pode acionar quem está de plantão, mas nunca aparece em uma página de status. | Sua equipe deve agir antes que os usuários percebam: um disco enchendo, um certificado prestes a expirar. |
| [Episódio](/docs/incidents/episodes) | Um grupo de incidentes relacionados, ou de alertas relacionados, tratado como um só. | Uma única causa gerou muitos incidentes ou alertas. As regras de agrupamento abrem episódios para você. |
| [Exceção](/docs/telemetry/exceptions) | Todas as ocorrências de um erro que o seu código lança, agrupadas, com o stack trace. | Você quer corrigir um bug. Um monitor de exceções pode gerar um alerta ou um incidente quando os erros disparam. |
| [Insight de IA](/docs/ai/ai-sre#insights-detecção-proativa) | Um problema que o OneUptime encontrou na sua telemetria antes que algo acionasse alguém, como um pico de logs de erro. | Você quer avisos antecipados. Um insight nunca aciona ninguém e nunca abre um incidente: ele espera em uma caixa de entrada. |
| [Caso de segurança](/docs/telemetry/security-cases) | Uma ameaça que vale a pena investigar, com todas as detecções sobre o mesmo usuário, host ou endereço. | Sua equipe de segurança investiga. **Declarar incidente** em um caso abre um incidente quando há usuários afetados. |

Um alerta pode ser vinculado ao incidente do qual acabou fazendo parte, então começar com um alerta não faz você perder nada.

## Fluxo de trabalho, runbook, playbook ou regra de IA?

Os quatro podem ser executados sozinhos. Escolha pelo que eles afetam e por quem escreveu as etapas.

| Ferramenta | O que faz | Use quando |
| --- | --- | --- |
| [Fluxo de trabalho](/docs/workflows/index) | Blocos em uma tela que são executados quando o gatilho deles dispara: um incidente é criado, um horário programado chega, outra ferramenta chama uma URL. | Você quer conectar o OneUptime a outras ferramentas, ou agir sobre os registros dele, sem escrever código. |
| [Runbook](/docs/runbooks/index) | Seu procedimento de resposta em etapas, de checklists manuais a scripts, requisições HTTP e kubectl, executado em um incidente, um alerta ou um evento de manutenção. | Os responsáveis pela resposta devem seguir as mesmas etapas todas as vezes. As regras de runbook iniciam um runbook nos incidentes que correspondem. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Etapas que respondem a um caso de segurança: preservar as evidências, acionar quem está de plantão, suspender um usuário. | Sua equipe de segurança responde ao mesmo tipo de ameaça da mesma forma todas as vezes. |
| [Regra de IA](/docs/ai/ai-sre#quais-incidentes-são-investigados-e-corrigidos) | Decide quais novos incidentes e alertas a OneUptime AI investiga e corrige, e se ela pergunta antes. | A OneUptime AI deve trabalhar apenas em alguns incidentes, ou corrigir sem perguntar. Sem nenhuma regra, ela investiga todos. |

## Grupo de monitores, serviço ou rótulo?

Os três reúnem coisas, para leitores diferentes. Eles também funcionam juntos: os monitores de um serviço podem formar um grupo de monitores, e todos eles podem levar o mesmo rótulo.

| Escolha | O que é | Use quando |
| --- | --- | --- |
| [Grupo de monitores](/docs/monitor/monitor-groups) | Vários monitores reunidos em um único status, o pior entre eles, com a sua própria disponibilidade. | Os clientes devem ver uma única linha em uma página de status para algo feito de vários monitores, como Checkout. |
| [Serviço](/docs/telemetry/services) | Um aplicativo que o OneUptime encontrou na sua telemetria, com os logs, traces, métricas, incidentes e proprietários dele em uma única página. | Você quer tudo sobre um aplicativo em um só lugar. Ele aparece sozinho a partir do seu `service.name`. |
| [Rótulo](/docs/configuration/label-and-owner-rules) | Uma etiqueta que você coloca em monitores e na maioria dos outros registros. Um registro pode ter vários. | Você quer filtrar listas, limitar as permissões de uma equipe ou selecionar registros em regras. |

Os grupos de monitores começam desativados: ative-os em **Configurações do projeto → Básico → Produtos**.

## Sonda, agente, coletor ou Runner?

A maior parte do OneUptime não precisa de nada instalado: instale algo apenas para alcançar o que o OneUptime não consegue ver de fora. Cada um abre uma conexão de saída, com uma chave do seu próprio tipo.

| Instalação | O que faz | Instale quando | Chave que usa |
| --- | --- | --- | --- |
| [Sonda personalizada](/docs/probe/custom-probe) | Executa as verificações dos seus monitores de dentro da sua rede. | O que você verifica está atrás do seu firewall. As sondas do próprio OneUptime verificam o que é público. | O próprio ID de sonda e a própria chave |
| [Agente de infraestrutura](/docs/monitor/server-monitor) | Relata a CPU, a memória, os discos e os processos de uma máquina a um monitor legado de servidor / VM. | Você mantém um monitor de servidor / VM existente; use Hosts para novos servidores. | A chave secreta do monitor |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Envia as métricas, os logs e os processos de uma máquina. **Adicionar host** o instala com um único comando. | Você quer uma máquina em **Hosts**, com a telemetria dela. | Uma chave de ingestão |
| [Agente Kubernetes](/docs/telemetry/kubernetes-agent) | Coleta as métricas, os eventos, os logs e os traces de um cluster. Você o instala com o Helm. | Você usa Kubernetes. | Uma chave de ingestão |
| [Runner](/docs/runbooks/agents) | Executa etapas de runbook, como Bash, SSH e kubectl, dentro da sua infraestrutura. | Seus runbooks precisam alcançar seus próprios hosts e clusters. | O próprio ID de Runner e a própria chave |

### Chave de ingestão ou chave de API?

| Chave | O que ela permite fazer | Onde você a cria |
| --- | --- | --- |
| [Chave de ingestão](/docs/telemetry/ingestion-keys) | Enviar telemetria para o projeto, e nada mais. | **Configurações do projeto → Telemetria e APM → Chaves de ingestão** |
| [Chave de API](/docs/permissions/index#chaves-de-api) | Ler e alterar o projeto pela API, pela CLI, pelo Terraform ou por um assistente de IA, com as permissões que você der a ela. | **Configurações do projeto → Avançado → Chaves de API** |

Nenhuma das duas funciona no lugar da outra.

## Painel, painel público ou página de status?

Escolha por quem deve ver.

| Compartilhar | Quem vê | Use quando |
| --- | --- | --- |
| [Painel](/docs/dashboards/index) | As pessoas que entram no seu projeto. | Sua equipe acompanha gráficos e listas: uma tela de plantão, a visão própria de uma equipe. |
| [Painel público](/docs/dashboards/sharing) | Qualquer pessoa com o link, a menos que você adicione uma senha, limite-o a alguns endereços IP ou hospede-o no seu próprio domínio. | Pessoas de fora do projeto devem ver seus gráficos, como um parceiro ou uma tela na parede. |
| [Página de status](/docs/status-pages/index) | Seus clientes, em público, ou apenas os usuários privados que você deixar entrar. | Os clientes querem saber se seus serviços funcionam, e ser avisados sobre incidentes e manutenções. |

Uma página de status fala em incidentes e nos nomes que você dá aos seus monitores; um painel mostra os números por trás deles.

## Monitor de Servidor / VM ou Hosts?

Use Hosts para todos os novos servidores Linux, Windows e macOS. Os monitores de Servidor / VM são legados: os existentes continuam funcionando e Criar monitor não os oferece mais.

| Escolha | O que oferece | Use quando |
| --- | --- | --- |
| [Monitor de Servidor / VM](/docs/monitor/server-monitor) | Monitor legado alimentado pelo Agente de Infraestrutura, com critérios que abrem alertas ou incidentes sobre CPU, memória, disco ou processos. | Você já tem monitores de Servidor / VM em execução e quer mantê-los como estão. |
| [Hosts](/docs/telemetry/hosts) | Recomendado para todos os novos servidores: OpenTelemetry Collector gerenciado via OpAMP, com métricas, logs, processos, monitores de Host e vínculos com serviços e traces. | Você está adicionando um novo servidor ou VM, ou quer observabilidade de infraestrutura em toda a frota com configuração remota. |

Um Monitor de Servidor / VM usa a chave secreta do monitor; Hosts usa uma chave de ingestão.

## Monitor de Site, API, Sintético ou Real User Monitoring?

Os três primeiros executam verificações agendadas a partir de sondas. O quarto mede o que navegadores e aplicativos móveis reais realmente vivenciam.

| Escolha | Como verifica | Use quando |
| --- | --- | --- |
| [Monitor de Site](/docs/monitor/website-monitor) | Carrega uma URL a partir de uma sonda e verifica status HTTP, tempo de resposta, cabeçalhos e texto da página. | Você quer verificações rápidas de disponibilidade para uma página web ou loja. |
| [Monitor de API](/docs/monitor/api-monitor) | Envia uma requisição HTTP com método, cabeçalhos e corpo personalizados e avalia campos JSON, status e latência. | Você quer validar endpoints REST, GraphQL ou webhooks. |
| [Monitor Sintético](/docs/monitor/synthetic-monitor) | Executa um script Playwright em um navegador real sem interface em fluxos de várias etapas como login e checkout. | Você precisa testar jornadas interativas, renderização JavaScript ou capturas de tela. |
| [Real User Monitoring](/docs/rum/index) | Coleta carregamentos de página, Core Web Vitals, chamadas de rede e erros de frontend em sessões reais. | Você quer ver como usuários reais vivenciam seu aplicativo em diferentes dispositivos e regiões. |

Use sondas para detectar quedas mesmo sem tráfego e Real User Monitoring para acompanhar a experiência real dos visitantes.

## Filtro de descarte, regra de limpeza, pipeline de logs ou Scrub It?

Os quatro controlam o que é armazenado na sua telemetria. Escolha conforme queira descartar dados, mascarar campos, transformar logs ou rodar proteção automática de PII.

| Ferramenta | O que faz | Use quando |
| --- | --- | --- |
| [Filtro de descarte](/docs/telemetry/drop-filters-and-scrub-rules) | Descarta logs, métricas ou traces correspondentes na ingestão antes de serem armazenados ou cobrados. | Verificações ruidosas ou telemetria de depuração desperdiçam espaço e orçamento. |
| [Regra de limpeza](/docs/telemetry/drop-filters-and-scrub-rules) | Mascara ou aplica hash em campos sensíveis dentro de logs, traces ou métricas na ingestão. | Você conhece as chaves ou padrões exatos, como tokens ou e-mails, que devem ser ocultados na chegada. |
| [Pipeline de logs](/docs/telemetry/log-pipelines) | Analisa, enriquece, renomeia e remapeia atributos de logs com processadores ordenados. | Linhas de log brutas precisam de campos estruturados, severidade ou normalização. |
| [Scrub It](/docs/data-security/telemetry) | Detecção automática de PII e segredos de Segurança de Dados nos fluxos de telemetria, com políticas e achados. | Você quer descoberta contínua de dados sensíveis e mascaramento de conformidade em toda a telemetria. |

Filtros de descarte e regras de limpeza rodam na ingestão antes do armazenamento; pipelines de logs remodelam o restante.

## Qual recurso de IA devo usar?

O OneUptime oferece seis capacidades de IA para tarefas diferentes: fazer perguntas, investigar incidentes, executar tarefas operacionais, corrigir código, conectar agentes externos e observar seus próprios LLMs.

| Recurso | O que faz | Use quando |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Chat interativo sobre logs, métricas, traces, incidentes e monitores do seu projeto, com citações. | Você quer respostas rápidas e consultas sobre seus dados operacionais ao vivo. |
| [OneUptime AI](/docs/ai/ai-sre) | Investiga automaticamente novos incidentes e alertas na telemetria e publica descobertas na linha do tempo. | Você quer análise automática de causa raiz sempre que algo acionar um alerta. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Agentes autônomos que diagnosticam e corrigem problemas de infraestrutura usando seus runbooks e Runners. | Você quer correções operacionais guiadas ou automáticas em hosts e clusters. |
| [Code](/docs/ai/ai-agent) | Conecta-se aos seus repositórios de código, diagnostica bugs a partir de exceções ou incidentes e abre pull requests. | Você quer que a IA rastreie erros até o código-fonte e redija correções. |
| [MCP Server](/docs/ai/mcp-server) | Expõe ferramentas do OneUptime via Model Context Protocol para clientes de IA externos como Claude, Cursor e VS Code. | Você quer que seu próprio assistente de código ou operação leia e aja no OneUptime. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Monitora suas próprias aplicações de IA: latência de modelo, uso de tokens, custo, prompts e erros via OpenTelemetry. | Você desenvolve recursos com LLM e quer acompanhar desempenho e gastos. |

Os cinco primeiros ajudam você a operar o OneUptime; AI / LLM Observability monitora os apps de IA que você cria.

## Cloud, App Platforms ou Serverless?

Os três mostram o que você executa em provedores de nuvem. Escolha conforme a camada de abstração onde sua carga roda.

| Visualização | O que acompanha | Use quando |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Contas de provedores de nuvem (AWS, GCP, Azure), recursos de infraestrutura, postura IAM e gastos em nuvem. | Você quer visibilidade por conta sobre VMs, buckets, redes e cobrança. |
| [App Platforms](/docs/telemetry/cloud-environments) | As plataformas gerenciadas em que os seus aplicativos rodam: Amazon ECS e Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances e App Service. | Seus apps rodam em uma PaaS onde builds, deploys e logs ficam na plataforma. |
| [Serverless](/docs/telemetry/serverless-functions) | Cargas Function-as-a-Service como AWS Lambda, Cloud Functions e Azure Functions. | Você acompanha invocações, partidas a frio, duração e erros por função. |

Conecte uma conta na nuvem, e Cloud lista o que há nela, funções incluídas. Um aplicativo em uma plataforma gerenciada aparece em App Platforms, e uma função em Serverless, quando chegam os seus primeiros dados do OpenTelemetry.

## Qual produto de banco de dados devo usar?

Bancos de dados aparecem em cinco lugares no OneUptime porque telemetria, disponibilidade, verificações SQL, qualidade de dados e segurança respondem a perguntas diferentes.

| Produto | O que verifica | Use quando |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Telemetria de banco de dados: latência de consultas, consultas lentas, conexões, bloqueios e vazão via OpenTelemetry. | Você quer observabilidade profunda de desempenho para PostgreSQL, MySQL, MongoDB ou Redis. |
| [Monitor de Saúde de Banco de Dados](/docs/monitor/database-health-monitor) | Verifica conectividade, atraso de replicação, saturação de pool e saúde do motor em horários programados. | Você quer alertas quando um banco de dados ficar inacessível ou não saudável. |
| [Monitor SQL](/docs/monitor/sql-monitor) | Executa uma consulta SQL personalizada conforme agenda e verifica linhas ou valores retornados frente a critérios. | Você quer validar regras de negócio ou operação diretamente a partir de resultados SQL. |
| [Data Observability](/docs/data-observability/index) | Acompanha atualização de tabelas, volume, alterações de esquema e anomalias em warehouses e pipelines. | Equipes de dados precisam saber quando tabelas analíticas ficam desatualizadas ou quebram silenciosamente. |
| [Data Security](/docs/data-security/index) | Descobre dados sensíveis, monitora padrões de acesso arriscados e aplica políticas de conformidade em repositórios de dados. | Equipes de segurança precisam encontrar PII exposta e auditar acessos a bancos de dados. |

Comece por Databases para desempenho, Monitor de Saúde de Banco de Dados para disponibilidade e Data Observability para atualização em warehouses.

## Próximos passos

:::cards
- [Glossário](/docs/introduction/glossary): Cada palavra que o OneUptime usa, em uma ou duas frases.
- [Conceitos básicos](/docs/introduction/core-concepts): Como as peças se conectam, em uma única página.
- [Início rápido](/docs/introduction/quickstart): Um monitor, um acionamento e uma página de status em quinze minutos.
:::
