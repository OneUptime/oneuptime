# Projektindstillinger

Projektindstillinger rummer det, der gælder for hele projektet: navnet, de værktøjer, det er forbundet til, nøglerne, hvordan folk logger ind, faktureringen og revisionssporet. Det meste sætter du op én gang og vender sjældent tilbage til. Denne side er et kort over det og dækker de indstillinger, der ikke har en side for sig selv: projektets detaljer, etiketter og sletning af projektet.

:::cards
- [Find en indstilling](#find-en-indstilling): Hvad hvert afsnit i sidemenuen rummer.
- [Projektets detaljer](#projektets-detaljer): Navnet, ID'et og supportadgang.
- [Unikke navne](#unikke-navne): Om to poster af samme slags må dele et navn.
- [Produkter](#produkter): De produkter, dette projekt viser, og dem, det skjuler.
- [Etiketter](#etiketter): Mærker til ressourcer, tilladelser og regler.
- [Slet projektet](#slet-projektet): Hvad det kræver, og hvad der forsvinder med det.
:::

## Åbn projektindstillinger

Gå til **Produkter → Indstillinger → Projektindstillinger**. Sidemenuen grupperer siderne i afsnit, og kun **Grundlæggende** er åbent fra start: klik på et afsnits titel for at åbne det. Et afsnit åbner af sig selv på enhver side i det.

```mermaid title="Hvad projektindstillinger rummer"
flowchart LR
    settings["Projektindstillinger"] --> project["Projektet: detaljer,<br/>etiketter, importer"]
    settings --> connect["Det, det forbinder til:<br/>chat, telemetri, AI"]
    settings --> access["Hvem der kommer ind:<br/>nøgler, domæner, login"]
    settings --> records["Penge og spor:<br/>fakturering, revision"]
```

## Før du går i gang

- **En rolle, der må ændre projektet.** Projektejere og Projektadministratorer ændrer de fleste af disse indstillinger. Fakturering, notifikationskanaler og sletning af projektet kræver mere, som hvert afsnit siger.
- **I OneUptime Cloud: den plan, der omfatter en indstilling.** Nogle indstillinger kræver en plan: se [Indstillinger, der kræver en plan](/docs/configuration/billing#indstillinger-der-kræver-en-plan).

## Find en indstilling

| Afsnit | Sider | Hvor du læser mere |
| --- | --- | --- |
| **Grundlæggende** | **Projekt**, **Produkter**, **Etiketter**, **Forbind datakilder**, **Onboarding af medlemmer** | [Projektets detaljer](#projektets-detaljer), [Unikke navne](#unikke-navne), [Produkter](#produkter), [Etiketter](#etiketter) |
| **Arbejdsområde** | **Slack**, **Microsoft Teams**, **Mattermost**, **Matrix**, **Meddelelse Regler**, **Videoopkald** | [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams), [Mattermost](/docs/workspace-connections/mattermost), [Matrix](/docs/workspace-connections/matrix), [Videoopkald](/docs/workspace-connections/video-calls) |
| **Telemetri og APM** | **Indtagelsesnøgler**, **Dataopbevaring**, **Privatliv og rensning**, **Forbrug** | [Indtagelsesnøgler](/docs/telemetry/ingestion-keys), [Dataopbevaring](/docs/telemetry/data-retention), [Drop-filtre og scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules), [Telemetriforbrug](/docs/telemetry/usage) |
| **Notifikationer** | **Notifikationskanaler**, **Notifikationslogs**, **Mobilapps** | [Notifikationer](#notifikationer) |
| **AI** | **AI-funktioner**, **LLM-udbydere**, **AI-kreditter**, **MCP-server**, **Eksterne MCP-servere**, **AI-resultater**, **AI-aktivitet** | [LLM-udbydere](/docs/ai/llm-provider), [Eksterne MCP-servere](/docs/ai/external-mcp-servers), [MCP-server](/docs/ai/mcp-server), [AI SRE](/docs/ai/ai-sre#omkostningsstyring) |
| **Avanceret** | **Domæner**, **API-nøgler**, **Importér fra et andet værktøj** | [Egne domæner](/docs/status-pages/branding-and-domains#brugerdefinerede-domæner), [API-nøgler](/docs/permissions/index#api-nøgler), [Skift fra Opsgenie](/docs/moving-to-oneuptime/opsgenie) og de andre flyttevejledninger |
| **Fakturering og fakturaer** | **Fakturering**, **Fakturaer** | [Fakturering og forbrug](/docs/configuration/billing) |
| **Sikkerhed** | **SSO**, **SCIM**, **Auditlogs** | [SSO](/docs/identity/sso), [SCIM](/docs/identity/scim), [Auditlogs](/docs/configuration/audit-logs), [Eksport af auditlog](/docs/configuration/audit-log-export) |
| **Farezone** | **Slet projekt** | [Slet projektet](#slet-projektet) |

**Fakturering og fakturaer** og **AI-kreditter** findes kun i OneUptime Cloud: en selvhostet installation har ingen fakturering.

## Projektets detaljer

**Projektindstillinger → Grundlæggende → Projekt** rummer projektets kort: **Projektdetaljer**, **Unikke navne** og, i OneUptime Cloud, **Kundesupportadgang**.

**Projektdetaljer** viser projektets navn og ID:

- **Projektnavn**: klik på **Rediger Projekt** for at omdøbe projektet. Et navn har mindst 2 tegn. Omdøbning kræver en Projektejer eller tilladelse til at redigere projektet eller administrere fakturering.
- **Projekt-ID**: kopiér det til API'et, CLI'en og Terraform, eller når du skriver til support.
- **Data Residency**: i OneUptime Cloud, hvor dit projekts data skal ligge, når OneUptime har registreret det. Kun OneUptime angiver det.

**Kundesupportadgang** afgør i OneUptime Cloud, om OneUptimes supportteam må åbne projektet. Slå **Giv OneUptime-support adgang til dette projekt** til, når du vil have hjælp: OneUptime spørger først, fordi support så kan se og ændre alt i projektet, og du klikker på **Giv support adgang**. Slå det fra, når de er færdige: det gemmes med det samme. Projektejere og Projektadministratorer ændrer det.

## Unikke navne

**Unikke navne**, under **Projektindstillinger → Grundlæggende → Projekt**, afgør, om to poster af samme slags må dele et navn i projektet. Så længe **Kræv unikke navne** er slået til, afviser OneUptime et navn, som en anden post af samme slags allerede har, uanset om det skrives her, sendes via API'et eller angives i Terraform, og uanset store og små bogstaver og mellemrum: `API Health Check` og `api health check` er ét navn. Kontakten gemmer, når du slår den om. Projektejere og Projektadministratorer ændrer det.

Den er slået til i et nyt projekt. Et projekt, der fandtes i forvejen, beholder den slået fra, fordi projektets API-klienter og Terraform-konfigurationer kan regne med navne, der gentager sig: slå den til, når du er klar.

Under kontakten viser kortet hvert navn, projektet allerede har mere end én gang, slags for slags, med et link til hver post og den dag, den blev oprettet. Et OpenStack-budget åbner på sin clouds side **Forbrug**, og en opsummering for et arbejdsområde på fanen **Oversigt** på dens Slack-, Microsoft Teams-, Mattermost- eller Matrix-side. AI-agenter har ingen side i dashboardet, så kortet nævner dem uden et link og siger det. At slå kontakten til afviser intet, der allerede findes: de poster virker fortsat, indtil nogen omdøber dem, og kun en ny post eller en omdøbning skal have sit eget navn. At gemme en post med dens eget navn igen, uanset store og små bogstaver, er ingen omdøbning.

Listen for hver slags markerer også de poster, med **Samme navn som en anden post af typen monitor** (eller skabelon, nøgle og så videre) og den dag, hver blev oprettet, og siger over listen, hvor mange der er. En liste markerer kun de poster, du kan åbne.

Uanset hvad kontakten siger, advarer en formular, mens du skriver et navn, som en anden post af samme slags allerede har, og linker til den post. Så længe kontakten er slået til, siger advarslen også, at det ville blive afvist at gemme.

Kontakten gælder de slags, du navngiver og vælger efter navn: monitorer, monitorgrupper, sonder, SLO'er, skabelonerne til hændelser, advarsler, vedligeholdelse og statussider, API-nøgler, indtagelsesnøgler, brugerdefinerede roller, LLM-udbydere, pipelines, budgetter og forbindelser. Begivenheder og registreringer af noget, der skete, gentager deres navne med vilje og er udeladt: hændelser, advarsler, episoder, vedligeholdelseshændelser og meddelelser på statussider, og det samme gælder det, OneUptime opdager, såsom værter og pods. Teams, mærkater, vagtpolitikker, vagtplaner, statussider, arbejdsgange og nogle andre slags har et navn for sig i hvert projekt, uanset hvad kontakten siger.

Når OneUptime navngiver en post for dig, såsom en monitor lavet ud fra en anbefaling eller en importeret, og navnet er taget, tilføjer det et tal i stedet for at afvise det: `API Health Check 2`.

## Produkter

**Projektindstillinger → Grundlæggende → Produkter** vælger de produkter, dette projekt viser i menuen **Produkter**, på Hjem og i Søgs liste. Hvert produkt har en kontakt, der gemmer, når du slår den om: slået til viser den produktet. Brugere, Teams og Projektindstillinger vises altid, og **Vis alle produkter** viser dem alle igen.

Et skjult produkt er ikke slået fra. Det flytter ned under **Flere produkter**, den sidste række i menuen **Produkter**: Søgning finder det stadig, dets sider og API virker fortsat, og dets data bliver ved med at komme. Den, der har fastgjort det, beholder sin fastgørelse.

På en selv-hostet server kan en masteradministrator også slå et produkt fra for alle projekter under **Indstillinger → Produkter** i Admin Dashboard (se [Kør kun det, du har brug for](/docs/installation/docker-compose#kør-kun-det-du-har-brug-for)). Sådan et produkt har ingen kontakt her: Der står **Slået fra på denne server** sammen med, hvem der kan slå det til.

Hvert produkt vises, indtil nogen skjuler det her. Intet produkt skjules af sig selv: det, en Projektejer eller Projektadministrator sagde på Hjem, at projektet skal bruges til, sætter kun de første trin op der, og et produkt, der ikke er sat op endnu, bliver på sin plads i menuen.

Hvert produkt siger, hvad det er for dette projekt: **I brug**, **Ikke sat op** eller, i OneUptime Cloud, det abonnement, det kræver. Når et skjult produkt begynder at modtage data, siger Hjem det til Projektejere og Projektadministratorer og tilbyder **Vis det** eller **Hold skjult**.

Projektejere, Projektadministratorer og alle, der må redigere projektet, ændrer den; alle andre i projektet kan se den.

Under **Monitorer** føjer kontakten **Monitorgrupper** monitorgrupper til menuen Monitorer. Den er slået fra i et nyt projekt og gemmes, når du slår den om, og at slå den fra sletter ingen gruppe. At ændre den kræver rollen Projektejer, eller en brugerdefineret rolle med tilladelsen Edit Project eller Manage Billing. Se [Monitorgrupper](/docs/monitor/monitor-groups).

## Etiketter

Etiketter er mærker, du sætter på monitorer, hændelser, statussider og andre ressourcer. De filtrerer og grupperer lister, og de begrænser, hvor langt et teams tilladelser og projektets regler rækker.

:::steps
### Åbn etiketter

Gå til **Projektindstillinger → Grundlæggende → Etiketter**.

### Opret en etiket

Klik på **Opret Mærkat**. Giv den et **Navn** og, hvis du vil, en **Beskrivelse**. **Mærkatfarve** er allerede valgt, en farve ingen etiket på siden bruger endnu: vælg en anden, hvis du foretrækker det. Klik på **Opret Mærkat** for at gemme den.
:::

I OneUptime Cloud kræver det Growth-planen at oprette og ændre etiketter. Se [Etiketter](/docs/permissions/index#labels) for, hvordan etiketter begrænser tilladelser, og [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules) for at sætte etiketter på ressourcer, når de oprettes.

I en liste vises en posts etiketter under hinanden; er der flere end fire, vises de første tre med et link til resten. Overalt hvor etiketter står opført (i lister, på en posts side og i hver etiketvælger), står de i naturlig rækkefølge: etiketter, hvis navn begynder med et tal, kommer først, i rækkefølge efter tallet (`2. Team` før `10. Owner`), derefter de øvrige alfabetisk, uanset store og små bogstaver. Vil du bestemme rækkefølgen af dine etiketter, så begynd deres navne med et tal, som `1. Category` og `2. Subcategory`.

### Arkiver en etiket

For at udfase en etiket skal du arkivere den fra rækkens menu **⋯** i stedet for at slette den. Alt, der har etiketten, beholder den, og du kan stadig filtrere efter den, men ingen kan tilføje den til noget igen: Hver etiketvælger udelader den, og API'et, Terraform og MCP afviser den. Dialogen viser de regler og tilladelser, der er sat op til at bruge etiketten, og som bliver ved med at bruge den, indtil du ændrer dem. Arkiverede etiketter vises for sig, i den sammenfoldede sektion **Arkiverede etiketter**, hvor **Fjern fra arkivet** sætter en tilbage. **Slet** viser først alt, som etiketten ville blive fjernet fra, og tilbyder **Arkiver i stedet**.

**Bruges af**, i menuen på en mærkats række, tæller posterne af hver slags, der har mærkaten, og åbner dem en side ad gangen. Poster, du ikke må åbne, tælles, men nævnes ikke.

En etiket, der har samme navn som en anden etiket fra dengang, navne ikke behøvede at være forskellige, markeres med **Samme navn som en anden etiket**, og listen viser, hvor mange der er: sammenlign med **Bruges af**, hvor hver af dem bruges, og omdøb så den ene med **Omdøb** i dens række.

## Notifikationer

**Projektindstillinger → Notifikationer** rummer, hvordan projektet sender notifikationer:

- **Notifikationskanaler**: kortet **Notifikationskanaler** slår SMS, telefonopkald, WhatsApp og Telegram til eller fra for projektet. Alle fire er slået fra fra start. En Projektejer, en **Faktureringsadministrator** eller en med **Manage Billing** slår dem til. Siden rummer også, sammenklappet under **Yderligere indstillinger**, hvordan medlemmer tilkaldes som standard, i **Standardrækkefølge for nye medlemmer** og **Telefon for folk på vagt** (se [Standardrækkefølgen](/docs/notifications/on-call-rules#standardrækkefølgen)), om vagtopkald skelner telefonsvareren fra en person, i **Telefonsvarer ved vagtopkald** (se [Telefonsvarer ved vagtopkald](/docs/self-hosted/twilio-integration#telefonsvarer-ved-vagtopkald)), hvad vagtopkald siger i stedet for titlen, i **Besked til opkald** (se [Hvad et opkald siger](/docs/notifications/on-call-rules#hvad-et-opkald-siger)), projektets egne mailservere i **Brugerdefinerede SMTP-konfigurationer** (se [SMTP](/docs/emails/smtp)) og dets egen Twilio-konto (se [Twilio-integration](/docs/self-hosted/twilio-integration)). I OneUptime Cloud rummer den saldoen, som disse beskeder betales fra: se [Forudbetalte saldi](/docs/configuration/billing#forudbetalte-saldi).
- **Notifikationslogs**: hver notifikation, projektet har sendt, med én fane pr. kanal: **E-mail**, **SMS**, **WhatsApp**, **Telegram**, **Webhook**, **Opkald**, **Push** og **Arbejdsområde**. Fanen **Webhook** beholder kun skemaet og værten i hver adresse: resten er webhookens hemmelighed. Hvad hver status betyder: [Notifikationslogs](/docs/notifications/notification-logs).
- **Mobilapps**: hvor du får apps til iOS og Android. Se [Apps – Oversigt](/docs/mobile-desktop-apps/index).

## Slet projektet

At slette et projekt sletter alt i det, for alle medlemmer: monitorer, hændelser, statussider og vagtopsætning med det samme, telemetrien inden for et døgn. Intet bringer det tilbage.

:::steps
### Åbn farezonen

Gå til **Projektindstillinger → Farezone → Slet projekt**.

### Klik på Slet Projekt

Klik på **Slet Projekt**. En dialog beder dig bekræfte.

### Skriv projektets navn

Skriv navnet præcis, som det er. **Slet Projekt** forbliver låst, indtil du gør det. I OneUptime Cloud spørger dialogen også, hvorfor du forlader os: svaret er valgfrit.

### Bekræft

Klik på **Slet Projekt**. OneUptime sletter projektet og tager dig ud af det.
:::

> [!CAUTION]
> Sletning af projektet kan ikke fortrydes. Det kræver en Projektejer eller tilladelse til at slette projektet.

I OneUptime Cloud opsiger du et projekts plan ved at slette projektet: faktureringen stopper, når projektet er slettet. Et projekt, der faktureres via en cloud-markedsplads, får en sidste opkrævning for sit forbrug, og købet på markedspladsen forbliver aktivt, indtil du opsiger det dér.

## Fejlfinding

:::details Et afsnit i sidemenuen ser ud til at mangle
Alle afsnit undtagen **Grundlæggende** er foldet sammen fra start. Klik på afsnittets titel for at åbne det. På en selvhostet installation findes hverken afsnittet **Fakturering og fakturaer** eller siden **AI-kreditter**.
:::

:::details Rediger Projekt er låst
Omdøbning kræver en Projektejer eller tilladelse til at redigere projektet eller administrere fakturering. Den låste knap nævner den tilladelse, du mangler.
:::

:::details Slet Projekt forbliver låst i dialogen
Skriv projektets navn præcis, som dialogen viser det: store og små bogstaver tæller.
:::

:::details Et navn afvises, fordi projektet kræver unikke navne
En anden post af samme slags har navnet, uanset store og små bogstaver og mellemrum. Vælg et andet navn, eller omdøb den anden post først: **Unikke navne**, under **Projektindstillinger → Grundlæggende → Projekt**, viser de navne, projektet har mere end én gang, med et link til hver post. Hvis kun en arkiveret post har navnet, så fjern den fra arkivet, eller vælg et andet navn.
:::

## Næste skridt

:::cards
- [Inviter personer](/docs/permissions/inviting-people): Få dit team ind i projektet.
- [Fakturering og forbrug](/docs/configuration/billing): Din plan, betalingsmetoder, fakturaer og forbrug.
- [Auditlogs](/docs/configuration/audit-logs): Se, hvem der ændrede hvad i projektet.
- [SSO](/docs/identity/sso): Lad folk logge ind med din identitetsudbyder.
:::
