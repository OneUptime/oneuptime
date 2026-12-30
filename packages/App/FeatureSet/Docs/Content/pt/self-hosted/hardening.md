# Guia de hardening

Proteja um OneUptime auto-hospedado para uma rede regulada ou isolada: execute os contêineres dele com o mínimo de privilégio de que precisam, mantenha o tráfego dele dentro do seu perímetro e ative os controles que as revisões de segurança pedem. Cada seção indica a configuração que faz isso.

Não existe um DISA STIG para o OneUptime. Este guia segue o que as revisões de STIG e de SRG costumam pedir de uma aplicação no Kubernetes, e diz onde um requisito é atendido pela sua plataforma e não pelo OneUptime. O seu avaliador decide o que a sua autorização exige.

:::cards
- [Mínimo privilégio](#executar-os-contêineres-com-o-mínimo-de-privilégio): O que cada contêiner pode fazer, e quais podem fazer mais e por quê.
- [Rede](#manter-o-tráfego-dentro-do-seu-perímetro): Nenhuma conexão para fora por conta própria, e políticas de rede.
- [Identidade](#controlar-quem-entra): Login único para todos, dois fatores, limites de sessão.
- [FIPS 140](#criptografia-e-fips-140): O que as imagens do OneUptime usam, e onde entra um módulo validado.
:::

## Executar os contêineres com o mínimo de privilégio

O chart do Helm dá a cada contêiner o que ele precisa e nada mais, sem nada para configurar. Os serviços do OneUptime rodam como UID 1000, o gateway de entrada como o próprio usuário do nginx e a sonda como UID 65532. Nenhum deles roda como root, ganha mais direitos enquanto roda ou tem um token para a API do Kubernetes. Eles rodam sob o perfil seccomp `RuntimeDefault`, em um sistema de arquivos raiz no qual não podem gravar. Um namespace que impõe o Pod Security `baseline` aceita todos os pods do chart.

Alguns contêineres mantêm mais, de propósito:

| Contêiner | O que ele mantém | Por quê |
| --- | --- | --- |
| PostgreSQL e ClickHouse | Iniciam como root e depois passam ao próprio usuário. | Para dar a esse usuário os dados que uma instalação já tem. |
| Runner global | O direito de trocar de usuário | Para executar cada etapa como um usuário próprio. |

Para retirar também isso, como exige um namespace que aplica o Pod Security `restricted`, defina um único valor. Cada etapa roda então como o próprio usuário do Runner:

```yaml title="values.yaml"
platform:
  preset: restricted
```

No OpenShift, defina `openshift`, e no GKE Autopilot, `gke-autopilot`. [O que cada contêiner pode fazer](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) lista todos os contêineres e o usuário de cada um. O que você define no `podSecurityContext` ou no `containerSecurityContext` de um serviço prevalece sobre os valores do chart.

O chart não define limites de CPU, de propósito. Um contêiner que atinge o seu limite é parado pelo resto de cada décimo de segundo, mesmo em um nó ocioso, e todas as requisições que ele está respondendo esperam. Defina `<service>.resources.limits.cpu` se uma política sua os exigir.

## Manter o tráfego dentro do seu perímetro

- **Nenhuma conexão para fora por conta própria.** Com os values de [Instalação air-gapped](/docs/installation/air-gapped#instalar-a-partir-do-seu-registry), o OneUptime não faz nenhuma conexão para fora da sua rede até que alguém configure uma integração. [Conexões que saem da sua rede](/docs/self-hosted/architecture#conexões-que-saem-da-sua-rede) lista cada uma.
- **Políticas de rede.** O chart não cria nenhuma `NetworkPolicy`. Escreva as suas: permita a entrada de tráfego só pelo gateway de entrada, permita que os serviços alcancem uns aos outros, os bancos de dados e o seu DNS, e negue todo o resto do tráfego de saída. Depois libere a saída para cada integração que você configurar, como o seu servidor de e-mail.
- **Endereços privados.** Decida o que os monitores, os webhooks e os fluxos de trabalho podem alcançar dentro da sua rede. Veja [Acesso à rede privada](/docs/self-hosted/private-network-access).
- Verificação de malware em redes isoladas: ao usar o ClamAV incluído (`clamav.enabled: true` ou `COMPOSE_PROFILES=clamav`), aponte `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) para um espelho interno de assinaturas CVD (com `ssl.trustedCaBundle` ou `TRUSTED_CA_CERTIFICATES_FILE` para espelhos HTTPS com uma CA interna), ou defina `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) com assinaturas pré-carregadas em `clamav.existingSignaturesPvc`, para que o ClamAV nunca se conecte a `database.clamav.net`.

## Criptografar o tráfego em trânsito

- Encerre o TLS do endereço da instalação no seu balanceador de carga ou ingress, com um certificado da sua própria autoridade certificadora. A instalação só pede um ao Let's Encrypt quando você ativa `ssl.provision`.
- Deixe `ssl.skipVerification` desativado. Ele desliga a verificação de certificados em toda chamada que a instalação faz; em vez disso, confie na sua autoridade certificadora interna com `ssl.trustedCaBundle`. Veja [Confiar na sua própria autoridade certificadora](/docs/self-hosted/private-network-access#confiar-na-sua-própria-autoridade-certificadora).
- Envie um certificado para cada página de status em um domínio próprio: sem ele, a instalação o pede ao Let's Encrypt. Veja [Certificados das páginas de status](/docs/status-pages/branding-and-domains#certificados-ssl).

## Aguentar um pico de acessos

Uma página de status recebe o seu maior público enquanto algo está fora do ar, quando o app está mais ocupado. O gateway de entrada tira essa carga do app:

- **O microcache das páginas de status.** O gateway guarda o que o app responde sobre uma página de status aberta a todos, pelos segundos que o app permite, responde ele mesmo aos próximos visitantes e continua a servi-la enquanto o app reinicia ou falha. Ele não guarda nada de uma página privada, de uma página protegida por senha ou por login único, ou de uma página com uma lista de IPs permitidos, nem nada pedido com um cabeçalho `Authorization`. A única exceção é o selo de status incorporado de uma página, que qualquer pessoa com o link dele pode ver: um selo que você desativa, ou cujo token você gera de novo, ainda aparece no link antigo por até 3 minutos. O microcache vem ativado por padrão: `NGINX_STATUS_PAGE_PROXY_CACHE=false` no `config.env`, ou `nginx.statusPageProxyCache.enabled: false` no chart do Helm, o desativa.
- **Os arquivos das próprias páginas.** O gateway também guarda os scripts, as folhas de estilo e as fontes das páginas do OneUptime cujos nomes mudam com o conteúdo, que o app deixa qualquer um guardar por um ano, para que as primeiras visitas de uma multidão os carreguem do gateway, mesmo enquanto o app reinicia.
- **Um limite de taxa por endereço de visitante.** `NGINX_EDGE_RATE_LIMIT=true` no `config.env`, ou `nginx.edgeRateLimit.enabled: true` no chart do Helm, limita cada endereço de visitante a 60 requisições por segundo nas APIs públicas das páginas de status e dos painéis, mais 120 de uma vez, e responde `429` além disso. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` e `NGINX_EDGE_RATE_LIMIT_BURST`, ou `requestsPerSecond` e `burst`, mudam esses números. Ative-o só onde o gateway vê o próprio endereço de cada visitante: atrás de um proxy ou de um balanceador de carga que o esconde, todos os visitantes dividem um único limite. Veja [Endereços dos visitantes](/docs/installation/docker-compose#endereços-dos-visitantes), e `nginx.service.externalTrafficPolicy` no chart do Helm.

## Controlar quem entra

- **Login único.** Faça as pessoas entrarem com SAML ou OpenID Connect pelo seu provedor de identidade, em todas as edições: veja [SSO](/docs/identity/sso) e, para todos os projetos de uma vez, [SSO global](/docs/identity/global-sso). Um provedor de identidade que aceita credenciais PIV ou CAC as traz para o OneUptime desse jeito.
- **Exija.** Ative **Exigir SSO para entrar** para o servidor inteiro em **Admin Dashboard > Configurações > Login único**: todos os projetos passam então a exigir SSO de todos, exceto dos administradores mestres, e a página de login oferece só o SSO.
- **Links de acesso.** A página de login oferece enviar às pessoas por e-mail um link que as faz entrar sem a senha; a autenticação de dois fatores continua valendo. Desative **Permitir entrar com um link enviado por e-mail** em **Admin Dashboard > Configurações > Autenticação** para tirar a opção da página e invalidar os links já enviados. Consulte [Entrar com um link enviado por e-mail](/docs/introduction/your-account#entrar-com-um-link-enviado-por-e-mail).
- **Dois fatores.** Quem entra com uma senha pode adicionar um app autenticador ou uma chave de segurança como segundo fator.
- **Dois fatores para administradores mestres.** Ative **Exigir autenticação de dois fatores de todos os administradores mestres** em **Admin Dashboard > Configurações > Autenticação**, e todo administrador mestre que entra com uma senha ou com um link enviado por e-mail passa também por uma segunda etapa, inclusive quem se torna administrador mestre depois. Ativá-la desconecta os administradores mestres que não têm nenhum, exceto na sessão que a ativou, e cada um deles configura um app autenticador ou uma chave de segurança no próximo login. Enquanto estiver ativada, nenhum administrador mestre pode desativar a sua. Ficam de fora os administradores mestres cujas contas foram criadas pelo login único: o provedor de identidade deles pede o segundo fator. Só quando entram com um link enviado por e-mail passam também por uma segunda etapa.
- **Contas.** Crie e remova contas a partir do seu provedor de identidade com [SCIM](/docs/identity/scim) (Enterprise Edition), para que quem sai perca o acesso quando a conta dele for removida.
- **Sugestões de convite.** Enquanto as pessoas digitam um endereço para convidar, o OneUptime sugere as pessoas do próprio projeto delas, e oferece todas as contas do servidor só aos administradores mestres. Deixe **Sugerir todas as contas deste servidor** desativada em **Admin Dashboard > Configurações > Autenticação** se o servidor hospeda mais de uma organização: ativada, ela mostra a qualquer pessoa que pode convidar pessoas para um projeto o nome e o e-mail de todas as contas do servidor.
- **Entrar sem convite.** Quem é adicionado a uma equipe aceita antes um convite. Deixe **Adicionar pessoas às equipes sem convite** desativada em **Admin Dashboard > Configurações > Autenticação** se o servidor hospeda mais de uma organização: ativada, qualquer pessoa que pode adicionar pessoas a uma equipe pode trazer qualquer conta do servidor para o próprio projeto sem perguntar ao dono da conta. Consulte [Adicionar pessoas sem convite](/docs/permissions/inviting-people#adicionar-pessoas-sem-convite).
- **Sessões.** Limite quanto tempo um login dura, e quanto tempo ele pode ficar sem uso, com [Duração da sessão](/docs/self-hosted/session-length) (Enterprise Edition).
- **Mínimo privilégio.** Dê a cada pessoa, equipe e chave de API só as permissões de que ela precisa, e uma data de expiração a cada chave de API. Veja [Permissões](/docs/permissions/index).

### Deixar um administrador mestre entrar de novo

Um administrador mestre que perdeu a segunda etapa ou a senha pede a outro administrador mestre para redefini-la. O único volta a entrar com um comando, executado onde o OneUptime roda:

:::tabs
@tab Docker Compose
A partir da pasta em que o OneUptime foi instalado:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

O comando remove os apps autenticadores, as chaves de acesso, as chaves de segurança e os códigos de backup da conta, encerra as sessões dela e mostra um link para escolher uma nova senha. O link funciona uma vez, dentro de um dia, para quem o tiver. Se antes era pedida uma segunda etapa, ela continua sendo pedida: a conta configura uma nova no próximo login. O comando só funciona para administradores mestres e fica registrado no [registro de auditoria](/docs/configuration/audit-logs) (Enterprise Edition) dos projetos deles.

No início rápido independente, execute `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Registrar o que acontece

- Ative os [Registros de auditoria](/docs/configuration/audit-logs) (Enterprise Edition) em todos os projetos. Cada entrada registra quem agiu, o que fez com qual recurso e a mudança; ninguém pode editar nem excluir uma entrada, e ela é mantida por 7 a 180 dias.
- Envie as entradas para o seu SIEM, receptor de syslog ou armazenamento à medida que são registradas, para mantê-las por mais tempo: veja [Exportação do registro de auditoria](/docs/configuration/audit-log-export).
- O log de auditoria do Kubernetes, e os logs do seu balanceador de carga e dos seus nós, vêm da sua plataforma.

## Guardar os segredos no seu cofre de segredos

Entregue ao chart as senhas e as chaves de que ele precisa como Secrets do Kubernetes que você cria, pelos values `existingSecret` e `externalSecrets` do chart, em vez de no `values.yaml`. [Segredos](/docs/self-hosted/secrets) lista cada um deles, o que mudá-lo quebra e como rotacioná-lo. Rotacione `encryptionSecret` só com o Job de rotação que a página descreve: um valor novo sozinho torna ilegível toda credencial armazenada. Guarde uma cópia do `ENCRYPTION_SECRET` com os seus backups: um backup restaurado sem ele lê como vazia toda credencial que contém.

### Ler segredos de arquivos

Cada uma destas configurações também pode vir de um arquivo. Defina `NAME_FILE` com o caminho do arquivo, como `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, e o OneUptime lê `NAME` do arquivo, sem os espaços e as quebras de linha ao redor:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` e `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, e as senhas do Valkey: `VALKEY_PASSWORD` e `VALKEY_SENTINEL_PASSWORD`
- Os segredos de e-mail do servidor: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` e `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` e `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, como antes

Quando `NAME` e `NAME_FILE` estão os dois definidos, o arquivo prevalece. Ao iniciar, o log do OneUptime nomeia cada configuração que ele leu de um arquivo, e diz quando `NAME` tinha outro valor. Ele nunca registra o que um arquivo contém. Um arquivo que ele não consegue ler, ou um arquivo vazio, o faz parar, e o log nomeia a configuração e o arquivo.

### Docker Compose

O `config.env` guarda todas as senhas e chaves de uma instalação com Docker Compose, então só o dono dele deveria lê-lo:

- O `npm start` e o instalador criam o `config.env` legível e gravável só pelo dono (modo `600`). O `npm start` faz o mesmo com um `config.env` que você mesmo copiou do `config.example.env`, antes de gravar os segredos nele.
- O `npm start` e o `npm run doctor` avisam sobre um `config.env` mais antigo que outros usuários do servidor conseguem ler ou alterar. Torne-o privado com `npm run doctor -- --fix`, ou com:

```bash
chmod 600 config.env
```

- Execute `npm start`, `npm run update`, `npm run doctor` e `npm run backup` como o usuário dono do `config.env`, ou como root. Outro usuário não consegue ler um `config.env` privado: `npm start`, `npm run update` e `npm run doctor` param, e dizem de quem ele é e o que executar. Para passar a instalação a outro usuário, dê o arquivo a ele com `sudo chown <user> config.env`.
- Nenhum contêiner lê o `config.env`: o `npm start` entrega as configurações dele ao Docker Compose. Um `config.env` privado não muda nada para o próprio OneUptime.

Para manter um segredo totalmente fora do `config.env`, entregue-o ao app como um secret do Docker. Para o `ENCRYPTION_SECRET`:

:::steps
### Colocar a chave em um arquivo

Grave a chave com que o OneUptime roda em um arquivo que só o app consegue ler. O app roda como UID 1000. Mantenha a mesma chave: uma nova não consegue ler o que o OneUptime criptografou.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Entregar o arquivo ao app

Crie o `docker-compose.override.yml` ao lado do `docker-compose.yml`, ou adicione isto ao seu:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

O ingress só lê a chave quando não consegue pedir ao app os certificados dele.

### Apontar o OneUptime para o arquivo

No `config.env`, esvazie o `ENCRYPTION_SECRET` e indique o arquivo:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Iniciar o OneUptime de novo

```bash
npm start
```

O app diz de onde leu a chave:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Ele imprime `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Guarde uma cópia da chave com os seus backups: o `npm run backup` salva o banco de dados, e um banco de dados restaurado precisa do mesmo `ENCRYPTION_SECRET`.

Para rotacionar uma chave guardada em um arquivo sem colocar a chave antiga de volta no `config.env`, copie a chave antiga para um segundo arquivo de segredo, monte-o para o app e, enquanto a rotação estiver em andamento, defina `ENCRYPTION_SECRET_PREVIOUS_FILE` no `config.env` com o caminho dele.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` e os segredos `GLOBAL_EMAIL_` passam para um arquivo do mesmo jeito, sem o ingress: só o app os lê. Mantenha `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` e `VALKEY_PASSWORD` no `config.env`: o ingress, as sondas, e o ClickHouse e o Valkey que o Docker Compose executa também os leem de lá.

### Kubernetes

O chart dá a cada pod os segredos dele a partir de Secrets do Kubernetes. Para lê-los do seu cofre de segredos em vez disso, monte-os como arquivos com o [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) e o provedor dele para o seu cofre: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault ou Google Secret Manager. Depois aponte `NAME_FILE` para cada arquivo.

Crie no namespace do release um `SecretProviderClass` chamado `oneuptime-secrets` que coloque a chave em um arquivo chamado `encryption-secret`. Depois adicione ao `values.yaml`:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

Os `extraVolumes`, `extraVolumeMounts` e `extraEnv` de nível superior chegam a todo serviço que lê esses segredos, então cada um lê a mesma chave. O chart continua definindo o `ENCRYPTION_SECRET` a partir do Secret dele: o arquivo prevalece, e o log de cada pod nomeia o arquivo ao iniciar.

Para rotacionar uma chave montada a partir do seu cofre de segredos sem copiar a chave antiga para um Secret do Kubernetes, monte a chave antiga como um segundo arquivo (como `/mnt/secrets/encryption-secret-previous`) e defina `encryptionSecretRotation.previousSecret.file` com o caminho dele. O chart define `ENCRYPTION_SECRET_PREVIOUS_FILE` em cada pod e no Job de rotação.

Com `ONEUPTIME_SECRET_FILE`, o `helm test`, o CronJob do doctor e o relatório de backups do CloudNativePG leem a chave do cluster do mesmo arquivo, então o chart também monta nos pods deles o volume que o contém. Os dois CronJobs rodam com service accounts próprias, `<release>-doctor` e `<release>-postgresql-cnpg-backup-report`: um cofre que libera service accounts pelo nome precisa liberar essas também.

Coloque no seu cofre a chave com que a instalação roda. Uma chave nova não consegue ler o que o OneUptime criptografou. Isto imprime a chave que o chart criou:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Com o HashiCorp Vault, use o provedor CSI dele. O Vault Agent Injector precisa de anotações em cada pod, que o chart não deixa você adicionar. As senhas dos bancos de dados que o chart executa ficam nos Secrets do chart: os bancos de dados as leem de lá.

## Proteger os dados em repouso

O OneUptime guarda a configuração e as filas de tarefas no PostgreSQL, a telemetria no ClickHouse, e o cache no Valkey. Criptografe os volumes que eles usam com a sua plataforma de armazenamento. Faça backup deles, e teste as restaurações: a Enterprise Edition faz backup do PostgreSQL e do ClickHouse em um armazenamento compatível com S3 que você opera, como descreve [Backups](/docs/installation/backups).

O ClickHouse também mantém registros próprios. Ele grava cada consulta que executa em `system.query_log`, com os valores preenchidos, e nos níveis de log `debug` e `trace` grava as condições que planeja no log do servidor dele e em `system.text_log`. As varreduras de segurança enviam as palavras que procuram de modo que nenhum desses registros as contenha, em nenhum nível de log. As leituras que comparam os valores de uma pessoa os enviam do mesmo jeito, e num cluster eles também ficam fora da consulta que cada shard recebe e registra: um endereço que alguém pesquisa ao lado do token atrás do qual uma regra de limpeza o esconde, os e-mails, endereços, URLs e hashes de um caso de segurança, os valores consultados na inteligência de ameaças, as entradas de uma lista de observação, os endereços cujo tráfego de rede é lido, um nome de métrica que contém um valor e os padrões de um tipo de dados, inclusive os seus. Se você configurar o ClickHouse com o analisador antigo dele (`enable_analyzer = 0`), as linhas `trace` de algumas versões, entre elas a 24.8, ainda podem mostrar um valor que uma dessas leituras procura por um índice. Outras leituras enviam os valores como são, como o texto de uma busca em logs ou um endereço digitado em um filtro. O ClickHouse do próprio OneUptime registra no nível `warning` e mantém os logs de sistema dele por um tempo limitado. Se você executa o seu próprio ClickHouse, faça o mesmo: defina `<logger><level>warning</level></logger>`, e um TTL em `system.query_log` e `system.text_log`, como fazem os arquivos em [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d).

## Aplicar correções

Verifique cada versão antes que ela rode, como mostra [Segurança da cadeia de suprimentos](/docs/self-hosted/supply-chain-security), e leia as notas dela em [Atualização](/docs/installation/upgrading). O OneUptime publica os avisos de segurança dele no GitHub; numa rede sem acesso à internet, a [verificação de atualizações](/docs/self-hosted/update-checks) pode lê-los de um espelho e avisar os seus administradores mestres quando algum afeta a versão que você executa.

O gateway de entrada roda o nginx, que o OneUptime inclui na imagem `nginx` dele, então as correções de segurança do nginx chegam até você nas versões do OneUptime. Para ver qual nginx o seu gateway roda (no Docker Compose, a partir da pasta em que você instalou o OneUptime):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### Desative o HTTP/2 até poder atualizar

O gateway só fala HTTP/2 na porta HTTPS do próprio endereço da sua instalação quando ele mesmo encerra o TLS desse endereço, com um certificado do Let's Encrypt (`PROVISION_SSL=true` no Docker Compose, `ssl.provision: true` no Kubernetes) ou um seu (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), e sem TLS na porta dele de OTLP sobre gRPC, a 4317. Quando um balanceador de carga ou um ingress seu encerra o TLS na frente dele, o gateway fala só HTTP/1.1 na porta HTTPS.

Então, quando o nginx corrige uma vulnerabilidade no HTTP/2 e você ainda não pode atualizar o OneUptime, desative o HTTP/2 num gateway que encerra o TLS. Atualizar é a correção, e esta configuração fecha o HTTP/2 até que você possa. Por exemplo, o nginx 1.30.7 corrigiu a CVE-2026-123007 e a CVE-2026-123633, que permitiam a qualquer um que alcance o gateway derrubar os processos worker dele, e possivelmente executar código neles. Um gateway com um nginx mais antigo tem as duas, e vem de uma versão que ainda não tem esta configuração: atualize-o.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Depois recrie os contêineres com o novo `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Depois aplique a mudança:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

O log do gateway passa então a dizer `HTTP/2 is off`. Uma requisição que pede HTTP/2 recebe HTTP/1.1: isto imprime `1.1` enquanto o HTTP/2 está desativado, e `2` enquanto está ativado.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **O que deixa de funcionar.** O OTLP sobre gRPC para o endereço da sua instalação. O gRPC precisa de HTTP/2, então o gateway recusa a conexão de um exportador, e o exportador relata um erro de TLS sobre o protocolo de aplicação. O OTLP sobre HTTP continua funcionando, e os navegadores passam para HTTP/1.1.
- **Quanto tempo dura.** Até que você volte atrás: `NGINX_HTTP2=on`, ou `nginx.http2: true` no Kubernetes. Reinicializações e atualizações mantêm a configuração, então volte atrás assim que o seu gateway rodar um nginx corrigido. Até lá, o `npm start` e o `npm run doctor` no Docker Compose, e o `helm install` e o `helm upgrade` no Kubernetes, dizem que o HTTP/2 está desativado.
- **O que isso não corrige.** Nada fora do HTTP/2. O nginx 1.30.7 também corrigiu a CVE-2026-118899, uma negação de serviço sobre TLS 1.3 que atinge todo listener HTTPS com um certificado, inclusive os das páginas de status em domínios próprios. Só atualizar corrige isso.

## Criptografia e FIPS 140

As imagens do OneUptime não são builds validadas pelo FIPS 140. Os serviços dele são compilados com as bibliotecas criptográficas que usam, como OpenSSL e AWS-LC, e nenhuma delas é um módulo validado pelo FIPS 140. O PostgreSQL, o ClickHouse e o Valkey usam as próprias bibliotecas criptográficas. Rodar os seus nós em modo FIPS não muda o que roda dentro dos contêineres.

Onde a criptografia validada pelo FIPS 140 é exigida:

- Encerre o TLS que vem de fora do cluster em um balanceador de carga ou ingress controller que use um módulo validado, e mantenha a rede interna do cluster dentro do seu perímetro.
- Criptografe os volumes dos bancos de dados com o módulo validado da sua plataforma de armazenamento.
- Fale com o [OneUptime](mailto:sales@oneuptime.com) sobre os seus requisitos.

### Criptografia pós-quântica (troca híbrida de chaves TLS 1.3)

Quando o ingress nginx do OneUptime termina TLS (para páginas de status em domínios próprios ou para o endereço da sua instalação com `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), ele usa `TLSv1.2 TLSv1.3` por padrão e prioriza grupos híbridos pós-quânticos ML-KEM antes do fallback ECDHE clássico:

- **Grupos híbridos padrão:** `X25519MLKEM768`, `SecP256r1MLKEM768` e `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM combinado com X25519 / NIST P-256 / P-384 clássico), com fallback automático para `X25519`, `prime256v1`, `secp384r1` e `secp521r1` para clientes que não anunciam grupos híbridos.
- **TLS 1.3 estrito ou grupos personalizados:** Defina `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` no Helm) para desabilitar TLS 1.2, ou substitua `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` no Helm) para personalizar a lista de grupos do OpenSSL. Protocolos obsoletos (`TLSv1`, `TLSv1.1`, `SSLv3`) nunca são aceitos. O ingress só oferece os grupos que o OpenSSL usado pelo nginx dele conhece, na ordem que você definiu, e o log dele nomeia os que ficaram de fora, como os grupos ML-KEM antes do OpenSSL 3.5, ou um erro de digitação: se ele não conhecer nenhum, oferece `auto`, a escolha do próprio OpenSSL.
- **Observabilidade e verificação:** Cada linha HTTPS no log de acesso do ingress registra `tls_proto`, `tls_cipher` e `tls_group` (`$ssl_curve`), permitindo auditar quanto tráfego negocia ML-KEM híbrido versus ECDHE clássico. Você também pode testar um endpoint ativo com OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Isso protege o acordo de chaves TLS 1.3 contra coleta de tráfego para descriptografia futura. Os certificados de servidor X.509 permanecem clássicos (ECDSA/RSA) enquanto CAs públicas e navegadores padronizam assinaturas pós-quânticas, e a observação sobre FIPS 140 acima continua válida.

## Lista de verificação

| Requisito | Onde é atendido |
| --- | --- |
| Contêineres rodam sem root, sem escalonamento de privilégios, com capabilities removidas | Os padrões do chart do Helm, e `platform.preset: restricted` para os bancos de dados e o Runner global |
| Nenhuma conexão de saída desnecessária | Os values para instalações air-gapped, e as suas políticas de rede |
| Transporte criptografado | TLS no seu balanceador de carga ou ingress |
| Login centralizado, autenticação multifator | SSO com **Exigir SSO para entrar**, os fatores do seu provedor de identidade |
| Ciclo de vida das contas | SCIM a partir do seu provedor de identidade |
| Limites de sessão | Duração da sessão |
| Trilha de auditoria à prova de adulteração, mantida de forma centralizada | Registros de auditoria e Exportação do registro de auditoria |
| Software de origem conhecida | Assinaturas das imagens e do chart, SBOMs, relatórios de vulnerabilidades |
| Segredos fora de arquivos legíveis | `config.env` legível só pelo dono; configurações `NAME_FILE` com secrets do Docker ou um volume de segredos CSI |
| Criptografia validada pelo FIPS 140 | O seu balanceador de carga, ingress e armazenamento, como acima |

## Próximos passos

:::cards
- [Mapeamento NIST SP 800-53](/docs/self-hosted/nist-800-53): Cada família de controles, o que o OneUptime cobre, o que continua com você.
- [Segurança da cadeia de suprimentos](/docs/self-hosted/supply-chain-security): Verifique cada imagem e o chart antes que eles rodem.
- [Instalação air-gapped](/docs/installation/air-gapped): Leve uma versão para uma rede sem internet.
:::
