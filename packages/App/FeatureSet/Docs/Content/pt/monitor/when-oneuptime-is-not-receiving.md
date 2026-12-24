# Quando o OneUptime não recebe dados

Enquanto o OneUptime reinicia, é atualizado ou processa um atraso, nada do que seus agentes, coletores, sondas e emissores de heartbeat enviam consegue chegar aos seus monitores. O OneUptime registra quando isso acontece e nunca conta esse tempo contra um servidor, um host ou qualquer outro recurso: esse tempo não foi monitorado, então não é tempo de inatividade.

## Como funciona

Cada processo do OneUptime que recebe dados registra a cada 30 segundos que está recebendo, desde que consiga alcançar os bancos de dados onde guarda os dados. O OneUptime deixa de fora três tipos de tempo:

- Sem recepção: nenhum processo registrou nada por mais de 90 segundos. O OneUptime estava parado, reiniciando ou sendo atualizado, ou não conseguia alcançar um dos seus bancos de dados.
- Reconexão: os primeiros 2 minutos depois que o OneUptime volta a receber, enquanto os agentes se reconectam e enviam o que guardaram.
- Recuperação do atraso: enquanto a fila de dados aguardando processamento está mais de um minuto atrasada, o tempo desde os dados mais antigos que ainda aguardam nela. Para os monitores que leem telemetria, os dados aguardando armazenamento contam da mesma forma, em qualquer servidor em que aguardem.

```mermaid title="O tempo que o OneUptime deixa de fora"
flowchart TB
    receiving["Recebendo"] -->|"nenhum registro por 90 segundos"| down["Sem recepção"]
    down -->|"um processo volta a registrar"| grace["Reconexão por 2 minutos"]
    grace --> again["Recebendo"]
```

Alguns levam mais do que esses 2 minutos para voltar a enviar algo, então o OneUptime espera por eles antes de considerá-los em silêncio:

- Um agente de infraestrutura de uma versão anterior à 18.8.0 pode fazer uma pausa de 5 minutos antes de tentar de novo. O servidor dele só é considerado offline 6 minutos depois que o OneUptime volta a receber, no mínimo. O mesmo vale para uma sonda de uma dessas versões que foi iniciada durante a interrupção.
- Um cron job, ou qualquer outra coisa que envia em horários marcados, não envia nada duas vezes. O que ele enviou durante a interrupção se perde, e o próximo envio chega na hora dele. Os monitores de requisições recebidas e de e-mails recebidos esperam por ele mais uma vez o tempo em que nada havia chegado quando o OneUptime voltou, mas não mais que os minutos dos seus critérios, e uma hora no máximo.

O que já estava em silêncio por tempo demais antes da interrupção não é esperado.

Uma reinicialização que leva menos de 90 segundos não é uma interrupção: os coletores enviam de novo o que não conseguiram entregar.

## O que muda durante esse tempo

| Onde | O que o OneUptime faz |
| --- | --- |
| Monitores de servidor / VM | O filtro **Online** conta apenas os minutos em que o OneUptime estava recebendo: por padrão, um servidor fica offline após 3 minutos de silêncio que o OneUptime poderia ter ouvido. |
| Monitores de requisições recebidas e de e-mails recebidos | **Recebido em minutos** e **Não recebido em minutos** contam apenas os minutos em que o OneUptime estava recebendo. Quando um desses critérios é atendido, o motivo informa quantos desses minutos foram deixados de fora. |
| Monitores de host, Kubernetes, Docker, métricas, logs, traces e os demais monitores que leem telemetria | Uma verificação cuja janela contém tempo sem recepção espera até que esse tempo saia da janela, e nunca mais de 15 minutos depois que ele terminou. Até lá nada muda: nenhuma mudança de status, e nenhum incidente ou alerta é aberto ou resolvido. Enquanto o OneUptime está atrasado, uma verificação lê até os dados mais antigos que ainda aguardam em vez de até agora. |
| Filtros com **Avaliar este critério durante um período de tempo** | Quando os resultados de verificações anteriores aguardam há mais de um minuto para serem armazenados, um filtro assim não é avaliado: não abre nem resolve nada. Filtros sobre a última verificação são avaliados como sempre. |
| Hosts, clusters e o restante do inventário | Um recurso passa a **Desconectado** apenas depois que seu limite de silêncio, 15 minutos para a maioria, transcorre enquanto o OneUptime estava recebendo. |
| Sondas e agentes de IA | Passam a **Desconectado** após 3 minutos de silêncio enquanto o OneUptime estava recebendo. |
| Gráficos de **Disponibilidade** de hosts, hosts Docker e Podman e clusters Kubernetes | Esse tempo é sombreado como **Não monitorado**, e a linha se interrompe ali em vez de cair para fora do ar. O selo de uptime deixa esse tempo de fora; um intervalo com dados continua contando como no ar. |
| Uptime das páginas de status e SLOs | Ambos são calculados a partir dos status dos monitores: sem uma falsa mudança de status, não há falso tempo de inatividade. |

