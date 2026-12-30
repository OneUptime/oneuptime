# Statussider – Oversigt

En statusside er det offentlige ansigt for alt, hvad du overvåger: én URL, som dine kunder kan åbne i stedet for at skrive til dig og spørge, om problemet kun er hos dem. Den viser den aktuelle status for de tjenester, du vælger at vise, de hændelser, du arbejder på, den vedligeholdelse, du har planlagt, og enhver meddelelse, du vil fastgøre øverst. Se [Hvilken skal jeg bruge?](/docs/introduction/which-one#dashboard-offentligt-dashboard-eller-statusside) for at vælge mellem en statusside og et dashboard.

> [!TIP]
> Ny her? Følg guiden først: [Udgiv en statusside](/docs/guides/status-page).

Når noget går i stykker klokken 2 om natten, er statussiden det første, din supportkø henviser til. Det er også derfra, dine abonnenter får besked, så det betaler sig at sætte den op, før du får brug for den, ikke midt i nedbruddet.

:::cards
- [Opret en statusside](#at-oprette-en-statusside): Et navn for at komme i gang, alt det andet bagefter.
- [Vælg hvad den viser](#at-vælge-hvad-der-vises-på-siden): Hændelser, episoder, meddelelser, vedligeholdelse og oppetid, på ét kort.
- [Bestem hvem der må se den](#at-begrænse-hvem-der-må-se-siden): Alle med linket, kun personer, der logger ind, eller alle med adgangskoden.
- [Arkiver en statusside](#at-arkivere-en-statusside): Tag en side offline uden at slette den.
:::

## Sådan fungerer det

```mermaid title="Hvad en statusside samler"
flowchart TB
    subgraph project["Dit projekt"]
        direction LR
        M["Monitorer"]
        E["Hændelser, vedligeholdelse<br/>og meddelelser"]
    end
    M --> R["Ressourcer<br/>på siden"]
    R --> P["Statusside"]
    E --> P
    P --> V["Besøgende"]
    P --> S["Abonnenter"]
```

Statussider ligger under **Statussider** i menuen **Produkter** i den øverste bjælke, blandt de vigtigste. Alt på denne side gælder pr. statusside: et projekt kan have så mange, det vil — en offentlig til kunder, en privat til et internt publikum, en pr. region til et bestemt marked.

Siden viser de monitorer, du sætter på den, som ressourcer, og hændelser når siden gennem de monitorer. [Vedligeholdelseshændelser](/docs/scheduled-maintenance/index) og meddelelser når den direkte: hver af dem angiver de statussider, den vises på. Besøgende læser siden, og abonnenter får besked om hver ændring på de kanaler, de har valgt.

## Kort fortalt

- **Oprettes med et navn.** En ny statusside beder kun om sit **Navn**; **Intern beskrivelse** og **Etiketter** venter under **Flere felter**. Ressourcer, branding og domæner sætter du op bagefter.
- **Ressourcer er det, besøgende ser.** Hver række på siden er en **Statussideressource**: en monitor (eller monitorgruppe) med sit eget visningsnavn, værktøjstip og oppetidsindstillinger. Grupper deler en lang side op i sektioner og kan indlejres.
- **En forhåndsvisnings-URL fra første dag.** Hver statusside får et forhåndsvisningslink, så du kan se den, før der findes et brugerdefineret domæne.
- **Ruterne for besøgende afhænger af indstillinger.** Hændelser, episoder, meddelelser og planlagte begivenheder vises kun, så længe deres kontakt i **Hvad din statusside viser** (under **Indstillinger**) er slået til, og tilmeldingssiden kun, så længe **Vis abonnentside** er slået til.
- **Hvem der må se den, er ét valg.** Alle med linket, kun personer, der logger ind (private brugere, SAML- eller OIDC-SSO), eller alle med adgangskoden, på sidens skærm **Adgang**, med en valgfri IP-tilladelsesliste under **Yderligere indstillinger**.
- **Abonnenter får automatisk besked.** Abonnenter via e-mail, SMS, Slack, Microsoft Teams og webhook kan følge en side, hver kanal bag sin egen kontakt.

## Nøglebegreber

Se [Ordliste](/docs/introduction/glossary) for de ord, der bruges på tværs af OneUptime.

| Begreb | Hvad det betyder |
| --- | --- |
| **Statusside** | Én offentlig (eller privat) side med sin egen branding, sine egne domæner, ressourcer og abonnenter. Modellen `StatusPage`. |
| **Ressource** | Én række, som besøgende ser: en monitor eller monitorgruppe vist på siden med et visningsnavn og oppetidsindstillinger. |
| **Gruppe** | En navngivet sektion, der indeholder ressourcer. Grupper indlejres i grupper, og hvert niveau opsummerer status for alt under det. |
| **Meddelelse** | En besked, du offentliggør på en eller flere statussider, med et starttidspunkt og et valgfrit sluttidspunkt. |
| **Abonnent** | Nogen (eller noget), der følger siden via e-mail, SMS, Slack, Microsoft Teams eller en webhook. |
| **Brugerdefineret domæne** | Et domæne, du ejer, `status.example.com`, som peger på siden med en CNAME-post. OneUptime udsteder SSL-certifikatet til det gratis og fornyer det. |
| **Privat bruger** | En konto, der kan logge ind på en privat statusside. Adskilt fra brugerne i dit OneUptime-projekt. |

## At oprette en statusside

:::steps
### Åbn oprettelsesformularen

Åbn **Statussider → Alle statussider**, og klik på **Opret statusside**.

### Giv siden et navn

Udfyld **Navn** (påkrævet, mindst to tegn) i vinduet **Opret ny: Statusside**, og klik på **Opret statusside**. **Intern beskrivelse** og **Etiketter** er valgfrie, under **Flere felter**. Den interne beskrivelse er til dit team: besøgende ser den aldrig.

Det er hele formularen. Listen **Statussider** viser **Navn**, **Beskrivelse**, **Etiketter** og **Ejere** og kan filtreres efter **Statusside-ID**, **Navn** og **Beskrivelse**.

### Åbn den nye side

Den nye side åbner på sin skærm **Oversigt**. Indtil siden har en ressource, begynder skærmen med **Intet på denne statusside endnu** og **Tilføj monitorer**, som åbner en dialog lige der, hvor du vælger de monitorer, besøgende ser. Derefter kommer to kort: **Link til statussiden** med linket til selve siden og **Kopiér link**, og **Statussidedetaljer**, hvor du kan redigere det navn, den beskrivelse og de etiketter, du lige har angivet. Når projektet har brugerdefinerede felter til statussider, følger et kort **Brugerdefinerede felter**.
:::

Vil du hellere guides trin for trin, fra de monitorer siden viser til det, dine kunder ser, så klik på **Guidet opsætning**: på den tomme liste **Statussider** eller under **Sådan fungerer det**. Se [Udgiv en statusside](/docs/guides/status-page).

En side, der oprettes med API'et eller med Terraform, er underlagt de samme abonnementer som indstillingerne nedenfor. På OneUptime Cloud afvises oprettelsen af en side med en slået-til-indstilling, som dit abonnement ikke omfatter (for eksempel privat, en skjult liste, brugerdefineret HTML, CSS eller JavaScript, e-mailrapporter, abonnenter via SMS, Slack, Microsoft Teams eller webhook, en IP-tilladelsesliste), med `402 Payment Required`, og beskeden nævner abonnementet. Hver indstillings abonnement står ved indstillingen nedenfor. Indstillinger, der står på standard, som denne formular efterlader dem, virker på alle abonnementer.

Derefter, nogenlunde i rækkefølge efter nytte:

- Tilføj ressourcer, så siden viser noget: se [Statusside – ressourcer og grupper](/docs/status-pages/resources-and-groups).
- Angiv sidens titel, favicon, logo og forsidebillede, og tilknyt derefter et brugerdefineret domæne: se [Statusside – branding og domæner](/docs/status-pages/branding-and-domains).
- Bestem, hvilke kanaler folk kan abonnere på: se [Abonnenter og meddelelser](/docs/status-pages/subscribers).
- Finjustér, hvad der vises på siden, under **Indstillinger**.

## Hvor alting bor

Når du har åbnet en statusside, er dens egen venstremenu delt op i syv sektioner. Brug den som kort over resten af denne del af dokumentationen.

| Sektion | Hvad den indeholder |
| --- | --- |
| **Oversigt** | **Oversigt**, **Meddelelser**, **Ejere**. |
| **Ressourcer** | Én skærm **Ressourcer** (grupperne til venstre, den valgte gruppes monitorer til højre). |
| **Regler** | **Monitorregler**: regler, der tilføjer hver monitor, der matcher, til siden, nu og senere. **Monitorgrupperegler**: det samme for monitorgrupper, hver tilføjet som én række, hvor projektet har monitorgrupper slået til. |
| **Abonnenter** | **Abonnenter** (én side med en fane for hver kanal: E-mail, SMS, Slack, Microsoft Teams og Webhook), **Abonnementsindstillinger**, **Notifikationslogs**: hvad der er sendt til abonnenterne. |
| **Branding** | **Udseende** (logo, titel, favicon, links, sidefod, farver, sprog og brugerdefineret HTML, CSS og JavaScript med live forhåndsvisning), **Brugerdefinerede domæner**. |
| **Udvikler** | **Terraform**, **Crossplane**, **API**, **CLI**, **AI-assistenter**: siden som kode. |
| **Avanceret** | **Adgang og sikkerhed** (hvem der må se siden, private brugere, single sign-on med SAML og OIDC samt SCIM), **Deling og rapporter** (e-mailrapporter, indlejret statusbadge og MCP), **Brugerdefinerede felter**, **Indstillinger**, **Auditlogs**, **Slet statusside**. |

Kun **Oversigt** og **Ressourcer**, det siden viser, starter åbne. Alle andre sektioner starter foldet sammen, ligesom de sjældent brugte sektioner i alle OneUptimes menuer: klik på en sektions titel for at vise dens sider. En sektion åbner af sig selv, når du er på en af dens sider, for eksempel **Indstillinger** eller **Abonnenter**.

To navneskikke, som er værd at kende, før du begynder at lede:

- Punktet **Ressourcer** hedder kun **Ressourcer**, når projektet har monitorgrupper slået til. Ellers hedder det **Monitorer**. Det er den samme skærm i begge tilfælde.
- Der er ingen separat gruppeside. Grupper og ressourcer er lagt sammen, og den gamle rute `/groups` omdirigerer nu til ressourceskærmen.

Uden for en bestemt side viser selve sektionen **Statussider** **Alle statussider** og **Meddelelser**. En sammenfoldet sektion **Regler** indeholder **Ejerregler**, **Etiketregler** og **Auditlogs**, og en sammenfoldet sektion **Indstillinger** indeholder **Meddelelsesskabeloner**, **Abonnementsskabeloner** og **Brugerdefinerede felter**. De gælder alle for hele projektet og deles af alle statussider. En sammenfoldet sektion **Avanceret** indeholder **Arkiveret**: de statussider, du har taget offline (se [Arkiver en statusside](#at-arkivere-en-statusside)).

**Etiketregler** og **Ejerregler** giver nye statussider etiketter og tildeler dem ejere. En regel har to trin (**Match**, de betingelser en statusside skal opfylde, og derefter **Etiketter** eller **Ejere**, det reglen tilføjer), og dens **Navn** udfyldes ud fra det, du vælger. En ny regel skal tilføje mindst én etiket eller ejer; når du redigerer, bliver der aldrig insisteret på det, og listen markerer en gammel regel, der ikke tilføjer noget, med **Tilføjer intet**. Se [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules).

## Hvad besøgende ser

Den offentlige side er en applikation for sig, med et lille sæt ruter:

- `/`: **Oversigt**.
- `/incidents` og `/incidents/:id`: listen over hændelser og en enkelt hændelse.
- `/announcements` og `/announcements/:id`.
- `/scheduled-events` og `/scheduled-events/:id`.
- `/requests` — fanen **Anmodninger**, hvor besøgende udfylder de formularer, siden har tilknyttet, og følger op på de anmodninger, de har sendt. Den vises kun, når siden har en formular tilknyttet.
- `/subscribe/email`, `/subscribe/sms`, `/subscribe/slack`, `/subscribe/microsoft-teams`, `/subscribe/webhooks`.
- `/confirm-subscription/:id`, `/update-subscription/:token` og `/unsubscribe/:token`: linkene i de beskeder, abonnenterne får.
- `/rss`: feedet.
- `/login`, `/sso`, `/magic-link`, `/magic-link-login/:token` og `/master-password`: kun relevante på en privat side.

Navigationsbjælken øverst viser altid **Oversigt**; resten vises kun, når det er slået til. **Hændelser**, **Meddelelser** og **Planlagt vedligeholdelse** kræver hver deres kontakt; **Abonner** kræver både **Vis abonnentside** og mindst én slået-til abonnementskanal. En privat side har også et punkt **Log ud**.

En enkelt hændelse, episode, meddelelse eller planlagt begivenhed åbner kun, hvis siden ville vise den, uanset dens historikvindue: en privat hændelse eller episode, en, der er skjult på statussider, en planlagt begivenhed, der er skjult på statussider, eller en meddelelse, der er planlagt til senere, findes heller ikke via sit link.

### Oversigtssiden

Oversigten er den side, de fleste besøgende ser. Fra top til bund viser den:

1. **Igangværende meddelelser**: meddelelser, hvis starttidspunkt er passeret, og hvis sluttidspunkt ikke er.
2. **Et banner med den samlede status**: én linje, der opsummerer, om alle ressourcer er berørt eller kun nogle.
3. **En samlet oppetidsprocent**, hvis du har slået den til: i slutningen af banneret med den samlede status, så længe alle ressourcer er i drift. Slået fra som standard.
4. **Ressourcegrupperne**, hver med sine ressourcer, deres aktuelle status og deres bjælker med oppetidshistorik.
5. **Aktive hændelser**, med aktive episoder: mens **Vis hændelser grupperet efter episode** er slået til, er hver episode ét kort, der samler dens hændelser.
6. **Planlagt vedligeholdelse**.

En nyoprettet side uden indhold viser en tom tilstand, der beder dig tilføje ressourcer fra dashboardet — signalet til at gå til skærmen **Ressourcer**.

Den oversigt, en besøgende ser, er højst 15 sekunder gammel, og alt, hvad du fjerner fra siden, forsvinder fra den inden for et sekund: en hændelse, episode eller planlagt begivenhed, som du skjuler på statussider, gør privat, begrænser til andre sider eller sletter, en meddelelse, som du afslutter, udskyder eller sletter, en offentlig note, som du sletter, og en ressource, gruppe eller monitor, som du fjerner fra siden eller sletter. Andre ændringer, som en ny titel, vises inden for de 15 sekunder.

Hvad der sætter en hændelse på denne side, og hvad der fjerner den, kan du læse i [Hændelsestilstande og alvorsgrader](/docs/incidents/states-and-severities).

## At vælge hvad der vises på siden

Hvad besøgende ser, angives på ét kort: **Hvad din statusside viser** under **Statussider → din side → Avanceret → Indstillinger**. Det har en række for hver liste, siden kan vise, derefter **Oppetidshistorik** (med den samlede oppetidsprocent og de statusser, der tæller som nedetid). Linjen "Powered by OneUptime" har sit eget kort lige under, sammenklappet under **Yderligere indstillinger**. Der er ingen redigeringsknap: en kontakt gemmes, så snart du slår den om, et antal dage, når du forlader feltet eller trykker på Enter, og et valg fra en liste, så snart du træffer det.

- **Vis hændelser** (`showIncidentsOnStatusPage`): slået til som standard. Under den bestemmer **Vis de seneste … dage** (`showIncidentHistoryInDays`, standard 14), hvor langt hændelseslisten går tilbage, og **Vis hændelsesetiketter** (`showIncidentLabelsOnStatusPage`) er slået fra som standard.
- **Vis kun hændelser, der er begrænset til denne side** (`onlyShowScopedIncidents`): også i hændelsesrækken, slået fra som standard. Slå den til, og siden viser, og underretter sine abonnenter om, kun de hændelser, der er begrænset til den med **Begræns til disse statussider**. Hændelser, der ikke er begrænset til nogen side, også dem, som en monitor, Slack, Microsoft Teams, API'et eller AI åbner af sig selv, når aldrig siden, før nogen tilføjer siden til dem. Den bestemmer også, hvilke hændelser der bringer deres episoder på siden, og derfor er den fortsat tilgængelig, når **Vis hændelser** er slået fra. For sider, der deler monitorer, men betjener forskellige målgrupper, se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience).
- **Vis episoder** (`showEpisodesOnStatusPage`): slået til som standard, med **Vis de seneste … dage** (`showEpisodeHistoryInDays`, standard 14) og **Vis episodeetiketter** (`showEpisodeLabelsOnStatusPage`, slået fra som standard). Episoder er en model for sig med egne endpoints, ikke en visning af hændelser.
- **Vis hændelser grupperet efter episode** (`groupIncidentsByEpisode`): under **Vis episoder**, slået til som standard for en ny statusside og tilgængelig, så længe siden viser både hændelser og episoder. Hver episode vises så som ét kort: hvad der skete, de ressourcer, dens hændelser berører, med deres navne på siden, og dens hændelser, sammenklappet under den, indtil en besøgende åbner dem, hver med sin tilstand og et link til sin egen side. Disse hændelser får ikke deres eget kort; en hændelse, der ikke er med i nogen episode, som siden viser, beholder sit kort. Kortet viser kun de hændelser, som siden ville vise uafhængigt af episoden, aldrig en, der er skjult på statussider, privat, begrænset til andre sider eller på en monitor, der ikke er på siden, og en episode uden sådanne hændelser vises ikke. Når den er slået fra, har hver hændelse og hver episode sit eget kort, så en hændelse i en episode vises to gange. Uanset om den er slået til eller fra, viser en episodes side disse hændelser, og en hændelses side fortæller, hvilken episode den er en del af. En side, der blev oprettet, før denne indstilling fandtes, har den slået fra og bliver ved med at vise det, den altid har vist, indtil du slår den til.
- **Vis relaterede hændelser på episoder** (`showRelatedIncidentsOnEpisodes`): under **Vis episoder**, slået til som standard og tilgængelig, så længe siden viser både hændelser og episoder. Når den er slået til, viser hver episode sine enkelte hændelser under **Relaterede hændelser** på sit kort, på sin egen side og i RSS-feedet. Slå den fra for kun at vise de berørte ressourcer (med deres navne på statussiden) på en episode uden at liste de enkelte hændelser; når **Vis hændelser grupperet efter episode** også er slået til, viser oppetidshistorikkens dagsdetaljer også episoden i stedet for dens grupperede hændelser.
- **Vis meddelelser** (`showAnnouncementsOnStatusPage`): slået til som standard, med **Vis de seneste … dage** (`showAnnouncementHistoryInDays`, standard 14).
- **Vis vedligeholdelseshændelser** (`showScheduledMaintenanceEventsOnStatusPage`): slået til som standard, med **Vis de seneste … dage** (`showScheduledEventHistoryInDays`, standard 14) og **Vis etiketter for vedligeholdelseshændelser** (`showScheduledEventLabelsOnStatusPage`, slået fra som standard).
- **Oppetidshistorik**: alt om sidens oppetid, i én række:
  - **Vis de seneste … dage** (`showUptimeHistoryInDays`) er længden af oppetidsbjælken ved hver ressource. Den er 90 som standard og skal være mellem 1 og 90. Alle en ressources eller gruppes indstillinger **Vis oppetid %** og **Vis statushistorikdiagram** læser dette tal, og det samme gør den samlede oppetidsprocent.
  - **Vis samlet oppetidsprocent** (`showOverallUptimePercentOnStatusPage`): slået fra som standard. Slå den til, og banneret med den samlede status slutter med en oppetidsprocent for hele siden, gennemsnittet af dens ressourcer og grupper, så længe alt er i drift. Mens den er slået til, vælger **Præcision** (`overallUptimePercentPrecision`), hvor mange decimaler den viser: `99%`, `99.9%`, `99.99%` (standard) eller `99.999%`. Hver ressource og hver gruppe har sin egen præcision.
  - **Tæller som nedetid** (`downtimeMonitorStatuses`): de monitorstatusser, hvis tid tæller imod hver oppetidsprocent på siden: hver ressources, hver gruppes og den samlede. Hver status er en etiket i sin egen farve. Tilføj en fra listen, eller fjern en med dens **×**, og ændringen gemmes med det samme. En ny statusside starter med alle projektets statusser, der ikke er i drift. Der er altid mindst én status tilbage: den sidste kan ikke fjernes, fordi uden nogen ville al oppetid på siden vise 100%.

**En slået-fra liste** forsvinder fra siden sammen med sit punkt i navigationsbjælken, hvis den har et; dens offentlige endpoint afviser forespørgslen, og sidens abonnenter får ikke besked om den slags begivenhed. Dens række viser så kun dens kontakt: hvor langt en skjult liste går tilbage, og om den viser etiketter, ændrer intet.

**Powered by OneUptime**, nedenunder sammenklappet under **Yderligere indstillinger**, har én kontakt: **Vis "Powered By OneUptime"-branding**, slået til som standard, så sidefoden for besøgende siger "Powered by OneUptime". Slå den fra for at skjule linjen; den gemmes med det samme. Kolonnen gemmer det omvendt, som `hidePoweredByOneUptimeBranding`. På OneUptime Cloud kræver det **Scale** at skjule linjen; under det abonnement siger kortet, når en side stadig skjuler linjen, med en knap, der viser den igen. Ved selvhosting er det en del af Enterprise Edition at skjule linjen: på Community Edition viser alle statussider den.

**Servicetid**, også foldet sammen under **Yderligere indstillinger**, bestemmer, i hvilke timer sidens oppetid måles: døgnet rundt eller kun de timer, hvor I betjener jeres kunder. Den kan ændres på alle abonnementer. Se [Oppetidsprocenter og historikdiagrammer](/docs/status-pages/resources-and-groups#oppetidsprocenter-og-historikdiagrammer).

**Abonnementer.** På OneUptime Cloud viser en indstilling, som dit abonnement ikke kan ændre, det abonnement, den kræver, ved siden af. De fire listekontakter, de tre etiketkontakter og episodernes historik kræver **Growth**; at vise den samlede oppetidsprocent kræver **Scale**. De andre historikvinduer, **Oppetidshistorik**, **Præcision**, **Tæller som nedetid**, **Vis kun hændelser, der er begrænset til denne side**, **Vis hændelser grupperet efter episode** og **Vis relaterede hændelser på episoder** kan ændres på alle abonnementer, og hver af dem gemmes for sig: en side, hvis samlede oppetidsprocent allerede er slået til, kan ændre dens præcision på ethvert abonnement. At sætte en indstilling tilbage til, som den er på en ny side (vise en liste igen, skjule etiketterne eller den samlede oppetidsprocent, sætte episodernes historik tilbage til 14 dage), virker på alle abonnementer, så intet, som en prøveperiode ændrede, bliver hængende for mangel på abonnement: kontakten siger, at den stadig kan gå tilbage, og hvilket abonnement der skal til for at ændre den igen.

Om siden viser et punkt **Abonner** (**Vis abonnentside**, `showSubscriberPageOnStatusPage`, slået til som standard), og hvilke kanaler besøgende kan abonnere på, angives ikke på denne skærm: begge dele står på kortet **Kanaler** under **Abonnenter → Abonnementsindstillinger** (se [Abonnementskanaler](/docs/status-pages/subscribers#abonnementskanaler)).

Under kortet står **Eksportér Statusside som JSON**, der downloader statussidens egne indstillinger til en fil, du kan importere igen, og **Arkiver statusside** (se [Arkiver en statusside](#at-arkivere-en-statusside)). Den samlede oppetidsprocent og nedetidsstatusserne var tidligere to selvstændige kort her, hver bag en knap **Rediger**; nu er de rækker på kortet.

**Hvor farverne er.** Oppetidsbjælkernes farver er ikke her: **Standardbjælkefarve** og farvereglerne for bjælkerne ligger under **Yderligere indstillinger** i **Statussider → din side → Branding → Udseende**. Sidens **Tema** (lyst, mørkt eller som hver besøgendes enhed er indstillet) er et kort øverst på samme side. Der findes ingen indstilling for brandfarve; alt ud over disse kontroller klarer du med **Brugerdefineret CSS**.

## At se siden an, før du går live

Skærmen **Oversigt** for hver statusside har et kort **Link til statussiden** med hver adresse, siden svarer på: først dens brugerdefinerede domæner, derefter dens adresse hos OneUptime, hver med **Kopiér link** ved siden af. Et brugerdefineret domæne, der ikke er live endnu, er markeret med **Ikke live endnu**, med årsagen, og med **DNS-opsætning**, når der stadig er noget at gøre. Når besøgende skal logge ind eller indtaste en adgangskode, siger kortet det. Brug OneUptime-adressen, mens du stadig tilføjer ressourcer, og før et brugerdefineret domæne er live.

Bag kulisserne har hver offentlig rute en forhåndsvisningstvilling under `/status-page/{statusPageId}/...`: en forhåndsvist oversigt, en forhåndsvist hændelsesliste, en forhåndsvist tilmeldingsside og så videre. En URL eller et skærmbillede taget fra dashboardets forhåndsvisning svarer derfor ikke til det, en kunde ser, når et brugerdefineret domæne er tilknyttet, så tjek alle links, du indsætter i en runbook eller en e-mail.

Så længe en side ikke viser noget, læser dens besøgende **Intet at vise endnu**. I forhåndsvisningen siger en note nedenunder "Besøgende ser denne besked, indtil du tilføjer ressourcer.", med **Tilføj ressourcer i Dashboard**, der åbner sidens **Ressourcer** i Dashboard, uanset hvilket af dine projekter siden ligger i.

## At begrænse hvem der må se siden

Ikke alle statussider er til offentligheden. Hvem der må se en side, er ét valg, det første kort på **Statussider → din side → Avanceret → Adgang og sikkerhed** (på fanen **Adgang**), **Hvem der kan se denne statusside**:

- **Alle med linket**: siden er offentlig. Alle nye statussider starter her.
- **Kun personer, der logger ind**: besøgende lander på `/login` og logger ind som privat bruger eller med din SSO- eller OIDC-udbyder (se nedenfor). Under valget viser kortet den login-opsætning, siden har (hvor mange private brugere den har, og om SSO og OIDC er slået til, hver med et link til sin skærm), og advarer, så længe dette er valget, når ingen endnu kan logge ind.
- **Alle med adgangskoden**: besøgende lander på `/master-password` og låser siden op med en adgangskode, du deler med dem. Ingen behøver en konto. Når du vælger det, beder samme dialog om adgangskoden, hvis siden ikke har en; har den allerede en, kan du beholde den eller skrive en ny. Bagefter erstatter **Skift adgangskode** under valget den. Adgangskoden gemmes som hash og kan ikke vises igen, og dem, der har indtastet den gamle, kan blive ved med at se siden i op til 7 dage.

Et valg beder om bekræftelse og siger, hvad der ændrer sig for besøgende, og gemmes med det samme. Der er ingen redigeringsknap.

**Billeder.** Et billede i det, siden viser (en offentlig note, en meddelelse, en beskrivelse), åbner på sin egen lange adresse, som ikke kan gættes, og som virker uden login, så e-mails til dine abonnenter også kan vise det. Selve siden kræver stadig login eller adgangskoden.

**Hvad der gemmes.** Valget består af tre kolonner, som API'et og Terraform læser og skriver som før: `isPublicStatusPage`, `enableMasterPassword` og `masterPassword`. Besøgende bliver kun bedt om adgangskoden på en side, der ikke er offentlig, med `enableMasterPassword` slået til og en adgangskode angivet; en privat side med kontakten slået til, men uden adgangskode, er en login-side. At vælge **Alle med linket** slår også `enableMasterPassword` fra, fordi en offentlig side aldrig beder om den. Skærmen **Adgang** skriver kun de kolonner, et valg ændrer.

**Abonnementer.** På OneUptime Cloud kræver det abonnementet **Growth** at gøre en side privat: på et lavere abonnement viser de to private valg det abonnement, de kræver, og kan ikke vælges. At gøre den offentlig igen (**Alle med linket**) virker på alle abonnementer, så en side, der blev efterladt privat, da en prøveperiode sluttede, eller efter et skift til et lavere abonnement, altid kan åbnes igen; dialogen siger, at det kræver **Growth** at gøre den privat igen. At skifte fra **Kun personer, der logger ind** til **Alle med adgangskoden** virker på alle abonnementer, ligesom **Skift adgangskode**.

### Private brugere

Tilføj de personer, der må logge ind, under **Statussider → din side → Avanceret → Adgang og sikkerhed** (på fanen **Private brugere**). Der er en handling **Tilføj i bulk**: indsæt en liste med e-mailadresser, og hver adresse får en invitationsmail. Private brugere har deres eget forløb for glemt adgangskode og nulstilling, adskilt fra kontiene i dit OneUptime-projekt. En ny adgangskode logger dem ud på alle enheder, og ethvert login-link eller nulstillingslink, der allerede er sendt, holder op med at virke.

**Private brugere, single sign-on og SCIM gør intet på en offentlig side.** Så længe **Alle med linket** er valget, ser alle besøgende siden uden at logge ind. Skærmene **Private brugere**, **Single sign-on** og **SCIM** siger det hver især øverst, "Denne statusside er offentlig, så disse indstillinger gør intet, før du gør den privat.", med **Skift adgang**, som åbner **Adgang**. Det, de indeholder, er foldet sammen under **Opsæt før siden gøres privat**: åbn det for at tilføje personer eller en udbyder, før siden bliver privat, så ingen bliver låst ude, når det sker.

**Private brugere og adgangskoden lægges ikke sammen.** Så længe **Alle med adgangskoden** er valget, kan private brugere ikke logge ind (de indtaster også adgangskoden), og skærmen **Private brugere** siger det, med et link tilbage til **Adgang**.

**Login-links.** På en side, som besøgende logger ind på, tilbyder login-siden også **Send mig et login-link**: en privat bruger indtaster sin e-mailadresse og får tilsendt et link, der logger vedkommende ind uden adgangskode. Linket virker én gang i 15 minutter, og beder man om et nyt, erstatter det det gamle. Det åbner en side, hvor brugeren trykker på **Log ind**, så mailfiltre, der åbner alle links for at scanne dem, ikke kan bruge det op først. Siden svarer det samme, uanset om adressen tilhører en af dens private brugere, så en forespørgsel afslører ikke, hvem der kan logge ind. Links er slået til på alle sider; vil du holde private brugere til deres adgangskoder, så slå **Login-links** fra under **Yderligere indstillinger** på **Private brugere** (personer, der allerede er logget ind med et link, forbliver logget ind). De tilbydes aldrig, mens **Kræv SSO for at logge ind** er slået til, eller **Alle med adgangskoden** er valget.

### SSO og OIDC

For en privat side, der er koblet til din identitetsudbyder, åbner du **Statussider → din side → Avanceret → Adgang og sikkerhed** (på fanen **Single sign-on**, `{id}/sso`). Den har en fane for hver protokol. Fanen **SAML** sætter SAML op: **Tilføj SSO-udbyder** beder om login-URL'en, udstederen og x509-certifikatet, og signerings- og digest-metoderne udfyldes under **Flere felter**. Fanen **OIDC** (`{id}/sso?protocol=oidc`) sætter OpenID Connect op: **Tilføj OIDC-udbyder** beder om udstederen, klient-id'et og hemmeligheden, og discovery-URL'en, scopes og claim-navnene udfyldes under **Flere felter**. Når en side har en udbyder, linker kortet **Test login** under listen til sidens login, så du kan prøve den. **SCIM** opretter automatisk private brugere fra IdP'en. På OneUptime Cloud kræver alle tre abonnementet Scale eller højere. I en selvhostet installation er SSO og OIDC en del af alle udgaver, og SCIM kræver [Enterprise Edition](/docs/self-hosted/enterprise).

At slå en statussides SSO- eller OIDC-udbyder fra eller slette den logger de private brugere ud, som den har logget ind: deres sessioner slutter ved deres næste forespørgsel, og at slå udbyderen til igen bringer dem ikke tilbage; de logger ind gennem den igen. Et nyt certifikat eller en ny klienthemmelighed, andre URL'er eller et nyt navn holder alle logget ind. På en side, der kræver SSO, låser det alle ude at slå dens sidste udbyder fra, indtil du slår en til igen eller slår **Kræv SSO for at logge ind** fra; for at skifte til en anden udbyder skal du sætte den nye op og teste den, før du slår den gamle fra.

Under udbyderne indeholder kortet **SSO-indstillinger** kontakten **Kræv SSO for at logge ind** (`requireSsoForLogin`, slået fra som standard), som gemmes, så snart du slår den om. At slå den til beder først om bekræftelse, fordi private brugere derefter ikke kan logge ind med e-mail og adgangskode: kun de personer, din SSO- eller OIDC-udbyder lukker ind, kan se siden. Prøv linket på kortet **Test login** over det, før du slår den til. Den har kun betydning, så længe **Kun personer, der logger ind** er valget, og skærmen **Adgang** viser den som **SSO påkrævet** under det valg. Mens den er slået til, bliver en privat bruger, der loggede ind med e-mail og adgangskode, også logget ud ved sin næste forespørgsel: kun sessioner, som en SSO- eller OIDC-udbyder har startet, tæller. På OneUptime Cloud kræver det abonnementet **Scale** at slå den til, og at slå den fra virker på alle abonnementer. En side, der stadig kræver SSO, efter at en prøveperiode med Scale er slut, eller efter et skift til et lavere abonnement, bliver ved med det, indtil nogen slår det fra: dens side **Single sign-on** viser kontakten til det under abonnementstilbuddet, på begge faner.

**SSO** og **OIDC** var tidligere to punkter i menuen. Den gamle OIDC-adresse, `{id}/oidc`, åbner fanen **OIDC**.

### Læsersessioner

Hvor længe en privat bruger forbliver logget ind, styres af kortet **Læsersessioner** på **Adgang**, sammenklappet under **Yderligere indstillinger**: **Log besøgende ud efter**, ét valg, der gemmes, så snart du træffer det. Med **Ingen grænse**, som alle sider starter med, forbliver en læser logget ind, så længe vedkommende åbner siden mindst én gang hver 30. dag. Med en længde, fra 1 time til 30 dage, skal hver læser logge ind igen så længe efter, at vedkommende loggede ind, uanset hvor aktiv vedkommende har været. Med SSO eller OIDC fører det dem tilbage til din identitetsudbyder, som afgør det på ny, så en person, du har fjernet eller ændret der, er ude inden for den tid. En ny længde gælder også for de læsere, der er logget ind nu.

Længden er kolonnen `privateUserSessionLengthInHours`, i timer fra 1 til 8760, som API'et og Terraform læser og skriver; en længde, der er sat der, og som listen ikke tilbyder, vises med sin egen værdi. På OneUptime Cloud kræver det abonnementet **Scale** at angive en længde, og **Ingen grænse** virker på alle abonnementer. Ved selvhosting er det en del af Enterprise Edition at angive en længde: på Community Edition gælder en længde, der allerede er angivet, fortsat og kan kun fjernes.

### IP-tilladelsesliste

Under **Yderligere indstillinger** på **Adgang** begrænser sektionen **IP-tilladelsesliste** (kolonnen `ipWhitelist`) en side til kendte netværk. Den gælder uanset sidens publikum: en besøgende fra enhver anden adresse afvises, også med adgangskoden eller en konto som privat bruger. Skriv én post pr. linje: en IPv4- eller IPv6-adresse eller et IPv4-interval som `10.0.0.0/8`; en linje, der ikke er nogen af delene, afvises, når du gemmer. Lad den være tom for at tillade alle adresser. Mens listen gælder, viser den sammenfoldede overskrift **Yderligere indstillinger** **IP-tilladelsesliste** med antallet af poster i den. På OneUptime Cloud kræver det abonnementet **Scale** at ændre den; at tømme den virker på alle abonnementer. Ved selvhosting er det en del af Enterprise Edition at ændre den: på Community Edition gælder en liste, der allerede er angivet, fortsat og kan kun fjernes.

## Det indlejrbare mærke og RSS-feedet

Tre måder at vise status andre steder end på selve siden.

**Indlejret statusmærke.** Under **Statussider → din side → Avanceret → Deling og rapporter** (på fanen **Indlejret status**) slår du **Aktivér indlejret statusmærke** til (`enableEmbeddedOverallStatus`, slået fra som standard). På OneUptime Cloud kræver mærket planen **Growth** eller højere. Første gang du slår det til, får mærket sit token (`embeddedOverallStatusToken`), og kortet **Indlejr mærket** viser mærket, leveret fra `/api/status-page/badge/<status-page-id>?token=<token>`, med dets **HTML** og dets **Markdown, med link til statussiden** at kopiere, så du kan sætte den aktuelle samlede status ind i din dokumentation, din apps sidefod eller en markedsføringsside. Markdown-koden linker til sidens første aktive brugerdefinerede domæne, også et med et certifikat, du har uploadet, eller til dens adresse på OneUptime, så længe intet er aktivt. Tokenet ligger på kortet **Sikkerhedstoken** under **Yderligere indstillinger**, med **Regenerer token** til når linket er blevet delt for bredt.

**RSS-feed.** Hver statusside leverer `/rss`: et feed med titlen "{sidetitel} Updates", med den **Sidetitel**, der er angivet under **Branding → Udseende**, eller sidens navn, hvis den ikke har nogen, og hvis elementer begynder med `Incident: `, `Announcement: ` og `Scheduled Maintenance: `. Hvert element er dateret, som siden daterer det: en hændelse efter, hvornår den blev erklæret, en meddelelse efter, hvornår den kom op, og en vedligeholdelseshændelse efter, hvornår den begynder, og dens beskrivelse starter med dens tidsvindue. I feedet er hændelserne organiseret, som siden organiserer dem: en episode er også et element, der ligesom enhver hændelse begynder med `Incident: `; mens siden også viser hændelser, slutter episodens beskrivelse med de hændelser, den samler, og mens siden grupperer hændelser efter episode, får disse hændelser ikke deres eget element. Nyttigt for dem, der hellere vil trække dine opdateringer ind i en feedlæser eller en chatbot end abonnere via e-mail.

**Vedligeholdelseskalender.** Hver statusside leverer også `/maintenance.ics`: den planlagte vedligeholdelse, den viser, som en kalender, Google Kalender, Apple Kalender eller Outlook kan abonnere på. Besøgende tilføjer den med **Abonner på kalender** på sidens side **Planlagt vedligeholdelse**, og en enkelt begivenhed med **Føj til kalender** på begivenhedens egen side. En privat sides kalender er tom, da en kalenderapp ikke kan logge ind. Se [Vedligeholdelseskalender](/docs/scheduled-maintenance/calendar#en-statussides-kalender).

Hvis du hellere vil hente dataene selv, bygger statussiden på offentlige læse-endpoints for oversigten, hændelserne, vedligeholdelseshændelserne, meddelelserne og episoderne: se [Offentlig API](/docs/status-pages/public-api).

## At arkivere en statusside

Arkiver en statusside for at tage den offline uden at slette den. En arkiveret statusside:

- **Er offline.** Dens URL, dens brugerdefinerede domæner, dens indlejrede mærke, dens offentlige API og dens MCP-server svarer, som om siden ikke fandtes ("Status Page not found"), så en besøgende ikke kan skelne en arkiveret side fra en, der aldrig har eksisteret. Dashboardets forhåndsvisningslink holder også op med at virke.
- **Sender intet til sine abonnenter.** Ingen notifikationer om hændelser, episoder, vedligeholdelse eller meddelelser, ingen rapporter og ingen abonnementsbekræftelser. Ingen kan abonnere på den.
- **Forsvinder fra listen over statussider.** Du finder den under **Statussider → Avanceret → Arkiveret**.
- **Beholder alt.** Dens ressourcer, grupper, branding, domæner, private brugere og abonnenter bevares, så når du fjerner den fra arkivet, kommer siden online igen præcis, som den var.

For at arkivere en statusside åbner du den og går til **Avanceret → Indstillinger → Arkiver statusside**. For at arkivere flere vælger du dem i listen **Statussider** og vælger **Arkiver**. For at få en tilbage åbner du **Statussider → Avanceret → Arkiveret**, vælger den og vælger **Fjern fra arkivet**, eller du åbner den og klikker på **Fjern fra arkivet** i banneret øverst på dens sider.

En statussides **Oversigt** har et kort **Vises nu**: de åbne hændelser og den kommende eller igangværende vedligeholdelse, som besøgende ser på den lige nu. Når du arkiverer eller sletter siden, på dens egne sider eller fra listen, siges det først, hvad besøgende ikke længere ville se.

## Næste trin

:::cards
- [Statusside – ressourcer og grupper](/docs/status-pages/resources-and-groups): Sæt monitorer på siden, og organisér dem i sektioner.
- [Statusside – branding og domæner](/docs/status-pages/branding-and-domains): Dit logo og dine farver, og siden på dit eget domæne.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers): De fem abonnementskanaler og offentliggørelse af meddelelser.
- [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience): En side pr. kunde, lokation eller region, og hvilke der får besked om hver hændelse.
:::
