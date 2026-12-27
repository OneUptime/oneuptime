# Politik for indgående opkald

En politik for indgående opkald giver dit team et telefonnummer, der når den, der har vagt. Når nogen ringer til det, ringer OneUptime til personerne i politikkens eskaleringsregler, én efter én, indtil nogen svarer, og stiller opkalderen igennem. Numrene og opkaldene kører på din egen Twilio-konto.

```mermaid title="Fra et telefonopkald til den vagthavende ingeniør"
flowchart TB
    caller["Opkalderen ringer til politikkens nummer"] --> twilio["Twilio modtager opkaldet"]
    twilio --> greeting["OneUptime afspiller velkomsten"]
    greeting --> ring["Ring til næste regels person"]
    ring --> answered{"Besvaret<br/>i tide?"}
    answered -->|"Ja"| connected["Opkalderen stilles igennem"]
    answered -->|"Nej"| more{"En regel mere?"}
    more -->|"Ja"| ring
    more -->|"Nej"| repeat{"Gentage politikken?"}
    repeat -->|"Ja"| ring
    repeat -->|"Nej"| missed["Besked ved intet svar,<br/>derefter læg på"]
```

:::cards
- [Opsæt en politik](#opsæt-en-politik): Fra din Twilio-konto til et testopkald, i syv trin.
- [Sådan routes et opkald](#sådan-routes-et-opkald): Hvem der ringes til, hvor længe, og hvad opkalderen hører.
- [Ubesvarede opkald](#ubesvarede-opkald): Hvem der får besked, og hvordan du reagerer på dem i en arbejdsgang.
- [Fejlfinding](#fejlfinding): Opkald, der aldrig kommer frem eller aldrig når en ingeniør.
:::

## Før du begynder

| Du skal bruge | Hvorfor |
| --- | --- |
| En Twilio-konto med dens Account SID og Auth Token | Politikkens numre og opkald kører på den, og Twilio fakturerer dem til den. |
| Planen **Growth** på OneUptime Cloud | Et projekt skal have den for at få sin egen Twilio-konfiguration. |
| En OneUptime-server, som Twilio kan nå, hvis du selv hoster den | Twilio sender hvert opkald til `https://<your host>/notification/incoming-call/voice`, udfaldet af hver opringning til `https://<your host>/notification/incoming-call/dial-status/...`, og at et opkald er slut, til `https://<your host>/notification/incoming-call/ended`. |
| **SMS** slået til i projektet | Hver ingeniørs nummer bekræftes med en kode, der sendes via SMS. |
| Et bekræftet nummer for hver ingeniør | En regel ringer til en person på det nummer, personen har bekræftet til indgående opkald i projektet, eller ellers på det, personen har bekræftet til vagtopkald. Den springer alle over, der ikke har nogen af dem. |

## Opsæt en politik

:::steps
### Tilføj din Twilio-konto

Gå til **Projektindstillinger** > **Notifikationer** > **Notifikationskanaler**, og åbn **Yderligere indstillinger**. Klik i kortet **Twilio-konfiguration** på **Opret Twilio-konfiguration**, og udfyld formularen:

- **Navn** og **Beskrivelse**: hvad kontoen bruges til, fx "Supportlinje".
- **Brug denne konto til**: **Opkald og SMS**, eller **Kun opkald**, når kontoens numre ikke kan sende SMS. Indgående opkald virker med begge.
- **Twilio-konto-SID**: fra Twilio Console. Den starter med `AC`.
- **Twilio-godkendelsestoken**: fra Twilio Console.
- **Twilio primært telefonnummer**: et nummer på den konto, til de opkald, den foretager, og til dens SMS'er, når den sender dem. Under **Flere felter**, valgfrit: numre til modtagere i andre lande og numre til SMS, når kontoens numre kun kan foretage opkald (se [Separate numre til opkald og SMS](/docs/self-hosted/twilio-integration#separate-numre-til-opkald-og-sms)).
- **Indstil som projektstandard**: slået til for projektets første Twilio-konfiguration, så opkald til projektets medlemmer også går gennem denne konto, og deres SMS'er, når den bruges til **Opkald og SMS**. Slå det fra, hvis kontoen kun er til indgående opkald.

### Opret politikken

Gå til **Vagt** > **Indgående opkaldspolitikker**, og klik på **Opret Indgående opkaldspolitik**. Giv den et **Navn**, fx "Supportlinje"; **Beskrivelse** og **Etiketter** er valgfri, under **Flere felter**. Den nye politik åbner på sin **Oversigt**.

### Vælg Twilio-kontoen

Politikkens **Oversigt** viser et kort **Opsætning** med tre nummererede trin. Klik i det første på **Vælg**, vælg kontoen under **Twilio-konfiguration**, og klik på **Gem**. Listen viser kun konfigurationer, der bruges til **Opkald og SMS** eller **Kun opkald**. En politik, hvis konfiguration senere sættes til **Kun SMS**, beholder den, og kortet siger, hvad du skal ændre.

### Tilføj et telefonnummer

Klik i det andet trin på **Tilføj telefonnummer**. Vælg **Brug eksisterende telefonnummer** for at tage et nummer med, som din Twilio-konto allerede har, eller **Reservér nyt telefonnummer** for at få et nyt. OneUptime peger nummeret på sig selv, så der er intet at sætte op i Twilio. Se [Telefonnumre](#telefonnumre).

### Tilføj eskaleringsregler

Klik i det tredje trin på **Administrer regler**. Tilføj en regel for hver vagtplan eller person, der skal ringes til, i den rækkefølge, der skal ringes. Se [Eskaleringsregler](#eskaleringsregler).

### Bekræft hver ingeniørs nummer

Alle, som en regel kan ringe til, tilføjer og bekræfter deres eget nummer til indgående opkald. Se [Ingeniørernes telefonnumre](#ingeniørernes-telefonnumre).

### Ring til nummeret

Når alle tre trin er færdige, bliver kortet til **Telefonnumre og Twilio-konfiguration**. Ring til nummeret fra en hvilken som helst telefon, og åbn derefter politikkens **Opkaldslogs** for at se, hvem der blev ringet til.
:::

## Sådan routes et opkald

1. Twilio sender opkaldet til OneUptime, som læser politikkens **Velkomstbesked** op.
2. OneUptime ringer til den person, den første eskaleringsregel nævner: den person, eller den, der har vagt i reglens vagtplan i det øjeblik, brugeroverrides medregnet. Personens telefon viser politikkens nummer som opkalder.
3. Svarer personen inden for reglens **Ringetid**, stilles opkalderen igennem, og opkaldsloggen registrerer, hvem der svarede.
4. Hvis ikke, hører opkalderen "Connecting you to the next available engineer.", og der ringes til næste regels person.
5. Efter den sidste regel bestemmer politikkens **Gentagelsespolitik**: **Ring igen fra den første regel** ringer hver regel op igen, så mange gange mere, som den siger, og **Afslut opkaldet** gør ikke. Derefter hører opkalderen **Besked ved intet svar**, og opkaldet slutter.

```mermaid title="Forespørgslerne bag ét opkald"
sequenceDiagram
    participant Caller as Opkalder
    participant Twilio
    participant OneUptime
    participant Engineer as Ingeniør
    Caller->>Twilio: Ringer til<br/>politikkens<br/>nummer
    Twilio->>OneUptime: POST …/voice
    OneUptime-->>Twilio: Velkomst,<br/>ring derefter<br/>til første<br/>regels person
    Twilio->>Engineer: Ringer i<br/>reglens ringetid
    Note over Twilio,Engineer: Ingen svarer<br/>i tide
    Twilio->>OneUptime: POST …/dial-status
    OneUptime-->>Twilio: Ring til næste<br/>regels person
    Twilio->>Engineer: Ringer til<br/>næste person
    Engineer-->>Twilio: Svarer
    Twilio-->>Caller: Stiller<br/>opkalderen<br/>igennem
```

En regel springes over, uden at der ringes til nogen, når der lige nu ikke er nogen at ringe til for den: dens vagtplan har ingen på vagt, personen har intet bekræftet nummer i dette projekt, hverken til indgående opkald eller til vagtopkald, eller personen er ikke længere medlem af projektet. Når ingen regel har nogen at ringe til, hører opkalderen **Besked ved ingen tilgængelige**. Med **Besvar opkald** slået fra besvarer en politik hvert opkald med "Sorry, this service is currently disabled." og lægger på.

OneUptime kontrollerer Twilios signatur på hver forespørgsel med Twilio-konfigurationens Auth Token og afviser en forespørgsel, den ikke kan verificere.

> [!TIP]
> Gem politikkens nummer som en kontakt på din telefon, fx "Supportlinje", så du genkender et viderestillet opkald, når det ringer.

## Eskaleringsregler

Eskaleringsregler bestemmer, hvem der ringes til, når nogen ringer til politikkens nummer, oppefra og ned i listen. Åbn politikken, vælg **Eskaleringsregler** i dens sidemenu, og klik på **Tilføj eskaleringsregel**. En regel er ét kort trin:

- **Hvem der skal ringes til**: en vagtplan eller én person. En vagtplan ringer til den, der har vagt i den, når opkaldet kommer ind. Personer er medlemmerne af dit projekt.
- **Ringetid (i sekunder)**: hvor længe personens telefon ringer, før opkaldet går videre til næste regel. Den starter på 20 sekunder, og Twilio accepterer 5 til 600.
- **Navn** og **Beskrivelse** er valgfrie, under **Flere felter**. En regel uden navn står i listen efter sin plads: **Level 1**, **Level 2**.

Reglerne kaldes oppefra og ned i listen, og en ny regel tilføjes til sidst. For at ændre rækkefølgen trækker du en regel i håndtaget øverst til venstre. Med tastaturet sætter du fokus på håndtaget, trykker på mellemrumstasten, flytter det med piletasterne og trykker på mellemrumstasten igen.

> [!WARNING]
> **Pas på telefonsvareren**: hold **Ringetid** kortere end den tid, personens telefon er om at sende et ubesvaret opkald til telefonsvareren. Svarer telefonsvareren først, forbindes opkalderen til den, og opkaldet går ikke videre til næste regel. Twilio lægger et par sekunder af sine egne til hver ringning. Derfor starter en ny regel på 20 sekunder. Regler, der blev tilføjet, da standarden var 30 sekunder, beholder deres 30: ender deres opkald på telefonsvareren, så sænk **Ringetid** på de regler.

For eksempel tre regler, der prøver to rotationer og derefter en leder:

| Niveau | Hvem der skal ringes til | Ringetid |
| --- | --- | --- |
| Level 1 | Primær vagtplan | 20 sekunder |
| Level 2 | Sekundær vagtplan | 20 sekunder |
| Level 3 | Teknisk leder (én person) | 20 sekunder |

## Telefonnumre

En politik kan have flere numre, og hvert af dem ringer til de samme regler. Hvert nummer hører til én politik. Tilføj dem med **Tilføj telefonnummer** på politikkens **Oversigt**:

:::tabs
@tab Brug et nummer, du har
1. Klik på **Tilføj telefonnummer** og derefter på **Brug eksisterende telefonnummer**. OneUptime viser numrene på politikkens Twilio-konto.
2. Klik på **Vælg** ud for nummeret og derefter på **Tildel nummer**.

Et nummer, der allerede sender sine opkald et andet sted hen, siger "Currently has a webhook configured". At tildele det sender dets opkald til OneUptime i stedet.
@tab Reservér et nyt nummer
1. Klik på **Tilføj telefonnummer**, derefter på **Reservér nyt telefonnummer** og **Søg efter numre**.
2. Vælg et **Land**. Udfyld eventuelt **Områdekode (valgfrit)**, fx 415, eller **Indeholder (valgfrit)** med cifre, nummeret skal indeholde. Klik på **Søg**: op til 10 lokale numre vises.
3. Klik på **Reserver** ud for et nummer, og bekræft med **Reserver**. Twilio opkræver nummeret på din Twilio-konto.
:::

OneUptime sætter nummerets voice-webhook til `https://<your host>/notification/incoming-call/voice` og dets webhook for ændringer i opkaldsstatus til `https://<your host>/notification/incoming-call/ended`, begge bygget ud fra `HOST` og `HTTP_PROTOCOL` på en selvhostet installation. For at flytte en politik til en anden Twilio-konto skal du først frigive dens numre: kontoen kan kun ændres, mens politikken ikke har nogen.

For at frigive et nummer skal du klikke på **Frigiv nummer** ud for det og bekræfte med **Frigiv nummer**.

> [!CAUTION]
> At frigive et nummer giver det tilbage til Twilio, også et nummer, du tog med via **Brug eksisterende telefonnummer**, og du får det måske ikke igen. At slette en politik, eller den Twilio-konfiguration, den bruger, frigiver også dens numre.

## Ingeniørernes telefonnumre

En regel ringer til en person på det nummer, personen har bekræftet til indgående opkald i dette projekt. Den, der ikke har et, ringes op på det nummer, personen har bekræftet til vagtopkald under **Telefonnumre til opkaldsnotifikationer**. Den, der ikke har nogen af dem, springes over. Hver person tilføjer sit eget:

:::steps
1. Åbn **Brugerindstillinger** > **Tilkaldelser og opkald** > **Indgående telefonnumre**. **Tilkaldelser og opkald** er et afsnit i sidemenuen, der starter foldet sammen.
2. Kortet **Telefonnummer til indgående opkald** siger, hvilken af dine telefoner der ringer. Klik på **Tilføj telefonnummer**, eller på **Brug et andet nummer**, hvis det nu er dit nummer til vagtopkald, der ringer, og indtast nummeret med landekode, fx `+15551234567`.
3. Indtast den 6-cifrede kode, som OneUptime sender til nummeret via SMS på det sprog, du bruger OneUptime på, under **Bekræftelseskode**, og klik på **Bekræft**. **Send en ny kode** sender en ny. Et nummer, du allerede har bekræftet til vagtopkald, kræver ingen kode.
:::

Hver person kan have ét bekræftet nummer pr. projekt. For at skifte det skal du først slette det gamle nummer. Disse numre er adskilt fra telefonnumrene under **Notifikationsmetoder**, som vagttilkald bruger. Se [Notifikationsmetoder](/docs/notifications/notification-methods).

Numre til indgående opkald bekræftes via SMS, så **SMS** skal først være slået til for projektet. En Projektejer, en **Faktureringsadministrator** eller en person med **Manage Billing** slår det til i kortet **Notifikationskanaler** på **Projektindstillinger > Notifikationer > Notifikationskanaler**.

## Talebeskeder og politikindstillinger

Åbn politikken, og vælg **Indstillinger** under **Avanceret** i dens sidemenu. Siden har tre kort:

- **Besvar opkald**: **Besvar opkald til denne politiks numre** gemmes, så snart du slår den om. Slået fra hører opkaldere, at linjen ikke er tilgængelig, og ingen bliver ringet op; dens numre, regler og opkaldslogs bevares. Før den slås fra, spørger siden først, med **Stop med at besvare opkald**. Så længe den er slået fra, siger politikkens **Oversigt** det, med **Besvar opkald igen** til at slå den til igen.
- **Gentagelsespolitik**: hvad der sker, når ingen svarer efter den sidste regel. **Rediger** spørger **Hvis ingen svarer efter den sidste regel**: **Afslut opkaldet**, eller **Ring igen fra den første regel** og **Hvor mange gange mere?**.
- **Talebeskeder**: hvad opkaldere hører, og det sprog, de er skrevet på. **Rediger beskeder** ændrer dem.

| Indstilling | Hvad den gør | For en ny politik |
| --- | --- | --- |
| **Velkomstbesked** | Læses op, når nogen ringer, før nogen ringes op. | "Please wait while we connect you to the on-call engineer." |
| **Besked ved intet svar** | Læses op, når hver regel har ringet, og ingen har svaret, før opkaldet slutter. | "No one is available. Please try again later." |
| **Besked ved ingen tilgængelige** | Læses op, når ingen kan ringes op, fx når ingen har vagt. | "We are sorry, but no on-call engineer is currently available. Please try again later or contact support." |
| **Sprog** | Det sprog, beskederne er skrevet på, og som opkaldere hører dem på. Under **Flere felter** i **Rediger beskeder**. | Engelsk |
| **Besvar opkald til denne politiks numre** | Slået fra hører hver opkalder "Sorry, this service is currently disabled.", og opkaldet slutter. | Til |
| **Hvis ingen svarer efter den sidste regel** | **Afslut opkaldet**, eller **Ring igen fra den første regel**. | **Afslut opkaldet** |

Twilio læser beskederne op med en tekst-til-tale-stemme, så skriv dem, som du vil have dem til at lyde. En besked, der er efterladt tom, læses op med OneUptimes egne ord, som kortet viser i stedet. De ord og en besked, du ikke har ændret, siden politikken blev oprettet, er markeret med **Standard**.

### Beskeder på dit sprog

Skriv beskederne på dit teams sprog, og vælg det under **Sprog**: opkaldere hører dem med en stemme på det sprog, en kvindestemme, hvis politikkens Twilio-konfiguration taler med en kvindestemme, og en mandsstemme, hvis den taler med en mandsstemme. OneUptimes egne ord i opkaldet siges også på det: en besked, der er efterladt tom, "Vi stiller dig om til den næste ledige tekniker.", før der ringes til den næste person, og sætningen fra en politik, der ikke besvarer opkald. Under sproget nævner kortet den stemme, der taler det, for eksempel **Læst op af Vicki · Amazon Polly.**

En Twilio-konfiguration, der beholder kontoens standardstemme, taler kun engelsk, så dens opkald er på engelsk uanset sproget, og kortet siger det. Vælg en stemme til den i **Stemme til opkald**: se [Den stemme, opkaldene taler med](/docs/self-hosted/twilio-integration#den-stemme-opkaldene-taler-med). Alle sprog, et opkald kan tales på, tilbydes; persisk tilbydes ikke, fordi ingen stemme taler det. En politik, hvis sprog er engelsk, hvad alle politikker er, indtil du vælger et andet, lyder, som den altid har gjort.

## Opkaldslogs

Hvert opkald står på politikkens side **Opkaldslogs** under **Grundlæggende** i dens sidemenu: **Opkalder**, **Opkaldt nummer**, dets **Status**, hvem der besvarede det (**Besvaret af**), **Varighed**, og hvornår det startede (**Startet den**). Klik på **Vis tidslinje** ved et opkald for at se dets **Opkaldstidslinje**: hver person, der blev ringet til, på hvilket nummer, og hvordan hvert forsøg endte.

| Status | Hvad der skete |
| --- | --- |
| **Startet**, **Eskaleret** | Opkaldet er stadig i gang: det kom ind, og en telefon ringer, eller det gik videre til en senere regel. |
| **Fuldført** | Nogen svarede, og opkalderen blev stillet igennem. |
| **Intet svar** | Alle eskaleringsregler blev prøvet, og ingen svarede. Opkalderen hørte din **Besked ved intet svar**. |
| **Den, der ringede, lagde på** | Opkalderen lagde på, før nogen svarede. |
| **Mislykkedes** | Der kunne ikke ringes til nogen: ingen eskaleringsregel havde en bruger på vagt med et bekræftet nummer til indgående opkald eller vagtopkald (opkalderen hørte din **Besked ved ingen tilgængelige**), eller **Besvar opkald** er slået fra. |

## Ubesvarede opkald

Et opkald er ubesvaret, når det slutter uden at nå nogen: dets status er **Intet svar**, **Den, der ringede, lagde på** eller **Mislykkedes**.

### Hvem der får besked

Når et opkald er ubesvaret, giver OneUptime politikkens ejere besked: brugerne og medlemmerne af de teams, der er tilføjet på politikkens side **Ejere**. Har politikken ingen ejere, får Projektejere besked i stedet.

Notifikationen siger, hvem der ringede, hvilket nummer der blev ringet til, hvorfor ingen svarede, og hvem der blev ringet til, og hvordan hvert forsøg endte. Den linker til opkaldet i opkaldsloggen.

Ejere får som standard en e-mail. Hver person kan vælge andre kanaler (SMS, opkald, push og mere) eller slå den fra i **Brugerindstillinger** > **Notifikationsindstillinger** under **Vagt** > **Indgående opkaldspolitikker** > **Ubesvaret opkald**. Se [Notifikationsindstillinger](/docs/notifications/notification-settings).

### Reagér på ubesvarede opkald i en arbejdsgang

Logs over indgående opkald er tilgængelige som arbejdsgangsudløsere:

- **Ved oprettelse: Log for indgående opkald** kører, når et opkald kommer ind.
- **Ved opdatering: Log for indgående opkald** kører, efterhånden som opkaldet skrider frem. Den opdatering, der sætter **Ended At**, er opkaldets afslutning.

For kun at reagere på ubesvarede opkald, fx for at poste dem i Slack eller Microsoft Teams eller for at åbne en sag:

:::steps
1. Tilføj udløseren **Ved opdatering: Log for indgående opkald**. Sæt **Felter, der holdes øje med** til **Ended At**, og vælg de felter, du vil bruge, fx **Status**, **Caller Phone Number** og **Routing Phone Number**.
2. Tilføj et trin **Hvis / Ellers**. Tjek udløserens **Status** med sammenligningen **er ikke lig med** og `Completed`.
3. Forbind dine trin til porten **Ja**.
:::

En arbejdsgang kan læse opkaldslogs med **Find One** og **Find Many**, men den kan ikke oprette eller ændre dem.

## Hvem der kan tilføje og frigive telefonnumre

En politiks telefonnumre følger de samme roller som selve politikken:

- **Slå numre op** - søge i Twilio efter et nummer at reservere eller vise de numre, din Twilio-konto allerede har - kræver tilladelse til at læse politikker for indgående opkald og til at læse konfigurationer for opkald og SMS, fordi det læser din Twilio-konto via en af dem. **Projektejer**, **Projektadministrator**, **Projektmedlem**, **Seer**, **Indstillingsadministrator**, **Indstillingsmedlem** og **Indstillingsseer** har begge. I en brugerdefineret rolle er det **Read Incoming Call Policy** og **Read Call and SMS**.
- **At reservere et nummer, bruge et eksisterende og frigive et** kræver tilladelse til at redigere politikker for indgående opkald: **Projektejer**, **Projektadministrator**, **Projektmedlem**, **Indstillingsadministrator** og **Indstillingsmedlem** eller **Edit Incoming Call Policy** i en brugerdefineret rolle. De ændrer numrene på en politik, du må redigere: med en rolle, der er begrænset til bestemte etiketter, de politikker, der har de etiketter.

Et teams blokering uden etiketter på en af disse tilladelser fjerner den. For alle andre bliver **Tilføj telefonnummer** og **Frigiv nummer** på siden, låst, og deres tooltip siger, hvad der kræves. API'et afviser deres forespørgsel med en sætning, der siger, hvad der kræves: "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings." eller "Adding or releasing a phone number needs permission to edit incoming call policies." At reservere et nummer opkræves på din egen Twilio-konto, ikke på din OneUptime-saldo, så det kræver ingen faktureringstilladelse.

## Opret politikker med API'et eller Terraform

| Ressource | API-rute |
| --- | --- |
| Politikker for indgående opkald | `/api/incoming-call-policy` |
| Deres eskaleringsregler | `/api/incoming-call-policy-escalation-rule` |
| Deres telefonnumre, kun læsning | `/api/incoming-call-policy-phone-number` |
| Opkaldslogs, kun læsning | `/api/incoming-call-log` |

En regel, der oprettes via API'et uden `escalateAfterSeconds`, ringer i 20 sekunder, og det gør en regel, som Terraform opretter uden `escalate_after_seconds`, også.

En politiks beskeder er dens `greetingMessage`, `noAnswerMessage` og `noOneAvailableMessage`, og deres sprog er dens `greetingLanguage`: `de`, `ja`, `zh-TW` eller et andet sprog, et opkald kan tales på, eller tom for engelsk. Et sprog, som intet opkald kan tales på, afvises.

### Indstillinger for en eskaleringsregel

| Indstilling | API-felt | Hvad det indeholder |
| --- | --- | --- |
| Hvem der skal ringes til | `onCallDutyPolicyScheduleId` eller `userId` | Ét af dem, aldrig begge: vagtplanen, hvis vagthavende ringes op, eller personen. |
| Ringetid (i sekunder) | `escalateAfterSeconds` | Hvor længe telefonen ringer, før opkaldet går videre (standard: 20; fra 5 til 600). |
| Navn og Beskrivelse | `name`, `description` | Valgfrie. En regel uden navn står som Level 1, Level 2 og så videre, efter sin plads i listen. |
| Rækkefølge | `order` | Hvor reglen står i listen: reglerne kaldes oppefra og ned. En ny regel uden rækkefølge kommer til sidst. |

## Fejlfinding

:::details Opkald når ikke frem til OneUptime
- Åbn nummeret i Twilio Console: **A call comes in** skal være webhooken `https://<your host>/notification/incoming-call/voice` med HTTP POST. OneUptime sætter den, når nummeret tilføjes, ud fra `HOST` og `HTTP_PROTOCOL`. Er de ændret siden, så ret webhooken i Twilio.
- En selvhostet OneUptime skal kunne nås fra internettet via https. Nummerets opkaldslog i Twilio Console og Twilios **Debugger** viser, hvad OneUptime svarede.
- Et svar `403` betyder, at forespørgslens signatur ikke stemte. Sørg for, at Twilio-konfigurationen har kontoens aktuelle **Twilio-godkendelsestoken**, og at en proxy foran OneUptime videregiver den vært og det skema, Twilio kaldte (`X-Forwarded-Host` og `X-Forwarded-Proto`).
:::

:::details Opkaldet besvares, men der ringes ikke til nogen
Opkaldsloggen siger **Mislykkedes**. Tjek, at **Besvar opkald** er slået til under politikkens **Indstillinger**, at hver regels vagtplan har nogen på vagt lige nu, og at de personer, reglerne ringer til, har et bekræftet nummer under **Brugerindstillinger** > **Tilkaldelser og opkald** > **Indgående telefonnumre** eller, til vagtopkald, under **Brugerindstillinger** > **Notifikationsmetoder** i dette projekt. Regler ringer kun til projektets medlemmer.
:::

:::details En opkalder lagde på, og opkaldsloggen siger det først en dag senere
Nummeret blev tilføjet, før OneUptime bad Twilio om at melde, når et opkald er slut. Åbn nummeret i Twilio Console, og sæt **Call status changes** til `https://<your host>/notification/incoming-call/ended` med HTTP POST. Uden den bliver et opkald, hvor opkalderen lægger på, mens en besked læses op, stående som **Startet** eller **Eskaleret** i 26 timer. Derefter afslutter OneUptime det i opkaldsloggen og giver politikkens ejere besked.
:::

:::details Opkald ender på telefonsvareren
Ender opkald på en ingeniørs telefonsvarer, så sæt reglens **Ringetid** under den tid, personens telefon er om at gå til telefonsvareren. En telefonsvarer, der svarer, tæller som et svar, og opkaldet stopper dér.
:::

:::details Et nyt nummer kan ikke reserveres
Twilio kræver i mange lande en godkendt regulatory bundle, før det sælger lokale numre, og nogle numre kræver en positiv Twilio-saldo. Sæt det op i Twilio Console, eller få nummeret dér, og tilføj det med **Brug eksisterende telefonnummer**.
:::

:::details Politikkens Twilio-konto kan ikke ændres
Kontoen kan kun ændres, mens politikken ikke har nogen telefonnumre: siden siger "Remove all phone numbers to change". At frigive numrene giver dem tilbage til Twilio, så planlæg flytningen først.
:::

:::details Koden til en ingeniørs nummer kommer ikke frem
SMS skal være slået til for projektet. På OneUptime Cloud betaler et projekt uden sin egen standard-Twilio-konfiguration for SMS'erne af sin saldo, som skal være over 1 USD. Koder kan være et minut om at komme frem; klik på **Send en ny kode** for at sende en ny, og **Projektindstillinger** > **Notifikationer** > **Notifikationslogs** viser, hvad der skete med den. Den, der må læse de logs, får **Åbn Notifikationslogs** i dialogen, som åbner deres SMS-fane.
:::

## Næste trin

:::cards
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hvordan en vagtpolitik tilkalder folk, niveau for niveau.
- [Vagtplaner](/docs/on-call/schedules): Byg de rotationer, dine regler ringer til.
- [Arbejdsgange](/docs/workflows/index): Reagér på ubesvarede opkald: post dem i en kanal, eller åbn en sag.
- [Twilio-integration til SMS og tale](/docs/self-hosted/twilio-integration): Opsæt Twilio til en selvhostet installation.
:::
