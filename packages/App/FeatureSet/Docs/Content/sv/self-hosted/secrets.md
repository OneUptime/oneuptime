# Hemligheter

En självhostad OneUptime håller sina lagrade inloggningsuppgifter krypterade med en enda nyckel, `ENCRYPTION_SECRET`. Spara en kopia av den tillsammans med dina säkerhetskopior: en säkerhetskopia som återställs utan den läser varje inloggningsuppgift den innehåller som tom. Den här sidan listar varje hemlighet som en installation har, vad den skyddar, vad som slutar fungera när den ändras och hur du ändrar den.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Vad den skyddar, och var den anges.
- [Så kontrollerar OneUptime den](#så-kontrollerar-oneuptime-den): En känd text i databasen, som läses vid varje start.
- [När den inte stämmer](#när-encryption_secret-inte-stämmer-med-databasen): Sätt tillbaka den till värdet som data skrevs med.
- [Rotera ENCRYPTION_SECRET](#rotera-encryption_secret): Ett kommando på Docker Compose, ett Job på Kubernetes.
- [De andra hemligheterna](#de-andra-hemligheterna): Klusternyckeln, sond- och Runner-nycklar, lösenord till datalager, VAPID- och Let's Encrypt-nycklar.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` krypterar varje inloggningsuppgift som OneUptime lagrar: serverns inställningar för SMTP, Twilio och e-postleverantörer, klienthemligheter för enkel inloggning, monitorhemligheter, arbetsflödesvariabler, integrationstokens och de privata nycklarna till de certifikat som OneUptime får från Let's Encrypt. Den är också nyckeln till varje lösenordshash, och till den hash som varje API-, sond-, Runner-, agent- och intagningsnyckel slås upp med.

| Installation | Var den anges |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` i `config.env`. `npm start` ger den ett slumpmässigt värde vid en ny installation. |
| Kubernetes | `encryptionSecret` i dina Helm-värden, eller nyckeln `encryption-secret` i Secret-objektet `<release>-secrets` som chartet skapar, eller `externalSecrets.encryptionSecret` för en egen Secret. |

Ändra den aldrig genom att bara redigera värdet på en installation som lagrar inloggningsuppgifter: varenda en av dem läses då som tom. [Rotera den](#rotera-encryption_secret) i stället.

## Så kontrollerar OneUptime den

Databasen innehåller en känd text, krypterad med `ENCRYPTION_SECRET` första gången OneUptime startar. Varje start läser den, med en enda dekryptering:

- **Den dekrypteras**: inget att säga.
- **Den dekrypteras inte**: OneUptime startar inte, så ingenting skrivs med fel nyckel. Dess logg säger varför, på en rad vid varje `LOG_LEVEL` utom `OFF`, och det gör även `npm run doctor` och `diagnose.sh`.

En installation som körde en version från före den här kontrollen har ingen känd text än. Dess första start läser i stället ett urval av de inloggningsuppgifter den lagrar, och skriver den kända texten bara när varenda en av dem dekrypteras med `ENCRYPTION_SECRET`. När de inte gör det säger sidan **OneUptime-hälsa** i administratörspanelen och loggen att `ENCRYPTION_SECRET` inte är nyckeln, och OneUptime startar ändå.

`npm run restore` kontrollerar en säkerhetskopia på samma sätt innan den ändrar något, och Enterprise Editions återställning ber dig kryssa i en ruta innan den återställer en säkerhetskopia som gjorts med en annan `ENCRYPTION_SECRET`.

## När ENCRYPTION_SECRET inte stämmer med databasen

OneUptime säger:

> ENCRYPTION_SECRET är inte nyckeln som den här databasen krypterades med: lagrade inloggningsuppgifter läses som tomma, inloggningar med lösenord misslyckas, och API-, sond- och intagningsnycklar stämmer inte.

Det händer när `ENCRYPTION_SECRET` har ändrats efter att data skrevs: en flytt till en ny server med en ny `config.env`, en säkerhetskopia som återställts på en annan installation, en ominstallation med Helm som skapade ett nytt Secret-objekt `<release>-secrets`, eller ett skrivfel.

:::steps
### Hitta värdet som data skrevs med

Leta i din säkerhetskopia av `config.env`, i ditt hemlighetslager eller i Secret-objektet för releasen som skrev data:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

På den [fristående snabbstarten](/docs/installation/docker-compose#fristående-snabbstart-ingen-kloning-ingen-nodejs) letar du i din säkerhetskopia av dess `.env`, om den satte `ENCRYPTION_SECRET`, eller i `oneuptime-secrets.tar`, [dess säkerhetskopia](/docs/installation/docker-compose#säkerhetskopiera-snabbstarten) av volymen `server-secrets`, där snabbstarten förvarar nyckeln. Det här skriver ut den från säkerhetskopian:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Sätt tillbaka ENCRYPTION_SECRET till det

Med Docker Compose lägger du in det i `config.env` och kör `npm start`. Med Kubernetes sätter du `encryptionSecret` (eller den Secret du ger chartet) till det och kör `helm upgrade`. När `ENCRYPTION_SECRET_FILE` namnger en fil läser OneUptime nyckeln från den filen i stället, och bara vid start: lägg värdet i den filen, eller i det hemlighetslager den kommer från, och starta sedan om OneUptime (`npm start`, eller `kubectl rollout restart deployment -n <namespace>`).

På den fristående snabbstarten sätter du den i `ENCRYPTION_SECRET` i `.env` bredvid `compose.quickstart.yml` och kör `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: dess `init-secrets` skriver in den i volymen `server-secrets` innan OneUptime startar.
:::

Utan det värdet går de lagrade inloggningsuppgifterna inte att läsa tillbaka. För att ändå starta OneUptime med den nyckel den har sätter du `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: i `config.env` med Docker Compose, eller i chartets `extraEnv` med Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

På den fristående snabbstarten sätter du `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` i `.env` bredvid `compose.quickstart.yml` och kör sedan `docker compose -f compose.quickstart.yml up -d`.

OneUptime startar då, säger vid varje start att nyckeln inte stämmer, och krypterar det den skriver från och med då med den nyckel den har. Ange varje lagrad inloggningsuppgift igen, och skapa nya API-, sond- och intagningsnycklar. Ta bort inställningen när `ENCRYPTION_SECRET` är rätt: en blandning av värden under två nycklar är svårare att återställa än vilken som helst av dem. När nyckeln som data skrevs med är förlorad för gott avslutar du i stället med ett medvetet steg: gör nyckeln som OneUptime har till databasens. Steget ber dig skriva `adopt`, skriver databasens nyckelkontroll med den nyckeln, så att OneUptime kontrollerar den vid varje start igen, och listar de lagrade värden som fortfarande inte går att dekryptera med den, per tabell, kolumn och rad: det är de inloggningsuppgifter som ska anges igen. Ta sedan bort inställningen, så försvinner fyndet **Krypteringshemlighet** på **OneUptime-hälsa**:

:::tabs
@tab Docker Compose
Från mappen som OneUptime installerades i ser du först vad den listar, och gör sedan nyckeln till databasens:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Ta sedan bort `ALLOW_ENCRYPTION_SECRET_MISMATCH` från `config.env` och kör `npm start`.
@tab Kubernetes
Tryck på **Anta ENCRYPTION_SECRET** vid det fyndet. På en stor databas kan listan stanna efter 20 sekunder: provkörningen i en app-pod listar varje värde och ändrar ingenting:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Ta sedan bort `ALLOW_ENCRYPTION_SECRET_MISMATCH` från `extraEnv` och kör `helm upgrade`.
:::

På den fristående snabbstarten trycker du på **Anta ENCRYPTION_SECRET** vid det fyndet, tar sedan bort `ALLOW_ENCRYPTION_SECRET_MISMATCH` från `.env` bredvid `compose.quickstart.yml` och kör `docker compose -f compose.quickstart.yml up -d`.

## Rotera ENCRYPTION_SECRET

Rotera `ENCRYPTION_SECRET` när den fortfarande är platshållaren som `config.example.env` levereras med, eller när den kan ha läckt. En rotation kör OneUptime med den nya nyckeln som `ENCRYPTION_SECRET` och den gamla som `ENCRYPTION_SECRET_PREVIOUS`, och krypterar sedan om varje lagrat värde med den nya nyckeln:

- Medan `ENCRYPTION_SECRET_PREVIOUS` är satt läser OneUptime det som någon av nycklarna krypterade och skriver bara med den nya, så den fortsätter att köra hela tiden, och en podd som startas om under tiden läser allt.
- Varje lagrad inloggningsuppgift dekrypteras med nyckeln som skrev den och krypteras igen, tabell för tabell, i små omgångar. Uppslagshasharna för sond-, Runner-, agent-, intagnings-, monitor- och arbetsflödesnycklar skapas på nytt från själva nycklarna, så de fortsätter att fungera.
- Lösenord, API-nycklar, master-API-nyckeln, SCIM-bearertokens och hemligheter för blocklistflöden sparas bara som en hash av nyckeln, aldrig som text, så de kan inte krypteras om. Medan `ENCRYPTION_SECRET_PREVIOUS` är satt fungerar var och en fortfarande, och hashas igen med den nya nyckeln första gången den används.
- Varje användare loggas ut, eftersom inloggningstoken signeras med `ENCRYPTION_SECRET`, och varje reservkod för tvåfaktorsautentisering slutar fungera: användarna loggar in igen och skapar nya reservkoder. Länkar för lösenordsåterställning och verifiering som redan har skickats slutar också fungera.
- Undantag, säkerhetsdetektioner och de episoder som privata incidenter och larm öppnar grupperas efter fingeravtryck som skapats med `ENCRYPTION_SECRET`: de som kommer in efter rotationen startar nya grupper i stället för att ansluta till dem från tidigare. En sökning efter en slutanvändares sessionsuppspelningar hittar de sessioner som spelats in före rotationen bara så länge `ENCRYPTION_SECRET_PREVIOUS` är satt. En raderingsbegäran per användare raderar personens sessioner från före och efter rotationen, oavsett vilken av personens nycklar den anger.
- Säkerhetskopior som gjorts före rotationen går bara att återställa med den gamla nyckeln. Spara den tillsammans med dem.

En provkörning ändrar ingenting: den räknar raderna som innehåller krypterade värden, kontrollerar att ett urval av dem dekrypteras med den gamla nyckeln, och listar de API-nycklar och SCIM-token som inte har hashats om än, och hur många användare som inte har loggat in sedan dess. En rotation som stannar halvvägs, av vilket skäl som helst, körs igen på samma sätt och fortsätter: det som den redan har krypterat om läses med den nya nyckeln och lämnas som det är.

:::tabs
@tab Docker Compose
:::steps
### Se vad en rotation gör

Från mappen som OneUptime installerades i:

```bash
npm run rotate-encryption-secret
```

Kommandot stannar, utan att ändra något, när `ENCRYPTION_SECRET` inte är nyckeln som databasen krypterades med.

### Rotera med ett kommando

```bash
npm run rotate-encryption-secret -- --apply
```

Det frågar innan det börjar. Sedan sparar det en kopia av `config.env` bredvid den, ger `ENCRYPTION_SECRET` ett nytt slumpmässigt värde och `ENCRYPTION_SECRET_PREVIOUS` det gamla, startar om OneUptime med båda och krypterar om varje lagrat värde med den nya nyckeln.

När `ENCRYPTION_SECRET` läses från en fil (`ENCRYPTION_SECRET_FILE`) ändrar `npm run rotate-encryption-secret -- --apply` ingenting utan skriver ut stegen för att rotera nyckeln utan att lägga någon av nycklarna i `config.env`: kopiera den nuvarande nyckeln till en andra hemlighetsfil, montera den för appen, sätt `ENCRYPTION_SECRET_PREVIOUS_FILE` i `config.env` till dess sökväg, lägg en ny nyckel (`openssl rand -hex 32`) i filen som `ENCRYPTION_SECRET_FILE` anger och kör sedan `npm run rotate-encryption-secret -- --apply` igen. När rotationen inte har några API-nycklar eller SCIM-token kvar att hasha om tar du bort `ENCRYPTION_SECRET_PREVIOUS_FILE` från `config.env`, tar bort filen med den gamla nyckeln och kör `npm start`.

### Ta bort den gamla nyckeln från config.env

Kör `npm run rotate-encryption-secret` igen då och då. När det inte listar någon API-nyckel eller SCIM-token som återstår att hasha om, eller när du har skapat nya för dem det listar, tar du bort `ENCRYPTION_SECRET_PREVIOUS` från `config.env` och kör `npm start`. En användare som inte hade loggat in innan dess loggar in efter att ha återställt sitt lösenord. Tills rotationen är klar startar OneUptime inte utan den gamla nyckeln: lägg tillbaka den och kör rotationen igen.
:::
@tab Kubernetes
:::steps
### Spara den gamla nyckeln i en Secret

Kopiera värdet som releasen körs med till en egen Secret. Med chartets egen Secret:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Med nyckeln i en fil som `ENCRYPTION_SECRET_FILE` anger (till exempel monterad från en Secrets Store CSI-volym) behöver du inte kopiera den gamla nyckeln till en Secret i Kubernetes: lagra den gamla nyckeln i en andra fil i samma hemlighetslager (till exempel `/mnt/secrets/encryption-secret-previous`) och låt `encryptionSecretRotation.previousSecret.file` peka på den i nästa steg.

### Kör poddarna med båda nycklarna

Ange den nya nyckeln (`encryptionSecret`, eller den Secret som `externalSecrets.encryptionSecret` namnger), namnge den gamla och uppgradera:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Vänta tills varje podd kör den nya releasen: en podd som fortfarande körs med bara den gamla nyckeln skriver värden som rotationen måste hitta igen.

Med nyckeln i en fil, som går före `encryptionSecret`, lämnar du `encryptionSecret` som det är: låt `encryptionSecretRotation.previousSecret.file` peka på den monterade filen med den gamla nyckeln (det anger `ENCRYPTION_SECRET_PREVIOUS_FILE` och håller den gamla nyckeln utanför Secrets i Kubernetes), uppgradera och vänta tills varje podd kör den nya releasen. Lägg sedan den nya nyckeln i filens hemlighetslager och starta om poddarna, som läser filen bara när de startar: `kubectl rollout restart deployment -n <namespace>`. Rotationens Job monterar samma volymer, som gäller för hela chartet, och läser båda filerna:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Kör rotationens Job

Uppgradera en gång till med `encryptionSecretRotation.runJob: true`. Job-objektet `<release>-rotate-encryption-secret-<revision>` krypterar om varje lagrat värde med den nya nyckeln. Dess logg säger vad det gjorde, och listar de API-nycklar och SCIM-token som inte har hashats om än:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

När det misslyckas uppgraderar du igen för att köra det på nytt: det fortsätter där det slutade.

### Ta bort den gamla nyckeln från releasen

När Job-objektets logg, eller en senare körning av det, inte listar någon API-nyckel eller SCIM-token som återstår att hasha om, sätter du tillbaka `runJob` till `false`, tömmer `encryptionSecretRotation.previousSecret` och uppgraderar. Tills rotationen är klar startar poddarna inte utan den gamla nyckeln.
:::
:::

## De andra hemligheterna

Ingen av dessa krypterar det som OneUptime lagrar, så var och en kan ändras med enbart inställningen, till det pris som anges.

Medan `ONEUPTIME_SECRET` eller `REGISTER_PROBE_KEY` inte är satt eller fortfarande har ett värde från OneUptimes kodbas, eller ett lösenord till ett datalager fortfarande har ett sådant, säger sidan **OneUptime-hälsa** i administratörspanelen det, med namnet på inställningen men aldrig dess värde.

### ONEUPTIME_SECRET

Klusternyckeln som OneUptimes egna tjänster visar upp för varandra. På Docker Compose anger du ett nytt värde i `config.env` och kör `npm start`, som skapar om varje container med det. På Kubernetes sätter du `oneuptimeSecret` (eller `externalSecrets.oneuptimeSecret`) och uppgraderar: tills varje podd kör den nya releasen avvisas anrop mellan en gammal podd och en ny.

### REGISTER_PROBE_KEY

Det som en sond visar upp för att registrera sig som global sond. Sonder som redan är registrerade fortsätter att fungera. En sond som du kör utanför installationen registrerar sig med det nya värdet från och med då: ange det där också. På Docker Compose anger du det i `config.env` och kör `npm start`; på Kubernetes sätter du `registerProbeKey` (eller `externalSecrets.registerProbeKey`) och uppgraderar.

### Sond- och Runner-nycklar

De medföljande globala sonderna och Runnern visar upp `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` och `GLOBAL_RUNNER_KEY`, och registrerar sig igen med dem vid varje start: ange ett nytt värde i `config.env` och kör `npm start`, utan något avbrott i övervakningen. En sond eller Runner som har lagts till i ett projekt har en nyckel som OneUptime skapade: knappen **Återställ sondnyckel** på sondens sida, eller knappen **Återställ Runner-nyckel** på Runnerns sida, skapar en ny, som du sedan ger sonden eller Runnern. En rotation av `ENCRYPTION_SECRET` håller var och en av de här nycklarna fungerande.

### Lösenord till datalager

`DATABASE_PASSWORD` är PostgreSQL:s, och PostgreSQL läser det bara när den skapar sin databas: ändra först lösenordet i PostgreSQL (`ALTER USER`), ange sedan samma värde i `config.env` och kör `npm start`. Den ClickHouse och Valkey som Docker Compose kör läser `CLICKHOUSE_PASSWORD` och `VALKEY_PASSWORD` vid varje start, så ett nytt värde i `config.env` och `npm start` räcker, och ClickHouse behåller sina data. Ett datalager som OneUptime inte kör får ett nytt lösenord först där det hanteras, och sedan i OneUptimes inställningar eller dina Helm-värden.

### VAPID-nycklar

`VAPID_PUBLIC_KEY` och `VAPID_PRIVATE_KEY` (chartets `vapid`-värden) signerar push-aviseringar i webbläsaren. Ett nytt par stoppar varje webbläsare som prenumererade med det gamla: användarna slår på webbläsaraviseringar igen. Ange båda samtidigt och kör sedan `npm start` eller uppgradera.

### Let's Encrypt-kontonyckel

`LETS_ENCRYPT_ACCOUNT_KEY` (chartets `letsEncrypt.accountKey`, eller `letsEncrypt.existingSecret`) är kontot som OneUptime beställer certifikat för anpassade domäner med. Lämnas den tom skapar OneUptime en och lagrar den krypterad med `ENCRYPTION_SECRET`. En ny nyckel är ett nytt konto: certifikat som redan har utfärdats fortsätter att fungera, och förnyelser beställs med det nya kontot.