> [!NOTE]
> Deixar tempo de fora não é preenchê-lo. Um recurso nunca é mostrado como no ar por um tempo em que o OneUptime não podia ouvi-lo: esse tempo simplesmente não é julgado. Assim que o OneUptime volta a receber, um recurso que realmente está fora do ar é julgado, a partir daí, pelo que envia ou deixa de enviar.

## Instalações auto-hospedadas

### Na inicialização

Enquanto um processo do OneUptime inicia, ele responde a toda requisição, exceto às suas verificações de status, com `503 Service Unavailable` e `Retry-After: 5`, e um navegador recebe uma página que se recarrega sozinha. Os coletores e SDKs do OpenTelemetry enviam uma requisição assim de novo em vez de descartar os dados. `/status/ready` falha até que o processo esteja pronto, então o Kubernetes não lhe envia tráfego antes disso.

### Réplicas worker

Um processo só registra que o OneUptime está recebendo quando o tráfego de entrada consegue alcançá-lo. Se você executa réplicas que apenas processam filas, sem um ingress na frente, defina `RECEIVES_INGRESS_TRAFFIC` como `false` nelas. Caso contrário, elas continuam registrando enquanto todas as réplicas que recebem tráfego estão fora do ar, e essa interrupção volta a contar contra seus recursos. O chart Helm já define isso nos seus pods worker, e um único contêiner do OneUptime não precisa de nada.

```yaml title="Contêiner worker"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### O que é registrado

O OneUptime começa a manter esse registro quando você atualiza para uma versão que o inclui; o tempo anterior é julgado como sempre foi. Enquanto nenhum processo registra que está recebendo, o tempo desde o último registro é tratado como uma interrupção por no máximo uma hora; depois disso, o silêncio volta a contar, de modo que um registro que deixou de ser escrito não consegue esconder por muito tempo uma queda dos seus recursos. Quando o OneUptime inicia após uma ausência mais longa, a hora começa com o início, de modo que suas primeiras verificações não consideram nada offline pelo tempo em que ele próprio esteve ausente. Os registros são mantidos por 400 dias. Enquanto o OneUptime não consegue lê-los, ele não considera nada silencioso ou offline, e o log do servidor diz por quê.

Os dados que aguardam têm um limite parecido. A fila conta enquanto o OneUptime trabalha nela. A telemetria aguardando armazenamento conta por uma hora, e por mais uma hora quando o ClickHouse volta a aceitá-la. Depois disso, os monitores julgam sem o que ainda aguarda, de modo que uma fila ou um banco de dados travado não consegue silenciá-los por muito tempo, e o log do servidor diz quando eles deixam de aguardar a telemetria.

O OneUptime também registra a telemetria que aceitou e depois perdeu porque o ClickHouse a recusou até o OneUptime desistir. Esse tempo também fica de fora, como o resto. As versões anteriores à 18.8.0 guardavam no Valkey a telemetria aceita e as tarefas enfileiradas, então os registros delas também podem dizer que a telemetria esperou ali tempo demais, que o Valkey perdeu o que guardava, com as filas que tinham tarefas naquele momento, ou que as regras de mascaramento de um projeto não puderam ser lidas. A Integridade do OneUptime, no Admin Dashboard, mostra os dois registros da última semana, cada ocorrência com quando começou e terminou, quanto durou e por quê. A lista do que precisa de atenção dela, o `npm run doctor` e o `diagnose.sh` citam cada ocorrência durante um dia depois dela, e o pacote de suporte guarda o último mês dos dois.

## Próximos passos

:::cards
- [Monitor de hosts](/docs/monitor/host-monitor): Alertar sobre as métricas de um host.
- [Monitor de servidor / VM](/docs/monitor/server-monitor): Saber quando o agente de um servidor para de reportar.
- [Monitor de requisições recebidas](/docs/monitor/incoming-request-monitor): Transformar um heartbeat em um interruptor de homem morto.
- [Atualização](/docs/installation/upgrading): Atualizar uma instalação auto-hospedada.
:::
