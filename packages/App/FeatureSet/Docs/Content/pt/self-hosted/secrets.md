# Segredos

Um OneUptime auto-hospedado guarda as credenciais armazenadas criptografadas com uma única chave, o `ENCRYPTION_SECRET`. Guarde uma cópia dele com os seus backups: um backup restaurado sem ele lê como vazia cada credencial que contém. Esta página lista cada segredo que uma instalação tem, o que ele protege, o que mudá-lo quebra e como mudá-lo.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): O que ele protege e onde é definido.
- [Como o OneUptime o verifica](#como-o-oneuptime-o-verifica): Um texto conhecido no banco de dados, lido a cada inicialização.
- [Quando ele não corresponde](#quando-o-encryption_secret-não-corresponde-ao-banco-de-dados): Volte-o para o valor com que os dados foram gravados.
- [Rotacionar o ENCRYPTION_SECRET](#rotacionar-o-encryption_secret): Um comando no Docker Compose, um Job no Kubernetes.
- [Os outros segredos](#os-outros-segredos): A chave do cluster, as chaves das sondas e dos runners, as senhas dos armazenamentos de dados, as chaves VAPID e a do Let's Encrypt.
:::

## ENCRYPTION_SECRET

O `ENCRYPTION_SECRET` criptografa cada credencial que o OneUptime armazena: as configurações de SMTP, do Twilio e do provedor de e-mail do servidor, os segredos de cliente do single sign-on, os segredos dos monitores, as variáveis dos workflows, os tokens das integrações e as chaves privadas dos certificados que o OneUptime obtém do Let's Encrypt. Ele também é a chave de cada hash de senha, e do hash pelo qual cada chave de API, de sonda, de runner, de agente e de ingestão é procurada.

| Instalação | Onde é definido |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` no `config.env`. O `npm start` dá a ele um valor aleatório em uma instalação nova. |
| Kubernetes | `encryptionSecret` nos seus values do Helm, ou a chave `encryption-secret` do Secret `<release>-secrets` que o chart cria, ou `externalSecrets.encryptionSecret` para um Secret seu. |

Nunca o mude editando só o valor em uma instalação que armazena credenciais: todas elas passam a ser lidas como vazias. Em vez disso, [rotacione-o](#rotacionar-o-encryption_secret).

## Como o OneUptime o verifica

O banco de dados guarda um texto conhecido, criptografado com o `ENCRYPTION_SECRET` na primeira vez que o OneUptime inicia. Cada inicialização o lê, com uma descriptografia:

- **Ele é descriptografado**: nada a dizer.
- **Ele não é**: o OneUptime não inicia, para que nada seja gravado com a chave errada. O log dele diz por quê, em uma linha, em qualquer `LOG_LEVEL` exceto `OFF`, e o `npm run doctor` e o `diagnose.sh` também.

Uma instalação que rodou uma versão anterior a essa verificação ainda não tem um texto conhecido. Em vez disso, a primeira inicialização dela lê uma amostra das credenciais que ela armazena, e só grava o texto conhecido quando cada uma delas é descriptografada com o `ENCRYPTION_SECRET`. Quando não são, a página **Integridade do OneUptime** do Admin Dashboard e o log dizem que o `ENCRYPTION_SECRET` não é a chave, e o OneUptime inicia mesmo assim.

O `npm run restore` verifica um backup da mesma forma antes de mudar qualquer coisa, e a restauração da Enterprise Edition pede que você marque uma caixa antes de restaurar um backup feito com outro `ENCRYPTION_SECRET`.

## Quando o ENCRYPTION_SECRET não corresponde ao banco de dados

O OneUptime diz:

> ENCRYPTION_SECRET não é a chave com que este banco de dados foi criptografado: as credenciais armazenadas são lidas como vazias, os logins com senha falham e as chaves de ingestão, de API e de sonda não correspondem.

Isso acontece quando o `ENCRYPTION_SECRET` mudou depois que os dados foram gravados: uma mudança para um servidor novo com um `config.env` novo, um backup restaurado em outra instalação, uma reinstalação do Helm que criou um novo Secret `<release>-secrets`, ou um erro de digitação.

:::steps
### Encontre o valor com que os dados foram gravados

Procure no seu backup do `config.env`, no seu cofre de segredos ou no Secret do release que gravou os dados:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

No [início rápido independente](/docs/installation/docker-compose#início-rápido-independente-sem-clonar-sem-nodejs), procure no seu backup do `.env` dele, se ele definia `ENCRYPTION_SECRET`, ou em `oneuptime-secrets.tar`, [o backup dele](/docs/installation/docker-compose#fazer-backup-do-início-rápido) do volume `server-secrets`, onde o início rápido guarda a chave. Isto a imprime a partir do backup:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Volte o ENCRYPTION_SECRET para esse valor

Com o Docker Compose, coloque-o no `config.env` e execute `npm start`. Com o Kubernetes, defina `encryptionSecret` (ou o Secret que você dá ao chart) com ele e execute `helm upgrade`. Quando `ENCRYPTION_SECRET_FILE` nomeia um arquivo, o OneUptime lê a chave desse arquivo em vez disso, e só ao iniciar: coloque o valor nesse arquivo, ou no cofre de segredos de onde ele vem, e depois reinicie o OneUptime (`npm start`, ou `kubectl rollout restart deployment -n <namespace>`).

No início rápido independente, coloque-o em `ENCRYPTION_SECRET` no `.env` ao lado de `compose.quickstart.yml` e rode `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: o `init-secrets` dele o grava no volume `server-secrets` antes de o OneUptime iniciar.
:::

Sem esse valor, as credenciais armazenadas não podem ser lidas de volta. Para iniciar o OneUptime mesmo assim, com a chave que ele tem, defina `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: no `config.env` com o Docker Compose, ou no `extraEnv` do chart com o Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

No início rápido independente, defina `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` no `.env` ao lado de `compose.quickstart.yml` e depois rode `docker compose -f compose.quickstart.yml up -d`.

O OneUptime então inicia, diz a cada inicialização que a chave não corresponde, e criptografa o que grava daí em diante com a chave que tem. Digite de novo cada credencial armazenada, e crie novas chaves de API, de sonda e de ingestão. Retire a configuração assim que o `ENCRYPTION_SECRET` estiver certo: uma mistura de valores sob duas chaves é mais difícil de recuperar do que qualquer uma delas. Quando a chave com que os dados foram gravados estiver perdida de vez, termine com uma etapa deliberada em vez disso: torne a chave que o OneUptime tem a do banco de dados. Ela pede que você digite `adopt`, grava a verificação de chave do banco de dados com essa chave, para que o OneUptime volte a verificá-la a cada inicialização, e lista os valores armazenados que ainda não são descriptografados com ela, por tabela, coluna e linha: essas são as credenciais a digitar de novo. Depois retire a configuração, e a descoberta **Segredo de criptografia** de **Integridade do OneUptime** desaparece:

:::tabs
@tab Docker Compose
A partir da pasta em que o OneUptime foi instalado, veja primeiro o que ela lista, depois torne a chave a do banco de dados:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Depois retire `ALLOW_ENCRYPTION_SECRET_MISMATCH` do `config.env` e execute `npm start`.
@tab Kubernetes
Pressione **Adotar ENCRYPTION_SECRET** nessa descoberta. Em um banco de dados grande, a lista pode parar depois de 20 segundos: a simulação em um pod do app lista cada valor, e não muda nada:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Depois retire `ALLOW_ENCRYPTION_SECRET_MISMATCH` do `extraEnv` e execute `helm upgrade`.
:::

No início rápido independente, pressione **Adotar ENCRYPTION_SECRET** nessa descoberta, depois retire `ALLOW_ENCRYPTION_SECRET_MISMATCH` do `.env` ao lado de `compose.quickstart.yml` e rode `docker compose -f compose.quickstart.yml up -d`.

## Rotacionar o ENCRYPTION_SECRET

Rotacione o `ENCRYPTION_SECRET` quando ele ainda for o valor de exemplo que o `config.example.env` traz, ou quando ele possa ter vazado. Uma rotação executa o OneUptime com a chave nova como `ENCRYPTION_SECRET` e a antiga como `ENCRYPTION_SECRET_PREVIOUS`, e depois criptografa de novo cada valor armazenado com a chave nova:

- Enquanto o `ENCRYPTION_SECRET_PREVIOUS` está definido, o OneUptime lê o que qualquer uma das chaves criptografou e grava só com a nova, então ele continua rodando o tempo todo, e um pod reiniciado nesse meio-tempo lê tudo.
- Cada credencial armazenada é descriptografada com a chave que a gravou e criptografada de novo, tabela por tabela, em pequenos lotes. Os hashes de busca das chaves de sonda, de runner, de agente, de ingestão, de monitor e de workflow são refeitos a partir das próprias chaves, então elas continuam funcionando.
- As senhas, as chaves de API, a chave de API mestra, os bearer tokens do SCIM e os segredos dos feeds de lista de bloqueio são guardados só como um hash da chave, nunca como texto, então não podem ser criptografados de novo. Enquanto o `ENCRYPTION_SECRET_PREVIOUS` está definido, cada um continua funcionando, e recebe um novo hash com a chave nova na primeira vez que é usado.
- Todos os usuários são desconectados, porque os tokens de login são assinados com o `ENCRYPTION_SECRET`, e todos os códigos de backup da autenticação de dois fatores param de funcionar: os usuários entram de novo e criam novos códigos de backup. Os links de redefinição de senha e de verificação já enviados também param de funcionar.
- As exceções, as detecções de segurança e os episódios que os incidentes e alertas privados abrem são agrupados por impressões digitais feitas com o `ENCRYPTION_SECRET`: os que chegam depois da rotação iniciam grupos novos em vez de se juntar aos de antes. Uma busca pelas reproduções de sessão de um usuário final só encontra as sessões gravadas antes da rotação enquanto o `ENCRYPTION_SECRET_PREVIOUS` estiver definido. Uma solicitação de apagamento por usuário apaga as sessões da pessoa de antes e de depois da rotação, seja qual for a chave dela que indique.
- Os backups feitos antes da rotação só se restauram com a chave antiga. Guarde-a com eles.

Uma simulação não muda nada: ela conta as linhas que guardam valores criptografados, verifica se uma amostra delas é descriptografada com a chave antiga, e lista as chaves de API e os tokens do SCIM que ainda não receberam um novo hash, e quantos usuários não entraram desde então. Uma rotação que para no meio, por qualquer motivo, é executada de novo da mesma forma, e continua: o que ela já criptografou de novo é lido com a chave nova e fica como está.

:::tabs
@tab Docker Compose
:::steps
### Veja o que uma rotação faz

A partir da pasta em que o OneUptime foi instalado:

```bash
npm run rotate-encryption-secret
```

Ele para, sem mudar nada, quando o `ENCRYPTION_SECRET` não é a chave com que o banco de dados foi criptografado.

### Rotacione com um comando

```bash
npm run rotate-encryption-secret -- --apply
```

Ele pergunta antes de começar. Depois copia o `config.env` ao lado dele, dá ao `ENCRYPTION_SECRET` um novo valor aleatório e ao `ENCRYPTION_SECRET_PREVIOUS` o antigo, reinicia o OneUptime com os dois, e criptografa de novo cada valor armazenado com a chave nova.

Quando o `ENCRYPTION_SECRET` é lido de um arquivo (`ENCRYPTION_SECRET_FILE`), o `npm run rotate-encryption-secret -- --apply` não muda nada e imprime os passos para rotacioná-lo sem colocar nenhuma das duas chaves no `config.env`: copie a chave atual para um segundo arquivo de segredo, monte-o para o app, defina `ENCRYPTION_SECRET_PREVIOUS_FILE` no `config.env` com o caminho dele, coloque uma chave nova (`openssl rand -hex 32`) no arquivo que `ENCRYPTION_SECRET_FILE` nomeia, depois execute `npm run rotate-encryption-secret -- --apply` de novo. Quando não restar à rotação nenhuma chave de API nem nenhum token do SCIM para receber um novo hash, tire o `ENCRYPTION_SECRET_PREVIOUS_FILE` do `config.env`, exclua o arquivo da chave antiga e execute `npm start`.

### Tire a chave antiga do config.env

Execute `npm run rotate-encryption-secret` de novo de tempos em tempos. Quando ele não listar mais nenhuma chave de API nem nenhum token do SCIM para receber um novo hash, ou quando você tiver criado novos para os que ele lista, tire o `ENCRYPTION_SECRET_PREVIOUS` do `config.env` e execute `npm start`. Um usuário que não tinha entrado até então entra depois de redefinir a senha. Até a rotação terminar, o OneUptime não inicia sem a chave antiga: coloque-a de volta e execute a rotação de novo.
:::
@tab Kubernetes
:::steps
### Guarde a chave antiga em um Secret

Copie o valor com que o release roda para um Secret próprio. Com o Secret do próprio chart:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Com a chave em um arquivo que `ENCRYPTION_SECRET_FILE` nomeia (por exemplo, montado a partir de um volume CSI do Secrets Store), você não precisa copiar a chave antiga para um Secret do Kubernetes: guarde a chave antiga em um segundo arquivo no mesmo cofre de segredos (como `/mnt/secrets/encryption-secret-previous`) e aponte `encryptionSecretRotation.previousSecret.file` para ele no próximo passo.

### Execute os pods com as duas chaves

Defina a chave nova (`encryptionSecret`, ou o Secret que `externalSecrets.encryptionSecret` nomeia), nomeie a antiga e faça o upgrade:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Espere cada pod executar o novo release: um pod que ainda roda só com a chave antiga grava valores que a rotação precisa encontrar de novo.

Com a chave em um arquivo, que prevalece sobre `encryptionSecret`, deixe `encryptionSecret` como está: aponte `encryptionSecretRotation.previousSecret.file` para o arquivo montado que contém a chave antiga (o que define `ENCRYPTION_SECRET_PREVIOUS_FILE` e mantém a chave antiga fora dos Secrets do Kubernetes), faça o upgrade e espere cada pod executar o novo release. Depois coloque a chave nova no cofre de segredos do arquivo e reinicie os pods, que só leem o arquivo quando iniciam: `kubectl rollout restart deployment -n <namespace>`. O Job de rotação monta os mesmos volumes comuns a todo o chart e lê os dois arquivos:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Execute o Job de rotação

Faça o upgrade mais uma vez com `encryptionSecretRotation.runJob: true`. O Job `<release>-rotate-encryption-secret-<revision>` criptografa de novo cada valor armazenado com a chave nova. O log dele diz o que ele fez, e lista as chaves de API e os tokens do SCIM que ainda não receberam um novo hash:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Quando ele falhar, faça o upgrade de novo para executá-lo de novo: ele continua de onde parou.

### Tire a chave antiga do release

Quando o log do Job, ou de uma execução posterior dele, não listar mais nenhuma chave de API nem nenhum token do SCIM para receber um novo hash, volte `runJob` para `false`, esvazie `encryptionSecretRotation.previousSecret` e faça o upgrade. Até a rotação terminar, os pods não iniciam sem a chave antiga.
:::
:::

## Os outros segredos

Nenhum destes criptografa o que o OneUptime armazena, então cada um pode ser mudado só com a configuração, ao custo indicado.

Enquanto o `ONEUPTIME_SECRET` ou o `REGISTER_PROBE_KEY` não estiver definido ou ainda for um valor que o repositório do OneUptime traz, ou uma senha de armazenamento de dados ainda tiver um desses valores, a página **Integridade do OneUptime** do Admin Dashboard diz isso, nomeando a configuração e nunca o valor dela.

### ONEUPTIME_SECRET

A chave do cluster que os próprios serviços do OneUptime apresentam uns aos outros. No Docker Compose, defina um novo valor no `config.env` e execute `npm start`, que recria cada contêiner com ele. No Kubernetes, defina `oneuptimeSecret` (ou `externalSecrets.oneuptimeSecret`) e faça o upgrade: até cada pod executar o novo release, as chamadas entre um pod antigo e um novo são recusadas.

### REGISTER_PROBE_KEY

O que uma sonda apresenta para se registrar como sonda global. As sondas já registradas continuam funcionando. Uma sonda que você executa fora da instalação se registra com o novo valor daí em diante: defina-o lá também. No Docker Compose, defina-o no `config.env` e execute `npm start`; no Kubernetes, defina `registerProbeKey` (ou `externalSecrets.registerProbeKey`) e faça o upgrade.

### Chaves das sondas e dos runners

As sondas globais e o Runner incluídos apresentam `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` e `GLOBAL_RUNNER_KEY`, e se registram de novo com elas a cada inicialização: defina um novo valor no `config.env` e execute `npm start`, sem nenhuma lacuna no monitoramento. Uma sonda ou um Runner adicionado a um projeto tem uma chave que o OneUptime criou: o botão **Redefinir chave da Sonda** na página da sonda, ou o botão **Redefinir chave do Runner** na página do Runner, cria uma nova, que você então dá à sonda ou ao Runner. Rotacionar o `ENCRYPTION_SECRET` mantém todas essas chaves funcionando.

### Senhas dos armazenamentos de dados

`DATABASE_PASSWORD` é a do PostgreSQL, e o PostgreSQL só a usa quando cria o banco de dados: mude primeiro a senha no PostgreSQL (`ALTER USER`), depois defina o mesmo valor no `config.env` e execute `npm start`. O ClickHouse e o Valkey que o Docker Compose executa usam `CLICKHOUSE_PASSWORD` e `VALKEY_PASSWORD` a cada inicialização, então um novo valor no `config.env` e `npm start` bastam, e o ClickHouse mantém os dados. Um armazenamento de dados que o OneUptime não executa recebe uma nova senha primeiro onde é gerenciado, e depois nas configurações do OneUptime ou nos seus values do Helm.

### Chaves VAPID

`VAPID_PUBLIC_KEY` e `VAPID_PRIVATE_KEY` (os valores `vapid` do chart) assinam as notificações push do navegador. Um novo par interrompe cada navegador inscrito com o antigo: os usuários ativam as notificações do navegador de novo. Defina os dois juntos e depois execute `npm start` ou faça o upgrade.

### Chave da conta do Let's Encrypt

`LETS_ENCRYPT_ACCOUNT_KEY` (o `letsEncrypt.accountKey` do chart, ou `letsEncrypt.existingSecret`) é a conta com que o OneUptime pede certificados para domínios personalizados. Se ela ficar vazia, o OneUptime cria uma e a guarda criptografada com o `ENCRYPTION_SECRET`. Uma chave nova é uma conta nova: os certificados já emitidos continuam funcionando, e as renovações são pedidas com a conta nova.
