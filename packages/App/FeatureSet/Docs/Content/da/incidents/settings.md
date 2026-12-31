# Hændelsesindstillinger og automatisering

Konfigurationen af hændelser ligger under **Hændelser**, ikke under **Projektindstillinger**: tilstande og alvorsgrader, skabeloner, brugerdefinerede felter, roller, målinger og nummerering og de regler, der virker på hver ny hændelse. Denne side er opslagsværket for hver af de sider og for det, der kører af sig selv i det øjeblik, en hændelse erklæres.

:::cards
- [Hændelsesskabeloner](#hændelsesskabeloner): Erklær den samme slags hændelse, udfyldt på forhånd, hver gang.
- [Brugerdefinerede felter](#brugerdefinerede-felter): Dine egne felter på hver hændelse, spurgt om, når den erklæres.
- [Målinger](#målinger): Tiden til bekræftelse, løsning eller afbødning, beregnet for hver hændelse.
- [Regler](#regler-der-kører-når-en-hændelse-oprettes): Ejere, etiketter, tilkaldelse og episoder, sat automatisk.
:::

## Hvor hændelsesindstillingerne ligger

Åbn **Hændelser** fra menuen **Produkter** i topbjælken, og fold derefter **Indstillinger** ud nederst i dens sidemenu. **Regler** og **Indstillinger** starter begge sammenfoldet, så fold dem ud, før siderne nedenfor vises. Alt her hører til projektet: skabeloner, roller, brugerdefinerede felter og regler hører til ét projekt og gælder for hver hændelse, der erklæres i det, på ruter, der begynder med `/dashboard/{projectId}/incidents/settings/`.

| Side                         | Hvad du gør der                                                                              |
| ---------------------------- | -------------------------------------------------------------------------------------------- |
| **Tilstande og alvorlighed** | Tilføj, omdøb, omfarv og omarranger hændelsestilstande og alvorligheder, og vælg om manuelt erklærede hændelser starter anerkendt. |
| **Skabeloner og noter** | Administrer hændelsesskabeloner, noteskabeloner, godkendelse af offentlige noter, abonnentnotifikationer samt postmortem-skabeloner og -statusser. |
| **Felter og arbejdsgang** | Konfigurer brugerdefinerede felter, hændelsesroller, målinger, adfærd for tilknyttede advarsler og episodemedlemskab. |
| **Nummerering**              | Teksten foran hændelses- og episodenumre, som `INC-` i `INC-42`, og det nummer, den næste får. |
| **Dataopbevaring**           | Hvor længe løste hændelser bevares, før de slettes. Alle bevares, indtil du vælger en periode. |

Det, OneUptime AI gør på egen hånd, sættes ikke her: det har sit eget afsnit, **Hændelser → AI**, på ruter, der begynder med `/dashboard/{projectId}/incidents/ai/`. Dets side **Indstillinger** slår undersøgelse af nye hændelser, automatisk rettelse af dem (slået fra, indtil du slår den til), og udkast til postmortems til eller fra, og hver gemmes, så snart du slår den om; AI-reglerne, der indsnævrer, hvilke hændelser der undersøges og rettes, og med hvilke koderepositorier og pull requests, postmortem-reglerne, der vælger, hvilke løste hændelser der får et udkast, og hvilke skabeloner det følger, og de valgfri grænser, AI arbejder under, er foldet sammen under **Yderligere indstillinger**, og ingen af dem gælder, før du sætter dem. **Indsigter** og **Aktivitet** står ved siden af: hvad AI har lært af dine hændelser, og alt, hvad den har gjort. Se [AI SRE](/docs/ai/ai-sre).

**Hændelsesstatus** og **Hændelsesalvor** gennemgås grundigt i [Hændelsestilstande og alvorsgrader](/docs/incidents/states-and-severities) — resten af denne side fortsætter fra **Hændelsesskabeloner**. Formularer, der lader folk uden for dit team melde hændelser, er et produkt for sig: se [Formularer](/docs/forms/index). Værktøjer, der selv åbner hændelser, som [Huntress](/docs/integrations/huntress), sættes op som arbejdsgange.

Fold **Regler** ud, og du får ni sider mere: **Grupperingsregler**, **Vagtregler**, **Ejerregler**, **Runbook-regler**, **Privatlivsregler**, **Etiketregler**, **SLA-regler**, **Påmindelsesregler** og **Auditlogs**: hvem der oprettede, ændrede eller slettede en af disse regler, hvad der blev ændret og hvornår, også slettede regler. Reglerne gennemgås længere nede.

## Hændelsesskabeloner

En hændelsesskabelon er et gemt skelet af en hændelse. I stedet for at skrive den samme titel, den samme liste over monitorer og den samme vagtpolitik igen, hver gang betalingsklyngen vakler, gemmer du den én gang og erklærer fra den. På OneUptime Cloud kræver hændelsesskabeloner planen **Growth** eller højere.

:::steps
1. Gå til **Hændelser → Indstillinger → Skabeloner og noter → Hændelsesskabeloner** (`/dashboard/{projectId}/incidents/settings/templates`). Kortet hedder **Hændelsesskabeloner**.
2. Klik på **Opret Hændelsesskabelon**. Navngiv skabelonen på **Skabeloninformation**, og udfyld derefter den hændelse, den erklærer, på **Hændelsesdetaljer**: en **Titel**, en **Hændelsesalvor** og en **Beskrivelse**.
3. Tryk **Næste** gennem de valgfri trin — de ressourcer, den berører, dens brugerdefinerede felter og dens vagtpolitikker — og udfyld det, som hver hændelse af den slags har til fælles.
4. Klik på **Opret Hændelsesskabelon** på det sidste trin. Fra nu af tilbydes skabelonen af **Opret fra skabelon** i listen over hændelser.
:::

Oprettelsen fører dig gennem en guide i fire trin, med to trin mere, når dit projekt har brugerdefinerede hændelsesfelter. Kun de to første spørger om noget, du skal svare på: **Næste** går gennem de valgfri trin efter dem, og **Opret Hændelsesskabelon** står på det sidste trin.

- **Skabeloninformation** — **Skabelonnavn** og **Skabelonbeskrivelse**. De navngiver selve skabelonen; de vises aldrig på hændelsen.
- **Hændelsesdetaljer** — **Titel**, **Beskrivelse** (Markdown) og **Hændelsesalvor**. Under **Flere felter**, hvis sammenfoldede overskrift nævner de tre og viser hver, der er sat:
  - **Indledende hændelsestilstand** — den tilstand, hændelser, der erklæres fra skabelonen, starter i. Den starter tom, som på erklæringsformularen, og dens muligheder står i tilstandenes rækkefølge. Lader du den være tom, som dens pladsholder siger, starter de i den sædvanlige starttilstand: projektets oprettelsestilstand, den, hver ny hændelse starter i. En skabelon, der er gemt med en tilstand, beholder den.
  - **Ejere** — de personer og teams, der ejer hændelser, der erklæres fra skabelonen. **Tilføj ejer** åbner én liste med begge, den samme liste som en hændelses side **Ejere**; hvert valg vises som et mærke, du kan fjerne. En eksisterende skabelon viser dem på et kort **Ejere**.
  - **Etiketter** — de etiketter, hændelser, der erklæres fra skabelonen, starter med.
- **Berørte ressourcer** — som på erklæringsformularen: **Monitorer**, derefter **Skift monitorstatus til**, derefter **Andre berørte ressourcer** til værterne, klyngerne og tjenesterne, med **Begræns til disse statussider** under **Flere felter**. En skabelon spørger altid om **Skift monitorstatus til**, uanset om der er valgt monitorer: den gælder også de monitorer, der vælges, når en hændelse erklæres fra skabelonen, hvor erklæringsformularen viser den, så snart den første monitor er valgt. En eksisterende skabelons kort **Berørte ressourcer** spørger på samme måde og viser den status, skabelonen vælger, eller **Monitorer beholder deres status.**, når den ikke vælger nogen. **Begræns til disse statussider** begrænser hændelser, der erklæres fra skabelonen, til nogle af de statussider, der viser deres monitorer — en skabelon `Region East outage` kan tage siderne for lokationen Øst med. En eksisterende skabelon viser det på et kort **Statussideomfang** med **Rediger statussideomfang**. Se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience).
- **Brugerdefinerede felter** — kun når dit projekt har brugerdefinerede hændelsesfelter: de værdier, hændelser, der erklæres fra denne skabelon, starter med. Hvert felt tilbydes her, ikke kun dem, trinnet **Detaljer** spørger om, og intet er påkrævet. En eksisterende skabelon har et kort **Brugerdefinerede felter** til at ændre dem.
- **Brugerdefinerede felter ved oprettelse** — også kun når dit projekt har brugerdefinerede hændelsesfelter: hvilke af dem trinnet **Detaljer** spørger om, når en hændelse erklæres fra denne skabelon, og hvilke der skal udfyldes. En eksisterende skabelon har et kort **Brugerdefinerede felter ved oprettelse** til at ændre dem. Se [Brugerdefinerede felter ved oprettelse](#brugerdefinerede-felter-ved-oprettelse).
- **Vagt** — **Vagtpolitik**, de politikker, der udføres, når en hændelse, der er oprettet fra denne skabelon, erklæres.

Et par hurtige regler:

- Listen over skabeloner viser kun **Navn** og **Beskrivelse**. Rækker kan ikke redigeres eller slettes fra listen — åbn en skabelon (`/dashboard/{projectId}/incidents/settings/templates/{modelId}`) for at ændre den.
- Alle, der kan redigere en skabelon, kan ændre dens detaljer og dens berørte ressourcer, **Indledende hændelsestilstand** og **Skift monitorstatus til** inklusive: Projektejere, Projektadministratorer og Projektmedlemmer, Hændelsesadministratorer og Hændelsesmedlemmer og en rolle med **Edit Incident Template**.
- Skabeloner understøtter import og eksport i JSON, så du kan flytte en mellem projekter.
- Uden skabeloner siger listen **Ingen hændelsesskabeloner endnu** med **Opret Hændelsesskabelon** lige nedenunder.
- Heller ikke uden skabeloner åbner **Opret fra skabelon** i listen over hændelser en dialog **Ingen hændelsesskabeloner**, der siger, hvor skabeloner laves, og dens knap **Create Template** åbner **Hændelser → Indstillinger → Skabeloner og noter → Hændelsesskabeloner**.

### Sådan anvendes en skabelon

Der er to veje, og de fletter på samme måde.

```mermaid title="To måder, en skabelon når en hændelse på"
flowchart TB
    template["Hændelsesskabelon"] --> dashboard["Dashboard: Opret fra skabelon"]
    template --> server["Server: en formular eller et arbejdsgangstrin"]
    dashboard --> prefill["Udfylder erklæringsformularen på forhånd"]
    server --> merge["Udfylder det, anmodningen udelod"]
    prefill --> incident["Ny hændelse"]
    merge --> incident
```

- **I dashboardet** — knappen **Opret fra skabelon** i listen over hændelser åbner en vælger **Vælg hændelsesskabelon**, og erklæringssiden læser skabelonen fra forespørgselsparameteren `incidentTemplateId` og udfylder derefter formularen med skabelonen plus dens ejerteams og ejerbrugere. Dens trin **Detaljer** følger skabelonens [brugerdefinerede felter ved oprettelse](#brugerdefinerede-felter-ved-oprettelse). Ejerne bliver hændelsens ejere uden at få besked, før hændelsens Slack- og Microsoft Teams-kanaler oprettes, så en notifikationsregel, der spørger, hvem der ejer hændelsen, matcher dem, og en regel, der inviterer hændelsens ejere til en ny kanal, også inviterer dem.
- **På serveren** — en [formular](/docs/forms/on-submit#hændelsesskabelonen), der har en **Hændelsesskabelon**, og en arbejdsgangs trin **Opret Hændelse (én post)** med en valgt **Hændelsesskabelon** erklærer hændelsen fra skabelonen på serveren. Trinnet læser skabelonen som Projektadministrator for arbejdsgangens projekt, så en skabelon fra et andet projekt, eller en, der er slettet, afvises, og på et abonnement, der ikke omfatter hændelsesskabeloner, afvises trinnet med det abonnement, det kræver. Skabelonens ejere bliver hændelsens ejere, som i dashboardet. Se [Erklær en hændelse ud fra en skabelon](/docs/workflows/components#erklær-en-hændelse-ud-fra-en-skabelon).

En hændelse, der erklæres på serveren, registrerer skabelonen i `createdIncidentTemplateId`. Kun OneUptime sætter den kolonne, for en formular eller et arbejdsgangstrin, der nævner en skabelon: en API-nøgle eller en indlogget bruger kan ikke, og en anmodning, der sender `createdIncidentTemplateId`, afvises. For at erklære fra en skabelon via API'et læser du den fra `/api/incident-templates` og sender dens værdier i anmodningen.

> [!IMPORTANT]
> Det vigtige er fletteregeln: **en skabelon udfylder kun et felt, du ikke har sat**. Titel, beskrivelse, hændelsens alvorsgrad, indledende hændelsestilstand, monitorstatussen bag **Skift monitorstatus til**, monitorer, værter, Kubernetes-klynger, Docker-værter, Podman-værter, tjenester, vagtpolitikker, etiketter og statussider kopieres kun fra skabelonen, når kalderen eller formularen ikke angav noget. Det, du sætter udtrykkeligt, vinder altid, også en tilstand: en hændelse, der nævner sin tilstand, starter i den og tager stadig alt andet fra skabelonen, som i dashboardet. Værdier i brugerdefinerede felter flettes ét felt ad gangen: skabelonen udfylder de felter, hændelsen blev erklæret uden, og en værdi, du sætter — `0`, `false` og `null` inklusive — vinder over skabelonens.

### Brugerdefinerede felter ved oprettelse

Projektets indstillinger afgør, hvad trinnet **Detaljer** spørger om, når en hændelse erklæres: **Vis ved oprettelse** spørger om et felt, og **Påkrævet ved oprettelse** gør det obligatorisk. En skabelon kan ændre begge for de hændelser, der erklæres fra den. Dens kort **Brugerdefinerede felter ved oprettelse** — og guidens trin med samme navn — viser hvert brugerdefineret hændelsesfelt i dets **Rækkefølge**, med én indstilling hver:

| Indstilling      | Når en hændelse erklæres fra denne skabelon                                                                                         |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| **Standard**     | Feltet følger sine egne **Vis ved oprettelse** og **Påkrævet ved oprettelse**. Muligheden siger hvilken, som **Standard (Påkrævet)**. |
| **Påkrævet**     | Trinnet **Detaljer** spørger om feltet, og det skal udfyldes. Et ja/nej-felt skal være slået til.                                   |
| **Valgfrit**     | Trinnet spørger om feltet, og det kan stå tomt — også når projektet kræver det.                                                     |
| **Skjult**       | Trinnet spørger ikke om feltet, også når projektet viser eller kræver det. Skabelonens egen værdi for det anvendes stadig.         |

På kortet viser et felt, som skabelonen sætter til **Påkrævet**, **Valgfrit** eller **Skjult**, også under sin type, hvad projektet gør med det: **Projektets standard: Påkrævet**, **Projektets standard: Valgfrit** eller **Projektets standard: Vises ikke**. Alle, der kan se skabelonen, ser det.

Brug det, når hændelserne fra én skabelon kræver et svar, andre ikke gør — et kundeniveau på en skabelon `Customer data exposure` for eksempel — eller for at holde et spørgsmål, projektet stiller overalt, ude af en skabelon, hvor det ikke passer.

- **Gemt pr. skabelonvariabel.** Hver indstilling gemmes under feltets **Skabelonvariabel**, som aldrig ændres, så en omdøbning af et felt beholder dets indstilling. Et felt, der slettes og oprettes igen med samme navn, får sin indstilling tilbage — i modsætning til en formulars spørgsmål, der nævner et felt ved dets ID, så et felt, der slettes og oprettes igen, ikke spørges om, før det er tilføjet igen.
- **Rediger og Gem læser dem på ny.** **Rediger** på kortet læser felterne og skabelonens indstillinger igen, med en indlæsningsindikator i dialogen i mellemtiden, og **Gem** læser dem én gang til og skriver kun de felter, du ændrede i den. Så en ændring, en anden administrator lavede på andre felter i mellemtiden, bevares — også en indstilling, vedkommende gav et felt, der blev oprettet, mens din dialog var åben — og en ændring, du lavede på et felt, der blev slettet i mellemtiden, skrives ikke. Kortet viser derefter felterne, som de er. Kan de ikke læses, når du trykker på **Rediger**, siger dialogen hvorfor og tilbyder **Prøv igen** i stedet for **Gem**; trykker du på **Gem**, siger den hvorfor, gemmer intet og beholder dine valg.
- **Kun dashboardet anvender dem.** Ligesom **Påkrævet ved oprettelse** former indstillingerne formularen **Erklær hændelse** og intet andet. Hændelser, der erklæres via API'et, af en arbejdsgang, en monitor, Slack, Microsoft Teams eller AI, er ikke bundet af dem, og [formularer](/docs/forms/building) stiller deres egne spørgsmål. Se [Påkrævet ved oprettelse kontrolleres kun af dashboardet](#påkrævet-ved-oprettelse-kontrolleres-kun-af-dashboardet).
- **Et felt, der kopieres fra et brugerdefineret monitorfelt,** spørges der stadig ikke om, når hændelsen har en monitor, uanset hvad skabelonen siger.
- **Alle, der kan redigere hændelsesskabeloner, kan ændre dem** — Projektmedlemmer og Hændelsesmedlemmer inklusive — også for et felt, en Projektadministrator har gjort **Påkrævet ved oprettelse** for hele projektet. Selve indstillingerne for hele projektet kræver en Projektejer, en Projektadministrator eller tilladelsen **Edit Incident Custom Field**.
- **De følger med skabelonen.** En skabelons JSON-eksport indeholder dem, og i det projekt, du importerer den til, gælder de for felterne med samme **Skabelonvariabel**.

Via API'et er de skabelonens `customFieldSettings`: et objekt med hvert felts **Skabelonvariabel** som nøgle og `Required`, `Optional`, `Hidden` eller `Default` for hvert felt.

```json title="customFieldSettings"
{
  "customFieldSettings": {
    "impact": "Required",
    "affected_location": "Optional",
    "additional_information": "Hidden"
  }
}
```

Et felt, der ikke er med i listen, følger sine egne indstillinger, som med `Default`. En anmodning afvises med en fejl `400`, når en nøgle ikke er en gyldig **Skabelonvariabel** — små bogstaver, cifre og understregninger — eller en værdi ikke er en af de fire. En nøgle, der ikke matcher noget felt, bevares og ignoreres.

## Noteskabeloner

Noteskabeloner giver dem, der reagerer, færdig tekst til opdateringer om hændelsen, så en opdatering på statussiden klokken tre om natten ikke skrives fra bunden af en, der er halvt i søvne. På OneUptime Cloud kræver noteskabeloner planen **Growth** eller højere.

:::steps
1. Gå til **Hændelser → Indstillinger → Skabeloner og noter → Noteskabeloner** (`/dashboard/{projectId}/incidents/settings/note-templates`). Kortet hedder **Skabeloner til offentlige eller private noter for hændelser** — ét bibliotek tjener begge slags noter.
2. Klik på **Opret Noteskabelon for hændelser**, og udfyld dens ene side: **Skabelonnavn** og **Skabelonbeskrivelse**, begge påkrævet, og derefter selve **Note**, i Markdown, påkrævet: den tekst, en note starter med, når skabelonen vælges.
3. Gem den. Skabelonen tilbydes af **Skabeloner** på begge notesider og af **Vælg noteskabelon** i dialogerne **Bekræft hændelse** og **Løs hændelse**.
:::

Ligesom hændelsesskabeloner oprettes og vises rækkerne i stedet for at blive redigeret i listen; åbn en skabelon for at ændre den.

**Variabler.** En noteskabelon kan indeholde variabler, der udfyldes med hændelsens værdier, når skabelonen vælges, så forfatteren ser — og stadig kan ændre — den færdige tekst, før den slås op:

| Variabel                            | Udfyldes med                                                       |
| ----------------------------------- | ------------------------------------------------------------------ |
| `{{incident.title}}`                | Hændelsens titel.                                                  |
| `{{incident.number}}`               | Dens nummer, for eksempel `INC-42` eller `#42`.                    |
| `{{incident.severity}}`             | Dens alvorsgrad.                                                   |
| `{{incident.state}}`                | Dens aktuelle tilstand.                                            |
| `{{incident.startedAt}}`            | Hvornår den blev erklæret, i forfatterens tidszone, med tidszonen nævnt. |
| `{{incident.labels}}`               | Dens etiketter, adskilt af kommaer.                                |
| `{{incident.affectedStatusPages}}`  | De statussider, den vises på og giver besked, som forfatteren kan se. |
| `{{incident.customFields.<key>}}`   | Et brugerdefineret felts værdi, ved feltets **Skabelonvariabel**, som editoren **Note** viser under **Skabelonvariabler** ved feltets navn. |

Brugerdefinerede felter blev tidligere skrevet `{{customFields.<key>}}`; skabeloner, der stadig bruger det, udfyldes på samme måde. En variabel, der ikke har nogen værdi, eller som ikke er på listen, bliver stående præcis, som den er skrevet, så forfatteren kan udfylde den. Værdier indsættes som tekst: en hændelses titel kan ikke blive til et billede, HTML eller et link, hvis tekst skjuler, hvor det fører hen, i den opslåede note, selv om en adresse i den stadig vises som et link til den adresse. Et brugerdefineret felt **Formateret tekst (Markdown)** indsættes som den Markdown, det er.

> [!IMPORTANT]
> Variablerne for brugerdefinerede felter, etiketter og statussider udfylder dit teams egne optegnelser, hvert brugerdefineret felt, uanset om det er markeret med **Medtag i abonnentnotifikationer** eller ej, og ét bibliotek tjener også offentlige noter, som vises på hændelsens statussider og mailes til deres abonnenter. Læs den udfyldte tekst, før du slår en offentlig note op.

**Indsæt en variabel.** Du behøver aldrig skrive en variabels navn. Editoren **Note** tilbyder variablerne på tre måder, og hver sætter variablen, hvor markøren står:

- **Skabelonvariabler**, foldet sammen under editoren: åbn det for at se hver variabel med det, den udfyldes med — projektets brugerdefinerede hændelsesfelter ved navn — og klik på en.
- **Indsæt variabel**, i slutningen af editorens værktøjslinje: den samme liste med et søgefelt.
- At skrive `{{` i noten åbner listen under markøren. Skriv videre for at indsnævre den, vælg med piletasterne, og tryk på Enter eller Tab for at indsætte variablen; Escape lukker listen.

Den samme liste, knap og `{{` følger med de andre skabeloner, der har variabler: en SLA-regels notepåmindelser, en grupperingsregel for hændelser eller advarsler og dens episodetitel og -beskrivelse, en monitorregels hændelses- og advarselsbeskrivelse og afhjælpningsnoter, en SLO-forbrugsrateregels skabeloner og en statussides brugerdefinerede skabeloner til abonnentnotifikationer.

Noteskabeloner dukker op, hvor du faktisk har brug for dem: bekræftelsesdialogerne **Bekræft hændelse** og **Løs hændelse** tilbyder begge **Vælg noteskabelon** over feltet **Offentlig note**, foldet sammen under **Tilføj en offentlig note**. Se [Hændelsesnoter, ejere og feed](/docs/incidents/notes-owners-and-feed) for, hvordan offentlige og private noter adskiller sig.

## Godkendelse af offentlige noter

**Godkendelse af offentlige noter** får offentlige noter på hændelser og hændelsesepisoder godkendt, før de offentliggøres, til de opdateringer, der har brug for et ekstra sæt øjne, før kunderne læser dem. Den er slået fra i alle projekter, indtil du slår den til.

:::steps
1. Gå til **Hændelser → Indstillinger → Skabeloner og noter → Godkendelse af offentlige noter** (`/dashboard/{projectId}/incidents/settings/public-note-approval`).
2. Klik under **Hvem godkender** på **Tilføj Godkendelsestrin**, og vælg trinnets **Godkendere**: personer, teams eller begge, hvoraf enhver kan godkende en note for trinnet. Et **Navn**, som Juridisk, er valgfrit: noter, der venter på trinnet, viser det.
3. Slå **Kræv godkendelse, før offentlige noter offentliggøres** til. Fra da af venter en ny offentlig note, ligesom en redigering af en offentliggjort, indtil den er godkendt.
:::

De fleste projekter har brug for ét trin. Tilføj endnu et, når en note har brug for en ekstra godkendelse, for eksempel fra jeres juridiske team efter jeres supportleder. Trinnene godkendes i listens rækkefølge, som du ændrer ved at trække, og en note offentliggøres, når det sidste godkender den.

- **Hvert trin nævner nogen.** Et trin skal have mindst én person eller ét team, og godkendelse kan ikke slås til, før et trin nævner nogen.
- **Det sidste trin bliver, mens godkendelse er slået til.** For at slette det skal du først slå godkendelse fra eller tilføje et andet trin.
- **Ændringer gælder med det samme.** Hvem der må godkende, læses, når nogen tager stilling, og noter, der allerede venter, følger dine ændringer. Når du tilføjer, sletter eller flytter trin, eller ændrer, hvem et trin nævner, bliver alle, der nu kan godkende en ventende note og endnu ikke er blevet spurgt om den, spurgt gennem deres notifikationsindstillinger, og det samme gælder den, der kommer med i et team, som det trin, en note venter på, nævner. Ingen bliver spurgt to gange om det samme trin af en note. Den, der fjernes fra trinnet eller fra dets team, kan ikke længere tage stilling til noten, og vedkommendes besked om den i Slack, Microsoft Teams eller Mattermost siger det. En note beholder de godkendelser, den har.
- **Ingen godkender deres egen note eller to trin af én note.** Den, der sendte en note til godkendelse, kan hverken godkende eller afvise den, og den, der godkendte et af dens trin, kan ikke godkende et andet.
- **Opsætning før godkendere er onboardet.** Tildel trinnet til et dedikeret team (med tilladelse til at læse hændelser og offentlige noter) — lad det stå tomt for at tilbageholde alle offentlige noter, indtil godkendere slutter sig til, eller sæt mindst to midlertidige reservegodkendere i det og fjern dem, når de faste godkendere er onboardet. Når et trin endnu ikke har nogen aktive projektmedlemmer (et tomt team, afventende invitationer eller tidligere medlemmer), markeres trinnet med **Ingen aktive godkendere endnu**, og kontakten, skrivefeltet og ventende noter advarer om, at noter vil vente, indtil nogen slutter sig til.

Kun Projektejere og Projektadministratorer kan ændre disse indstillinger, og alle, der læser noterne, kan se, hvem der godkender dem. **Planlagt vedligeholdelse → Indstillinger → Godkendelse af offentlige noter** er den samme side for vedligeholdelseshændelser, med sin egen kontakt og sine egne trin. Hvad en note gør, mens den venter, og hvordan godkendere tager stilling, står under [Godkendelse af offentlige noter](/docs/incidents/notes-owners-and-feed#godkendelse-af-offentlige-noter).

## Notifikationer til abonnenter

Når nogen erklærer en hændelse, starter **Underret statussideabonnenter** markeret, så abonnenterne på statussiden hører om hændelsen, medmindre den, der erklærer den, fjerner markeringen. Hvis dit team arbejder på en hændelse, før nogen udenfor hører om den, kan du i stedet lade feltet starte umarkeret: gå til **Hændelser → Indstillinger → Skabeloner og noter → Notifikationer til abonnenter** (`/dashboard/{projectId}/incidents/settings/subscriber-notifications`), og slå **Underret statussideabonnenter som standard** fra. Den er slået til i alle projekter, indtil du slår den fra, og gemmes, så snart du slår den om. Kun Projektejere og Projektadministratorer kan ændre den; for alle andre er kontakten låst og siger, hvilken tilladelse den kræver.

Mens den er slået fra, starter feltet umarkeret på **Erklær ny hændelse**, uanset om hændelsen erklæres fra hændelseslisten, en skabelon, en advarsel eller en monitor, og dets beskrivelse siger, at det som standard ikke er markeret i dette projekt. Abonnenterne får kun besked, hvis den, der erklærer, markerer det. På opsummeringen, før du sender, står **Skift til Ja** ved siden af dets **Nej** og markerer feltet uden at gå tilbage til **Berørte ressourcer**. Det tilbydes ikke for en privat hændelse, som ingen statusside viser. Kontakten ændrer kun, hvordan feltet starter: hændelsen gemmer, hvordan feltet blev efterladt, og en hændelse, der er erklæret uden underretning, forbliver stille, som [Opret en hændelse](/docs/incidents/declaring-incidents) beskriver.

Hændelsesformularerne i Slack og Microsoft Teams spørger også: deres felt starter, som kontakten siger, hændelsen erklæres, som feltet efterlades, og beskeden, der bekræfter den, siger, om statussideabonnenterne bliver underrettet, med statussiderne ved navn, eller hvorfor ikke. En hændelse, som du beder OneUptime AI om at erklære, følger kontakten: der spørges ikke om abonnenter, så mens kontakten er slået fra, erklæres den uden at underrette dem, og du kan fortælle dem det senere med en offentlig note. Hændelser, der oprettes på anden vis — af monitorer, eller via API'et, Terraform eller arbejdsgange — beholder deres egen `shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`, som underretter abonnenterne, medmindre den er `false`. Via API'et er kontakten projektets felt `notifyStatusPageSubscribersOfNewIncidentsByDefault`.

## Postmortem-skabeloner

En postmortem-skabelon er skelettet til den rapport, du laver efter en hændelse — dine overskrifter, dine opfordringer, dine faste spørgsmål — så hver gennemgang i projektet følger samme form. På OneUptime Cloud kræver postmortem-skabeloner planen **Growth** eller højere.

:::steps
1. Gå til **Hændelser → Indstillinger → Skabeloner og noter → Postmortem-skabeloner** (`/dashboard/{projectId}/incidents/settings/postmortem-templates`). Kortet hedder **Postmortem-skabeloner**.
2. Klik på **Opret Postmortem-skabelon for hændelser**, og udfyld dens ene side: **Skabelonnavn** og **Skabelonbeskrivelse**, begge påkrævet, og derefter **Postmortem-skabelon**, selve teksten, i Markdown, påkrævet.
3. Gem den. Hver hændelses side **Postmortem** tilbyder nu **Anvend skabelon**: i menuen **⋯** på kortet **Postmortem** og i **Start med** under postmortem'en, så længe den er tom.
:::

Du anvender en fra hændelsen, ikke fra indstillingerne. Åbn en hændelse, vælg **Postmortem** i dens sidemenu (`/dashboard/{projectId}/incidents/{incidentId}/postmortem`), og brug **Anvend skabelon**. Det åbner en dialog **Anvend postmortem-skabelon** med en rullemenu **Vælg skabelon**; en tom postmortem får den skabelon, du vælger, med det samme for alle, der skriver den, og du ændrer den som dine egne ord. En skrevet postmortem spørger først med **Erstat postmortem?** og gemmer det, den sagde, i sin versionshistorik, så du kan gendanne det. Hændelsesepisoder har også en side **Postmortem** og trækker på det samme skabelonbibliotek: der åbner skabelonen i dialogen **Rediger obduktion**, så du kan ændre den, før du gemmer. **Anvend skabelon** vises kun, når projektet har en postmortem-skabelon; er der kun én, er den allerede valgt. En skabelon ændrer kun, hvad postmortem'en siger, så om den er på statussiden, hvornår den blev offentliggjort, og dens vedhæftninger forbliver, som de var.

## Postmortem-statusser

Hver hændelses postmortem har en af projektets postmortem-statusser, så **Hændelser → Postmortem-analyser** kan vise, hvilke postmortems der stadig mangler. Rediger dem under **Hændelser → Indstillinger → Skabeloner og noter → Postmortem-statusser** (`/dashboard/{projectId}/incidents/settings/postmortem-statuses`): et nyt projekt har **Ikke startet**, **Kladde**, **Fuldført** og **Ikke nødvendig**, og du tilføjer dine egne, for eksempel **Til gennemgang**, med **Opret Postmortem-status**. På OneUptime Cloud kræver det planen **Growth** eller højere at tilføje eller ændre en status.

**Ikke startet**, **Kladde** og **Fuldført** er indbyggede: OneUptime flytter postmortems til dem, efterhånden som de skrives og offentliggøres, så de kan omdøbes, men ikke slettes eller arkiveres. Hvor en status står, afgør, om en postmortem i den stadig mangler, vist under **Tæller som**. Se [Postmortem-analyser](/docs/incidents/postmortems#følg-hvor-langt-hver-postmortem-er).

## Brugerdefinerede felter

Med brugerdefinerede felter bærer du dine egne metadata på hver hændelse — navnet på en intern tjeneste, en reference til en ændringsbillet, et kundeniveau — og stiller de samme spørgsmål, hver gang en hændelse erklæres, som dens påvirkning og hvornår den forventes løst. På OneUptime Cloud kræver brugerdefinerede felter planen **Growth** eller højere.

:::steps
1. Gå til **Hændelser → Indstillinger → Felter og arbejdsgang → Brugerdefinerede felter** (`/dashboard/{projectId}/incidents/settings/custom-fields`). Siden hedder **Brugerdefinerede hændelsesfelter** og viser felterne i deres **Rækkefølge**, hver kun ved sit **Feltnavn** og sin **Felttype**.
2. Klik på **Opret Brugerdefineret felt for hændelser**, og udfyld dets **Feltnavn**, **Feltbeskrivelse** og **Felttype** — og, for en rullemenutype, dets muligheder, lige under typen.
3. For at spørge om feltet, hver gang en hændelse erklæres, åbner du **Flere felter** og slår **Vis ved oprettelse** til, og **Påkrævet ved oprettelse**, hvis det skal besvares.
4. Gem det, og træk derefter rækken i dens greb derhen, hvor feltet skal stå. **Rediger** på et felts række åbner resten af dets indstillinger.
:::

At oprette et felt spørger om dets **Feltnavn**, **Feltbeskrivelse** og **Felttype** på én side — og, for en rullemenutype, dets muligheder, lige under typen. Et nyt felts værdier skrives ind. Alt andet ligger under **Flere felter**, som starter sammenfoldet, uanset om du opretter eller redigerer et felt; sammenfoldet nævner overskriften, hvad der er i det, og viser, hvad der er sat. For at lave et felt, der kopierer sin værdi fra et brugerdefineret monitorfelt i stedet, åbner du menuen **Mere** (**⋯**) ved siden af **Opret Brugerdefineret felt for hændelser** og vælger **Opret tilknyttet brugerdefineret felt** — se [Felter, der kopieres fra en monitor](#felter-der-kopieres-fra-en-monitor).

Hver definition har:

- **Feltnavn** — påkrævet, mindst to tegn. Pladsholderen foreslår et slug-agtigt navn som `internal-service`.
- **Feltbeskrivelse** — valgfri.
- **Felttype** — påkrævet. Den afgør, hvordan data indtastes; typerne står nedenfor. Rullemenutyper skal også have deres muligheder angivet.
- **Rullemenuindstillinger** — de værdier, der vises i rullemenuen, hver med en valgfri farve: den lille knap ved siden af en mulighed viser dens farve og åbner de samme navngivne farver som hvert andet farvefelt, med **Ingen farve** først og **Brugerdefineret farve** til en præcis kode. Træk en mulighed i grebet i starten af dens række for at ændre, hvor den står. Muligheder kan tilføjes, omdøbes og tages ud, efter at hændelser har værdier; se [Skift en rullemenus muligheder](#skift-en-rullemenus-muligheder).
- **Rækkefølge** — hvor feltet vises blandt hændelsens brugerdefinerede felter: på hændelsens side **Brugerdefinerede felter**, i trinnet **Detaljer** og i beskeder til abonnenter. Der er intet tal at skrive: træk et felt i grebet i starten af dets række for at flytte det op eller ned, og et nyt felt tilføjes til sidst. Trækning er slået fra, mens et filter eller en søgning indsnævrer listen.
- **Vis ved oprettelse** — under **Flere felter**. Spørger om feltet i trinnet **Detaljer**, når en hændelse erklæres fra dashboardet (se [Opret en hændelse](/docs/incidents/declaring-incidents)). En hændelsesskabelon kan give ethvert felt en startværdi, vist ved oprettelse eller ej, og kan spørge om et felt eller udelade det for de hændelser, der erklæres fra den — se [Brugerdefinerede felter ved oprettelse](#brugerdefinerede-felter-ved-oprettelse). [Formularer](/docs/forms/building#brugerdefinerede-felter) følger det ikke: en formular spørger kun om de felter, der er tilføjet til den.
- **Påkrævet ved oprettelse** — under **Flere felter**, tilbudt, så snart **Vis ved oprettelse** er slået til. Trinnet **Detaljer** lader dig ikke erklære hændelsen, før feltet er udfyldt, og et felt **Boolesk** skal være slået til. Dashboardet er det eneste sted, hvor det kontrolleres; se [Påkrævet ved oprettelse kontrolleres kun af dashboardet](#påkrævet-ved-oprettelse-kontrolleres-kun-af-dashboardet).
- **Medtag i abonnentnotifikationer** — under **Flere felter**. Sender feltet og dets værdi til statussidens abonnenter med hændelsens beskeder: standardbeskederne pr. e-mail, i Slack og i Microsoft Teams og webhooks, men ikke SMS. Abonnenter er som regel uden for dit team, så slå det kun til for felter, der trygt kan deles. Se [Abonnenter og meddelelser](/docs/status-pages/subscribers#hændelser).
- **Skabelonvariabel** — den nøgle, en skabelon når feltet med, `{{incident.customFields.<key>}}`, i noteskabeloner og brugerdefinerede skabeloner til abonnentnotifikationer. Den dannes ud fra feltets navn, når feltet oprettes — små bogstaver, cifre og understregninger, så `Expected Resolution` bliver til `expected_resolution`, med `_2`, `_3` og så videre tilføjet, når et andet felt allerede har nøglen — og den ændres ikke, når feltet omdøbes. Ingen sætter den i hånden: API'et ignorerer en værdi, der sendes for den. Skabeloner, der er skrevet med det ældre `{{customFields.<key>}}`, virker fortsat. Du behøver aldrig slå den op: de editorer, der indsætter den — en noteskabelons **Note** og en statussides brugerdefinerede skabeloner til abonnentnotifikationer for hændelsesbegivenheder — viser hvert felts variabel under **Skabelonvariabler** ved feltets navn. Et felts formular **Rediger** viser den også, skrivebeskyttet, nederst i **Flere felter**, med en knap, der kopierer den.

**Rækkefølge**, **Vis ved oprettelse**, **Påkrævet ved oprettelse**, **Medtag i abonnentnotifikationer** og **Skabelonvariabel** findes kun på brugerdefinerede hændelsesfelter. De brugerdefinerede felter på monitorer, advarsler, vedligeholdelseshændelser og de andre ressourcer har dem ikke.

Definitionerne ligger i deres egen model; værdierne ligger på selve hændelsen i kolonnen `customFields`. På en enkelt hændelse udfylder du dem fra **Brugerdefinerede felter** i hændelsens sidemenu (`/dashboard/{projectId}/incidents/{incidentId}/custom-fields`), hvor felterne står i deres **Rækkefølge**. Hændelsesskabeloner gemmer værdier til de samme felter i deres egne `customFields`.

**Ét hul, der er værd at kende.** Definitioner af brugerdefinerede hændelsesfelter er den eneste del af hændelsesfamilien uden arbejdsgangsudløsere — se afsnittet om arbejdsgange nedenfor.

### Felttyper

| Felttype                                   | Indtastes som                                         | Godt til                                           |
| ------------------------------------------ | ----------------------------------------------------- | -------------------------------------------------- |
| **Tekst**                                  | Én linje tekst                                        | En reference til en ændringsbillet, navnet på en intern tjeneste |
| **Tal**                                    | Et tal                                                | Anslået varighed i minutter, berørte brugere       |
| **Boolesk**                                | En ja/nej-kontakt                                     | En bekræftelse, "kundevendt"                       |
| **Rullemenu (enkeltvalg)**                 | Én mulighed fra en liste                              | Påvirkning, region                                 |
| **Rullemenu (flervalg)**                   | Flere muligheder fra en liste                         | Berørte systemer                                   |
| **Dato**                                   | En dato                                               | En dato for fornyelse af en kontrakt               |
| **Dato og klokkeslæt**                     | En dato og et klokkeslæt                              | Forventet løsning                                  |
| **Lang tekst**                             | Flere linjer almindelig tekst                         | Berørte brugere eller systemer, yderligere oplysninger |
| **Formateret tekst (Markdown)**            | Formateret tekst, i Markdown-editoren med dens visuelle tilstand | En midlertidig løsning med links og lister |
| **Fil** | Én fil, trukket hen på feltet eller valgt | En underskrevet ændringsanmodning, et skærmbillede |
| **Flere filer** | Op til 10 filer | Skærmbilleder, logfiler og pakkeoptagelser |

**Lang tekst** og **Formateret tekst (Markdown)** findes til de brugerdefinerede felter på hver ressource, ikke kun hændelser. En værdi med formateret tekst gemmes som den Markdown, den blev skrevet i. Der er ingen type med radioknapper eller en gruppe af afkrydsningsfelter: brug en **Rullemenu (enkeltvalg)**, en **Rullemenu (flervalg)** eller en **Boolesk**.

### Filfelter

Et felt af typen **Fil** rummer én fil og et felt af typen **Flere filer** op til 10. På hændelsens side **Brugerdefinerede felter** trækker du filer hen på feltet eller klikker på det for at vælge dem: **Erstat** skifter filen i et felt af typen **Fil**, og **Fjern** tager en fil ud. Siden viser hver fil med navn og størrelse, og et klik på den downloader den. De brugerdefinerede felter på alle andre ressourcer tager filer på samme måde.

| Hvad | Grænse |
| --- | --- |
| Én fil | 10 MB |
| Et felt af typen **Flere filer** | 10 filer, 50 MB i alt |
| Filtyper | PDF-, Word-, RTF-, Excel-, PowerPoint- og OpenDocument-filer, billeder (PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF og HEIC), almindelig tekst, Markdown-, CSV- og JSON-filer, ZIP-arkiver og pakkeoptagelser |

- **Kontrolleret ud fra indholdet.** En fil skal indeholde det, dens type siger, så en webside, der er omdøbt til `report.pdf`, afvises. SVG-billeder tages ikke imod, fordi de kan indeholde scripts.
- **Kun dit projekts filer.** Et felt tager kun filer, der er uploadet i hændelsens eget projekt.
- **Downloades, åbnes aldrig på siden.** Kun den, der må se hændelsen og dens brugerdefinerede felter, kan downloade dens filer.
- **Navngivet, ikke linket, alle andre steder.** Hændelseslisten og dens CSV-eksport, feedet, noteskabeloner og abonnentbeskeder viser et filfelt som navnene på dets filer. Listens filter spørger, om feltet **Har filer** eller har **Ingen filer**. Slack og Microsoft Teams udelader filfelter blandt de brugerdefinerede felter, de lader dig redigere: tilføj filer i OneUptime.
- **Slettet, når intet længere holder dem.** En fil, der fjernes eller erstattes, og filerne i en slettet hændelse slettes, medmindre noget andet, fx en anden hændelse eller en skabelon, stadig holder dem.
- **Via API'et og Terraform.** Upload filen med `POST /api/file` i hændelsens projekt med dens `name`, dens `fileType` og bytes i base64 i `file`, og sæt derefter feltet til det `_id`, der returneres. Feltet læses tilbage som de filer, det rummer, hver med sin `fileId`, `name`, `fileType` og `size`. I Terraform skriver du hver fil som `{ fileId = oneuptime_file.contract.id }`, så planen svarer til det, feltet læses tilbage som.

### Påkrævet ved oprettelse kontrolleres kun af dashboardet

**Påkrævet ved oprettelse** holder formularen **Erklær hændelse** tilbage og intet andet. Hændelser, som en monitor, API'et, Slack, Microsoft Teams eller AI åbner, kan ikke udfylde en formular, så de oprettes med feltet tomt. Når en hændelse findes, forbliver hvert felt valgfrit på dens side **Brugerdefinerede felter**, så en, der retter én værdi midt under et udfald, aldrig bliver bedt om alle de andre. Se det som en påmindelse til dem, der erklærer hændelser, ikke som et løfte om, at hver hændelse har en værdi.

En skabelons [brugerdefinerede felter ved oprettelse](#brugerdefinerede-felter-ved-oprettelse) er det samme: de former formularen **Erklær hændelse** og intet andet. [Formularer](/docs/forms/building#påkrævede-spørgsmål) er undtagelsen, fordi serveren kontrollerer en formulars spørgsmål **Påkrævet**, når formularen sendes.

### Felter, der kopieres fra en monitor

Et brugerdefineret felt kan tage sin værdi fra et brugerdefineret felt på hændelsens monitorer i stedet for at få den skrevet ind — en region eller et kundeniveau, dine monitorer allerede registrerer, for eksempel. For at lave et åbner du menuen **Mere** (**⋯**) ved siden af **Opret Brugerdefineret felt for hændelser** og vælger **Opret tilknyttet brugerdefineret felt**. Det spørger om tre ting:

- **Monitorfelt** — det brugerdefinerede monitorfelt, der skal kopieres. Hvert tilbydes, hver med sin type under sit navn. Det nye felt får den type, og en rullemenus muligheder, så de to altid passer sammen.
- **Feltnavn** — starter som monitorfeltets navn, indtil du skriver et andet.
- **Feltbeskrivelse** — valgfri.

Værdien udfyldes, når en hændelse oprettes med en monitor, og holdes opdateret, når monitorens værdi ændres. Når en hændelses monitorer har forskellige værdier, lades et felt med én værdi være, som det er, og et flervalgsfelt får dem alle. Kopiering rydder aldrig en værdi: en hændelse uden monitor beholder det, der er skrevet på den, og at rydde monitorens værdi lader kopierne være. Trinnet **Detaljer** spørger ikke om et kopieret felt, når hændelsen har en monitor.

For at kopiere et eksisterende felts værdi fra en monitor, ændre, hvilket monitorfelt det kopierer, eller gå tilbage til at skrive den ind, åbner du **Rediger** på feltets række og bruger **Hent værdi fra** under **Flere felter**. Brugerdefinerede felter på advarsler og planlagt vedligeholdelse kan kopiere fra deres monitorer på samme måde.

### Værdier i brugerdefinerede felter via API'et

På `POST /api/incident` og ved opdateringer af en hændelse er `customFields` et objekt med hvert felts **Feltnavn** som nøgle:

```json title="customFields"
{
  "customFields": {
    "Impact": "Major",
    "Estimated Duration": 90,
    "Acknowledgement": true,
    "Expected Resolution": "2026-10-01T14:30:00.000Z"
  }
}
```

En opdatering erstatter værdierne i alle hændelsens brugerdefinerede felter: hvert felt, den udelader, mister sin værdi, og en fil, som kun det felt havde, slettes med den. Vil du ændre ét felt og beholde de andre, så læs hændelsens `customFields`, ret dit felt i dem, og send dem alle.

Når en bruger eller en API-nøgle opretter eller opdaterer en hændelse, skal hver værdi, anmodningen sætter eller ændrer, passe til sit felt, ellers afvises anmodningen med en fejl `400`, der nævner feltet og den værdi, det fik:

| Felttype                                                           | Accepterer                                                     |
| ------------------------------------------------------------------ | -------------------------------------------------------------- |
| **Tekst**, **Lang tekst**, **Formateret tekst (Markdown)**         | Tekst. Et tal, `true` eller `false` gemmes, som det blev sendt. |
| **Tal**                                                            | Et tal, eller tekst, der er et, som `"42"`.                    |
| **Boolesk**                                                        | `true` eller `false`, eller teksten `"true"` eller `"false"`.  |
| **Dato**, **Dato og klokkeslæt**                                   | En dato, helst som ISO 8601-tekst.                             |
| **Rullemenu (enkeltvalg)**                                         | En af dets muligheder.                                         |
| **Rullemenu (flervalg)**                                           | En liste over dets muligheder, eller en enkelt mulighed alene. |
| **Fil** | En fils id, eller `{ "fileId": "<id>" }`, for en fil, der er uploadet i hændelsens projekt. |
| **Flere filer** | En liste af dem, op til 10, eller en enkelt alene. |

For en **Rullemenu (flervalg)** nævner afvisningen de første 10 poster, der ikke er blandt dens muligheder, og derefter hvor mange flere der er.

Hvad der ikke kontrolleres, så eksisterende integrationer bliver ved med at virke:

- **Værdier, anmodningen lader være, som de er.** Kortet **Brugerdefinerede felter** sender hver værdi tilbage, når du gemmer en af dem, så en værdi, der blev gemt, før disse kontroller fandtes, eller en rullemenumulighed, der er fjernet siden, aldrig forhindrer dig i at gemme de andre. Et flervalgsfelt beholder de poster, det allerede havde.
- **Nøgler, der ikke er navnet på et brugerdefineret hændelsesfelt**, som den `jiraIssueKey`, som [Jira-integrationen](/docs/integrations/jira) skriver.
- **Tomme værdier.** `null` eller en tom streng rydder et felt.
- **Værdier, der kopieres fra et brugerdefineret monitorfelt**, og skrivninger, som OneUptime selv laver.
- **Påkrævet ved oprettelse.** API'et spørger aldrig om et felt.

En hændelse, som en formular eller en arbejdsgangs trin **Opret Hændelse (én post)** erklærer fra en skabelon (`createdIncidentTemplateId`), starter med skabelonens værdier i brugerdefinerede felter, flettet ét felt ad gangen under dem, den sender (se [Sådan anvendes en skabelon](#sådan-anvendes-en-skabelon)). En API-nøgle kan ikke erklære fra en skabelon: en anmodning, der sender `createdIncidentTemplateId`, afvises.

### Omdøb et felt

Værdier gemmes under feltets navn, så en omdøbning af et felt må flytte dem. Når du gemmer et nyt **Feltnavn**, flytter OneUptime feltets værdi til det nye navn på hver hændelse og hver hændelsesskabelon i projektet og opdaterer de gemte visninger af listen over hændelser, der viser feltet eller filtrerer på det. Flytningen starter ingen arbejdsgang **Ved opdatering: Hændelse**, og den ændrer ikke nogen hændelses tidspunkt for seneste opdatering. Feltets **Skabelonvariabel** forbliver, som den var, så noteskabeloner, brugerdefinerede skabeloner til abonnentnotifikationer og webhook-integrationer, der bruger den, bliver ved med at virke. De brugerdefinerede felter på alle andre ressourcer omdøbes på samme måde, og et felt, der kopierer et monitorfelt, bliver ved med at kopiere det under dets nye navn.

To omdøbninger afvises: én til et navn, et andet brugerdefineret hændelsesfelt allerede har (sammenlignet uden hensyn til store og små bogstaver), og en API-anmodning, der ville omdøbe flere felter på én gang. Arbejdsgange og API-klienter, der læser eller skriver en værdi ved feltets gamle navn, skal ændres til det nye.

Efter en omdøbning indeholder feltet kun sine egne værdier. At slette et felt efterlader dets værdier på de hændelser, der havde dem, så hændelser kan stadig have værdier under det nye navn fra et felt, der blev slettet; omdøbningen rydder dem i stedet for at vise dem som dette felts svar eller sende dem til abonnenter. Hver hændelse og skabelon flyttes samlet: fejler flytningen, ændres ingen af dem, feltet beholder sit gamle navn, og gemningen melder en fejl, så du bare kan prøve igen. Et felt, der **oprettes** med navnet på et slettet felt, er anderledes: det viser de værdier, det felt efterlod, og sender dem til abonnenterne, så snart **Medtag i abonnentnotifikationer** er slået til.

At slette et felt efterlader de spørgsmål, der spørger om det, på hver [formular](/docs/forms/building#brugerdefinerede-felter) i projektet, men de stilles ikke længere: formularbyggeren markerer hvert enkelt, så du kan slette det. Et felt, der oprettes igen med samme navn, er et nyt felt og spørges ikke om på en formular, før nogen tilføjer det dér. Hændelsesskabeloner beholder deres indstilling **Brugerdefinerede felter ved oprettelse** for det.

### Skift en rullemenus muligheder

Mulighederne i et felt **Rullemenu (enkeltvalg)** eller **Rullemenu (flervalg)** kan ændres når som helst: åbn **Rediger** på feltets række. En hændelse gemmer teksten på den mulighed, den fik, så hvad en ændring gør ved de hændelser, der har en mulighed, afhænger af ændringen:

| Hvad du gør med en mulighed              | Hvad der sker med de hændelser, der har den                                                                        |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| **Tilføjer** en                          | Intet. Den tilbydes fra nu af.                                                                                     |
| **Omdøber** den (ændrer dens tekst)      | De viser det nye navn. Under muligheden siger formularen, hvor mange hændelser der vil gøre det.                    |
| **Tager den ud** (skraldespanden ved siden af) | De beholder den, vist som _ikke længere en mulighed_, medmindre du vælger en anden mulighed til dem under **Ikke længere muligheder**. |
| **Trækker** den i dens greb              | Intet. Kun den rækkefølge, mulighederne står i, ændres.                                                            |

Når formularen åbner, tæller den, hvor mange hændelser der har hver værdi. **Ikke længere muligheder** viser hver mulighed, du tager ud, og som en hændelse stadig har, og hver værdi, hændelser har, og som aldrig var en mulighed (en, der blev skrevet via API'et, for eksempel), hver med hvor mange hændelser der har den. For hver kan du beholde den, som den er, eller vælge den mulighed, de hændelser skal have i stedet. **Fortryd** sætter en mulighed tilbage, du tog ud ved en fejl.

Når du gemmer, flyttes en omdøbt mulighed og en værdi, du vælger en mulighed til: på hver hændelse og hændelsesskabelon i projektet, i de gemte visninger af listen over hændelser, der filtrerer på dem, og i de svar, [formularskabeloner](/docs/forms/building) giver for feltet. Et spørgsmål i en formular, der kun vises ved den mulighed, vises fortsat ved den. Som ved et omdøbt felt starter flytningen ingen arbejdsgang **Ved opdatering: Hændelse** og ændrer ingen hændelses tidspunkt for seneste opdatering; fejler den, flyttes intet, og feltet beholder sine gamle muligheder. Arbejdsgange, API-klienter og Terraform-konfigurationer, der skriver en mulighed ved dens gamle tekst, skal have den nye tekst.

En hændelse, hvis værdi dens felt ikke længere tilbyder, viser værdien, markeret som _ikke længere en mulighed_, på sin side **Brugerdefinerede felter** og i listen over hændelser. At redigere dens andre felter beholder den; vælg en anden mulighed for at ændre den.

De brugerdefinerede felter på alle andre ressourcer virker på samme måde: monitorer, advarsler, vedligeholdelseshændelser, statussider, vagtpolitikker, teams, teammedlemmer og lagerelementer. At omdøbe en mulighed i et monitorfelt, eller tilføje en, gør det samme ved de hændelses-, advarsels- og vedligeholdelsesfelter, der kopierer det (se [Felter, der kopieres fra en monitor](#felter-der-kopieres-fra-en-monitor)), så de bliver ved med at tilbyde hver værdi, de kopierer.

Via API'et sender du den nye liste som `dropdownOptions` og omdøbningerne i `miscDataProps`:

```json
{
  "data": { "dropdownOptions": "Facility Alpha\nFacility B" },
  "miscDataProps": {
    "renamedDropdownOptions": [{ "from": "Facility A", "to": "Facility Alpha" }]
  }
}
```

Hver `to` skal være en af feltets muligheder, når det er gemt, og hver `from` kan kun omdøbes én gang. Uden `renamedDropdownOptions` ændres listen, og hver gemt værdi forbliver, som den er, hvilket også er det, der sker, når du ændrer `dropdown_options` i Terraform.

### Terraform

Indstillingerne ligger på ressourcen `oneuptime_incident_custom_field` som `sort_order`, `show_on_create`, `is_required_on_create` og `include_in_subscriber_notifications`. `variable_key` er skrivebeskyttet: den nøgle, OneUptime dannede, da feltet blev oprettet.

Udelad `sort_order`, og et nyt felt kommer sidst i listen. Et tal, du giver, beholdes, som du skrev det, og intet andet felt flytter sig for det, heller ikke når et andet felt allerede har det: af de to vises det ældste først.

## Målinger

En måling er tiden mellem to øjeblikke i en hændelse. **Tid til bekræftelse** er tiden fra, at en hændelse erklæres, til nogen bekræfter den; **tid til løsning** løber fra, at den erklæres, til den er løst. Du sætter en måling op én gang, og OneUptime beregner den for hver hændelse, også tidligere hændelser, og viser den i et diagram, så du kan se, om dit team bliver hurtigere.

Gå til **Hændelser → Indstillinger → Felter og arbejdsgang → Målinger** (`/dashboard/{projectId}/incidents/settings/measurements`), og vælg **Opret Incident Measurement**. Hver definition har et **navn**, et **startpunkt** og et **slutpunkt**. Dens permanente **nøgle** dannes ud fra navnet, mens du skriver det — "Time to Detect" får `time-to-detect` — så der er intet at udfylde. For at vælge din egen nøgle vælger du **Rediger** ved siden af den, før du opretter målingen.

```mermaid title="En måling er tiden mellem to øjeblikke"
flowchart TB
    declared["Hændelsen bliver erklæret"] -->|"Tid til bekræftelse"| acknowledged["Hændelsen bliver bekræftet"]
    declared -->|"Tid til løsning"| resolved["Hændelsen bliver løst"]
    resolved -->|"Tid til postmortem"| postmortem["Postmortem bliver offentliggjort"]
```

Advarsler og vedligeholdelseshændelser har den samme funktion under **Advarsler → Indstillinger → Skabeloner og felter → Målinger** og **Planlagt vedligeholdelse → Indstillinger → Målinger**. Alt nedenfor gælder for alle tre, hver med sine egne øjeblikke.

### Færdige målinger

Formularen åbner på **Hvad vil du måle?**. Vælg en af disse, og dens navn, beskrivelse og begge øjeblikke udfyldes: **Næste** viser øjeblikkene, og målingen oprettes fra det sidste trin.

| Hvor                     | Måling                                | Starter, når                              | Slutter, når                     |
| ------------------------ | ------------------------------------- | ----------------------------------------- | -------------------------------- |
| Hændelser                | **Tid til bekræftelse**               | Hændelsen bliver erklæret                 | Hændelsen bliver bekræftet       |
| Hændelser                | **Tid til bekræftelse efter tilkald** | Nogen bliver tilkaldt første gang                 | Hændelsen bliver bekræftet       |
| Hændelser                | **Tid til løsning**                   | Hændelsen bliver erklæret                 | Hændelsen bliver løst            |
| Hændelser                | **Tid til postmortem**                | Hændelsen bliver løst                     | Postmortem bliver offentliggjort |
| Advarsler                | **Tid til bekræftelse**               | Advarslen bliver oprettet                 | Advarslen bliver bekræftet       |
| Advarsler                | **Tid til bekræftelse efter tilkald** | Nogen bliver tilkaldt første gang                 | Advarslen bliver bekræftet       |
| Advarsler                | **Tid til løsning**                   | Advarslen bliver oprettet                 | Advarslen bliver løst            |
| Planlagt vedligeholdelse | **Startforsinkelse**                  | Vedligeholdelsen skal efter planen starte | Vedligeholdelsen starter         |
| Planlagt vedligeholdelse | **Overskridelse**                     | Vedligeholdelsen skal efter planen slutte | Vedligeholdelsen slutter         |
| Planlagt vedligeholdelse | **Vedligeholdelsens varighed**        | Vedligeholdelsen starter                  | Vedligeholdelsen slutter         |

Vælg **Noget andet** for selv at vælge de to øjeblikke. Et navn, du har skrevet, bevares, når du vælger en af disse.

### Vælg de to øjeblikke

Det andet trin, **Start og slut**, har **Starter, når** og **Slutter, når**. Hver viser med almindelige ord de øjeblikke, en måling kan starte eller slutte ved. En ny måling starter, når hændelsen erklæres, så for det meste vælger du kun, hvor den slutter.

| Øjeblik                                           | Hvornår det sker                                                             | Gemt i API'et som                                     |
| ------------------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| **Hændelsen bliver erklæret**                     | Hvornår hændelsen startede i OneUptime: hvornår den blev oprettet, medmindre nogen satte et tidligere tidspunkt. | `Declared At` (`Timeline Start` er det samme øjeblik) |
| **Nogen bliver tilkaldt første gang**                     | Når en vagtpolitik eller et direkte tilkald første gang giver nogen besked om hændelsen — se nedenfor. | `First Paged At`                                      |
| **Hændelsen bliver bekræftet**                    | Når den når din bekræftede tilstand, eller en tilstand efter den (en løsning direkte fra starten tæller også). | `State Role Entered`, rolle `Acknowledged`  |
| **Hændelsen bliver løst**                         | Når den når din løste tilstand.                                              | `State Role Entered`, rolle `Resolved`                |
| **Postmortem bliver offentliggjort**              | Når hændelsens postmortem offentliggøres.                                    | `Postmortem Posted At`                                |
| **Hændelsen går i en tilstand, du vælger**        | En af dine hændelsestilstande. Formularen spørger så hvilken.                | `State Entered`, med tilstanden                       |
| **Påvirkningen begynder**                         | Hvornår kunderne først blev berørt — se nedenfor.                            | `Impact Started At`                                   |
| **Hændelsen går i sin første tilstand**           | Når den når den tilstand, nye hændelser starter i, som Identified.           | `State Role Entered`, rolle `Created`                 |
| **Hændelsen bliver oprettet i OneUptime**         | Som regel samme øjeblik, som den erklæres.                                   | `Created At`                                          |

Advarsler starter fra **Advarslen bliver oprettet** og har ingen postmortem; planlagt vedligeholdelse tilføjer **Vedligeholdelsen skal efter planen starte** og **Vedligeholdelsen skal efter planen slutte**, det planlagte vindue, ved siden af **Vedligeholdelsen starter**, **Vedligeholdelsen slutter** og **Vedligeholdelsen bliver fuldført**.

At nå **bekræftet** eller **løst** følger den tilstand, der spiller den rolle, så det virker fortsat, hvis du omdøber eller erstatter tilstanden. **En tilstand, du vælger,** er bundet til den ene tilstand.

### Flere felter

Nogle få muligheder, som de fleste målinger aldrig ændrer, er foldet sammen under **Flere felter** i slutningen af trinnet **Start og slut**, sat til de standarder, API'et også bruger. Sammenfoldet nævner overskriften dem og viser dem, der er ændret.

- **Hvis starten sker mere end én gang** og **Hvis slutningen sker mere end én gang** vises for et øjeblik, der når en tilstand. En genåbnet hændelse kan nå den samme tilstand igen. **Brug første gang** er standarden og svarer til de indbyggede tider for hændelser; **Brug sidste gang** følger en genåbnet hændelse til dens sidste gennemløb.
- **Vis varigheder i** er den enhed, målingens diagrammer bruger. **Automatisk** er standarden: den registrerer sekunder, som diagrammerne viser som sekunder, minutter, timer eller dage, efterhånden som tallene vokser. **Minutter**, **Timer** eller **Dage** holder et diagram i én enhed. Hvert punkt skrives i den enhed, du vælger, og at ændre den omskriver målingens punkter i den nye.
- **Diagramopsummering** er, hvordan **Vis diagram** opsummerer mange hændelser: **Gennemsnit** som standard, eller **Median**, 90., 95. eller 99. percentil, **Længste** eller **Korteste**.
- **Vis på hændelsessider** sætter målingen på kortet **Målinger** på hver hændelses side (se nedenfor). Den er slået til som standard; slå den fra for en måling, du kun vil have i et diagram. Advarsler og planlagt vedligeholdelse kalder den **Vis på advarselssider** og **Vis på sider for vedligeholdelseshændelser**.

At redigere en måling tilføjer en kontakt **Aktiveret**: slå den fra for at holde op med at måle hændelser. Dens tal forsvinder fra diagrammerne og fra hændelsernes sider, også for tidligere hændelser, indtil du slår den til igen.

### Hvad en måling rapporterer

| Status             | Betydning                                                                                 |
| ------------------ | ----------------------------------------------------------------------------------------- |
| **Recorded**       | Begge øjeblikke er sket. Varigheden står på hændelsen og i diagrammet.                    |
| **Afventer**       | Et øjeblik er ikke sket endnu, men kan stadig ske — hændelsen er stadig åben.             |
| **Not Applicable** | Et øjeblik kan aldrig ske — tilstanden blev sprunget over, eller tidspunktet blev aldrig registreret. |
| **Invalid**        | Begge øjeblikke er sket, men slutningen ligger før starten. Dine registrerede tider modsiger hinanden. |

Kun værdier **Recorded** bliver til punkter i diagrammet. Et øjeblik, der blev sprunget over, skriver intet i stedet for et nul, så det kan ikke trække et gennemsnit i sin retning.

**Invalid** er den status, der er værd at holde øje med. Det er det, en måling siger, når den tidslinje, den blev beregnet ud fra, er forkert — for eksempel en slutning 17 minutter før starten. Det er bevidst mere iøjnefaldende end et troværdigt udseende tal, som ingen sætter spørgsmålstegn ved.

### På hver hændelses side

Hver hændelses side viser sine egne målinger på et kort **Målinger** lige under **Hændelsesdetaljer**, i rækkefølgen fra listen på denne indstillingsside. Hver siger, hvad den måler — **Erklæret → Bekræftet** — og hvad den viser for denne hændelse:

| Den viser                             | Når                                                                                                                              |
| ------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| En varighed, som **4 minutter**       | Begge øjeblikke er sket (**Recorded**). Den står i målingens enhed: **Automatisk** læses som sidens andre tider, **1 time og 5 minutter**, og **Timer** læses **1,5 time**. |
| **Har kørt i 12 minutter**            | Uret er startet, og slutningen er ikke sket endnu. Den tæller op, mens siden er åben.                                            |
| **Ikke startet endnu**                | Starten er ikke sket endnu, eller er et tidspunkt, der stadig ligger forude, som en vedligeholdelseshændelses planlagte start.    |
| **Ikke nået**                         | Hændelsen er løst, og det øjeblik, målingen ventede på, kom aldrig — en hændelse, der blev løst uden at blive bekræftet, eller uden at nogen blev tilkaldt. |
| **Ikke målt**                         | Et øjeblik kan aldrig ske (**Not Applicable**), med årsagen, som en tilstand, der blev sprunget over.                            |
| **Slutter før den starter**           | De registrerede tider modsiger hinanden (**Invalid**), med hvor langt fra hinanden de ligger.                                    |
| **Ikke beregnet endnu**               | OneUptime har ikke beregnet den for denne hændelse endnu, som lige efter at målingen blev oprettet.                              |

En måling, hvis start eller slutning du ændrer, bliver ved med at vise sin gamle værdi på hver hændelse, indtil OneUptime har beregnet den igen, ligesom dens diagram. Lige efter en tilstandsændring fra hændelsens hoved viser kortet de nye værdier, så snart OneUptime har beregnet dem, som regel med det samme.

Advarsler og vedligeholdelseshændelser har det samme kort på deres sider. For en vedligeholdelseshændelse kommer **Ikke nået**, når hændelsen er afsluttet: når den er i den afsluttede eller den fuldførte tilstand eller i en af dine egne tilstande efter den afsluttede tilstand. Dens øjeblikke følger de samme placeringer: **Vedligeholdelsen starter**, **Vedligeholdelsen slutter** og **Vedligeholdelsen bliver fuldført** er skiftene til en tilstand, hvor hændelsen står på, er overstået eller er fuldført, fra en, hvor den ikke var det — så en hændelse, der fuldføres direkte fra den igangværende tilstand, slutter dér, en hændelse, der flyttes fra den afsluttede tilstand direkte til en af dine egne tilstande efter den fuldførte tilstand, bliver fuldført dér, og at gå videre fra den fuldførte tilstand til sådan en tilstand fuldfører intet igen. Se [Vedligeholdelseshændelser](/docs/status-pages/subscribers#vedligeholdelseshændelser). Kortet udelades, når ingen aktiveret måling har **Vis på hændelsessider** slået til, og for en, der ikke må læse målinger.

### Påvirkning startede, og hvorfor det er tomt

**Påvirkning startede** er et felt på hændelsen og på advarslen. Det er tomt som standard, og OneUptime udfylder det aldrig. Det registreres af en hændelsesformular, der spørger, hvornår påvirkningen begyndte (se [Formularer](/docs/forms/index)), eller via API'et. Indtil det er registreret, har en måling, der starter eller slutter ved **Påvirkningen begynder**, intet tal for den hændelse.

Det er netop pointen. `Declared At` registrerer, hvornår OneUptime fandt ud af det, hvilket for en hændelse, der udløses af en monitor, er, når kriterierne blev behandlet — ikke når påvirkningen begyndte. Hvis "Time to Detect" som standard lod starten være det samme tidspunkt, som slutningen bruger, ville hver hændelse rapportere nul, og diagrammet ville sige "vi opdager med det samme". Et tomt felt og en måling **Not Applicable** siger det sande: ingen har registreret, hvornår det begyndte.

### Tid til bekræftelse efter tilkald

**Tid til bekræftelse** tæller fra, at hændelsen erklæres, så en hændelse, hvor ingen bliver tilkaldt før om morgenen, viser timers ventetid, som ingen vagthavende så. **Tid til bekræftelse efter tilkald** tæller i stedet fra **Nogen bliver tilkaldt første gang**: første gang en vagtpolitik eller et direkte tilkald gav nogen besked om hændelsen. Den slutter, når hændelsen bliver bekræftet, efter samme regel som tid til bekræftelse.

OneUptime registrerer det øjeblik på hændelsen, og på advarslen, som `First Paged At`, én gang, og flytter det aldrig. Kun et tilkald, der faktisk blev sendt, tæller: på **Tidslinje for udførelsen** for en vagtpolitik eller et direkte tilkald, en person, hvis tilkald blev sendt, bekræftet eller eskaleret. Et trin, der blev **Sprunget over** eller endte med **Fejl**, tæller ikke, og det gør en politik, der startede, men ikke tilkaldte nogen, heller ikke, for eksempel en, hvor ingen havde vagt i vagtplanen. Hændelser, hvor nogen blev tilkaldt, før `First Paged At` fandtes, får tidspunktet fra deres vagtudførelser.

En hændelse, hvor ingen blev tilkaldt, har ingen værdi: **Ikke startet endnu**, mens den er åben, og **Ikke nået**, når den er løst. Diagrammet kan opdeles efter alvorsgrad, så du kan se, hvor hurtigt der bliver svaret for hver alvorsgrad, når nogen er tilkaldt. Hændelsens side siger det også: under den tilstand, der bekræftede den, tilføjer hovedet, hvor længe efter det første tilkald det var, for eksempel **4 minutter efter tilkald**. Metrikken for tid til bekræftelse og MTTA i opsummeringerne i Slack og Microsoft Teams tæller stadig fra, at hændelsen blev erklæret.

### Ret et forkert tidsstempel

Hver måling beregnes forfra, hver gang dataene under den ændres — en post i tilstandstidslinjen, der oprettes, redigeres eller slettes, `Impact Started At`, `Declared At` eller `Postmortem Posted At`, der rettes på hændelsen, eller at dens første tilkald sendes. Intet lappes trinvis, så der er ingen forældet værdi at reparere.

Feltet **Begynder den** på en post i tilstandstidslinjen kan redigeres. Blev en hændelse bekræftet klokken 09:12, men posten siger 09:29, så ret posten, og hver måling, der er afledt af den, flytter sig med. Posten før slutter så på det nye tidspunkt, som skal ligge mellem begyndelsen af posten før og posten efter.

### Diagrammer, API og Terraform

Vælg **Vis diagram** på en måling for at åbne dens diagram i metrikudforskeren, over den seneste måned, opsummeret på dens måde. Hver aktiveret måling skriver en metrik med navnet `oneuptime.incident.measurement.<key>`, som du også kan føje til ethvert dashboard. Advarsler bruger `oneuptime.alert.measurement.<key>`, og planlagt vedligeholdelse bruger `oneuptime.scheduled-maintenance.measurement.<key>`. Listens kolonne **Nøgle**, skjult som standard, viser hver målings nøgle.

Definitioner er almindelige API-ressourcer, så Terraform-provideren administrerer dem som `oneuptime_incident_measurement`, `oneuptime_alert_measurement` og `oneuptime_scheduled_maintenance_measurement`. Beregnede værdier er skrivebeskyttede og vises som datakilder. Udeladt tager mulighederne under **Flere felter** de samme standarder som i dashboardet: `unit` er `seconds` (eller `minutes`, `hours`, `days`), `aggregation_type` er `Avg` (eller `P50`, `P90`, `P95`, `P99`, `Max`, `Min`), og `start_state_occurrence` og `end_state_occurrence` er `First` (eller `Last`). `show_on_incident_view` (`show_on_alert_view`, `show_on_scheduled_maintenance_view`) er `true`.

**Nøglen** er permanent, fordi den er en del af metrikkens navn — at ændre den ville efterlade serien forældreløs. Omdøb målingen frit; nøglen bliver.

Via API'et og i Terraform kan nøglen også udelades: den dannes ud fra navnet, med `-2`, `-3` og så videre tilføjet, når en anden måling i projektet allerede har den. En nøgle, du sender, bevares, som du skrev den. Den skal bestå af små bogstaver, tal og bindestreger, starte med et bogstav eller et tal, være højst 50 tegn, og ingen anden måling i projektet må have den.

### Skift fra en anden hændelsesplatform

Kommer du fra et værktøj med deklarative definitioner af målinger, kan de overføres direkte:

| Deres måling            | Sæt den op her som                                                                                  |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| Time to Detect          | **Noget andet**: **Påvirkningen begynder** → **Hændelsen bliver erklæret**                          |
| Time to Acknowledge     | Den færdige **Tid til bekræftelse**                                                                 |
| Time to Mitigate        | **Noget andet**: **Hændelsen bliver erklæret** → **Hændelsen går i en tilstand, du vælger**, en tilstand **Mitigated**, du tilføjer mellem Bekræftet og Løst |
| Time to Resolve         | Den færdige **Tid til løsning**                                                                     |

Time to Mitigate kræver en tilstand, der ikke findes som standard. Tilføj den under **Hændelser → Indstillinger → Tilstande og alvorlighed → Hændelsesstatus** — en ny tilstand tilføjes lige over den løste tilstand, og du kan trække den hvor som helst mellem de andre.

> [!NOTE]
> **Én ting at vide om historikken.** En måling, du opretter i dag, beregnes også for tidligere hændelser i baggrunden: værdien på hver hændelse og dens punkt i diagrammet. At ændre, hvor en måling starter eller slutter, eller dens enhed, beregner den igen for hver hændelse. Vil du beholde de gamle tal, så opret en ny måling i stedet.

## Hændelsesroller

Hændelsesroller er de navngivne opgaver, du tildeler folk under en indsats. Definér dem under **Hændelser → Indstillinger → Felter og arbejdsgang → Hændelsesroller** (`/dashboard/{projectId}/incidents/settings/roles`). Tabellen viser hver rolles navn og beskrivelse.

Et nyt projekt starter med én rolle, **Hændelsesleder**, den person, der har ansvaret for indsatsen. OneUptime udfylder den for dig: erklærer du en hændelse fra dashboardet uden at vælge nogen til rollen, bliver du dens Hændelsesleder, og en hændelse, der stadig ikke har en, får den første person, der ændrer dens tilstand, medmindre vedkommende allerede har en anden rolle på den. Hændelsesleder kan omdøbes, men ikke slettes, og den besiddes altid af én person. Dens **Slet** er låst og siger hvorfor.

Tilføj de andre roller, dit team bruger, som Responder, Communications Lead eller Scribe, med **Opret Hændelsesrolle**. Formularen er én side: et navn og en beskrivelse og derefter **Flere felter**, foldet sammen, med **Tillad flere brugere**, rollens ikon og dens farve. En ny rolles farve er allerede valgt, en farve, som rollerne i listen ikke bruger endnu, og ikonet er valgfrit, så du åbner kun **Flere felter** for at ændre dem. En rolle besiddes af én person pr. hændelse, medmindre du slår **Tillad flere brugere** til. Så længe nogen har den, afvises en person mere, også via API'et og i en arbejdsgang, med navnet på den, der har den: Giv den i stedet videre med **Tildel på ny**. Projekter, der blev oprettet af tidligere versioner af OneUptime, startede også med Responder, Communications Lead og Observer. De beholder dem, indtil du sletter dem. På OneUptime Cloud kræver det planen **Growth** eller højere at tilføje eller ændre en rolle.

Roller er kun definitioner. Du tildeler folk til dem pr. hændelse — erklæringsguiden spørger på sit trin **Vagt og roller** med et felt **Tildel hændelsesroller**, og hver hændelse har en side **Roller** i sin sidemenu. En monitors kriterier og en grupperingsregel for hændelser kan vælge folk til dem på forhånd. Hver af de formularer spørger med de samme kort, ét pr. rolle: en rolle med mærket **Primær** er Hændelsesleder eller en anden primær rolle, og en rolle til én person fjerner sin vælger, når den har en. På en hændelses kort **Roller** tilbyder en rolle til flere personer **Add More**. **Tildel på ny** giver en rolle fra den person, der har den, til en anden i ét trin og kræver tilladelse til at ændre hændelsens roller (**Edit Incident Member** i en brugerdefineret rolle); **Fjern** tager nogen af en rolle og kræver **Delete Incident Member**. På en hændelse, som din tilladelse ikke når, fordi den er begrænset til nogle etiketter eller til de hændelser, du ejer, er de låst og siger hvorfor.

### Arkiver en rolle

Arkiver en rolle, som dit team ikke længere bruger, fra rækkens menu **⋯** i stedet for at slette den. De, der har den på en hændelse, beholder den, men ingen kan få den igen: Rollevælgerne udelader den eller viser den kun med de personer, der har den, og API'et afviser den. Den primære rolle og enhver rolle, der ikke kan slettes, kan ikke arkiveres. Arkiverede roller vises for sig, i den sammenfoldede sektion **Arkiverede hændelsesroller**, hvor **Fjern fra arkivet** sætter en tilbage.

## Nummerpræfikser

Hver hændelse får et nummer fra en tæller pr. projekt. Uden præfiks vises det som `#42`; med et vises det som `INC-42`. Siger dit team "INC-42" højt, så få produktet til at sige det samme. Nye projekter starter med `INC-` til hændelser og `IE-` til hændelsesepisoder.

Gå til **Hændelser → Indstillinger → Nummerering** (`/dashboard/{projectId}/incidents/settings/numbering`). Kortet **Nummerpræfiks** har en række for **Hændelser** og en for **Hændelsesepisoder**. Hver viser sit præfiks og et eksempel på det nummer, det danner: `INC-`, og derefter **Eksempel:** `INC-42`. Et projekt uden præfiks viser **Intet præfiks** og `#42`.

:::steps
1. Klik på **Opdater**. Dialogen **Rediger nummerpræfiks** åbner med to felter: **Nummerpræfiks for hændelse** (pladsholder `INC-`) og **Nummerpræfiks for hændelsesepisode** (pladsholder `IE-`).
2. Skriv præfikset. Under hvert felt viser **Forhåndsvisning:** nummeret, mens du skriver, så du ser `OPS-42`, før du gemmer `OPS-`. Lad et felt stå tomt for at gå tilbage til `#`.
3. Klik på **Gem ændringer**. Hændelser og episoder, der oprettes fra nu af, får det nye præfiks.
:::

Et præfiks:

- har op til 20 tegn;
- bruger bogstaver (fra ethvert alfabet), cifre og `-` `_` `.` `/` `:` `#` — ingen mellemrum og intet, Markdown, Slack eller HTML ville læse som formatering;
- slutter ikke med et ciffer, der ville løbe sammen med nummeret: `SEV1` ville gøre hændelse 42 til `SEV142`.

Dialogen siger, hvad der er galt, før du gemmer, og API'et afviser de samme præfikser. Mellemrum omkring et præfiks fjernes.

**Hvad et nyt præfiks ændrer.** Kun hændelser og episoder, der oprettes, efter du har gemt, får det nye præfiks. Hver eksisterende beholder det nummer, den fik: værdien med præfiks gemmes på hændelsen som `incidentNumberWithPrefix`, som er det, listen over hændelser, hændelsens hoved, notifikationer og navnene på hændelsens Slack- og Microsoft Teams-kanaler bruger. Tælleren fortsætter: var den sidste hændelse `INC-41`, og skifter du til `OPS-`, er den næste `OPS-42`.

Projektejere, Projektadministratorer og alle med **Edit Project** kan ændre præfikserne. Alle andre ser dem med knappen **Opdater** låst.

Advarsler og vedligeholdelseshændelser har den samme side: **Advarsler → Indstillinger → Nummerering** til numre på advarsler og advarselsepisoder (`ALT-` og `AE-` i nye projekter) og **Planlagt vedligeholdelse → Indstillinger → Nummerering** til numre på hændelser (`SM-`). I alle tre virker sidens gamle adresser stadig og åbner **Nummerering**: **Flere indstillinger** (`…/settings/more`) og **Nummerpræfiks** (`…/settings/number-prefix`).

## Næste numre

Hver ny hændelse får nummeret efter det højeste, der er brugt indtil nu, og hver ny episode også: `INC-1`, `INC-2`, `INC-3` fra et projekts første. Skifter du fra et andet værktøj? Lad OneUptimes numre starte efter værktøjets sidste, så et nummer aldrig betyder to forskellige hændelser: Et team, hvis sidste hændelse i det gamle værktøj var `INC-2345`, sætter det næste nummer til `2346`, eller til `10000` for at kende sine hændelser i OneUptime fra hinanden med det samme.

Kortet **Næste nummer**, under **Nummerpræfiks** på den samme side, har en række for **Hændelser** og en for **Hændelsesepisoder**. Hver viser det nummer, den næste får, med præfiks, og derefter **Højeste indtil nu:** og det højeste brugte nummer, eller **Ingen brugt endnu**.

:::steps
1. Klik på **Opdater** på kortet **Næste nummer**. Dialogen **Rediger næste nummer** åbner med **Næste hændelsesnummer** og **Næste nummer for hændelsesepisode**, hver udfyldt med det nummer, der kommer næst, og med det, den skal være højere end.
2. Skriv det nummer, den næste skal have. Under hvert felt viser **Forhåndsvisning:** det med præfiks, så du ser `INC-10000`, før du gemmer `10000`.
3. Klik på **Gem ændringer**. Den næste hændelse får det nummer, og de følgende tæller videre derfra: `INC-10000`, `INC-10001`.
:::

Et næste nummer:

- er et heltal fra 1 til 1.000.000.000;
- skal være højere end det højeste nummer, der er brugt indtil nu — slettede hændelser tæller med — så et nummer aldrig bruges to gange;
- kan sættes ned igen, så længe ingen hændelse har brugt det: En tastefejl som `100000` for `10000` rettes ved at gemme `10000`.

Dialogen siger, hvad der er galt, før du gemmer, og kun de numre, du har ændret, gemmes. Serveren tjekker de samme regler, og hvis en hændelse tog nummeret, mens dialogen var åben, siger den det, og dialogen viser det nye højeste nummer.

**Hvad et nyt næste nummer ændrer.** Eksisterende hændelser og episoder beholder deres numre. Serveren tildeler hvert nummer i ét trin, mens posten oprettes, så hændelser, der erklæres i samme øjeblik — af en monitor, en arbejdsgang og en person — får hver deres eget nummer, også mens nogen ændrer det næste nummer. I API'et og i Terraform er det næste nummer der, hvor numrene starter: projektets `incidentNumbersStartAt` og `incidentEpisodeNumbersStartAt` (`incident_numbers_start_at` og `incident_episode_numbers_start_at` i Terraform). En værdi på eller under det højeste brugte nummer afvises, og den værdi, der allerede er sat, sendt igen, accepteres, så en Terraform-apply stadig lykkes, når hændelser er nået forbi den.

Projektejere, Projektadministratorer og alle med **Edit Project** kan ændre de næste numre, ligesom præfikserne. Alle andre ser dem med knappen **Opdater** låst.

Advarsler og vedligeholdelseshændelser har det samme kort på deres sider **Nummerering**: **Næste advarselsnummer** og **Næste nummer for advarselsepisode** samt **Næste nummer for planlagt vedligeholdelse**. [Importér fra et andet værktøj](/docs/moving-to-oneuptime/incident-io) henter din opsætning, ikke dine tidligere hændelser, og lader derfor numrene være: Sæt de næste numre, før den første hændelse erklæres i OneUptime.

## Kontakter for tilknyttede advarsler

At knytte advarsler til en hændelse ændrer aldrig i sig selv deres tilstand. Tre projektkontakter på kortet **Tilknyttede advarsler** under **Hændelser → Indstillinger → Felter og arbejdsgang → Tilknyttede advarsler** (`/dashboard/{projectId}/incidents/settings/linked-alerts`) holder hændelsen og dens tilknyttede advarsler i takt: de to første lader hændelsen tage sine tilknyttede advarsler med, og den tredje lader advarslerne løse hændelsen:

- **Bekræft tilknyttede advarsler, når hændelsen bekræftes** — at bekræfte hændelsen bekræfter hver tilknyttet advarsel, der ikke er bekræftet endnu, hvilket stopper vagtens eskaleringer for de advarsler.
- **Løs tilknyttede advarsler, når hændelsen løses** — at løse hændelsen løser hver tilknyttet advarsel, der ikke er løst endnu, undtagen en advarsel, der stadig er knyttet til en anden hændelse, som ikke er løst.
- **Løs hændelse, når alle tilknyttede advarsler er løst** — at løse den sidste uløste advarsel, der er knyttet til en åben hændelse, løser også hændelsen. En advarsel, der er knyttet til flere hændelser, løser hver af dem, hvis øvrige tilknyttede advarsler allerede er løst.

De to første er slået til i nye projekter; et projekt, der blev oprettet, før de var slået til som standard, beholder den indstilling, det havde. Den tredje er slået fra, indtil du slår den til, da det at løse en hændelse kan opdatere dens statussider og underrette deres abonnenter. Hver er en kontakt, der gemmes, så snart du slår den om. Kun Projektejere og Projektadministratorer kan ændre dem; for alle andre er kontakterne låst og siger, hvilken tilladelse de kræver. Tilstande sammenlignes efter deres rækkefølge, så egne tilstande tæller med; advarsler går aldrig baglæns, at genåbne en hændelse genåbner ikke dens advarsler, og en advarsel, der knyttes til en hændelse, som allerede er bekræftet eller løst, bringes i takt, mens den knyttes. At slå en af de to første til overdrager de tilknyttede advarslers tilstande til hændelsen: den, der kan ændre en hændelses tilstand, eller knytte en advarsel til en hændelse, der allerede er bekræftet eller løst, flytter også advarslerne uden at have brug for tilladelse til at redigere advarsler. At slå den tredje til overdrager hændelsens løsning til dens advarsler: den, der løser den sidste af dem, løser hændelsen uden at have brug for tilladelse til at ændre den. [Tilknyttede advarsler](/docs/incidents/linked-alerts) har de fulde regler, også hvorfor det at løse en advarsel, hvis monitor stadig fejler, får monitoren til at åbne en ny.

## Medlemskab af episoder

En hændelse kan være i flere episoder på én gang. **Hændelser → Indstillinger → Felter og arbejdsgang → Medlemskab af episoder** (`/dashboard/{projectId}/incidents/settings/episode-membership`) har én kontakt, **En hændelse kan kun være i én episode**: mens den er slået til, bliver en hændelse, der er i en episode, ikke føjet til nogen anden, hverken fra dashboardet eller via API'et, en arbejdsgang eller en grupperingsregel, før den er taget ud af den episode. Den er slået fra, indtil du slår den til, og gemmes, så snart du slår den om. Kun Projektejere og Projektadministratorer kan ændre den; for alle andre er kontakten låst og siger, hvilken tilladelse den kræver. At slå den til tager ingen hændelse ud af en episode. [Én episode pr. hændelse](/docs/incidents/episodes#én-episode-pr-hændelse) beskriver, hvad hver måde at tilføje på gør, mens den er slået til.

## Vagtpolitik

Det er som standard valgfrit at vælge en vagtpolitik, når en hændelse erklæres. **Hændelser → Indstillinger → Felter og arbejdsgang → Vagtpolitik** (`/dashboard/{projectId}/incidents/settings/on-call-policy`) har én kontakt, **Kræv en vagtpolitik ved erklæring af en hændelse**: når den er slået til, skal alle, der erklærer en åben hændelse i hånden — i dashboardet, Slack eller Microsoft Teams — vælge mindst én vagtpolitik eller bruge en hændelsesskabelon, der allerede angiver en. Den er slået fra, indtil du slår den til, og gemmes med det samme. Kun Projektejere og Projektadministratorer kan ændre den; for alle andre er den låst og viser, hvilken tilladelse der kræves. For at slå den til skal projektet have mindst én aktiv vagtpolitik, og så længe den er slået til, kan den sidste aktive politik ikke slettes eller arkiveres. Hændelser, der allerede starter som anerkendt eller løst, holder vagtpolitik valgfri, og hændelser oprettet af monitorer, regler, arbejdsgange, formularer eller API'et påvirkes ikke. Mens den er slået til, har **Start manuelt erklærede hændelser som bekræftet** ingen effekt, fordi hver åben hændelse erklæret i hånden kalder en vagtpolitik. Via API'et er kontakten projektets `requireOnCallPolicyWhenDeclaringIncident`.

## Dataopbevaring

Løste hændelser bliver, indtil nogen sletter dem, hver med sin tilstandstidslinje, sine noter, sit feed og sine notifikationslogs, så databasen i et travlt projekt bliver ved med at vokse. **Hændelser → Indstillinger → Dataopbevaring** (`/dashboard/{projectId}/incidents/settings/data-retention`) sletter dem, når de har været løst længe nok. Kortet **Løste hændelser** spørger om **Slet efter**: **Aldrig**, som alle projekter starter med, eller en periode fra 30 dage til 3 år. Valget gemmes med det samme, og en periode, der sletter mere end før, beder først om bekræftelse med **Slet gamle hændelser**. Spørgsmålet siger, hvor mange hændelser der forsvinder nu, for eksempel **Dette sletter 4.512 hændelser nu.** eller **Intet er gammelt nok til at blive slettet endnu.**; over 10.000 siger det, at ændringen sletter flere end det.

Hver time slettes hver hændelse, der har været løst i længere tid end det, med alt, hvad der hører til den: tilstandstidslinje, noter, feed, ejere, notifikationslogs og vagtkørsler samt de filer, der er vedhæftet dens noter og dens postmortem. En fil bliver, så længe noget andet stadig bruger den, for eksempel en note på en anden hændelse. Sletter du selv en hændelse, følger de filer med på samme måde. Perioden regnes fra hændelsens seneste tilstandsændring, så en hændelse, der var åben i et år og blev løst i sidste uge, bliver hele perioden. En episode slettes, når den har været løst lige så længe, og ingen af dens hændelser er tilbage. Statussider holder op med at vise slettede hændelser, intet slettet kan gendannes, og hændelsesnumre gives aldrig ud igen. Et projekt med flere års løste hændelser har indhentet det efter nogle få kørsler, én i timen.

Uanset hvor længe siden den blev løst, bliver en hændelse:

- så længe den ikke er løst;
- så længe **Behold hændelser med en fuldført postmortem** er slået til, og dens postmortem er i en af **Postmortem-statusser, der bevarer en hændelse**: **Fuldført**, medmindre du vælger andre. Tilføj dine egne statusser, der betyder, at en postmortem er skrevet, for eksempel en status **Udgivet**; **Ikke nødvendig** bevarer intet, medmindre du tilføjer den. Den kontakt sidder på samme kort, er slået til som standard og beder om bekræftelse, før den slås fra, ligesom når en status tages ud. Så længe den er slået til, bliver en episode med en skrevet postmortem også;
- så længe den er i en episode, der stadig er åben eller blev løst for kortere tid siden end den valgte periode.

Kun Projektejere og Projektadministratorer kan ændre disse indstillinger. I API'et er de projektets `incidentRetentionInDays`, `0` for **Aldrig**, `keepIncidentsWithCompletedPostmortem` og `keepIncidentsInPostmortemStatusIds`, id'erne for de postmortem-statusser, der bevarer en hændelse, tom for statussen **Fuldført**. Advarsler har deres egen indstilling: se [Advarselsregler og indstillinger](/docs/alerts/settings#dataopbevaring).

### En grænse for hele serveren

På en selvhostet server kan en masteradministrator holde alle projekter til en grænse under **Admin-dashboard → Indstillinger → Server → Dataopbevaring**. Kortene **Løste hændelser** og **Løste advarsler** spørger hver om **Behold i højst**, det længste, et projekt beholder dem, også projekter, der står på **Aldrig**, og om **Nye projekter sletter efter**, som et nyt projekt starter med. De starter på **Ingen grænse** og **Aldrig**, så intet ændrer sig, før en masteradministrator vælger en periode, og når en grænse sættes, vises det først, hvor mange projekter den rammer. Under en grænse viser et projekts **Slet efter** den periode, det faktisk beholder hændelser i, med **Aldrig** og de længere perioder låst og en linje som **Din server opbevarer løste hændelser i højst 1 år.** Projektets egen indstilling bevares, så den kommer tilbage, når grænsen fjernes. Så længe et projekt beholder hændelser med en fuldført postmortem, bliver de også under grænsen.

> [!NOTE]
> På en selvhostet installation genbruger PostgreSQL den plads, slettede rækker efterlader, men giver den ikke tilbage til disken. For at gøre databasen mindre efter en stor første oprydning skal du køre `VACUUM FULL` på de største tabeller i et vedligeholdelsesvindue, da den låser hver tabel, mens den skriver den om, eller bruge `pg_repack`, som ikke gør det.

## Regler, der kører, når en hændelse oprettes

**Hændelser → Regler** rummer otte regelmotorer, og **Hændelser → AI → Indstillinger** en mere under **Yderligere indstillinger**: **AI-regler**. De gør alle det samme arbejde — ser på en hændelse i det øjeblik, den oprettes, og handler, hvis den matcher — men de adskiller sig i, hvad de gør, og i hvordan flere matchende regler afgøres. En anden tabel under **Yderligere indstillinger** dér, **Postmortem-regler**, ser i stedet på en hændelse, når den løses: hvilke løste hændelser OneUptime AI skriver et udkast til en postmortem for, og hvilke skabeloner udkastet må følge. Se [Postmortem-analyser](/docs/incidents/postmortems#vælg-hvilke-hændelser-der-får-et-udkast-og-dets-skabelon).

```mermaid title="De regler, en ny hændelse passerer, i rækkefølge"
flowchart TB
    created["Hændelse oprettet"] --> privacy["Privatlivsregler: privat eller ej"]
    privacy --> owner["Ejerregler: tilføj ejere"]
    owner --> label["Etiketregler: tilføj etiketter"]
    label --> oncall["Vagtregler: tilføj politikker"]
    oncall --> runbook["Runbook-regler: start runbooks"]
    runbook --> execute["Vagtpolitikker udføres"]
```

Grupperings-, SLA-, påmindelses- og AI-regler virker også på den nye hændelse, hver for sig: se hver regel nedenfor.

- **Grupperingsregler** — samler beslægtede hændelser i episoder. Reglerne evalueres fra toppen af listen og nedad; træk en regel for at ændre dens plads. Gennemgås i detaljer nedenfor.
- **Vagtregler** — udfører vagtpolitikker for matchende hændelser. Gennemgås i detaljer nedenfor.
- **Ejerregler** — tildeler ejere automatisk.
- **Runbook-regler** — starter et [runbook](/docs/runbooks/index), når en hændelse matcher.
- **AI-regler**, under **AI** → **Indstillinger** — hvilke nye hændelser OneUptime AI undersøger og, mens **Ret nye hændelser automatisk** er slået til, hvilke den retter, og hvordan: med eller uden at spørge først, og de runbooks, OneUptime AI må køre. Uden nogen regel undersøges hver ny hændelse, og den rettes, mens rettelse er slået til. En regel kan også få OneUptime AI til at vente og kun undersøge de hændelser, der stadig er åbne efter så mange minutter. Står en AI-undersøgelse i kø for hændelsen, begynder rettelsen, når den er færdig, med dens analyse ved hånden. Se [AI SRE](/docs/ai/ai-sre).
- **Privatlivsregler** — afgør, om en matchende hændelse er privat.
- **Etiketregler** — sætter etiketter automatisk.
- **SLA-regler** — følger svar- og løsningstider. Reglerne evalueres fra toppen af listen og nedad; træk en regel for at ændre dens plads.
- **Påmindelsesregler** — minder jævnligt en hændelses ejere om den, mens den stadig er åben. Reglerne evalueres fra toppen af listen og nedad, og den første matchende regel vinder; træk en regel for at ændre dens plads. En hændelses regel matches igen, og ventetiden til dens næste påmindelse starter forfra, når dens alvorsgrad eller etiketter ændres, eller dens kontakt **Send påmindelser** slås om. At gemme den alvorsgrad og de etiketter, den allerede har — hver gemning af kortet **Hændelsesdetaljer** sender dem — lader dens næste påmindelse blive, hvor den var. Advarsler virker på samme måde.

> [!IMPORTANT]
> **Betydningen af rækkefølge er ikke ens.** Grupperingsregler, SLA-regler og Reminder Rules evalueres i rækkefølge, og deres lister ordnes ved at trække: en ny regel tilføjes til sidst. Vagtregler gør ikke — hver matchende regel udløses. Gå ikke ud fra, at én model gælder for alle ni.

Siderne **Vagtregler**, **Ejerregler**, **Etiketregler** og **Privatlivsregler** har faner — en fane **Hændelsesregler** og en fane **Episoderegler**, hver med sin egen tabel. Sæt fanen **Hændelsesregler** op, medmindre du specifikt mener episoder. **Grupperingsregler**, **Runbook-regler**, **AI-regler**, **SLA-regler** og **Påmindelsesregler** er enkelte tabeller.

Ejer-, etiket- og privatlivsregler virker kun på hændelser og episoder, der oprettes, efter at reglen findes. For at anvende en af dem på hændelser, der allerede findes, bruger du **Kør nu** på reglens række, på dens egen side eller fra tabellens massehandlinger — se [Kør regler på eksisterende ressourcer](/docs/configuration/run-rules-now). Vagt-, runbook-, AI-, grupperings-, SLA- og påmindelsesregler kan ikke køres på eksisterende hændelser.

**En ny regel starter slået til.** At oprette en regel spørger ikke, om den skal være aktiveret: den starter aktiveret, præcis som en, der oprettes via API'et eller Terraform, og hver anden kontakt på formularen starter, som API'et ville gemme den — **Underret ejere** på en ejerregel er slået til, for eksempel. For at sætte en regel på pause uden at slette den slår du **Aktiveret** fra på dens redigeringsformular; listen viser et grønt mærke **Aktiveret** eller et gråt mærke **Deaktiveret** for hver regel. Grupperingsregler er undtagelsen: deres oprettelsesformular viser kontakten **Aktiveret**, allerede slået til.

**En regel nævner kun dit projekts poster.** De monitorer, etiketter, alvorsgrader, vagtpolitikker, roller og teams, en regel vælger, er dit projekts, og personerne er dets medlemmer — formularens vælgere tilbyder intet andet. Regler, der gemmes via API'et, Terraform eller en arbejdsgang, holdes til det samme: en regel, der nævner en post fra et andet projekt, en post, der ikke findes, eller en, der ikke er medlem af projektet, afvises, og fejlen nævner feltet og id'et. At redigere en regel kontrollerer kun det, redigeringen tilføjer, så en regel, der nævner en, der siden har forladt projektet, stadig kan gemmes. Når en regel kører, tilføjer den kun dit projekts egne teams som ejere og tilkalder kun dit projekts egne vagtpolitikker.

### Når de poster, en regel er begrænset til, slettes

En regel, der er begrænset til bestemte poster, begynder aldrig at gælde for alle poster, fordi de poster slettes. Når den sidste post i en af dens lister slettes, som dens eneste monitor, alvorsgrad eller etiket, eller den eneste runbook, det eneste kodelager eller den eneste MCP-server, en AI-regel må bruge, slår OneUptime reglen fra i samme sletning, uanset hvem eller hvad der sletter. En regel, der beholder en anden post i listen, beholder sin begrænsning, en regel, der med vilje er gemt med en tom liste, forbliver, som den er, og en betingelse, der nævner en slettet post, holder ganske enkelt op med at matche den.

Reglens række viser så **Begrænset til slettede poster** ved siden af dens status: hvilken liste mistede hvilke poster, og hvornår. Dens redigeringsformular siger det samme over det, den gælder for, og revisionsloggen registrerer ændringen som foretaget af den, der slettede posterne. For at bruge reglen igen skal du redigere den for at vælge, hvad den gælder for, og derefter slå den til. At slå den til, som den er, fra listen eller via API'et, afvises, så længe listen er tom; send via API'et listen med i samme opdatering, tom hvis reglen skal gælde for alle poster.

En regel, som en sletning tømte, før OneUptime slog sådanne regler fra, forbliver, som den er: intet skelner den fra en regel, der med vilje er gemt tom. Undtagelsen er en regel, hvis liste stadig indeholder poster, der alle er slettet; opgraderingen slår den fra og markerer den på samme måde. Hvis du har slettet monitorer, etiketter eller alvorsgrader, som regler var begrænset til, så gennemgå de regler, der gælder for alle poster.

## Etiket- og ejerregler for hændelser

**Hændelser → Regler → Etiketregler** sætter etiketter på nye hændelser, der matcher, og **Ejerregler** tilføjer brugere og teams som ejere til dem. **Advarsler → Regler** og **Planlagt vedligeholdelse → Regler** har de samme to sider og virker på samme måde. At oprette en regel tager to trin: **Match**, de betingelser, en hændelse skal opfylde, og derefter **Etiketter** (eller **Ejere**), hvad reglen tilføjer. Dens **Navn** udfyldes ud fra det, du vælger, indtil du selv skriver et navn, og den valgfri **Beskrivelse** (og en ejerregels **Underret ejere**) venter under **Flere felter**. Etiket-, ejer- og privatlivsregler kan også matche på **Monitortype**: en hændelse matcher, når en af dens monitorer er af den type.

**En regel kan nedarve.** Under **Etiketter at tilføje** (eller **Ejere**) rummer det sammenfoldede afsnit **Nedarv etiketter** (eller **Nedarv ejere**) seks kontakter, der også giver etiketterne (eller ejerne) videre fra hændelsens monitorer, værter, Kubernetes-klynger, Docker-værter, Podman-værter og tjenester. En regel, der nedarver, kan lade **Etiketter at tilføje** stå tomt og navngives så efter det, den nedarver fra (_Nedarv etiketter fra: monitorer, værter_); en ny regel, der hverken nævner eller nedarver noget, kan ikke gemmes — hverken fra formularen, API'et eller Terraform. Episoderegler på fanen **Episoderegler** har ingen kontakter til at nedarve. På en ejerregel for hændelser eller advarsler slutter **Nedarv ejere** med **Opretterens team**: af de teams, der står der, bliver hvert team, som personen, der erklærer hændelsen eller opretter advarslen, er med i, også ejer.

En ejerregel for hændelser kan også tilhøre teams: **Ansvarlige teams** under **Flere felter** angiver, hvem der må redigere eller slette reglen – kun medlemmerne af de teams og Projektadministratorer – ikke hvem reglen gør til ejere. Se [Regler, der tilhører teams](/docs/permissions/index#regler-der-tilhører-teams).

**Ældre regler, der ikke tilføjer noget** — gemt, før OneUptime spurgte, hvad de tilføjer — kan stadig omdøbes, slås fra eller slettes, og listen markerer hver med **Tilføjer intet**. [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules) gennemgår formularen trin for trin.

## Grupperingsregler for hændelser

**Hændelser → Regler → Grupperingsregler** (`/dashboard/{projectId}/incidents/settings/grouping-rules`) samler beslægtede hændelser i én episode. Går en database ned, og åbner 20 monitorer hændelser inden for fem minutter, kan en regel lægge alle 20 i én episode, som dit team bekræfter og løser samlet. **Advarsler → Regler → Grupperingsregler** gør det samme for advarsler.

**Start fra en skabelon.** Et projekt uden grupperingsregler ser syv færdige regler i stedet for den tomme liste; når der er regler, åbner **Opret fra skabelon** på kortet de samme syv. **Tilføj regel** gemmer en med et enkelt klik — aktiveret, sidst i listen og gældende for hver ny hændelse. Rediger den bagefter som enhver anden regel.

| Skabelon                                             | Grupperer                                                  | Tidsvindue  |
| ---------------------------------------------------- | ---------------------------------------------------------- | ----------- |
| **Gruppér hændelser fra samme monitor**          | Én episode pr. monitor                                     | 30 minutter |
| **Gruppér hændelser på den samme berørte ressource** | Én episode pr. berørt ressource, også på tværs af monitorer | 30 minutter |
| **Gruppér hændelser, der sker samtidig**             | Én fælles episode, uanset monitor                          | 10 minutter |
| **Gruppér hændelser på forbundne tjenester** | Én episode for tjenester, der kalder hinanden på tjenestekortet | 30 minutter |
| **Gruppér hændelser efter alvorlighed**              | Én episode pr. alvorsgrad                                  | 30 minutter |
| **Gruppér gentagelser af samme hændelse**            | Én episode pr. hændelsestitel, tal og store og små bogstaver ignoreret | 1 time |
| **Saml flappende hændelser** | Én episode pr. monitor med 10 minutters løsningsforsinkelse og 30 minutters genåbningsvindue | 30 minutter |

**Eller besvar to spørgsmål.** **Opret brugerdefineret regel**, eller kortets oprettelsesknap, åbner en formular, der starter som en fungerende regel:

- **Gruppering** — **Gruppér hændelser efter**: **Monitor**, **Berørt ressource**, **Alt samlet**, **Forbundne tjenester**, **Alvorlighed**, **Titel** eller **Brugerdefineret**. Brugerdefineret tilføjer et trin **Gruppér efter** med de syv kontakter bag svarene: **Gruppér efter monitor**, **Gruppér efter hændelsesalvorlighed**, **Gruppér efter hændelsestitel**, **Gruppér efter hændelsesetiketter**, **Gruppér efter monitoretiketter**, **Gruppér efter forbundne tjenester** og **Gruppér efter berørt ressource**. Etiketter grupperer efter deres præcise sæt. **Gruppér kun hændelser, der kommer tæt efter hinanden** er slået til som standard: en hændelse går kun ind i en episode, hvis den kommer inden for tidsvinduet fra episodens forrige hændelse. Slået fra bliver matchende hændelser ved med at gå ind i den åbne episode, indtil den er løst. **Navn** følger svaret, indtil du skriver dit eget, og **Aktiveret** er slået til.
- **Hvilke hændelser** — **Alle hændelser**, som en ny regel starter på, grupperer hver ny hændelse. **Kun hændelser, der opfylder betingelserne** åbner de betingelser, der indsnævrer reglen.

Alt andet, en regel kan gøre, er foldet sammen under **Flere felter** i slutningen af trinnet **Gruppering**, i tre grupper: **Vagt og ejerskab** (de vagtpolitikker, der køres, når reglen åbner en episode, **Episodeejere** og episodens rolletildelinger), **Episodens livscyklus** (vent på flere hændelser, før en episode åbnes — en kontakt med et antal — derefter genåbn nyligt løste episoder, vent før en episode løses, og løs stille episoder — hver en kontakt med sine minutter) og **Detaljer** (reglens beskrivelse, skabelonerne til episodens titel og beskrivelse, visning af episoder på statussider og episodens etiketter). Sammenfoldet nævner overskriften, hvad det rummer, og hver indstilling, en regel bruger, siger, hvad den er sat til — "Vagtpolitikker: 2", "Genåbn nyligt løste episoder: 30 minutter" — så at redigere en regel skjuler aldrig, hvad den gør. At åbne det tilføjer intet trin: **Opret grupperingsregel for hændelser** står på **Hvilke hændelser**, det sidste trin. Advarselsformularen har ingen indstillinger for statussider eller episoderoller.

At genåbne nyligt løste episoder er den eneste måde, hvorpå en episode kan rykke tilbage op på sin liste over tilstande. Når en matchende hændelse kommer inden for det antal minutter, indstillingen er sat til, flytter OneUptime den løste episode tilbage til din oprettelsestilstand og føjer hændelsen til den. Ingen andre kan det: En tilstandsændring for en episode er bundet af rækkefølgen af dine hændelsestilstande, præcis som en hændelses er, hvad enten den kommer fra dashboardet, Slack, Microsoft Teams, API'et eller Terraform (se [Rækkefølgen er en reel begrænsning](/docs/incidents/states-and-severities#rækkefølgen-er-en-reel-begrænsning-ikke-en-visningspræference)). Genåbningen flytter heller ikke episodens hændelser tilbage: De, der allerede er løst, forbliver løst. Grupperingsregler for advarsler genåbner advarselsepisoder på samme måde. En genåbnet episode kører sine vagtpolitikker igen, som en ny gør.

**Hændelser, en regel tilføjer, meldes samlet.** De hændelser, en grupperingsregel føjer til en episode i de 10 sekunder efter, at én kom til, nævnes i én post i episodens feed, dateret til da den første af dem kom til, og den post slås op én gang i episodens Slack- eller Microsoft Teams-kanal. En storm af tusind hændelser er én besked, ikke tusind. Hændelser, du selv tilføjer, eller som tilføjes via API'et eller en arbejdsgang, slås op, i det øjeblik de tilføjes. Grupperingsregler for advarsler melder de advarsler, de tilføjer, på samme måde.

**En ny episodes tilkald kommer først.** Dens regler og tilkald kører med det samme på den server, der åbnede den. Dens Slack- og Microsoft Teams-kanaler og dens besked **Episode oprettet** kører efter dem i et baggrundsjob, og hver worker kører et fast antal af disse jobs ad gangen (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 som standard): i en storm venter de på deres tur i køen, mens tilkald aldrig venter der. En episode, der er løst, før dens job kører, får ingen egen kanal; dens besked **Episode oprettet** går stadig til de kanaler, dine regler nævner. Stopper serveren undervejs (en udrulning eller et nedbrud), overtager jobbet cirka et minut senere. Det kører hvert trin, der ikke blev færdigt, og en politik, der allerede har tilkaldt, tilkalder ikke igen. Advarselsepisoder gør det samme.

**Forbundne tjenester** grupperer hændelser efter [tjenestekortet](/docs/telemetry/topology), som OneUptime tegner ud fra dine traces. En hændelse går ind i en åben episode for reglen, når en af dens tjenester — dem, der er knyttet til den under **Berørte ressourcer**, og dem, der er knyttet til dens monitorer — er, kalder eller kaldes af en tjeneste for en hændelse, der allerede er i den, så hændelserne fra én fejl, der breder sig til dem, der kalder den, deler én episode. Forbundet betyder ét kald væk: to tjenester, der kun kalder den samme database eller eksterne API, er ikke forbundne. En hændelse uden tjeneste grupperes efter sin første monitor. Listens kolonne **Gruppering** siger "Hændelser på forbundne tjenester deler én episode". Via API'et og Terraform hedder det `groupByConnectedServices`, også på grupperingsregler for advarsler.

**Vent på flere hændelser** holder en enkelt hændelse ude af en episode. Det er slået fra, indtil du slår det til, og spørger så, hvor mange: **Åbn en episode, når 3 matchende hændelser er i gang**, fra 2 til 100. Mens det er slået til, åbner en hændelse, der ikke finder nogen åben episode fra sin gruppe at gå ind i og ingen løst episode at genåbne, ikke en episode: Den venter alene og tilkalder kun via sine egne vagtpolitikker, ligesom en hændelse, som ingen regel matcher. Når så mange hændelser fra gruppen er i gang, den ankommende medregnet, åbner reglen én episode med hver hændelse, der ventede, og den, der kom sidst. Episoden tager sin titel, monitor og alvorsgrad fra den første af dem og stiger til den mest alvorlige, og hændelserne efter dem går ind i den som normalt. Kun hændelser, der stadig er i gang, tæller, så en monitor, der bliver ved med at fejle og komme sig, åbner aldrig en episode af sig selv, og mens **Gruppér kun hændelser, der kommer tæt efter hinanden** er slået til, skal de også være kommet inden for dets vindue fra hinanden. Kombinér det med **Alt samlet** for kun at åbne en episode ved et nedbrud, der udløser flere monitorer på én gang. Det virker med hvert svar på **Gruppér hændelser efter**: Med **Titel** får et problem en episode, når det udløses igen, mens det første stadig er åbent. Listens kolonne **Gruppering** siger "Åbner en episode, når 3 matchende hændelser er i gang". Via API'et og Terraform hedder det `enableMinimumIncidentCount` og `minimumIncidentCount`, og på en grupperingsregel for advarsler `enableMinimumAlertCount` og `minimumAlertCount`.

> [!WARNING]
> En hændelse, der venter, tilkalder kun via sine egne vagtpolitikker. Hvis reglens **Vagtpolitikker** er de eneste, der tilkalder for disse hændelser, tilkalder en enkelt hændelse ingen, indtil nok af dem er i gang.

Listens kolonne **Gruppering** siger, hvad hver regel gør — "Én episode pr. overvågning", "Nye hændelser kommer med, så længe de kommer inden for 30 minutter efter den forrige" — med en bemærkning for hver livscyklusindstilling, der er slået til, for de vagtpolitikker, den kører, og for visning af episoder på statussider. **Matchkriterier** viser, hvilke hændelser den gælder for, og **Status**, om den er slået til.

**Episodeejere** er én vælger til personer og teams, åbnet med **Tilføj ejer**. Hver, du vælger, bliver ejer af hver episode, reglen åbner: vist på episodens side **Ejere** og underrettet som enhver anden ejer. De er på plads, før Slack og Microsoft Teams hører om episoden, så en notifikationsregel, der spørger, hvem der ejer en episode, slår dens oprettelsesbesked op. Kun dit projekts teams og medlemmer kan vælges, og API'et afviser en regel, der nævner et team fra et andet projekt eller en, der ikke er medlem. En, der forlader projektet senere, springes over, og en, hvis invitation stadig afventer, bliver ejer af de episoder, der åbnes, efter at vedkommende er blevet medlem. Ejere gælder for episoder, reglen åbner, efter du har gemt; episoder, den åbnede før, beholder de ejere, de har.

:::details Regler, der er gemt med en standardtildelt
Regler, der blev gemt, før formularen spurgte om ejere, kan stadig have et standardteam og en standardbruger, som formularen tidligere spurgte om som Default Assign To Team og Default Assign To User. Intet i OneUptime viste den standardtildelte, så den gjorde ingen ansvarlig. At redigere sådan en regel siger det på den sammenfoldede overskrift **Flere felter** — **Standardtildelt** og en sætning under den, der beder dig afklare det — og at åbne foldningen viser en linje **Standardtildelt** under **Episodeejere**, der nævner dem: **Tilføj som ejere** gør dem til ejere af de episoder, reglen åbner fra da af, og **Fjern** dropper den gamle indstilling. Begge træder i kraft, når du gemmer. Indtil nogen gør det, beholder reglen den: API'et returnerer den stadig som `defaultAssignToUser` og `defaultAssignToTeam`, og hver ny episode bærer den stadig som `assignedToUser` og `assignedToTeam`, så længe den nævner et medlem og et af dit projekts teams, men den gør ingen til ejer og sender ingen en notifikation.
:::

## Vagtregler for hændelser

**Hændelser → Regler → Vagtregler** (`/dashboard/{projectId}/incidents/settings/on-call-rules`) er dér, du gør tilkaldelse automatisk. Kortet, **Hændelsesvagtregler**, siger, hvad de gør: tilkalder automatisk via vagtpolitikker for hændelser, der matcher, enten til at håndtere dem eller som observatører, der holdes orienteret. Siden har to faner: **Hændelsesregler** og **Episoderegler**.

Oprettelsesformularen har to trin:

:::steps
1. **Match** — **Alle hændelser**, som en ny regel starter på, eller **Kun hændelser, der opfylder betingelserne**, som åbner reglens betingelser. Hver betingelse vælger et kriterium — **Monitorer**, **Alvorlighedsgrader for hændelser**, **Hændelsesetiketter**, **Monitoretiketter**, **Hændelsestitel**, **Hændelsesbeskrivelse**, **Monitornavn** eller **Monitorbeskrivelse** — en operator og en værdi og læses som en sætning: "Hvis **Hændelsestitel** indeholder `database`", "Og **Monitoretiketter** har en af _Production_".
2. **Vagtpolitikker** — de politikker, denne regel tilkalder, og reglens **Navn**, udfyldt ud fra dem ("Tilkald Platform on-call"), indtil du skriver dit eget; dens **Beskrivelse** venter under **Flere felter**. Reglen starter aktiveret; dens redigeringsformular tilføjer kontakten **Aktiveret**, og listen viser et grønt mærke **Aktiveret** eller et gråt mærke **Deaktiveret** pr. regel.
:::

En regel tilkalder, så snart en hændelse matcher den. For at lade den vente på arbejdstiden i stedet, svarer du **Kun i arbejdstiden** på **Hvornår skal denne regel tilkalde?** under **Flere felter**. **Arbejdstid** starter som mandag til fredag, 09:00 til 17:00, i din egen tidszone: vælg andre dage, et andet **Starttidspunkt** eller **Sluttidspunkt** eller en anden **Tidszone**, og en sætning under valget fortæller, hvad der sker. På listen viser reglen sin arbejdstid under navnet. En hændelse, der matcher uden for de tider, får en kørsel, der venter, som **Venter**, og ikke tilkalder nogen; når arbejdstiden begynder, tilkalder politikken sin første eskaleringsregel og eskalerer som normalt. Bliver hændelsen bekræftet eller løst først, bliver ingen tilkaldt. Ændrer hændelsen sig, mens den venter, så den nu matcher en regel, der tilkalder med det samme, for eksempel fordi dens alvorlighed hæves, begynder kørslen at tilkalde straks, og hændelsens feed fortæller hvorfor.

Arbejdstiden kan også udelade et teams helligdage: vælg en helligdagskalender under **Helligdage**, nedenfor tiderne (se [Vagtplaner](/docs/on-call/schedules)), så venter en hændelse, der matcher på en af dens helligdage, på den næste arbejdsdag. Med arbejdstid mandag til fredag, 08:00 til 16:00, i Europe/Copenhagen og en kalender med 25. december venter en hændelse kl. 17:00 torsdag den 24. december, og tilkaldelsen starter kl. 08:00 mandag den 28. december. På listen siger reglen under navnet, at den ikke tilkalder på helligdage. Via API'et er kalenderen reglens `workingHoursHolidayCalendarId`.

Arbejdstid, der skrives med API'et, Terraform eller MCP-serveren, ligger på de dage, den nævner: hvert ugentligt tidsrums `startTime` og `endTime` skal falde på dets `startDay` og `endDay` i reglens `workingHoursTimezone`, ellers afvises skrivningen med en `400`, der nævner tidsrummet og giver et tidspunkt på den nævnte dag, der kan sendes. En dag, der udelades, udfyldes ud fra tiden, og en ny `workingHoursTimezone`, der skrives uden arbejdstiden, beholder arbejdstiden på sit ur, som formularen gør. En opgradering af OneUptime flyttede hvert gemt tidsrum, hvis tider faldt på en anden dag end den, det nævnte, og ikke på den dag i nogen tidszone, over på den dag, det nævner, på samme klokkeslæt, og sagde det i feedet for hver vagtpolitik, reglen tilkalder. Et tidsrum, som en tidszone kunne forklare, forblev uændret, så det tilkalder som hidtil: reglen viser **Arbejdstid at tjekke** under navnet, og dens formular fortæller, hvad tidsrummet blev gemt som. Vælg de dage, du mener, og gem derefter reglen. Det samme gælder regler for advarsler, advarselsepisoder og hændelsesepisoder.

En regel tilkalder sine politikkers personer for at håndtere hændelsen: Den, der bekræfter tilkaldelsen, bekræfter hændelsen. For at holde et team orienteret, mens et andet håndterer den, for eksempel et tilsynsteam, der skal høre om hver kritisk hændelse, svarer du **Observatører** på **Tilkald personerne i disse politikker som** under **Flere felter**. Deres tilkaldelse siger, at de er observatører, og bekræfter de den, siger det kun, at de har set den: Hændelsen bliver ikke bekræftet, ingen andres tilkaldelse stopper, og ingen bliver dens Hændelsesleder. Deres tilkaldelse fortsætter, indtil en af dem svarer, eller hændelsen er løst, og en Slack- eller Microsoft Teams-regel, der inviterer vagthavende til hændelsens kanal, udelader dem. På listen siger reglen under sit navn, at den tilkalder som observatører. En politik, som én matchende regel tilkalder til at håndtere hændelsen og en anden som observatører, tilkalder til at håndtere den.

Regler kører, når en hændelse oprettes, og igen, hver gang dens alvorlighed eller etiketter ændres, mens den er åben. Hæves den til en alvorlighed, som en regel matcher, eller får den en etiket, som en regel matcher, tilkalder den regels politikker med det samme, til at håndtere hændelsen eller som observatører, og hændelsens feed fortæller, at reglen nu matcher den, og hvorfor. En politik, der allerede har tilkaldt om hændelsen, tilkalder ikke igen, medmindre den tilkaldte som observatører og nu skal håndtere den. Intet bliver gjort om, når hændelsen ikke længere matcher, og en ændret titel, beskrivelse eller monitor kører ikke reglerne igen.

En regel kan tilhøre teams. **Ansvarlige teams** under **Flere felter** forbeholder den de teams, du vælger: kun deres medlemmer og Projektadministratorer kan redigere eller slette den, og alle andre, der kan se regler, ser den skrivebeskyttet. En regel, som intet team ejer, kan ændres af alle, der må redigere vagtregler, og episoderegler kan også tilhøre teams. Se [Regler, der tilhører teams](/docs/permissions/index#regler-der-tilhører-teams).

### Sådan afgøres matchning

De regler, siden selv kommer med, er værd at gøre til dine egne:

- Med to eller flere betingelser vælger du **Alle skal matche** (hver betingelse skal være sand) eller **Én skal matche** (én er nok). En regel uden betingelser matcher hver hændelse.
- Et listekriterium — **Monitorer**, **Alvorlighedsgrader for hændelser**, **Hændelsesetiketter**, **Monitoretiketter** — bruger **Har en af**, **Har alle** eller **Har ingen af** de værdier, du vælger.
- Et tekstkriterium — hændelsens titel og beskrivelse, dens monitorers navne og beskrivelser — bruger **Indeholder**, **Indeholder ikke**, **Er lig med**, **Er ikke lig med**, **Starter med** eller **Slutter med**, uden hensyn til store og små bogstaver, eller **Matcher mønster** / **Matcher ikke mønster** til et regulært udtryk uden forskel på store og små bogstaver eller et jokertegn `*`. En ny tekstbetingelse starter på **Indeholder**.
- **Alle matchende regler udløses.** Der er ingen prioritet og ingen kortslutning.
- Det sæt politikker, der faktisk udføres, er foreningen af hver matchende regels politikker plus enhver politik, der er knyttet til hændelsen i hånden eller af en skabelon, uden dubletter, så hver politik kører højst én gang. Når to matchende regler tilkalder den samme politik, tilkalder den, så snart en af dem tillader det: med det samme vinder over arbejdstiden.

> [!NOTE]
> Alvorsgraden er et matchkriterium her og ingen andre steder. Der er intet vagtfelt på en hændelsesalvorsgrad — at vælge "Kritisk hændelse" tilkalder ikke i sig selv nogen. Vil du have, at alvorsgraden styrer tilkaldelsen, så skriv en vagtregel, der matcher på den.

## Knyt vagtpolitikker direkte

Regler er ikke den eneste vej. Hver hændelse har sin egen liste over vagtpolitikker, der vises som feltet **Vagtpolitik** på trinnet **Vagt og roller** i erklæringsguiden og på trinnet **Vagt** i en hændelsesskabelon. Feltets beskrivelse siger, hvornår der tilkaldes: så snart hændelsen er erklæret.

Når en hændelse oprettes, kører OneUptime etiketreglerne, derefter vagtreglerne (som fletter deres matchende politikker ind i hændelsens liste), derefter runbook-reglerne — og er den resulterende liste ikke tom, udføres hver politik i den. Udførelserne kører parallelt og afgøres uafhængigt, så fejler én politik, stopper det ikke de andre. Hver udførelse mærkes med den hændelse, der udløste den, og med notifikationsbegivenhedstypen for en oprettet hændelse.

For at se, hvad der skete, åbner du hændelsen og vælger **Vagtudførelser** i dens sidemenu (`/dashboard/{projectId}/incidents/{incidentId}/on-call-policy-execution-logs`).

## Styr hændelser fra arbejdsgange

Arbejdsgangsudløsere for hændelser er ikke håndskrevne — OneUptime genererer dem ud fra datamodellerne, så hver model i hændelsesfamilien får komponenterne **Ved oprettelse: X**, **Ved opdatering: X**, **Ved oprettelse eller opdatering: X** og **Ved sletning: X**, navngivet efter modellens navn i ental. De vigtigste er **Ved oprettelse: Hændelse**, **Ved opdatering: Hændelse**, **Ved oprettelse eller opdatering: Hændelse** og **Ved sletning: Hændelse**. Du finder dem i panelet **Tilføj udløser** på `/dashboard/{projectId}/workflows` under **OneUptime-ressourcer** → **Hændelse**; de to første står også under **Populære**.

Den samme generering giver dig udløsere til selve konfigurationen: **Ved oprettelse: Hændelsesstatus**, **Ved opdatering: Hændelsesalvor**, **Ved oprettelse: Hændelsesskabelon**, **Ved oprettelse: Noteskabelon for hændelser**, **Ved oprettelse: Tilstandstidslinje for hændelse**, **Ved oprettelse: Offentlig hændelsesnote**, **Ved oprettelse: Intern hændelsesnote**, **Ved oprettelse: Vagtregel for hændelser**, **Ved oprettelse: Hændelsesrolle**, **Ved oprettelse: Hændelsesmedlem** og flere. Hver model får også tilsvarende handlingskomponenter — **Find Hændelse (én post)**, **Opret Hændelse (én post)**, **Opdater Hændelse (én post)**, **Slet Hændelse (én post)** og deres modstykker for mange rækker — så en udløser og en handling med lignende navne står side om side i samme kategori. **Ved oprettelse: Hændelse** starter en arbejdsgang; **Opret Hændelse (én post)** åbner en hændelse.

Et par detaljer, der betyder noget, når du forbinder dem:

- **Ved opdatering: X** tager et valgfrit argument **Felter, der holdes øje med**, der indsnævrer udløseren til opdateringer, der ændrer bestemte felter, uanset hvad de ændres til: en kontakt, der slås fra, eller et felt, der ryddes, tæller også. Et felt, der gemmes med den værdi, det allerede har, er ikke en ændring, så en redigeringsformular, der sender det tilbage ved hver gemning, vækker ikke arbejdsgangen. Lad det stå tomt for at udløse ved enhver ændring. Kommer en opdatering ind uden en optegnelse over, hvilke felter der ændrede sig, springes filteret over, og arbejdsgangen kører alligevel.
- **Ved oprettelse eller opdatering: X** kører én gang for hver ny post og én gang for hver opdatering, som dens egne **Felter, der holdes øje med** lukker igennem, så én arbejdsgang klarer begge dele. Ud over posten sender den `what-happened` videre: `created` eller `updated`.
- **Ved oprettelse: X**, **Ved opdatering: X** og **Ved oprettelse eller opdatering: X** tager et påkrævet argument **Felter, der sendes videre**; **Ved sletning: X** tager ingen argumenter.
- Alle fire har en enkelt udgangsport **Succes**, og hver accepterer et ID-argument, så du kan køre arbejdsgangen i hånden mod én post.
- Navnene kommer fra modellens navn i ental, ikke fra dens tabelnavn — derfor ser du **Ved oprettelse: Ejer-team for hændelse** og **Ved oprettelse: Ejer-bruger for hændelse** i stedet for navne i tabelform.
- Der er ingen udløsere for definitioner af brugerdefinerede hændelsesfelter. Den model er det eneste medlem af hændelsesfamilien, hvor arbejdsgange er slået fra.

For at bygge resten af arbejdsgangen, se [Opret en arbejdsgang](/docs/workflows/authoring) og [Arbejdsgangsvariabler](/docs/workflows/variables).

## Hvad du kan læse bagefter

:::cards
- [Opret en hændelse](/docs/incidents/declaring-incidents): Hvor skabeloner, brugerdefinerede felter og roller dukker op, mens du erklærer.
- [Hændelsestilstande og alvorsgrader](/docs/incidents/states-and-severities): Indstillingssiderne for tilstande og alvorsgrader, og hvad flagene gør.
- [Tilknyttede advarsler](/docs/incidents/linked-alerts): Hvad kontakterne for tilknyttede advarsler gør ved en hændelses advarsler.
- [Arbejdsgange – Oversigt](/docs/workflows/index): Automatisér oven på hændelsesudløserne.
:::
