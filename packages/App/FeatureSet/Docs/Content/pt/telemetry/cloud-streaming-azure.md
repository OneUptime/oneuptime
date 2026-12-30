# Transmitir métricas e logs do Azure Monitor

Uma assinatura do Azure conectada pode transmitir as métricas do Azure Monitor e os logs de recursos para o OneUptime. As configurações de diagnóstico os enviam para hubs de eventos da sua assinatura, e o OneUptime lê os hubs de eventos a cada minuto: a maioria das métricas principais chega poucos minutos depois de o Azure Monitor tê-las, em vez de esperar a próxima leitura da conexão, e os logs de recursos chegam como logs do OneUptime, cada um arquivado sob o recurso a que se refere. Um único comando no Azure Cloud Shell configura tudo, e não há nada para executar.

:::cards
- [Como funciona](#como-funciona): As configurações de diagnóstico enviam para um hub de eventos em cada região, e o OneUptime os lê.
- [Configurar a transmissão](#configurar-a-transmissão): Escolha o que transmitir, ative a leitura e execute um comando.
- [O que chega](#o-que-chega): As métricas nos recursos que elas medem, e os logs nos recursos de onde vêm.
- [O que o comando cria](#o-que-o-comando-cria): Cada recurso e cada permissão que o comando cria na sua assinatura.
- [Parar a transmissão](#parar-a-transmissão): Pare a leitura e depois exclua o que o comando criou.
:::

## Como funciona

```mermaid title="Do Azure Monitor ao OneUptime"
flowchart TB
    metrics["Métricas da plataforma"] --> settings["Config. de diagnóstico"]
    logs["Logs de recursos"] --> settings
    settings --> hubs["Um hub de eventos<br/>em cada região"]
    ou["OneUptime"] -->|"lê a cada minuto,<br/>Kafka na porta 9093"| hubs
```

- **Um hub de eventos em cada região.** Uma configuração de diagnóstico só envia para um hub de eventos da região do seu recurso, então o comando cria um namespace do Event Hubs em cada região onde estão seus recursos, todos em um único grupo de recursos, e aponta a configuração de diagnóstico de cada recurso para o da região dele.
- **O OneUptime os lê.** O Azure Monitor só envia para um hub de eventos, uma conta de armazenamento ou um workspace do Log Analytics, nunca para um endereço seu: um hub de eventos que o OneUptime lê é o caminho que não exige que você execute nada. O OneUptime entra como o aplicativo da conexão, que pode ler esses hubs de eventos e nada mais.
- **As leituras deixam as métricas transmitidas para o fluxo.** Enquanto o fluxo entrega as métricas principais de um tipo de recurso em uma região, as leituras da conexão deixam de gravar as que ele leva, então nenhum ponto de dados é contado duas vezes, e continuam gravando [as que ele não pode levar](#o-que-chega). As leituras continuam encontrando recursos, o estado deles e suas alterações, e retomam as métricas depois de 15 minutos sem um evento, ou enquanto os eventos de uma região esperam no seu hub de eventos há 15 minutos ou mais.
- **Os eventos esperam enquanto o OneUptime não pode ler.** O OneUptime guarda até onde leu cada partição, para continuar de onde parou. Os hubs de eventos que o comando cria guardam seus eventos por 24 horas. A conexão diz quando está atrasada, e os proprietários do projeto recebem um e-mail antes que algo se perca.
- **Cada região tem a sua vez.** O OneUptime lê até quatro regiões ao mesmo tempo e, enquanto houver mais, continua lendo sem esperar pelo minuto seguinte. Um hub de eventos entrega cerca de 2 MB por segundo para cada unidade de produtividade do seu namespace, o dobro do que recebe.

## Antes de começar

- **Uma assinatura do Azure conectada.** Conecte-a primeiro em **Nuvem → Conectar**: veja [Conectar uma conta de nuvem](/docs/telemetry/cloud-accounts).
- **Um Proprietário do projeto, um Administrador do projeto ou um Administrador da nuvem.** Só eles podem ativar a leitura e parar a transmissão.
- **Azure Cloud Shell**, conectado como **Owner** das assinaturas, ou como **Contributor** que também seja **User Access Administrator**: o comando cria um grupo de recursos e uma atribuição de função, e altera configurações de diagnóstico.
- **Para os logs do Microsoft Entra ID, um Security Administrator** do locatário que também seja **Owner** ou **Contributor** do grupo de recursos que o comando cria: só ele pode enviar os logs do locatário para um hub de eventos.
- **Uma saída para o Azure, em um OneUptime auto-hospedado.** O OneUptime lê cada namespace em `<namespace>.servicebus.windows.net` na porta 9093, e os namespaces aceitam conexões da internet.

## Configurar a transmissão

:::steps
### Abrir a caixa de transmissão

Vá para **Nuvem → Conectar** e, na linha da assinatura do Azure, escolha **Transmitir métricas e logs**.

### Escolher o que transmitir

**Métricas** transmite as métricas principais de cada recurso, minuto a minuto, as métricas que o OneUptime exibe em gráficos e usa para avaliar cada recurso, exceto [as que uma configuração de diagnóstico não pode enviar](#o-que-chega), que a conexão continua lendo. **Métricas e logs** acrescenta os logs próprios de cada recurso, cada categoria que o Azure mantém para ele, e **Registros** transmite só os logs de recursos.

Em **Para Eventos de segurança**, **Log de atividades de cada assinatura** faz o comando enviar as alterações, os alertas do Defender for Cloud e as recusas do Azure Policy de cada assinatura para o hub de eventos da primeira região, e **Logs de login e de auditoria do Microsoft Entra ID** acrescenta um segundo comando, para um Security Administrator do seu locatário. Os [Eventos de segurança](/docs/telemetry/security-events#encontrar-eventos-de-segurança-nos-seus-logs) leem os dois.

### Ativar a leitura

Escolha **Ativar a leitura**. O OneUptime procura os hubs de eventos a cada minuto, e os aguarda até o comando criá-los.

### Executar o comando no Azure Cloud Shell

Copie o comando, execute-o no Azure Cloud Shell e aguarde terminar. Ele informa cada região em que criou um hub de eventos, quantos recursos enviam para eles e quais recursos deixou de fora, com o motivo do Azure.

### Executar o comando do Microsoft Entra ID, se você o escolheu

Quando o primeiro comando terminar, um Security Administrator do locatário executa o segundo no Azure Cloud Shell. Ele dá ao locatário uma configuração de diagnóstico que envia os logs de login, de auditoria e de risco do Microsoft Entra ID para o hub de eventos da primeira região, e diz o que o Azure pediu quando recusa.

### Aguardar os primeiros eventos

A caixa pergunta a cada poucos segundos o que chegou. O Azure começa a enviar poucos minutos depois de o comando terminar; a caixa diz então o que veio de onde, e a linha da conexão diz **Transmitindo**.
:::

**Mais campos** contém o resto:

| Campo | O que faz |
| --- | --- |
| **Assinaturas** | As assinaturas das quais transmitir: no início, as que a conexão lê. A primeira contém os hubs de eventos, e o OneUptime os lê lá. No máximo 50 |
| **Configurar de outra forma** | Os nomes que o comando usa, para configurar tudo com o Terraform ou o portal |

Quando a conexão ainda não leu nenhuma assinatura, ou lê mais de 50, a caixa pede as **Assinaturas** antes dos seus passos.

Quando a primeira assinatura não é aquela em que o OneUptime lê os hubs de eventos, a caixa avisa: escolha **Ler lá** antes de executar o comando.

## O que chega

| O quê | Onde chega |
| --- | --- |
| Métricas principais | Nos recursos de nuvem que elas medem, nas mesmas séries que as leituras da conexão gravam |
| Logs de recursos | No explorador de logs, sob o serviço de telemetria da conexão, com a assinatura, a região e a categoria como atributos |
| Logs de um recurso que o OneUptime conhece | Também nesse recurso: a página dele na Nuvem ganha uma aba **Registros** |

O fluxo leva as métricas principais que a conexão lê minuto a minuto. As leituras continuam gravando o resto no seu agendamento: uma métrica que elas leem em uma granularidade maior, como o armazenamento usado de um registro de contêiner, e cada métrica principal que uma configuração de diagnóstico não pode enviar, que a lista de métricas compatíveis do Azure Monitor marca como não exportável na coluna DS Export:

{{AZURE_STREAM_KEPT_METRICS}}

Um namespace do Service Bus ou do Event Hubs não transmite métricas. As leituras leem as métricas principais dele para cada fila, tópico e hub de eventos, e os totais próprios do namespace as somam, enquanto uma configuração de diagnóstico envia só os totais do namespace, e não envia 4 das 6 métricas principais de um namespace do Service Bus, nem 2 das 4 de um namespace do Event Hubs. Então as leituras gravam todas elas, com ou sem fluxo, e nenhuma mensagem é contada duas vezes.

As `Requests` de um Container App também ficam com as leituras: elas as leem uma vez por categoria de código de status, para distinguir as respostas 5xx, enquanto uma configuração de diagnóstico envia só o total delas.

Um log é arquivado sob o recurso pelo ID do ARM do recurso, levado como `cloud.resource_id`, e mantém a categoria, a operação, o resultado e as propriedades como atributos, por exemplo `azure.category`.

Um registro do log de atividades da categoria `Administrative`, `Security` ou `Policy`, e um registro de login, de auditoria ou de risco do Microsoft Entra ID, chegam inteiros, como corpo do log, mesmo um sobre um grupo de recursos, uma assinatura ou o locatário em vez de um recurso. Com [Encontrar eventos de segurança nos seus logs](/docs/telemetry/security-events#encontrar-eventos-de-segurança-nos-seus-logs) ativado, cada um é lido como um evento de segurança, como um de um pipeline de logs, e salvo uma única vez, por quantos caminhos chegar ao OneUptime. Com **Log de atividades de cada assinatura** ativado, o comando dá a cada assinatura uma configuração de diagnóstico que envia o log de atividades dela para o hub de eventos da primeira região, e o comando do Microsoft Entra ID dá uma ao locatário.

O `AuditEvent` de um Key Vault, os `StorageRead`, `StorageWrite` e `StorageDelete` de uma conta de armazenamento e os `SQLSecurityAuditEvents` de um banco de dados do Azure SQL também chegam inteiros, cada um arquivado sob o seu recurso, e os Eventos de segurança leem os que importam para a segurança: veja [Logs de auditoria próprios dos recursos do Azure](/docs/telemetry/security-events#logs-de-auditoria-próprios-dos-recursos-do-azure). Um banco de dados do Azure SQL só envia a sua auditoria depois que a auditoria dele é ativada, com o Azure Monitor como destino.

Máquinas virtuais, conjuntos de dimensionamento, discos, interfaces de rede, redes virtuais, pontos de extremidade privados, gateways NAT, zonas DNS e planos do App Service não enviam logs de recursos próprios, então as páginas deles não têm a aba **Registros**. Os logs de um aplicativo de contêiner são os do seu ambiente.

Os logs de uma conta de armazenamento são os dos seus serviços de blob, arquivo, fila e tabela: o comando dá a cada serviço uma configuração de diagnóstico própria, e os logs deles são arquivados sob a conta, na aba **Registros** dela. São todas as requisições que a conta atende, então uma conta movimentada envia muitos.

## O que o comando cria

O grupo de recursos se chama `oneuptime-stream-` seguido dos 8 primeiros caracteres do ID da conexão. Ele não dá ao OneUptime nenhum acesso aos seus recursos: o aplicativo da conexão pode ler os hubs de eventos, e nada mais.

| Recurso | O que pode fazer |
| --- | --- |
| Um grupo de recursos, `oneuptime-stream-<suffix>`, na primeira assinatura | Contém os hubs de eventos, marcado com o ID da conexão como `oneuptime-connection` |
| Um namespace do Event Hubs em cada região, `oneuptime-<suffix>-<region>`, no nível Standard com 1 unidade de produtividade | Recebe o que as configurações de diagnóstico da região dele enviam |
| Um hub de eventos em cada um, `oneuptime`, com 2 partições | Guarda os eventos por 24 horas, para o OneUptime lê-los |
| A função **Azure Event Hubs Data Receiver** para o aplicativo da conexão, só no grupo de recursos | Permite que o aplicativo leia os hubs de eventos, e nada mais |
| Uma configuração de diagnóstico em cada recurso, `OneUptime-<suffix>` | Envia as métricas, os logs ou ambos do recurso para o hub de eventos da região dele |
| Com logs, uma configuração de diagnóstico em cada um dos serviços de blob, arquivo, fila e tabela de uma conta de armazenamento, `OneUptime-<suffix>` | Envia os logs dos serviços para o hub de eventos da região da conta |
| Com **Log de atividades de cada assinatura**, uma configuração de diagnóstico em cada assinatura, `OneUptime-<suffix>` | Envia os registros `Administrative`, `Security` e `Policy` dela para o hub de eventos da primeira região |
| Com o comando do Microsoft Entra ID, a configuração de diagnóstico do locatário, `OneUptime-<suffix>` | Envia os logs de login, de auditoria e de risco dele para o hub de eventos da primeira região |

Um recurso de uma região global, como o Front Door, envia para o hub de eventos da primeira região. Um recurso do qual o Azure mantém só métricas ou só logs é configurado com o que tem, e um que já tem 5 configurações de diagnóstico, o máximo que o Azure permite, fica de fora. O Azure cobra a unidade de produtividade de cada namespace por hora, e os eventos que as configurações de diagnóstico enviam.

## Parar a transmissão

:::steps
### Parar a leitura

Na linha da assinatura em **Nuvem → Conectar**, escolha **Parar a transmissão**. O OneUptime para de ler os hubs de eventos na hora, e a conexão volta a ler todas as métricas conforme sua programação. O que foi lido permanece.

### Excluir o que o comando criou

Os hubs de eventos e as configurações de diagnóstico ficam no Azure, e o Azure os cobra, até serem excluídos. A caixa mostra o comando: ele exclui a configuração de diagnóstico de cada recurso, as dos serviços das contas de armazenamento e a de cada assinatura, e depois o grupo de recursos, em qualquer assinatura que o contenha. Ele também exclui a configuração do Microsoft Entra ID quando você tem permissão para isso, e caso contrário diz quem tem.

```bash
oneuptime_stream_stop() {
  local SUB ID TYPE SERVICE N=0
  for SUB in '11111111-aaaa-4aaa-8aaa-111111111111' '22222222-bbbb-4bbb-8bbb-222222222222'; do
    while IFS=$'\t' read -r ID TYPE; do
      if [ -z "$ID" ]; then continue; fi
      az monitor diagnostic-settings delete --name OneUptime-6f1c3a2e --resource "$ID" --output none 2> /dev/null &
      N=$((N + 1))
      if [ $((N % 4)) -eq 0 ]; then wait; fi
      if [ "${TYPE,,}" = microsoft.storage/storageaccounts ]; then
        for SERVICE in blobServices fileServices queueServices tableServices; do
          az monitor diagnostic-settings delete --name OneUptime-6f1c3a2e --resource "$ID/$SERVICE/default" --output none 2> /dev/null &
          N=$((N + 1))
          if [ $((N % 4)) -eq 0 ]; then wait; fi
        done
      fi
    done < <(az resource list --subscription "$SUB" --query "[].[id, type]" --output tsv)
    az monitor diagnostic-settings subscription delete --subscription "$SUB" --name OneUptime-6f1c3a2e --yes --output none 2> /dev/null
  done
  wait
  if az rest --method get --url "/providers/microsoft.aadiam/diagnosticSettings/OneUptime-6f1c3a2e?api-version=2017-04-01" --output none 2> /dev/null; then
    az rest --method delete --url "/providers/microsoft.aadiam/diagnosticSettings/OneUptime-6f1c3a2e?api-version=2017-04-01" --output none 2> /dev/null && echo "Deleted Microsoft Entra ID's diagnostic setting OneUptime-6f1c3a2e." || echo "Microsoft Entra ID's diagnostic setting OneUptime-6f1c3a2e is left: a Security Administrator of the tenant deletes it, under Diagnostic settings in the Microsoft Entra admin center."
  fi
  for SUB in '11111111-aaaa-4aaa-8aaa-111111111111' '22222222-bbbb-4bbb-8bbb-222222222222'; do
    if [ "$(az group exists --subscription "$SUB" --name oneuptime-stream-6f1c3a2e 2> /dev/null)" = true ]; then
      az group delete --subscription "$SUB" --name oneuptime-stream-6f1c3a2e --yes --no-wait && echo "Deleting oneuptime-stream-6f1c3a2e in $SUB."
    fi
  done
}
oneuptime_stream_stop
```
:::

Para mudar o que é transmitido, abra de novo **Transmitir métricas e logs**, escolha o que transmitir e execute o novo comando: ele atualiza o que a primeira execução criou, e não cria nada duas vezes.

## Configurar de outra forma

Com o Terraform ou o portal, crie o que o comando cria, com estes nomes:

| Configuração | Valor |
| --- | --- |
| Grupo de recursos | `oneuptime-stream-<suffix>`, na assinatura em que o OneUptime lê os hubs de eventos |
| Namespace do Event Hubs | `oneuptime-<suffix>-<region>`, um em cada região de um recurso a transmitir |
| Hub de eventos | `oneuptime`, em cada namespace, com um tempo de retenção de 24 horas ou mais: o padrão do próprio Azure é 1 hora |
| Configuração de diagnóstico | `OneUptime-<suffix>` em cada recurso, para o hub de eventos da região dele, com a regra `RootManageSharedAccessKey` do namespace |
| Função | **Azure Event Hubs Data Receiver** para o aplicativo da conexão, no grupo de recursos |

Depois ative a leitura, com essa assinatura em primeiro lugar em **Assinaturas**.

## Solução de problemas

:::details A caixa continua aguardando os primeiros eventos
Verifique se o comando terminou e se disse que o hub de eventos de uma região está pronto: `az eventhubs namespace list --resource-group oneuptime-stream-6f1c3a2e` lista os namespaces. Uma configuração de diagnóstico só envia o que o Azure Monitor tem, então um recurso que não faz nada envia pouco. Uma função nova pode levar alguns minutos para entrar em vigor: até lá, as leituras não veem os eventos.
:::

:::details A conexão diz Fluxo com falha
A caixa e a dica da linha dizem o porquê. Quando o aplicativo não pode ler os hubs de eventos, execute o comando de novo: ele devolve ao aplicativo a sua função. Quando o OneUptime não conseguiu alcançá-los, verifique se os namespaces aceitam conexões da internet, e se um OneUptime auto-hospedado pode alcançar a porta 9093.
:::

:::details A conexão diz Fluxo atrasado ou Eventos perdidos
**Fluxo atrasado** significa que eventos de uma região esperam no seu hub de eventos há 10 minutos ou mais, e **Eventos perdidos** que o hub de eventos descartou alguns antes que o OneUptime os lesse. A dica da linha diz o nome das regiões. Depois de um tempo em que não pôde ler, o OneUptime se recupera sozinho. Quando uma região continua atrasada, transmita menos logs, como os de uma conta de armazenamento muito usada, ou dê ao namespace dela mais uma unidade de produtividade, para que possa ser lida mais rápido. Para ter mais tempo, faça o hub de eventos guardar seus eventos por mais tempo, até 7 dias. Um criado por um comando mais antigo os guarda por apenas uma hora.

```bash
az eventhubs eventhub update --resource-group oneuptime-stream-6f1c3a2e --namespace-name oneuptime-6f1c3a2e-eastus --name oneuptime --cleanup-policy Delete --retention-time 168
```
:::

:::details O comando deixou recursos de fora
Ele os lista, cada um com o motivo do Azure. Um recurso de um tipo sem configurações de diagnóstico não envia nada, e em um que já tem 5 configurações de diagnóstico é preciso excluir uma antes. Depois execute o comando de novo.
:::

:::details O log de atividades ou os logs do Microsoft Entra ID ficaram de fora
O comando diz o que o Azure pediu. A configuração de diagnóstico de uma assinatura exige `Microsoft.Insights/diagnosticSettings/write` na assinatura, que o Owner, o Contributor e o Monitoring Contributor dela têm, e a do locatário exige um Security Administrator do locatário. As duas exigem `Microsoft.EventHub/namespaces/authorizationRules/listKeys/action` no grupo de recursos que o comando cria, que o Owner e o Contributor dele têm. Depois execute o comando de novo.
:::

## Próximas etapas

:::cards
- [Conectar uma conta de nuvem](/docs/telemetry/cloud-accounts): O que uma conexão lê, e com que frequência.
- [Transmitir logs do Google Cloud](/docs/telemetry/cloud-streaming-google-cloud): Os logs de um projeto do Google Cloud, enviados pelo Pub/Sub.
- [Transmitir métricas e logs do CloudWatch](/docs/telemetry/cloud-streaming): Os de uma conta da AWS, entregues pelo Amazon Data Firehose.
- [Explorador de registros](/docs/telemetry/logs-explorer): Pesquise e filtre o que os fluxos entregaram.
:::
