# Enterprise Edition

OneUptime byggs från ett enda repository och levereras i två utgåvor:

- **Community Edition**: hela plattformen för övervakning, incidenter och observerbarhet, inklusive enkel inloggning med SAML och OpenID Connect, öppen källkod under Apache 2.0-licensen och gratis att drifta själv i alla storlekar.
- **Enterprise Edition**: Community Edition plus enterprise-modulerna i repositoriets katalog [`ee/`](https://github.com/OneUptime/oneuptime/tree/main/ee). Modulerna lägger till SCIM-etablering samt funktioner för styrning och administration av instansen. De är licensierade under [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), och användning i produktion kräver en Enterprise-licens för ditt antal användare.

De två utgåvorna är separata containeravbildningar. Community-avbildningen innehåller ingen kod från `ee/`. OneUptime Cloud kör Enterprise Edition, och i molnet avgör din plan vilka av dessa funktioner du får.

```mermaid title="Ett repository, två avbildningar"
flowchart TB
    Core["Allt utanför ee/<br/>Apache 2.0-licensen"]
    Modules["Modulerna i ee/<br/>OneUptime Enterprise License"]
    Community["Community-avbildning<br/>APP_TAG=release"]
    Enterprise["Enterprise-avbildning<br/>APP_TAG=enterprise-release"]
    Core --> Community
    Core --> Enterprise
    Modules --> Enterprise
```

> [!NOTE]
> **Enkel inloggning finns i alla utgåvor.** Inloggning med SAML och OIDC för projekt och statussidor, global SSO och "Require SSO to sign in" ingår i Community Edition, och inget licenstillstånd stänger av dem.

Den här sidan beskriver vad varje utgåva innehåller, hur du kör Enterprise Edition, hur licensieringen fungerar och vad som händer när du byter utgåva.

:::cards
- [Jämför utgåvorna](#vad-varje-utgåva-innehåller): Vad Enterprise Edition lägger till.
- [Kör Enterprise-avbildningen](#köra-enterprise-edition): En enda inställning, på Kubernetes eller Docker Compose.
- [Aktivera en licens](#licensiering): Online med en nyckel eller offline med en signerad token.
- [När en licens löper ut](#när-en-licens-löper-ut-eller-saknas): Vad som stoppas, vad som aldrig stoppas och hur det kommer tillbaka.
:::

## Vad varje utgåva innehåller

| Funktion | Community | Enterprise | OneUptime Cloud |
| --- | --- | --- | --- |
| Övervakning, larm, incidenter, jour, statussidor, loggar, mätvärden, spår, undantag, instrumentpaneler, arbetsflöden, AI-funktioner, API och Terraform | Ja | Ja | Alla planer |
| Inloggning med lösenord, tvåfaktorsautentisering, team, inbyggda roller och API-nycklar | Ja | Ja | Alla planer |
| [SAML-SSO och OpenID Connect](/docs/identity/sso) för inloggning i projekt | Ja | Ja | Planen Scale och högre |
| SAML-SSO och OpenID Connect för inloggning på privata statussidor | Ja | Ja | Planen Scale och högre |
| [Global SSO och OIDC (för hela instansen)](/docs/identity/global-sso) | Ja | Ja | Inte tillämpligt |
| [SCIM-etablering](/docs/identity/scim) för projekt och statussidor | Nej | Ja | Planen Scale och högre |
| Inställningar för teamefterlevnad | Nej | Ja | Planen Scale och högre |
| Granskningsloggar | Nej | Ja | Planen Enterprise |
| Åsidosättningar av lagringstid: lagringstid per telemetrityp (loggar, spår, mätvärden, profiler, med regler per loggallvarlighet och spårstatus) samt lagringstid per tjänst och per resurs | Nej | Ja | Planen Scale och högre |
| Anpassade roller: uppsättningar behörigheter som du namnger en gång och ger till team och API-nycklar | Nej | Ja | Planen Scale och högre |
| IP-tillåtelselistor för statussidor, offentliga instrumentpaneler och formulär | Nej | Ja | Planen Scale och högre |
| Åtkomstkontroller för statussidor: hur länge läsare av en privat statussida förblir inloggade, och vem som kan prenumerera | Nej | Ja | Planen Scale och högre |
| Dölja "Powered by OneUptime" på statussidor | Nej | Ja | Planen Scale och högre |
| Administrationens instrumentpaneler under **OneUptime-hälsa**: översikt över instansen, bakgrundsköer, PostgreSQL, Valkey, ClickHouse-kluster och telemetriinmatning | Nej | Ja | Inte tillämpligt |
| Administrationens **Frågekonsol** | Nej | Ja | Inte tillgängligt |
| Hälsolarm för PostgreSQL och Valkey (Redis) | Nej | Ja | Inte tillämpligt |
| [Säkerhetskopior](/docs/installation/backups) av PostgreSQL och ClickHouse till din egen lagring, enligt ett schema, med återställning | Nej | Ja | Inte tillämpligt |
| [Anpassade aviseringskanaler](/docs/self-hosted/custom-notification-channels): larma personer via din egen tjänst, till exempel ditt företags app | Nej | Ja | Inte tillämpligt |
| [Sessionslängd](/docs/self-hosted/session-length): hur länge personer förblir inloggade, och hur länge utan att använda OneUptime | Nej | Ja | Inte tillämpligt |
| [Hjälp och support](/docs/self-hosted/help-and-support): rikta support-e-post, chatt, hjälplänkar, feedback, mobilappsuppmaningar och inloggningsmeddelanden till ditt eget team | Nej | Ja | Inte tillämpligt |
| Kapacitetsvy för ClickHouse, kapacitetslarm och automatisk rensning av disken | Ja | Ja | Inte tillämpligt |
| OneUptime-hälsa: det som kräver uppmärksamhet, kapacitet med larm via e-post, aviseringar om avbrott och hälsologgen | Ja | Ja | Inte tillämpligt |
| Migreringsstatus, supportpaket, diagnostikloggar, globala sonder, låsväntan i PostgreSQL, varför bakgrundsjobb misslyckades, vad som krävde uppmärksamhet och när, och vad som ändrades på servern, i administratörspanelen | Ja | Ja | Inte tillämpligt |
| Hantering av Enterprise-licens, platser och instanser | Nej | Ja | Inte tillämpligt |

Enkel inloggning omfattar "Require SSO to sign in" för projekt, privata statussidor och hela instansen, i båda utgåvorna.

Alla utgåvor har projektets standardlagringstid för telemetri under **Projektinställningar > Telemetri och APM > Datalagring**. Åsidosättningar av lagringstid är det som Enterprise Edition lägger till ovanpå den.

På OneUptime Cloud kan en betald funktion alltid stängas av, på alla planer. En åsidosättning av lagringstid som en provperiod (eller ett byte till en lägre plan) lämnade inställd fortsätter att gälla för ny telemetri, så under planen Scale visar lagringssidorna den under uppgraderingskortet med knappen **Ta bort åsidosättning**. Borttagningen fungerar på alla planer; att ställa in en igen kräver planen Scale. Telemetri som redan har lagrats behåller den lagringstid den lagrades med. På samma sätt visar **Projektinställningar > Säkerhet > SSO** reglaget **Kräv SSO för inloggning** under sitt uppgraderingskort så länge projektet fortfarande kräver SSO, så att det går att stänga av.

Anpassade roller, IP-tillåtelselistor, åtkomstkontroller för statussidor och en dold "Powered by OneUptime"-rad fungerar på samma sätt: det som en provperiod eller en lägre plan lämnade inställt fortsätter att gälla, och inställningarna visar det under uppgraderingskortet med en knapp för att ta bort det.

Rader med "Inte tillämpligt" är funktioner för administration av instansen. På OneUptime Cloud driver OneUptime instansen åt dig.

## Köra Enterprise Edition

Båda utgåvorna använder samma konfiguration, samma databaser och samma data. Ett byte av utgåva ändrar avbildningen du kör och inget annat. Ingen migrering behövs i någon riktning.

:::tabs
@tab Kubernetes
Ange avbildningstypen i din `values.yaml`:

```yaml title="values.yaml"
image:
  type: enterprise-edition
```

Uppgradera sedan som vanligt:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Chartet hämtar då `enterprise-`-varianten av varje avbildningstagg, till exempel `oneuptime/app:enterprise-release`, eller `enterprise-<version>` när du låser `image.tag`. Ange `image.type: community-edition` (standardvärdet) för att köra Community Edition.
@tab Docker Compose
Ange `APP_TAG` i din `config.env`:

```bash title="config.env"
APP_TAG=enterprise-release
```

Använd `enterprise-<version>` för att låsa en version. Hämta sedan avbildningarna och starta om:

```bash
npm run update
```

För att gå tillbaka till Community Edition anger du `APP_TAG=release` **och** `IS_ENTERPRISE_EDITION=false`. Så länge `IS_ENTERPRISE_EDITION=true` är angiven ställer `npm run update` tillbaka `APP_TAG` till `enterprise-release`, och Community-avbildningen vägrar starta.
:::

### `IS_ENTERPRISE_EDITION` är inaktuell

Avbildningen du kör avgör utgåvan. `IS_ENTERPRISE_EDITION` slår inte längre på enterprise-funktioner och tas bort i en framtida version. Du kan lämna den oangiven.

Att ange `IS_ENTERPRISE_EDITION=true` på Community-avbildningen slår **inte** på enterprise-funktioner. Appen **vägrar i stället att starta**, så att en uppgradering som hamnar på Community-avbildningen aldrig i tysthet kan stoppa SCIM-etableringen (inklusive avetablering) och granskningsloggningen. Felet talar om vad du ska ange: `APP_TAG=enterprise-<version>` för att behålla Enterprise Edition, eller `IS_ENTERPRISE_EDITION=false` för att köra Community Edition. Med Helm kan det inte hända: chartet härleder variabeln från `image.type`.

`ONEUPTIME_EDITION=community` får Enterprise-avbildningen att köras som Community Edition. Det är användbart för att prova en nedgradering innan du gör den. Enterprise-avbildningen anger själv `ONEUPTIME_EDITION=enterprise`; åsidosätt den inte med något annat än `community`.

## Licensiering

Filen [`LICENSE`](https://github.com/OneUptime/oneuptime/blob/main/LICENSE) i repositoriets rot anger vilken licens som täcker vad: allt i katalogen `ee/` omfattas av [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), tredjepartskomponenter behåller de licenser som deras ägare tillhandahåller dem under, och allt annat omfattas av Apache 2.0-licensen.

En ny installation av Enterprise Edition körs som en **provperiod på 14 dagar**, räknat från första gången installationen startar Enterprise Edition. Provperioden är till för utvärdering: användning av Enterprise Edition i produktion kräver ett abonnemang under OneUptime Enterprise License. Aktivera en licens innan provperioden tar slut: därefter stoppas SCIM, granskningsloggning och åsidosättningar av lagringstid, och enterprise-konfigurationen blir skrivskyddad (se [När en licens löper ut eller saknas](#när-en-licens-löper-ut-eller-saknas)). Kontakta [sales@oneuptime.com](mailto:sales@oneuptime.com) för att få en licens.

Licensen hanteras på **Admin Dashboard > Inställningar > Licens**: där lägger huvudadministratörer till, uppdaterar och ersätter den, och ingen annan kan ändra den. **Utgåvemärket**, i sidhuvudet i administratörspanelen och i sidfoten i Dashboarden, visar bara läget: licensstatus och, för huvudadministratörer, platsanvändning och knappen **Hantera licens**, som leder till den sidan.

OneUptime Enterprise som köpts på AWS Marketplace, Microsoft Marketplace eller Google Cloud Marketplace behöver ingen licensnyckel: prenumerationen på marknadsplatsen är licensen och debiterar varje användare per timme. Se [Molnmarknadsplatser](/docs/installation/cloud-marketplaces).

### Sidan för din licens

När OneUptime utfärdar din licens skickar den ett e-postmeddelande till var och en av licensens kontakter med en länk till licensens sida. Där ser du licensen, dess användare och installationerna som använder den, kopierar eller laddar ned licensnyckeln, skapar offlinelicenstokens och hittar stegen för att tillämpa licensen.

Varje länk är till för personen den skickades till och fungerar i 14 dagar. För att få en ny öppnar du [oneuptime.com/accounts/enterprise-license](https://oneuptime.com/accounts/enterprise-license) och anger din e-postadress: en länk skickas bara till en kontakt för en licens. För att lägga till eller ta bort en kontakt skriver du till [sales@oneuptime.com](mailto:sales@oneuptime.com).

Innan licensen löper ut skriver OneUptime till dess kontakter och till huvudadministratörerna för installationerna som synkroniserar med den: flera veckor i förväg, sedan 14 dagar, 7 dagar och 1 dag innan. Om den löper ut får de besked samma dag, en vecka innan fristen tar slut och när den tar slut. Varje påminnelse skickas en gång. De får också besked, högst en gång i veckan, när dina installationer har fler användare än licensen tillåter, och när licensen förnyas: en installation som aktiverats online hämtar förnyelsen själv, och en installation utan nätverksåtkomst behöver en ny offlinelicenstoken.

### Onlineaktivering (licensnyckel)

:::steps
1. Logga in som huvudadministratör och öppna **Admin Dashboard > Inställningar > Licens**.
2. Ange din licensnyckel och validera den.
:::

Installationen kontrollerar nyckeln hos OneUptime och lagrar licensen den får. Därefter håller den licensen aktuell med en daglig synkronisering. Använd **Uppdatera licens** på samma sida för att hämta ändringar, som extra platser eller en förnyelse, direkt.

Onlineaktivering kräver utgående HTTPS från OneUptime-servern till `https://oneuptime.com`. Om servern bara når internet via ett relä anger du `ENTERPRISE_LICENSE_SERVER_URL` till reläets `https://`-adress. Reläet måste vidarebefordra `/api/enterprise-license/` till oneuptime.com.

### Offlineaktivering (installationer utan nätverksåtkomst)

En installation utan väg till internet kan använda en **signerad licenstoken** i stället för en nyckel:

:::steps
1. Logga in som huvudadministratör, öppna **Admin Dashboard > Inställningar > Licens**, byt till offlineaktivering och anteckna **instans-ID:t**.
2. Skapa en offlinelicenstoken för det instans-ID:t på [sidan för din licens](#sidan-för-din-licens), eller be OneUptime ([sales@oneuptime.com](mailto:sales@oneuptime.com)) om en.
3. Klistra in token i tokenfältet och aktivera den.
:::

Installationen verifierar själv token, mot OneUptimes signeringsnycklar som är inbyggda i din version. Den kontaktar aldrig OneUptime. En token som utfärdats för ett instans-ID nekas av alla andra installationer, och en token som utfärdats utan instans-ID (som den token en onlineaktiverad installation får) nekas också. För att förnya eller lägga till platser aktiverar du en ny token innan den nuvarande löper ut.

> [!IMPORTANT]
> **Offlineaktivering kräver en version som litar på OneUptimes signeringsnyckel för licenser.** Om din version ännu inte innehåller den nyckeln misslyckas aktiveringen med "this build does not trust the key that signed this token". Aktivera i så fall online, eller uppgradera till en version som innehåller nyckeln.

### Deklarativ offlinelicensiering med GitOps

Driftsättningar utan nätverksåtkomst som hanteras med ArgoCD, Flux, Sealed Secrets eller External Secrets Operator kan ange en signerad offlinelicenstoken deklarativt i stället för att den klistras in i Admin Dashboard. OneUptime verifierar token med exakt samma kontroller av Ed25519-signaturen och `instanceId`, ger den företräde framför en licens som är lagrad i PostgreSQL och stänger av manuella ändringar på Inställningar > Licens som står i konflikt med den.

:::tabs
@tab Kubernetes
Skapa en Secret som innehåller den signerade token och hänvisa till den i din `values.yaml`:

```bash
kubectl create secret generic oneuptime-offline-license \
  --namespace oneuptime \
  --from-file=token=./oneuptime-enterprise-license.txt
```

```yaml title="values.yaml"
enterpriseLicense:
  offlineToken:
    existingSecret:
      name: oneuptime-offline-license
      key: token
```

Chartet monterar denna Secret skrivskyddad i poddarna som kör appen, på `/etc/oneuptime/license/token`, och anger `ENTERPRISE_LICENSE_TOKEN_FILE`. OneUptime läser om den monterade filen var 60:e sekund, så när du uppdaterar denna Secret roteras eller förnyas licensen i alla repliker utan avbrott och utan att poddar startas om.
@tab Docker Compose
Montera filen med den signerade token i `app`-containern och ange `ENTERPRISE_LICENSE_TOKEN_FILE` (rekommenderas), eller skicka med token via `ENTERPRISE_LICENSE_TOKEN` i `config.env`:

```bash title="config.env"
ENTERPRISE_LICENSE_TOKEN_FILE=/run/secrets/oneuptime_license_token
```

Om båda variablerna är angivna har `ENTERPRISE_LICENSE_TOKEN_FILE` företräde framför `ENTERPRISE_LICENSE_TOKEN`. Om en angiven fil inte kan läsas, eller innehåller en token som är ogiltig, har gått ut eller hör till en annan installation, godtar OneUptime ingen licens (fail closed) och skriver inte ut den råa token i loggar eller HTTP-svar.
:::

### Icke-produktionsmiljöer, failover vid katastrof och räkning av platser

- Icke-produktionsmiljöer (Dev och Staging): eftersom varje offlinetoken är kryptografiskt bunden till en enda installations `instanceId` begär du en egen offlinetoken för varje Dev- eller Staging-installation utan nätverksåtkomst. Token som utfärdats med det valfria miljöanspråket `non-production` visar en etikett för icke-produktion på Inställningar > Licens.
- Failover vid katastrofåterställning: en installations `instanceId` lagras i `GlobalConfig` i PostgreSQL. När en säkerhetskopia av PostgreSQL återställs till ett ersättningskluster behålls det `instanceId`, så produktionens befintliga offlinetoken gäller fortfarande direkt efter återställningen. En varm standby som kör en fristående PostgreSQL-databas har ett eget `instanceId` och behöver en egen offlinetoken tills den tar över från en säkerhetskopia eller replik av produktionen. Se [Katastrofåterställning](/docs/installation/disaster-recovery#kontinuitet-för-offlinelicenser-i-enterprise-vid-katastrofåterställning).
- Räkning av platser: varje OneUptime-användarkonto (`User`) räknas som en licensierad plats. Läsare av privata statussidor (`StatusPagePrivateUser`) räknas aldrig som platser.

### Vad den dagliga licenssynkroniseringen skickar

En onlineaktiverad installation skickar en rapport till OneUptime om dagen. Den innehåller:

- licensnyckeln;
- instans-ID:t (en slumpmässig identifierare som installationen genererar) och värdnamnet som installationen är konfigurerad med (`HOST`);
- OneUptime-versionen som installationen kör;
- antalet användare på installationen;
- en **SHA-256-hash** av varje användares e-postadress med gemener. OneUptime använder hasharna för att räkna en person med konton på flera av dina installationer som en enda plats. Vanliga användares e-postadresser skickas aldrig i klartext;
- e-postadresserna till installationens **huvudadministratörer**, så att OneUptime kan kontakta dig om förnyelser och platsgränser.

Svaret innehåller licensen så som OneUptime känner till den den dagen: företagsnamn, utgångsdatum, platsgräns, det sammanlagda antalet användare över dina installationer och de installationer som är registrerade på licensen. Andra repliker av installationen plockar upp en ändring inom ungefär en minut.

När du aktiverar eller uppdaterar licensen skickar installationen bara licensnyckeln, instans-ID:t, värdnamnet och versionen.

Inget annat skickas. Inga övervakningsdata, ingen telemetri, inga loggar och ingen konfiguration lämnar installationen. Community Edition skickar inget av detta, och det gör inte heller en offlineaktiverad installation.

### När en licens löper ut eller saknas

Alla enterprise-funktioner fungerar under provperioden på 14 dagar och i 30 dagar efter att en licens har löpt ut (fristen). Utgåvemärket varnar innan någon av dem tar slut. Därefter **stoppas SCIM, granskningsloggning och åsidosättningar av lagringstid** tills en licens aktiveras, precis som på Community Edition, och enterprise-konfigurationen blir skrivskyddad. Enkel inloggning är inte en enterprise-funktion: inloggning med SAML och OIDC, global SSO och "Require SSO to sign in" fungerar likadant i alla licenstillstånd.

```mermaid title="Hur en licens går mellan tillstånd"
stateDiagram-v2
    state "Provperiod" as Trial
    state "Giltig licens" as Valid
    state "Frist" as Grace
    state "Utgången" as Lapsed
    [*] --> Trial: första starten
    Trial --> Valid: licens aktiverad
    Trial --> Lapsed: provperioden tar slut
    Valid --> Grace: licensen löper ut
    Grace --> Valid: licens förnyad
    Grace --> Lapsed: fristen tar slut
    Lapsed --> Valid: licens aktiverad
```

| Tillstånd | Vad som händer |
| --- | --- |
| **Giltig licens** | Alla enterprise-funktioner fungerar. Nya användare kan inte läggas till utöver det licensierade antalet platser. Befintliga användare tas aldrig bort. |
| **Provperiod eller frist** (de första 14 dagarna för en installation utan licens, eller 30 dagar efter att en licens har löpt ut), eller en installation med en licens vars utgång aldrig registrerades | Alla enterprise-funktioner fungerar, och utgåvemärket visar en varning. Under fristen efter en utgång gäller platsgränsen fortfarande. En installation med en licens utan registrerad utgång kör samma provperiod på 14 dagar som en installation utan licens, och platsgränsen upprätthålls inte, eftersom licensposten den har redan är ofullständig. |
| **Efter provperioden eller fristen** (utgången, saknad eller ogiltig licens, eller en licens som inte omfattar funktionen) | SCIM-etablering, granskningsloggning och åsidosättningar av lagringstid **stoppas** (se nedan). Enterprise-konfigurationen blir **skrivskyddad**: du kan visa och ta bort den, men inte skapa eller ändra den. En ändring fungerar alltid, så att du kan hantera en incident: att byta ut en SCIM-bearer-token. SCIM-inställningssidorna erbjuder den medan allt annat är skrivskyddat: **Återställ Bearer-token** på en SCIM-konfiguration, som visar den nya token en gång. Via API:t skickar du `bearerToken` ensam (minst 32 tecken). Granskningsloggning kan inte slås på eller utökas. Enterprise-instrumentpanelerna under OneUptime-hälsa och Frågekonsol är låsta. Platsgränsen upprätthålls inte längre. |

Vad som stoppas när en licens löper ut:

- **SCIM-etableringen stoppas.** Din identitetsleverantörs SCIM-begäranden nekas, inklusive avetablering, och SCIM-teamlås hävs, så att team som hanteras av SCIM-pushgrupper kan redigeras för hand.
- **Granskningsloggningen slutar registrera.** Granskningsloggar som har registrerats hittills behålls.
- **Åsidosättningar av lagringstid slutar gälla.** Ny telemetri behålls enligt projektets standardlagringstid. Telemetri som redan har lagrats behåller den lagringstid den skrevs med. Du kan fortfarande rensa en åsidosättning via API:t, men inte ställa in en.
- **Statussidor visar Powered by OneUptime igen.** En sida som döljer raden visar den tills en licens aktiveras. Inställningen behålls.
- **Schemalagda säkerhetskopior och återställningsövningar upphör.** Ingen ny säkerhetskopia görs. Säkerhetskopior som redan har gjorts finns kvar på sitt mål, och du kan fortfarande återställa och ta bort dem.
- **Anpassade kanaler upphör.** Inga larm eller aviseringar skickas till en anpassad kanal, och ingen erbjuds i jourregler. Kanalerna och reglerna som använder dem behålls, och du kan fortfarande ta bort en kanal.
- **Hälsolarmen för PostgreSQL och Valkey upphör.** De skickas inte längre med e-post till huvudadministratörerna. Enterprise-instrumentpanelerna under OneUptime-hälsa och Frågekonsol är låsta.
- **Hjälp och support återgår till OneUptimes standardvärden.** Varje länk och meddelande visar OneUptimes standard tills en licens aktiveras. Dina sparade inställningar behålls.

Vad som **inte** stoppas:

- **Enkel inloggning.** Inloggning med SAML och OIDC för projekt, privata statussidor, hela instansen (global SSO) och mobilapparna, liksom "Require SSO to sign in", ingår i alla utgåvor. En utgången licens ändrar inget av detta, och konfigurationen för enkel inloggning går fortfarande att redigera.
- **Grundövervakningen påverkas aldrig**: monitorer, larm, incidenter, jour, statussidor och telemetri fortsätter alla att fungera. Larm skickas fortfarande via e-post, SMS, samtal, pushavisering och chatt.
- **Huvudadministratörer kan alltid logga in med sitt lösenord.**
- **Anpassade roller, IP-tillåtelselistor och åtkomstkontroller för statussidor fortsätter att gälla.** Du kan ta bort dem, men inte skapa eller ändra dem.
- **Sessionslängder fortsätter att gälla.** Du kan ta bort dem, men inte ange eller ändra dem.
- **Inget tas bort.** SCIM-konfiguration, granskningsloggar och åsidosättningar av lagringstid förblir som de är.

**Allt fortsätter igen så snart en licens aktiveras**, utan omstart: SCIM-etablering, granskningsloggning och åsidosättningar av lagringstid kommer tillbaka med den konfiguration du har. OneUptime stänger bara av dem när det vet att licensen har löpt ut. Så länge det inte kan läsa licenstillståndet, till exempel en kort stund medan servern startar, förblir SCIM, granskningsloggning och åsidosättningar av lagringstid påslagna.

> [!WARNING]
> **Om din identitetsleverantör avetablerar användare via SCIM ska du aktivera en licens innan provperioden eller fristen tar slut.** Därefter avetablerar SCIM inte längre de personer du tar bort hos din identitetsleverantör: deras OneUptime-konton finns kvar, och om inte "Require SSO to sign in" gäller för dem kan vem som helst som fortfarande når en sådan kontos inkorg ange ett lösenord och logga in. Om du låter licensen löpa ut tar du själv bort de användarna i OneUptime.

## Byta från Enterprise till Community

Din konfiguration ligger kvar i databasen. Ett byte tillbaka till Enterprise-avbildningen återställer allt som det var, så länge installationen har en giltig licens eller fortfarande är i sin provperiod eller frist. Enkel inloggning ändras inte: inloggning med SAML och OIDC, global SSO och "Require SSO to sign in" fungerar likadant på båda avbildningarna. På Community-avbildningen:

- **SCIM stoppas.** Dess etableringsslutpunkter finns inte längre, så SCIM-anrop från IdP:n misslyckas. Det omfattar även SCIM-avetablering.
- **SCIM-teamlås hävs**, så att team som hanterades av SCIM-pushgrupper kan redigeras för hand. Vid start loggar servern vilka projekt som fick sina SCIM-teamlås hävda.
- **Granskningsloggningen stoppas.** Granskningsloggar som har registrerats hittills behålls, men sidorna för granskningsloggar visar en uppmaning att uppgradera.
- **Åsidosättningar av lagringstid slutar gälla.** Ny telemetri behålls enligt projektets standardlagringstid, och lagringskorten under **Projektinställningar > Telemetri och APM > Datalagring** och på inställningssidan för varje tjänst och varje resurs visar en uppmaning att uppgradera. Åsidosättningarna ligger kvar i databasen och gäller igen när du byter tillbaka.
- **Statussidor visar Powered by OneUptime igen.** Inställningen ligger kvar i databasen och döljer raden igen när du byter tillbaka.
- **Anpassade roller, IP-tillåtelselistor och åtkomstkontroller för statussidor fortsätter att gälla.** Deras inställningar visar en uppmaning att uppgradera, med det som fortfarande är inställt och en knapp för att ta bort det.
- **Sessionslängder slutar gälla.** Varje inloggning varar som i Community Edition. Längderna finns kvar i databasen och gäller igen när du byter tillbaka.
- **Hjälp och support återgår till OneUptimes standardvärden.** Dina sparade inställningar finns kvar i databasen och börjar gälla igen när du byter tillbaka.
- **Enterprise-inställningssidor visar en uppmaning att uppgradera.** Via API:t kan du fortfarande läsa och ta bort enterprise-konfiguration och återställa en SCIM-bearer-token, men inte skapa eller ändra något annat. Granskningsloggning kan inte slås på.
- **Enterprise-instrumentpanelerna under OneUptime-hälsa, Frågekonsol och hälsolarmen för PostgreSQL och Valkey stoppas.** Kapacitetsövervakning och rensning för ClickHouse, migreringsstatus och supportpaketet fortsätter att fungera.

> [!CAUTION]
> **Innan du byter en installation vars identitetsleverantör avetablerar användare via SCIM till Community-avbildningen ska du gå igenom vem som har åtkomst.** Utan SCIM behåller de personer du tar bort hos din identitetsleverantör sina OneUptime-konton, och om inte "Require SSO to sign in" gäller för dem kan vem som helst som fortfarande når en sådan kontos inkorg ange ett lösenord och logga in. Ta bort de användarna först.

## Felsökning

:::details Appen vägrar starta efter en uppgradering
`IS_ENTERPRISE_EDITION=true` är angiven på Community-avbildningen. Ange `APP_TAG=enterprise-<version>` för att behålla Enterprise Edition, eller `IS_ENTERPRISE_EDITION=false` för att köra Community Edition, och kör sedan `npm run update` igen.
:::

:::details Offlineaktivering misslyckas med "this build does not trust the key that signed this token"
Din version byggdes innan den litade på OneUptimes signeringsnyckel för licenser. Aktivera online, eller uppgradera till en version som innehåller nyckeln.
:::

:::details Din identitetsleverantörs SCIM-begäranden nekas
På Enterprise-avbildningen har licensen löpt ut: aktivera en, så fortsätter etableringen utan omstart. På Community-avbildningen finns SCIM-slutpunkterna inte alls.
:::

## Nästa steg

:::cards
- [Uppgradering](/docs/installation/upgrading): Byt till en ny version, och mellan utgåvornas avbildningar.
- [SSO](/docs/identity/sso): Enkel inloggning, i alla utgåvor.
- [Global SSO](/docs/identity/global-sso): En identitetsleverantör för hela instansen.
- [SCIM](/docs/identity/scim): Etablera användare och team från din identitetsleverantör.
:::
