# Retenção de dados

O OneUptime mantém os seus registros, traços, métricas e perfis por um número de dias e depois os exclui: 15 dias, a menos que você mude isso. Esta página mostra como esse número é calculado, como mudá-lo para o projeto inteiro e como manter parte da telemetria por mais ou menos tempo que o resto.

:::cards
- [Por quanto tempo a telemetria é mantida](#por-quanto-tempo-a-telemetria-é-mantida): A ordem em que o OneUptime lê as configurações.
- [Mudar a retenção do projeto](#mudar-a-retenção-do-projeto): Um único número para toda a sua telemetria.
- [Manter parte da telemetria por mais ou menos tempo](#manter-parte-da-telemetria-por-mais-ou-menos-tempo): Por tipo, gravidade, status ou serviço.
- [Quanto custa a retenção](#quanto-custa-a-retenção): A cobrança no OneUptime Cloud, o disco na hospedagem própria.
:::

## Por quanto tempo a telemetria é mantida

Cada registro, span, ponto de métrica e amostra de perfil recebe a sua retenção quando chega. O OneUptime calcula por quantos dias mantê-lo, marca a data em que ele expira e o exclui depois dessa data. A configuração mais específica vence:

```mermaid title="Qual configuração decide por quanto tempo uma entrada é mantida"
flowchart TB
    arrive["Chega um registro,<br/>um span ou um<br/>ponto de métrica"] --> resource{"Definida no seu<br/>serviço ou recurso?"}
    resource -->|"Não"| byType{"Definida no projeto<br/>para este tipo?"}
    byType -->|"Não"| projectDefault["Padrão do projeto:<br/>15 dias, salvo<br/>alteração"]
    resource -->|"Sim"| stamped["Marcado com uma<br/>expiração: chegada<br/>mais os dias"]
    byType -->|"Sim"| stamped
    projectDefault --> stamped
    stamped --> deleted["Excluído depois<br/>dessa data"]
```

Em detalhe, o OneUptime lê estas configurações nesta ordem, e a primeira definida decide:

| Ordem | Configuração | Onde é definida |
| --- | --- | --- |
| 1 | Dias para uma gravidade de registro ou um status de span, para um serviço ou recurso | **Retenção por tipo de telemetria**, em **Mais configurações** na sua página **Configurações** |
| 2 | Dias para um tipo de telemetria, para um serviço ou recurso | O mesmo cartão |
| 3 | Dias para tudo o que vem de um serviço ou recurso | **Retenção de Dados de Telemetria**, em **Mais configurações** na mesma página |
| 4 | Dias para uma gravidade de registro ou um status de span, para o projeto | **Retenção por tipo de telemetria**, em **Mais configurações** de **Retenção de dados** |
| 5 | Dias para um tipo de telemetria, para o projeto | O mesmo cartão |
| 6 | Dias para todo o resto | **Retenção Padrão (Dias)**, em **Retenção de dados** |

- **As configurações 1 a 5 são substituições de retenção.** Elas fazem parte da [Edição Enterprise](/docs/self-hosted/enterprise), e do plano Scale no OneUptime Cloud. Sem elas, cada entrada é mantida pelo padrão do projeto.
- **Uma mudança vale para a telemetria nova.** Uma entrada mantém a data que recebeu: uma retenção mais curta não a exclui antes, e uma mais longa não a mantém por mais tempo. As entradas novas seguem uma mudança em cerca de cinco minutos.
- **As exceções seguem aquilo em que foram encontradas.** Uma exceção é mantida pelo mesmo tempo que o span ou o registro de onde veio. As Session Replays têm uma retenção própria: veja [Outros dados com retenção própria](#outros-dados-com-retenção-própria).
- **Os eventos de segurança são mantidos da mesma forma.** As regras de detecção, Executar em eventos passados e as caçadas só leem até onde os eventos de segurança são mantidos, e dizem isso onde precisariam de mais: veja [Eventos de segurança](/docs/telemetry/security-events).
- **Retenção máxima em todo o servidor.** Em uma instalação auto-hospedada, o administrador da instância pode definir **Retenção máxima de telemetria (dias)** e **Retenção padrão de telemetria (dias)** no Admin Dashboard (com exceções opcionais por projeto). Novos registros nunca excedem o máximo efetivo, enquanto as configurações salvas permanecem intactas.
- **No máximo dez anos.** Nenhuma configuração mantém a telemetria por mais de 3.650 dias: o OneUptime recusa um número maior e conta como 3.650 um que foi salvo antes.

## Antes de começar

- **Uma função que altere o projeto.** Proprietário do projeto ou Administrador do projeto mudam a retenção do projeto. A retenção de um serviço ou recurso exige a função que altera as outras configurações dele.
- **Para as substituições, a Edição Enterprise ou o plano Scale.** Uma instalação de hospedagem própria precisa de uma licença Enterprise, e um projeto do OneUptime Cloud do plano Scale ou superior. A retenção padrão do projeto existe em todas as edições e planos.

## Mudar a retenção do projeto

:::steps
### Abrir a retenção de dados

Acesse **Configurações do projeto → Telemetria e APM → Retenção de dados**. **Telemetria e APM** começa recolhido no menu lateral: clique nele para abri-lo. O cartão **Retenção de Dados de Telemetria** mostra a **Retenção Padrão (Dias)**.

### Definir o número de dias

Clique em **Editar configurações de retenção**, digite o número de dias, pelo menos 1, e clique em **Salvar alterações**.
:::

O novo número vale para cada entrada que chega a partir de então e não tem uma substituição própria.

## Manter parte da telemetria por mais ou menos tempo

As substituições mantêm por mais tempo o que você precisa e por menos tempo o resto: registros de erro por um trimestre, por exemplo, e registros de depuração por alguns dias.

### Para o projeto inteiro

Abaixo do padrão, recolhido em **Mais configurações**, o cartão **Retenção por tipo de telemetria** define dias para cada tipo de telemetria. Clique em **Editar substituições**, preencha os campos de que precisa e deixe os outros em branco:

| Tipo | Campos |
| --- | --- |
| Registros | **Padrão dos logs (dias)**, e um campo para cada gravidade de registro |
| Traços | **Padrão dos traces (dias)**, e um campo para cada status de span: Erro, Ok e Não definido |
| Métricas | **Padrão das métricas (dias)** |
| Perfis | **Padrão dos perfis (dias)** |

Um campo deixado em branco recorre à configuração seguinte da ordem acima, então uma gravidade sem dias próprios mantém os seus registros pelo padrão dos registros.

### Para um serviço ou recurso

Abra a página **Configurações** do serviço ou do recurso e depois **Mais configurações**. O seu cartão **Retenção de Dados de Telemetria** tem **Reter dados de telemetria por (dias)**, um único número para tudo o que ele envia, e o seu cartão **Retenção por tipo de telemetria** tem os mesmos campos que o do projeto. Deixe um campo em branco para usar as configurações do projeto.

Serviços, hosts, clusters Kubernetes, hosts Docker e Podman, clusters Docker Swarm, Proxmox e Ceph, storage arrays, vCenters, bancos de dados, funções serverless, ambientes de nuvem, aplicações RUM e frotas IoT têm todos esses cartões. Veja [Serviços](/docs/telemetry/services#alterar-um-serviço) para a página **Configurações** de um serviço.

### Quando o plano ou a licença não inclui mais as substituições

- **Em uma instalação de hospedagem própria**, as substituições deixam de valer quando o teste Enterprise ou o período de carência termina sem uma licença. A telemetria nova é mantida pelo padrão do projeto, os cartões ficam somente leitura e nada do que você definiu é excluído: ative uma licença e elas voltam a valer. Veja [Edição Enterprise](/docs/self-hosted/enterprise#quando-uma-licença-expira-ou-está-ausente).
- **No OneUptime Cloud**, uma substituição que um teste ou um plano superior deixou definida continua valendo abaixo do plano Scale, e a telemetria é cobrada pelos dias que ela define. Você pode removê-la em todos os planos: clique em **Remover substituição** sob o cartão de upgrade. A do projeto fica em **Mais configurações** de **Retenção de dados**, e a de um serviço ou recurso, em **Mais configurações** na sua página **Configurações**. Pela API, defina `telemetryRetentionConfig` como `null` e, em um serviço ou recurso, também `retainTelemetryDataForDays`. Definir uma substituição de novo, mesmo com menos dias, exige o plano Scale.

## Outros dados com retenção própria

| Dados | Mantidos por | Onde mudar |
| --- | --- | --- |
| Session Replays | 7 dias, salvo alteração | A política de gravação da aplicação RUM: veja [Gerenciar aplicações](/docs/rum/applications#retenção-da-reprodução-de-sessões). |
| Registros de monitores, uma linha por verificação | 1 dia, salvo alteração | Em uma instalação de hospedagem própria, **Retenção de Registros do Monitor (Dias)** no Admin Dashboard |
| Métricas de monitores, e as métricas que os SLOs registram | 30 dias, salvo alteração | Em uma instalação de hospedagem própria, **Retenção de Métricas do Monitor (Dias)** no Admin Dashboard |
| [Uso de telemetria](/docs/telemetry/usage), uma contagem por recurso, sinal e dia | 120 dias, salvo alteração | Em uma instalação de hospedagem própria, **Retenção do Uso de Telemetria (Dias)** no Admin Dashboard |
| Incidentes e alertas resolvidos, com suas linhas do tempo, notas e arquivos | Até o projeto escolher um período | **Incidentes → Configurações → Retenção de dados** e **Alertas → Configurações → Retenção de dados**: veja [Retenção de dados](/docs/incidents/settings#retenção-de-dados). Em uma instalação de hospedagem própria, **Manter por no máximo** no Admin Dashboard sujeita todos os projetos a um limite |
| Logs de notificação: e-mails, SMS, chamadas, notificações push, webhooks e mensagens de WhatsApp, Telegram e do espaço de trabalho | 30 dias, salvo alteração; 3 dias no OneUptime Cloud | Em uma instalação de hospedagem própria, **Logs de notificação** no Admin Dashboard |
| Logs de execução: execuções de fluxos de trabalho, execuções de políticas de plantão e os chamados que enviaram, execuções de pipelines de dados e registros de IA | 90 dias, salvo alteração; no OneUptime Cloud, 30 dias, e 90 para execuções de pipelines de dados | Em uma instalação de hospedagem própria, **Logs de execução** no Admin Dashboard |
| A verificação por trás de cada incidente, alerta e mudança de status de um monitor, como **Ver registros** a mostra | Na íntegra por 90 dias, salvo alteração, 90 dias no OneUptime Cloud; depois, apenas seu resumo: código de status, tempo de resposta e os critérios que atendeu | Em uma instalação de hospedagem própria, **Verificações completas** no Admin Dashboard |
| As tarefas de código, as investigações de incidentes e alertas e os chats do OneUptime AI, com cada passo que a IA deu | 90 dias, salvo alteração, 90 dias no OneUptime Cloud, contados a partir da última mensagem de uma tarefa ou chat; o que ainda está em andamento é mantido, assim como uma tarefa cujo pedido de pull está aberto ou cuja correção mesclada ainda está sendo verificada em produção | Em uma instalação de hospedagem própria, **Tarefas, investigações e chats** no Admin Dashboard |
| As mudanças de status de cada monitor, com a verificação por trás de cada uma, e seu feed | Todas, salvo alteração; no OneUptime Cloud, os itens do feed por 3 anos | Em uma instalação de hospedagem própria, **Mudanças de status** no Admin Dashboard |

### Histórico de status dos monitores

O tempo de atividade, as páginas de status e os SLOs são calculados a partir das mudanças de status de cada monitor, por isso todas são mantidas até que um administrador escolha uma duração em **Histórico de status dos monitores** no Admin Dashboard: 400 dias, ou 2, 3 ou 5 anos. Depois, todos os dias:

- Cada mudança de status que terminou há mais tempo que isso é excluída, com a verificação por trás dela, assim como cada item mais antigo do feed de um monitor.
- O status atual de um monitor, e cada mudança que cobre parte dos últimos 90 dias, sempre permanecem, para que as páginas de status, as visões gerais dos monitores e os grupos de monitores nunca percam um dia que mostram.
- Cada duração é maior que os 366 dias que um SLO pode olhar para trás, então um SLO mede o mesmo.
- O tempo de atividade de um intervalo que começa antes da mudança mais antiga mantida conta só o tempo que as mudanças mantidas cobrem, e a linha do tempo de status de um monitor começa nessa mudança.

## Quanto custa a retenção

- **No OneUptime Cloud**, a telemetria é cobrada por GB ingerido, e o preço por GB inclui 15 dias de retenção. Uma retenção mais longa custa proporcionalmente mais: 30 dias custam o dobro por GB que 15. Uma retenção mais curta custa proporcionalmente menos, mas uma retenção de menos de 7 dias é cobrada como 7 dias. Cada entrada é cobrada pelos dias em que é mantida: um tipo de telemetria, uma gravidade de registro, um status de span ou um serviço que você mantém por mais tempo custa mais que o restante, e o que você mantém por menos tempo custa menos. Uma exceção não custa mais quando é mantida por mais tempo com o registro ou o span de onde veio. Uma substituição que um teste ou um plano superior deixou definida também conta, até que você [a remova](#quando-o-plano-ou-a-licença-não-inclui-mais-as-substituições). **Configurações do projeto → Telemetria e APM → Uso** mostra, dia a dia, quanto cada serviço enviou e por quanto tempo isso é mantido.
- **Na hospedagem própria**, a telemetria fica no ClickHouse, e a retenção multiplica o disco dele. Veja [Dimensionamento](/docs/installation/sizing#a-retenção-e-como-ela-afeta-o-armazenamento).

A telemetria de que você não precisa não custa nada se nunca for armazenada: os [Filtros de descarte e regras de mascaramento](/docs/telemetry/drop-filters-and-scrub-rules) a descartam quando ela chega.

## Solução de problemas

:::details Reduzi a retenção, mas os dados antigos continuam lá
Uma entrada mantém a data de expiração que recebeu quando chegou. As entradas armazenadas antes da mudança são excluídas nas suas próprias datas, e só as entradas novas seguem a nova retenção.
:::

:::details Os cartões de substituição mostram um convite para upgrade
As substituições de retenção exigem a Edição Enterprise em uma instalação de hospedagem própria, e o plano Scale no OneUptime Cloud. Até lá, tudo é mantido pelo padrão do projeto.
:::

:::details O espaço em disco volta um dia depois que os dados expiram
As entradas expiradas deixam de aparecer em pesquisas, gráficos e listas assim que expiram. No disco, os registros, as métricas, os traços, as exceções e os perfis são excluídos na primeira meia-noite depois disso, então o espaço deles volta até um dia depois.
:::

## Próximos passos

:::cards
- [Chaves de ingestão](/docs/telemetry/ingestion-keys): Envie telemetria para o seu projeto.
- [Filtros de descarte e regras de mascaramento](/docs/telemetry/drop-filters-and-scrub-rules): Mantenha só a telemetria de que você precisa.
- [Serviços](/docs/telemetry/services): Defina a retenção própria de um serviço.
- [Edição Enterprise](/docs/self-hosted/enterprise): O que as substituições de retenção trazem.
:::
