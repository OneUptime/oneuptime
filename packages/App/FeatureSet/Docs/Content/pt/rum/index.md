# Visão geral do RUM

O monitoramento de usuários reais (RUM) mostra o que os usuários reais vivem nos seus aplicativos web e móveis: carregamentos de página, requisições, erros e Core Web Vitals, informados pelo próprio aplicativo em vez de por uma sonda. O OneUptime guarda essa telemetria em uma aplicação RUM que você pode exibir em gráficos, pesquisar e monitorar com alertas.

:::cards
- [Como funciona](#como-funciona): Um único pipeline do OpenTelemetry, classificado como RUM na chegada.
- [Como o OneUptime reconhece o RUM](#como-o-oneuptime-reconhece-o-rum): Os atributos de recurso que decidem isso.
- [O que você ganha](#o-que-você-ganha): A visão geral, os vitals, os exploradores e as reproduções.
- [Primeiros passos](#primeiros-passos): De uma chave de ingestão ao seu primeiro carregamento de página.
:::

## Como funciona

O RUM usa o mesmo pipeline do OpenTelemetry que o resto do OneUptime. Não há agente de RUM nem formato de transmissão próprio: você aponta um SDK do OpenTelemetry para navegador ou para dispositivos móveis para o OneUptime, e a telemetria é classificada como RUM quando chega.

```mermaid title="Do seu aplicativo a uma aplicação RUM"
flowchart TB
    subgraph apps["Seus aplicativos"]
        direction LR
        web["Aplicativo web"]
        mobile["Aplicativo móvel"]
    end
    apps -->|"OpenTelemetry (OTLP)"| ingest["OneUptime"]
    ingest -->|"browser.* ou device.*"| rum["Aplicação RUM"]
    ingest -->|"nenhum dos dois"| service["Serviço de backend"]
```

- **Uma aplicação por aplicativo.** A identidade dela é o `service.name` que o seu SDK informa, e o OneUptime cria a aplicação no primeiro lote de telemetria.
- **Nunca contada duas vezes.** A telemetria do cliente pertence apenas à sua aplicação RUM; ela não aparece também como serviço de backend.
- **O Session Replay é uma camada separada e opcional.** Ele tem um snippet próprio e controles de privacidade próprios: veja [Reprodução de sessões](/docs/telemetry/session-replay). No OneUptime Cloud, ele e a [Análise de produto](/docs/rum/product-analytics) precisam do plano Growth.

## Onde encontrar

Abra **Produtos → Recursos → Monitoramento de Usuários Reais**. **Todos os aplicativos** lista suas aplicações com **Tipo de cliente**, **Status** e **Visto pela última vez**. Outras duas seções do menu lateral começam recolhidas:

- **Configurações**: **Regras de proprietário**, **Regras de Rótulos** e a chave **Reprodução de sessões** de todo o projeto.
- **Avançado**: **Arquivado**, as aplicações que você arquivou.

O menu lateral de uma aplicação agrupa as páginas dela assim. Apenas **Básico** e **Observabilidade** começam abertas. Todas as outras seções começam recolhidas, e uma seção se abre sozinha quando você está em uma das páginas dela:

| Seção | Páginas |
| --- | --- |
| **Básico** | **Visão geral**, **Recomendações**, **Documentação** |
| **Observabilidade** | **Métricas**, **Registros**, **Traços**, **Clientes** |
| **Análise de produto** | **Usuários**, **Sessões**, **Eventos**, **Funis**, **Retenção de usuários**, **Fluxos de usuários**, **Configurações de análise** |
| **Reprodução de sessões** | **Reprodução de sessões**, **Usuários das reproduções**, **Integridade**, **Política de reprodução**, **Sinais de frustração**, **Registro de acesso aos replays**, **Documentação** |
| **Desenvolvedores** | **Terraform**, **Crossplane**, **API**, **CLI**, **Assistentes de IA** |
| **Avançado** | **Configurações**, **Registros de auditoria**, **Excluir aplicação** |

## Como o OneUptime reconhece o RUM

A maioria das perguntas do tipo "meu aplicativo não aparece" termina aqui. Tudo o que uma chave **Navegador** envia é RUM de navegador, e tudo o que uma chave **Celular** envia é RUM móvel, seja o que for que o recurso diga. Com qualquer outra chave, o OneUptime decide, para cada lote de telemetria que chega, a partir dos **atributos de recurso** dele:

1. Um lote cujo recurso tem `browser.platform`, `browser.language` ou um `browser.brands` não vazio é RUM de **navegador**.
2. Caso contrário, um lote com `iot.fleet.name` vem de um dispositivo dessa [frota de IoT](/docs/telemetry/iot-devices), não de um app móvel, quaisquer que sejam os outros atributos.
3. Caso contrário, um lote com `device.id` ou `device.model.identifier` é RUM **móvel**.
4. Caso contrário, um lote com `device.manufacturer` e sem identidade de host (`host.name`, `host.id` ou `k8s.node.name`) também é RUM **móvel**.
5. Todo o resto é um serviço de backend.

SDKs de backend nunca definem `browser.*`, `device.id` nem `device.model.identifier`, então esses são sinais claros. `device.manufacturer` é a exceção: o inventário de um host também informa com ele o fabricante de uma máquina, então ele só conta em um recurso sem identidade de host. Veja [Atributos de inventário](/docs/telemetry/host-otel-collector#atributos-de-inventário-ip-mac-número-de-série-fabricante-modelo-firmware).

| Atributo | Obrigatório | O que faz |
| --- | --- | --- |
| `service.name` | **Sim** | A identidade da aplicação, por exemplo `storefront-web`. Sem ele, nenhuma aplicação RUM é criada. |
| `browser.platform`, `browser.language`, `browser.brands` | Um deles, na web | Marca o lote como RUM de navegador. `browser.platform` também preenche a página **Clientes**. |
| `device.id`, `device.model.identifier` | Um deles, em dispositivos móveis | Marca o lote como RUM móvel. `device.model.identifier` também preenche a página **Clientes**. |
| `device.manufacturer` | Não | Marca o lote como RUM móvel somente quando o recurso não traz identidade de host. |
| `telemetry.sdk.language` | Não | Exibido na visão geral, por exemplo `webjs` ou `swift`. |
| `telemetry.sdk.version` | Não | Exibido como versão do SDK; quando falta, o `oneuptime.agent.version` é lido. |
| `oneuptime.label.<name>` | Não | Adiciona o rótulo de projeto `<name>:<value>` à aplicação. |

O OneUptime encontra a aplicação pelo `service.name`, sem diferenciar maiúsculas de minúsculas, e a cria quando o projeto não tem nenhuma. Um novo `service.name` inicia uma nova aplicação, então mantenha-o estável e diferencie ambientes com um rótulo em vez de um nome novo. [Gerenciar aplicações](/docs/rum/applications) trata de nomes, rótulos, proprietários e retenção.

> [!IMPORTANT]
> O SDK do OpenTelemetry para navegador não adiciona atributos `browser.*` a menos que você adicione o detector de recursos do navegador ou os defina você mesmo. Enviada com uma chave Navegador, a telemetria continua sendo uma aplicação RUM, mas a página **Clientes** dela não lista nenhuma plataforma; com qualquer outra chave e só com `service.name`, ela vira um serviço de backend, não uma aplicação RUM. [Configuração para navegadores](/docs/rum/browser-setup) mostra as duas formas.

## O que você ganha

| Onde | O que mostra |
| --- | --- |
| **Visão geral** | Para um aplicativo web, blocos de **Carregamentos de página**, **Tempo de carregamento da página (p95)**, **Eventos**, **Taxa de erro**, **Duração dos eventos (p95)**, **Exceções**, **Clientes** e **Sessões gravadas**; para um aplicativo móvel, de **Sessões**, **Sessões sem falhas** com as instalações sem falhas, **Falhas**, **ANRs**, **Inicializações do app**, **Inicialização a frio (p95)**, **Quadros congelados** e **Taxa de erro**; e gráficos de tendência do intervalo de tempo que você escolher. |
| **Core Web Vitals** | Um cartão na visão geral de um aplicativo web com LCP, INP, CLS, FCP e TTFB, cada um avaliado pelos limites do Google, e o INP de cada rota de um aplicativo de página única. Veja [Core Web Vitals](/docs/rum/web-vitals) e [Aplicativos de página única](/docs/rum/web-vitals#aplicativos-de-página-única). |
| **Métricas**, **Registros**, **Traços** | Os exploradores de telemetria, limitados a esta aplicação. |
| **Clientes** | As plataformas de navegador e os modelos de dispositivo em que a aplicação foi usada: uma lista curta por plataforma, nunca uma linha por usuário. |
| **Análise de produto** | Usuários ativos, novos, recorrentes e inativos e sessões por dispositivo, navegador, país e página, contados a partir das sessões gravadas, e os eventos que o seu app envia, como tendências, funis e retenção: veja [Análise de produto](/docs/rum/product-analytics). |
| **Reprodução de sessões** | Gravações de sessões reais, ao lado dos erros, traços e registros delas: veja [Reprodução de sessões](/docs/telemetry/session-replay). |
| **Recomendações** | Monitores prontos que servem para a aplicação: Core Web Vitals ruins e exceções do navegador para um aplicativo web; falhas, ANRs, inicializações a frio lentas, quadros congelados e um aplicativo que para de reportar para um aplicativo móvel; requisições com falha para os dois; e, assim que ela grava, orçamentos do Session Replay. |

As contagens vêm dos spans que a sua instrumentação envia. **Carregamentos de página** conta o span `documentLoad` que a instrumentação de carregamento de página registra em cada carregamento completo, então uma mudança de rota dentro de um aplicativo de página única não é um carregamento de página. Os blocos de um aplicativo móvel contam o que o [OpenTelemetry Android](/docs/rum/android-setup) envia por conta própria: as sessões, falhas, ANRs, inicializações e quadros lentos e congelados dele.

Uma aplicação mostra **Recebendo dados** enquanto a telemetria chega e **Sem tráfego recente** depois de 15 minutos sem ela, o que é normal enquanto ninguém usa o aplicativo. Uma aplicação adicionada manualmente mostra **Aguardando dados** até chegarem os primeiros dados. O tempo em que o próprio OneUptime estava fora do ar ou colocando em dia sua fila de ingestão não conta para esses 15 minutos.

## Primeiros passos

:::steps
### Criar uma chave de ingestão

Abra **Configurações do projeto → Telemetria e APM → Chaves de ingestão** e clique em **Criar chave de ingestão**. Um aplicativo web precisa de uma chave **Navegador**, que só funciona a partir das origens que você listar. Um aplicativo móvel precisa de uma chave **Celular**, fixada ao `service.name` do aplicativo: ela vai dentro do aplicativo, então só pode enviar os traços, registros, métricas e reproduções de sessões desse aplicativo.

### Instrumentar seu aplicativo

Siga [Configuração para navegadores](/docs/rum/browser-setup) para um aplicativo web, ou [Configuração para dispositivos móveis](/docs/rum/mobile-setup) para Android, iOS, React Native e outras plataformas.

### Abrir uma página

Carregue uma página do seu site ou abra o seu aplicativo. A aplicação aparece em **Produtos → Recursos → Monitoramento de Usuários Reais** no primeiro lote de telemetria, com o nome do seu `service.name`. Não é preciso criá-la antes.

### Adicionar vitals e reproduções

Quando o básico chegar, envie os [Core Web Vitals](/docs/rum/web-vitals) e adicione a [Reprodução de sessões](/docs/telemetry/session-replay). Os dois são opcionais.
:::

Se nada aparecer, [Solução de problemas de RUM](/docs/rum/troubleshooting) percorre as causas na ordem em que costumam acontecer.

## Próximos passos

:::cards
- [Configuração para navegadores](/docs/rum/browser-setup): Instrumentar um aplicativo web com o SDK do OpenTelemetry para navegador.
- [Configuração para dispositivos móveis](/docs/rum/mobile-setup): Android, iOS, React Native e qualquer outro SDK do OpenTelemetry.
- [Core Web Vitals](/docs/rum/web-vitals): Enviar LCP, INP, CLS, FCP e TTFB, e ler o INP rota por rota.
- [Reprodução de sessões](/docs/telemetry/session-replay): Ver o que o usuário viu, ao lado dos erros e traços dele.
:::
