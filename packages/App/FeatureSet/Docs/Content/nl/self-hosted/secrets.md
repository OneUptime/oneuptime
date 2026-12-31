# Geheimen

Een zelf gehoste OneUptime bewaart zijn opgeslagen inloggegevens versleuteld met één sleutel, `ENCRYPTION_SECRET`. Bewaar er een kopie van bij uw back-ups: een back-up die zonder die sleutel wordt teruggezet, leest alle inloggegevens die hij bevat als leeg. Deze pagina somt elk geheim van een installatie op, wat het beschermt, wat het wijzigen ervan kapotmaakt en hoe u het wijzigt.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Wat hij beschermt, en waar hij wordt ingesteld.
- [Hoe OneUptime hem controleert](#hoe-oneuptime-hem-controleert): Een bekende tekst in de database, gelezen bij elke start.
- [Wanneer hij niet overeenkomt](#wanneer-encryption_secret-niet-overeenkomt-met-de-database): Zet hem terug op de waarde waarmee de gegevens zijn geschreven.
- [ENCRYPTION_SECRET roteren](#encryption_secret-roteren): Eén opdracht bij Docker Compose, een Job bij Kubernetes.
- [De andere geheimen](#de-andere-geheimen): De clustersleutel, sonde- en runner-sleutels, wachtwoorden van datastores, VAPID- en Let's Encrypt-sleutels.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` versleutelt alle inloggegevens die OneUptime opslaat: de instellingen voor SMTP, Twilio en e-mailproviders van de server, clientgeheimen voor single sign-on, geheimen van monitoren, workflowvariabelen, tokens van integraties en de privésleutels van de certificaten die OneUptime van Let's Encrypt krijgt. Het is ook de sleutel van elke wachtwoordhash, en van de hash waarmee elke API-, sonde-, runner-, agent- en ingestiesleutel wordt opgezocht.

| Installatie | Waar hij wordt ingesteld |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` in `config.env`. `npm start` geeft hem een willekeurige waarde bij een nieuwe installatie. |
| Kubernetes | `encryptionSecret` in uw Helm-waarden, of de sleutel `encryption-secret` van het Secret `<release>-secrets` dat de chart maakt, of `externalSecrets.encryptionSecret` voor een eigen Secret. |

Wijzig hem nooit door alleen de waarde aan te passen op een installatie die inloggegevens opslaat: die lezen dan allemaal als leeg. [Roteer hem](#encryption_secret-roteren) in plaats daarvan.

## Hoe OneUptime hem controleert

De database bewaart een bekende tekst, versleuteld met `ENCRYPTION_SECRET` de eerste keer dat OneUptime start. Elke start leest die, met één ontsleuteling:

- **Het ontsleutelen lukt**: niets te melden.
- **Het lukt niet**: OneUptime start niet, zodat er niets met de verkeerde sleutel wordt geschreven. Het log zegt waarom, op één regel bij elk `LOG_LEVEL` behalve `OFF`, en dat doen `npm run doctor` en `diagnose.sh` ook.

Een installatie die een release van vóór deze controle draaide, heeft nog geen bekende tekst. De eerste start leest in plaats daarvan een steekproef van de inloggegevens die ze opslaat, en schrijft de bekende tekst alleen wanneer elk ervan met `ENCRYPTION_SECRET` kan worden ontsleuteld. Lukt dat niet, dan zeggen de pagina **OneUptime-gezondheid** van het Admin Dashboard en het log dat `ENCRYPTION_SECRET` niet de sleutel is, en start OneUptime toch.

`npm run restore` controleert een back-up op dezelfde manier voordat het iets wijzigt, en het terugzetten van de Enterprise Edition vraagt u een vakje aan te vinken voordat het een back-up terugzet die met een andere `ENCRYPTION_SECRET` is gemaakt.

## Wanneer ENCRYPTION_SECRET niet overeenkomt met de database

OneUptime zegt:

> ENCRYPTION_SECRET is niet de sleutel waarmee deze database is versleuteld: opgeslagen inloggegevens worden als leeg gelezen, aanmeldingen met een wachtwoord mislukken, en API-, sonde- en ingestiesleutels komen niet overeen.

Dit gebeurt wanneer `ENCRYPTION_SECRET` is gewijzigd nadat de gegevens zijn geschreven: een verhuizing naar een nieuwe server met een nieuwe `config.env`, een back-up die op een andere installatie is teruggezet, een Helm-herinstallatie die een nieuw Secret `<release>-secrets` maakte, of een typefout.

:::steps
### De waarde vinden waarmee de gegevens zijn geschreven

Kijk in uw back-up van `config.env`, in uw geheimenopslag, of in het Secret van de release die de gegevens schreef:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Bij de [zelfstandige snelstart](/docs/installation/docker-compose#zelfstandige-snelstart-geen-clone-geen-nodejs) kijkt u in uw back-up van zijn `.env`, als die `ENCRYPTION_SECRET` zette, of in `oneuptime-secrets.tar`, [zijn back-up](/docs/installation/docker-compose#een-back-up-van-de-snelstart-maken) van het volume `server-secrets`, waarin de snelstart de sleutel bewaart. Dit toont hem uit de back-up:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### ENCRYPTION_SECRET daarop terugzetten

Zet hem bij Docker Compose in `config.env` en voer `npm start` uit. Stel bij Kubernetes `encryptionSecret` (of het Secret dat u de chart geeft) daarop in en voer `helm upgrade` uit. Als `ENCRYPTION_SECRET_FILE` een bestand noemt, leest OneUptime de sleutel in plaats daarvan uit dat bestand, en alleen bij het starten: zet de waarde in dat bestand, of in de geheimenopslag waar het vandaan komt, en start OneUptime daarna opnieuw (`npm start`, of `kubectl rollout restart deployment -n <namespace>`).

Bij de zelfstandige snelstart zet u hem als `ENCRYPTION_SECRET` in de `.env` naast `compose.quickstart.yml` en voert u `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress` uit: zijn `init-secrets` schrijft hem in het volume `server-secrets` voordat OneUptime start.
:::

Zonder die waarde zijn de opgeslagen inloggegevens niet terug te lezen. Om OneUptime toch te starten met de sleutel die het heeft, stelt u `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` in: in `config.env` bij Docker Compose, of in de `extraEnv` van de chart bij Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

Bij de zelfstandige snelstart zet u `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` in de `.env` naast `compose.quickstart.yml` en voert u daarna `docker compose -f compose.quickstart.yml up -d` uit.

OneUptime start dan, zegt bij elke start dat de sleutel niet overeenkomt, en versleutelt wat het vanaf dan schrijft met de sleutel die het heeft. Voer alle opgeslagen inloggegevens opnieuw in, en maak nieuwe API-, sonde- en ingestiesleutels. Haal de instelling weg zodra `ENCRYPTION_SECRET` klopt: een mengeling van waarden onder twee sleutels is moeilijker te herstellen dan elk van beide. Is de sleutel waarmee de gegevens zijn geschreven voorgoed verloren, sluit dan in plaats daarvan af met één bewuste stap: maak de sleutel die OneUptime heeft die van de database. Die stap vraagt u `adopt` te typen, schrijft de sleutelcontrole van de database met die sleutel, zodat OneUptime hem weer bij elke start controleert, en somt de opgeslagen waarden op die er nog niet mee te ontsleutelen zijn, per tabel, kolom en rij: dat zijn de inloggegevens om opnieuw in te voeren. Haal daarna de instelling weg, en de bevinding **Versleutelingsgeheim** van **OneUptime-gezondheid** verdwijnt:

:::tabs
@tab Docker Compose
Bekijk vanuit de map waarin OneUptime is geïnstalleerd eerst wat er wordt opgesomd, en maak de sleutel daarna die van de database:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Haal daarna `ALLOW_ENCRYPTION_SECRET_MISMATCH` uit `config.env` en voer `npm start` uit.
@tab Kubernetes
Klik bij die bevinding op **ENCRYPTION_SECRET overnemen**. Bij een grote database kan de lijst na 20 seconden stoppen: de proefrun in een app-pod somt elke waarde op en wijzigt niets:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Haal daarna `ALLOW_ENCRYPTION_SECRET_MISMATCH` uit `extraEnv` en voer `helm upgrade` uit.
:::

Bij de zelfstandige snelstart klikt u bij die bevinding op **ENCRYPTION_SECRET overnemen**, haalt u daarna `ALLOW_ENCRYPTION_SECRET_MISMATCH` uit de `.env` naast `compose.quickstart.yml` en voert u `docker compose -f compose.quickstart.yml up -d` uit.

## ENCRYPTION_SECRET roteren

Roteer `ENCRYPTION_SECRET` wanneer het nog de placeholder is die `config.example.env` meelevert, of wanneer het mogelijk is uitgelekt. Een rotatie draait OneUptime met de nieuwe sleutel als `ENCRYPTION_SECRET` en de oude als `ENCRYPTION_SECRET_PREVIOUS`, en versleutelt daarna elke opgeslagen waarde opnieuw met de nieuwe sleutel:

- Zolang `ENCRYPTION_SECRET_PREVIOUS` is ingesteld, leest OneUptime wat een van beide sleutels heeft versleuteld en schrijft het alleen met de nieuwe, zodat het de hele tijd blijft draaien, en een pod die intussen opnieuw start, alles leest.
- Alle opgeslagen inloggegevens worden ontsleuteld met de sleutel die ze schreef en opnieuw versleuteld, tabel voor tabel, in kleine batches. De opzoekhashes van sonde-, runner-, agent-, ingestie-, monitor- en workflowsleutels worden opnieuw gemaakt uit de sleutels zelf, zodat die blijven werken.
- Wachtwoorden, API-sleutels, de master API-sleutel, SCIM-bearer-tokens en geheimen van blokkeerlijstfeeds worden alleen als hash van de sleutel bewaard, nooit als tekst, dus ze kunnen niet opnieuw worden versleuteld. Zolang `ENCRYPTION_SECRET_PREVIOUS` is ingesteld, werkt elk ervan nog, en wordt het de eerste keer dat het wordt gebruikt opnieuw gehasht met de nieuwe sleutel.
- Elke gebruiker wordt afgemeld, omdat aanmeldtokens met `ENCRYPTION_SECRET` zijn ondertekend, en elke back-upcode voor tweefactorauthenticatie werkt niet meer: gebruikers melden zich opnieuw aan en maken nieuwe back-upcodes. Links om een wachtwoord opnieuw in te stellen en verificatielinks die al zijn verstuurd, werken ook niet meer.
- Uitzonderingen, beveiligingsdetecties en de episodes die privé-incidenten en -waarschuwingen openen, worden gegroepeerd op vingerafdrukken die met `ENCRYPTION_SECRET` zijn gemaakt: wat na de rotatie binnenkomt, begint nieuwe groepen in plaats van zich bij die van ervoor te voegen. Een zoekopdracht naar de sessieherhalingen van een eindgebruiker vindt de sessies die vóór de rotatie zijn opgenomen alleen zolang `ENCRYPTION_SECRET_PREVIOUS` is ingesteld. Een wisverzoek per gebruiker wist de sessies van de persoon van vóór en na de rotatie, welke van diens sleutels het ook noemt.
- Back-ups die vóór de rotatie zijn gemaakt, zijn alleen met de oude sleutel terug te zetten. Bewaar die erbij.

Een proefrun wijzigt niets: hij telt de rijen met versleutelde waarden, controleert of een steekproef ervan met de oude sleutel te ontsleutelen is, en somt de API-sleutels en SCIM-tokens op die nog niet opnieuw zijn gehasht, en hoeveel gebruikers zich sindsdien niet hebben aangemeld. Een rotatie die halverwege stopt, om welke reden ook, draait u op dezelfde manier opnieuw, en ze gaat verder: wat al opnieuw is versleuteld, leest met de nieuwe sleutel en blijft zoals het is.

:::tabs
@tab Docker Compose
:::steps
### Bekijken wat een rotatie doet

Vanuit de map waarin OneUptime is geïnstalleerd:

```bash
npm run rotate-encryption-secret
```

Het stopt, zonder iets te wijzigen, wanneer `ENCRYPTION_SECRET` niet de sleutel is waarmee de database is versleuteld.

### Roteren met één opdracht

```bash
npm run rotate-encryption-secret -- --apply
```

Het vraagt om bevestiging voordat het begint. Daarna kopieert het `config.env` ernaast, geeft het `ENCRYPTION_SECRET` een nieuwe willekeurige waarde en `ENCRYPTION_SECRET_PREVIOUS` de oude, start het OneUptime met beide opnieuw, en versleutelt het elke opgeslagen waarde opnieuw met de nieuwe sleutel.

Wordt `ENCRYPTION_SECRET` uit een bestand gelezen (`ENCRYPTION_SECRET_FILE`), dan wijzigt `npm run rotate-encryption-secret -- --apply` niets en toont het de stappen om de sleutel te roteren zonder de oude of de nieuwe in `config.env` te zetten: kopieer de huidige sleutel naar een tweede geheimbestand, koppel dat voor de app, stel `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` in op het pad ervan, zet een nieuwe sleutel (`openssl rand -hex 32`) in het bestand dat `ENCRYPTION_SECRET_FILE` noemt, en voer daarna `npm run rotate-encryption-secret -- --apply` opnieuw uit. Zodra de rotatie geen API-sleutels of SCIM-tokens meer opnieuw hoeft te hashen, haalt u `ENCRYPTION_SECRET_PREVIOUS_FILE` uit `config.env`, verwijdert u het bestand met de oude sleutel en voert u `npm start` uit.

### De oude sleutel uit config.env halen

Voer `npm run rotate-encryption-secret` af en toe opnieuw uit. Zodra het geen API-sleutel of SCIM-token meer noemt die opnieuw moet worden gehasht, of u nieuwe hebt gemaakt voor de sleutels die het noemt, haalt u `ENCRYPTION_SECRET_PREVIOUS` uit `config.env` en voert u `npm start` uit. Een gebruiker die zich tot dan niet had aangemeld, meldt zich aan nadat hij zijn wachtwoord opnieuw heeft ingesteld. Zolang de rotatie niet klaar is, start OneUptime niet zonder de oude sleutel: zet die terug en draai de rotatie opnieuw.
:::
@tab Kubernetes
:::steps
### De oude sleutel in een Secret bewaren

Kopieer de waarde waarmee de release draait naar een eigen Secret. Met het eigen Secret van de chart:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Staat de sleutel in een bestand dat `ENCRYPTION_SECRET_FILE` noemt (bijvoorbeeld gekoppeld vanaf een Secrets Store CSI-volume), dan hoeft u de oude sleutel niet naar een Kubernetes-Secret te kopiëren: bewaar de oude sleutel in een tweede bestand in dezelfde geheimenkluis (zoals `/mnt/secrets/encryption-secret-previous`) en laat `encryptionSecretRotation.previousSecret.file` er in de volgende stap naar wijzen.

### De pods met beide sleutels draaien

Stel de nieuwe sleutel in (`encryptionSecret`, of het Secret dat `externalSecrets.encryptionSecret` noemt), noem de oude, en upgrade:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Wacht tot elke pod de nieuwe release draait: een pod die nog met alleen de oude sleutel draait, schrijft waarden die de rotatie opnieuw moet vinden.

Staat de sleutel in een bestand, dat voorrang heeft op `encryptionSecret`, laat `encryptionSecret` dan zoals het is: laat `encryptionSecretRotation.previousSecret.file` naar het gekoppelde bestand met de oude sleutel wijzen (dat stelt `ENCRYPTION_SECRET_PREVIOUS_FILE` in en houdt de oude sleutel buiten Kubernetes-Secrets), upgrade, en wacht tot elke pod de nieuwe release draait. Zet daarna de nieuwe sleutel in de geheimenkluis van het bestand, en herstart de pods, want ze lezen het bestand alleen bij het starten: `kubectl rollout restart deployment -n <namespace>`. De rotatie-Job koppelt dezelfde volumes, die voor de hele chart gelden, en leest beide bestanden:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### De rotatie-Job draaien

Upgrade nog een keer met `encryptionSecretRotation.runJob: true`. De Job `<release>-rotate-encryption-secret-<revision>` versleutelt elke opgeslagen waarde opnieuw met de nieuwe sleutel. Zijn log zegt wat hij deed, en somt de API-sleutels en SCIM-tokens op die nog niet opnieuw zijn gehasht:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Mislukt hij, upgrade dan opnieuw om hem opnieuw te draaien: hij gaat verder.

### De oude sleutel uit de release halen

Zodra het log van de Job, of van een latere run ervan, geen API-sleutel of SCIM-token meer noemt die opnieuw moet worden gehasht, zet u `runJob` terug op `false`, maakt u `encryptionSecretRotation.previousSecret` leeg en upgradet u. Zolang de rotatie niet klaar is, starten de pods niet zonder de oude sleutel.
:::
:::

## De andere geheimen

Geen van deze versleutelt wat OneUptime opslaat, dus elk ervan kan worden gewijzigd met alleen de instelling, tegen de genoemde prijs.

Zolang `ONEUPTIME_SECRET` of `REGISTER_PROBE_KEY` niet is ingesteld of nog een waarde is die de OneUptime-repository meelevert, of een wachtwoord van een datastore er nog een bevat, zegt de pagina **OneUptime-gezondheid** van het Admin Dashboard dat, met de naam van de instelling en nooit de waarde ervan.

### ONEUPTIME_SECRET

De clustersleutel die de eigen services van OneUptime aan elkaar tonen. Stel bij Docker Compose een nieuwe waarde in `config.env` in en voer `npm start` uit, dat elke container ermee opnieuw maakt. Stel bij Kubernetes `oneuptimeSecret` (of `externalSecrets.oneuptimeSecret`) in en upgrade: totdat elke pod de nieuwe release draait, worden aanroepen tussen een oude en een nieuwe pod geweigerd.

### REGISTER_PROBE_KEY

Wat een sonde toont om zich als globale sonde te registreren. Sondes die al geregistreerd zijn, blijven werken. Een sonde die u buiten de installatie draait, registreert zich vanaf dan met de nieuwe waarde: stel die daar ook in. Stel hem bij Docker Compose in `config.env` in en voer `npm start` uit; stel bij Kubernetes `registerProbeKey` (of `externalSecrets.registerProbeKey`) in en upgrade.

### Sonde- en runner-sleutels

De meegeleverde globale sondes en Runner tonen `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` en `GLOBAL_RUNNER_KEY`, en registreren zich daarmee opnieuw bij elke start: stel een nieuwe waarde in `config.env` in en voer `npm start` uit, zonder onderbreking van de monitoring. Een sonde of Runner die aan een project is toegevoegd, heeft een sleutel die OneUptime heeft gemaakt: de knop **Sondesleutel opnieuw instellen** op de pagina van de sonde, of de knop **Runner-sleutel opnieuw instellen** op de pagina van de Runner, maakt een nieuwe, die u daarna aan de sonde of Runner geeft. Het roteren van `ENCRYPTION_SECRET` houdt al deze sleutels werkend.

### Wachtwoorden van datastores

`DATABASE_PASSWORD` is dat van PostgreSQL, en PostgreSQL neemt het alleen over wanneer het zijn database aanmaakt: wijzig het wachtwoord eerst in PostgreSQL (`ALTER USER`), stel daarna dezelfde waarde in `config.env` in en voer `npm start` uit. De ClickHouse en Valkey die Docker Compose draait, nemen `CLICKHOUSE_PASSWORD` en `VALKEY_PASSWORD` bij elke start over, dus een nieuwe waarde in `config.env` en `npm start` is genoeg, en ClickHouse houdt zijn gegevens. Een datastore die OneUptime niet zelf draait, krijgt een nieuw wachtwoord eerst waar die wordt beheerd, en daarna in de instellingen van OneUptime of in uw Helm-waarden.

### VAPID-sleutels

`VAPID_PUBLIC_KEY` en `VAPID_PRIVATE_KEY` (de `vapid`-waarden van de chart) ondertekenen pushmeldingen in de browser. Een nieuw paar stopt elke browser die met het oude paar is geabonneerd: gebruikers zetten browsermeldingen opnieuw aan. Stel beide samen in en voer daarna `npm start` uit of upgrade.

### Let's Encrypt-accountsleutel

`LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` van de chart, of `letsEncrypt.existingSecret`) is het account waarmee OneUptime certificaten voor aangepaste domeinen bestelt. Blijft het leeg, dan maakt OneUptime er een en slaat het dat versleuteld met `ENCRYPTION_SECRET` op. Een nieuwe sleutel is een nieuw account: certificaten die al zijn uitgegeven, blijven werken, en verlengingen worden met het nieuwe account besteld.
