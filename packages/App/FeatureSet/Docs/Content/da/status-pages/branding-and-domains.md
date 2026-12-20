# Statusside – branding og domæner

Din statusside er den ene skærm i OneUptime, dine kunder kigger på, så den bør ligne din egen og ligge på dit eget domæne, såsom `status.yourcompany.com`. Denne side gennemgår siden **Branding** kort for kort og lægger derefter statussiden på dit domæne: tilføj domænet, tilføj dets DNS-poster, og det gratis SSL-certifikat følger af sig selv.

> [!TIP]
> Ny her? Følg guiden først: [Udgiv en statusside](/docs/guides/status-page).

:::cards
- [Siden Branding](#siden-branding): Logo, tema, titel, favicon, links, sidefod, farver og sprog.
- [Brugerdefineret HTML, CSS og JavaScript](#brugerdefineret-html-css-og-javascript): Alt det, de indbyggede indstillinger ikke dækker.
- [Brugerdefinerede domæner](#brugerdefinerede-domæner): Dit eget værtsnavn med et gratis certifikat.
- [Kolonnen Status](#sådan-læser-du-domænets-kolonne-status): Hvor langt hvert domæne er på vej mod HTTPS.
:::

## Hvor hver brandingindstilling bor

Åbn en statusside: sektionen **Branding** i dens sidemenu har tre punkter:

| Side | Hvad du angiver der |
| ---- | ------------------ |
| **Branding** | Logo og forsidebillede, temaet (lyst, mørkt eller som hver besøgendes enhed er indstillet), header-links, introteksten, copyright-linjen og sidefodslinks. Sammenfoldet under **Yderligere indstillinger**: sidetitlen og søgemaskinebeskrivelsen, faviconet, historikdiagrammets farver, sprog og indeksering i søgemaskiner. |
| **Brugerdefinerede domæner** | Dit eget domæne, dets DNS-post og dets gratis SSL-certifikat. |
| **HTML, CSS og JavaScript** | Header-HTML, sidefods-HTML, brugerdefineret CSS, brugerdefineret JavaScript. |

Tre ting, der ligner branding, ligger i stedet under **Statussider → din side → Avanceret → Indstillinger** (`{id}/settings`), fordi de afgør, hvad siden viser, og ikke hvordan den ser ud: den samlede oppetidsprocent, hvilke monitorstatusser der tæller mod oppetiden, og linjen "Powered by OneUptime". De to første er rækker på kortet **Hvad din statusside viser** der, og linjen har sit eget kort lige under, sammenklappet under **Yderligere indstillinger**.

Branding var tidligere delt over separate skærme for **Grundlæggende branding**, **Header**, **Sidefod**, **Oversigtsside** og **Sprog**. Deres gamle adresser (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` og `{id}/languages`) åbner nu siden **Branding**, så gamle bogmærker og links virker stadig.

## Siden Branding

**Statussider → din side → Branding → Branding** (`{id}/branding`). Hvert kort gemmes for sig. Efter logoet og temaet følger kortene din statusside fra top til bund: headerens links, introteksten øverst i oversigten og derefter sidefoden. Det, de færreste ændrer, ligger sammenfoldet under **Yderligere indstillinger** nederst: titlen og søgemaskinebeskrivelsen, faviconet, historikdiagrammets farver, sprogene og indeksering i søgemaskiner.

### Logo og forsidebillede

Det første kort, **Logo og forsidebillede**, har knappen **Rediger billeder**, der åbner to trin:

| Trin | Felter |
| ---- | ------ |
| **Logo** | Upload af logoet (pladsholder `Upload logo`), **Logo til mørkt tema** (pladsholder `Upload logo for the dark theme`), et valgfrit logo lavet til en mørk baggrund, og **Alternativ tekst til logo** (pladsholder `Logo of My Company`). Lad alt-teksten stå tom, så bruges statussidens titel i stedet. |
| **Forsidebillede** | **Forside**, en upload (pladsholder `Upload cover image`) til det brede banner bag headeren, og **Alternativ tekst til forsidebillede**. Lad alt-teksten stå tom, hvis forsiden er ren dekoration. |

Logoet, logoet til mørkt tema, forsidebilledet og faviconet er filer, der er uploadet i statussidens eget projekt, og det tjekkes, hver gang et af dem gemmes, fra dashboardet, API'et, Terraform eller en arbejdsgang. En fil, der er uploadet i et andet projekt, afvises med de ord, en fil, der ikke længere findes, får: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." eller "The favicon's file could not be found. Upload the favicon again." At uploade billedet igen fra siden løser det.

Din statusside viser kun billeder fra sit eget projekt; et billede, den ikke kan vise, udelades, som om siden ikke havde noget. Dashboardet, API'et og Terraform læser sidens billeder på samme måde: et billede fra et andet projekt kommer tilbage som slet intet billede. De e-mails, siden sender (til abonnenter og til private brugere om deres login), viser dens logo på samme måde: et logo, siden ikke kan vise, udelades også fra dem i stedet for at blive vist som et ødelagt billede.

Disse e-mails har logoet inde i sig, så det vises, selv hvor en mailklient ikke henter billeder fra internettet eller ikke kan nå OneUptime: et PNG-, JPEG-, GIF-, WebP- eller SVG-logo kommer med som et billede i størrelse med e-mailens sidehoved. Et SVG-logo, hvis ord er tekst og ikke former, vises i stedet fra sin adresse, fordi serveren ikke har nogen skrifttype at tegne ordene med: lav teksten om til konturer i dit designværktøj, eller upload en PNG.

### Tema

Kortet **Tema**, lige under logoet, bestemmer, hvordan siden ser ud for dens besøgende. Vælg et af dets tre valg, så gemmes det med det samme; der er ingen knap **Rediger**.

| Valg | Hvad de besøgende ser |
| ------ | ----------------- |
| **Lyst** | Den lyse side, uanset hvordan deres enhed er indstillet. Statussider, der blev oprettet, før indstillingen fandtes, er **Lyst**, så de ser ud, som de altid har gjort. |
| **Mørkt** | Den mørke side, uanset hvordan deres enhed er indstillet. |
| **Som hver besøgendes enhed** | Lyst eller mørkt, som deres enhed er indstillet, og siden skifter med enheden, mens den er åben. En sol- eller måneknap i sidens sidefod lader en besøgende skifte, og deres browser husker valget. |

På den mørke side står logoet på en lys baggrund, så et logo, der er lavet til en hvid side, stadig kan ses. En side med et **Logo til mørkt tema** viser i stedet det på den mørke side, som det er, uden baggrund, i sidehovedet og på login-siderne. De e-mails, siden sender, viser altid logoet.

På sidens adresse på OneUptime, `/status-page/:id`, har en side med **Lyst** eller **Mørkt** også knappen med sol eller måne i sidefoden, så du kan se den i det andet tema, med dens **Logo til mørkt tema**, før du vælger. Et valg der varer, indtil siden genindlæses, og huskes ikke, så siden åbner altid i sit eget tema, for dig og for alle andre, der åbner den adresse. På sidens brugerdefinerede domæner har en side med **Lyst** eller **Mørkt** ingen knap.

En statusside, der oprettes fra nu af, starter med **Som hver besøgendes enhed**. Gennem API'et og Terraform hedder feltet `theme`, en af `Light`, `Dark` eller `System` (**Som hver besøgendes enhed**), skrevet præcis sådan; enhver anden værdi afvises. En Terraform-konfiguration, der ikke angiver noget `theme`, får `Light`, så en konfiguration, der er skrevet før indstillingen, aldrig planlægger en ændring på en side, den styrer.

Temaet står i sidens HTML, så siden tegnes i det fra starten: en mørk side blinker ikke hvidt, mens den indlæses, og browseren tegner sine rullepaneler, sine formularfelter og, på telefoner, sin adresselinje, så de passer til. Alle dele af siden følger det, også login-siden på en privat statusside. Oppetidsbjælkerne beholder de farver, du har valgt. På den mørke side får tekst i en statusfarve en lysere nuance af farven, hvor farven selv ville være svær at læse, og en bjælke, der er for mørk til at kunne ses, får en lysere kant.

Din brugerdefinerede CSS og HTML gælder i begge temaer; [Brugerdefineret HTML, CSS og JavaScript](#brugerdefineret-html-css-og-javascript) fortæller, hvordan du styler det mørke.

### Header-links

Tabellen **Header-links** indeholder linkene i statussidens header, såsom dit websted, din dokumentation eller en supportportal. Hvert link har en **Titel** og et **Link** (en URL, pladsholder `https://link.com`), og du ændrer rækkefølgen ved at trække. Uden links siger tabellen, hvad de er til, med **Tilføj Header-link** nedenunder.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Introtekst

**Introtekst** er det første, besøgende læser på statussidens oversigt, over meddelelserne, den samlede status og dine ressourcer. **Rediger introtekst** åbner et markdown-felt. Den hed tidligere **Beskrivelse af oversigtsside**. Brug den til en sætning med kontekst: hvad siden dækker, og hvor man får support. Et billede, du sætter ind i den, vises for alle sidens besøgende.

### Tre beskrivelser, tre læsere

En statusside har tre beskrivelser, hver opkaldt efter, hvem der læser den:

| Felt | Hvor det angives | Hvem der læser det |
| --- | --- | --- |
| **Intern beskrivelse** | Kortet **Statussidedetaljer** på sidens **Oversigt** | Kun dit team. Besøgende ser den aldrig. |
| **Søgemaskinebeskrivelse** | **Titel og søgemaskinebeskrivelse**, under **Yderligere indstillinger** på **Branding** | Søgemaskiner og linkforhåndsvisninger. |
| **Introtekst** | **Introtekst** på **Branding** | Besøgende, øverst på statussiden. |

Vil du ændre, hvad besøgende læser på siden, så rediger **Introtekst**.

### Sidefod

- **Copyright-information**: **Rediger ophavsret** åbner ét felt, **Copyright-information**, med pladsholderen `Acme, Inc.`.
- **Sidefodslinks**: det samme par **Titel** og **Link** som header-linkene, sorteret ved at trække og tilføjet med **Tilføj Sidefodslink**.

Header-links er til navigation; sidefodslinks er til det med småt, såsom juridiske oplysninger, privatliv og vilkår.

### Yderligere indstillinger

Sidens sidste sektion ligger sammenfoldet under **Yderligere indstillinger**, fordi de færreste nogensinde ændrer det, der står i den. Sammenfoldet nævner dens overskrift de første fire sektioner (**Titel og søgemaskinebeskrivelse**, **Favicon**, **Standardbjælkefarve** og **Regler for bjælkefarver**), derefter hvor mange flere der er (**Sprog** og **Indeksering i søgemaskiner**), og viser hver af dem, der afviger fra det, en ny statusside starter med: en sidetitel eller søgemaskinebeskrivelse, et favicon, en anden standardbjælkefarve end den grønne, alle sider starter med, andre regler for bjælkefarver end de anbefalede, et andet standardsprog end engelsk, en kortere liste over sprog eller indeksering i søgemaskiner slået fra. Klik på den for at åbne den: det er ét kort med sektionerne under hinanden, hver med sin egen titel, adskilt af skillelinjer.

**Titel og søgemaskinebeskrivelse samt favicon.** De angives én gang, hvis overhovedet, og ingen af dem er det, besøgende læser på siden: det er **Introtekst**.

- **Titel og søgemaskinebeskrivelse**: sidens navn i browserfanen og i e-mails til abonnenter og den beskrivelse, søgemaskiner viser. **Rediger** åbner **Sidetitel** (pladsholder `e.g., Acme Status`) og **Søgemaskinebeskrivelse**. Søgemaskiner og linkforhåndsvisninger viser dem, så skriv dem til en kunde, ikke til dit team.
- **Favicon**: **Rediger favicon** åbner uploaden **Favicon**: det lille ikon i browserfanen.

**Historikdiagrammets farver.** Ud over **Tema** er det de eneste indbyggede farveindstillinger på en statusside. Hver bjælke i oppetidshistorikken er en dag.

- **Standardbjælkefarve**: **Rediger standardfarve for bjælker** åbner vælgeren **Standardbjælkefarve**. Det er farven på en dag, som ingen bjælkefarveregel matcher. Alle nye statussider starter med grøn.
- **Regler for bjælkefarver**: en ordnet tabel med regler, som du sorterer ved at trække. Hver regel har **Når oppetid % er større end eller lig med** og **Brug så denne søjlefarve**; tabellens kolonner hedder `When Uptime Percent >=` og `Then, Bar Color is`. Reglerne tjekkes fra toppen, og den første, en dags oppetid når, bestemmer dens farve, så hold højere procenter over lavere: en regel under en med samme eller lavere procent farver aldrig en dag. En ny regels farve er allerede valgt, en som de andre regler endnu ikke bruger; vælg i stedet den, du vil have.
- **Forhåndsvisning af bjælkefarver**: hver farve, en dag kan få, som de fleste ser den (**Fuldt farvesyn**), og som personer med rød-grøn farveblindhed ser den (**Deuteranopi (rød-grøn)**, **Protanopi (rød-grøn)**). Den advarer, når to farver ser ens ud for dem, og når en regel aldrig farver en dag.

En dag, siden ikke har data for, tegnes altid grå med diagonale striber, uanset hvad reglerne siger. Uden regler får en dag farven fra den mest alvorlige monitorstatus, den havde, uanset hvor kort: to minutter Offline farver hele dagen i Offline-farven. Derfor starter en statusside, der er oprettet i dashboardet, med de anbefalede regler, som farver en dag efter, hvor længe den var nede:

| Når oppetid % er mindst | Bjælkefarve | På en hel dag |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` grøn | Intet nedbrud |
| 99 | `#fde047` lysegul | Op til 14 minutter 24 sekunder nede |
| 95 | `#c2410c` mørk orange | Op til 72 minutter nede |
| 0 | `#7f1d1d` meget mørk rød | Mere end 72 minutter nede |

En dags oppetid måles over den del af dagen, der har data, og tæller de statusser, der er valgt i **Tæller som nedetid**. De anbefalede farver adskiller sig i lyshed såvel som i farvetone, så personer med rød-grøn farveblindhed, omkring hver tolvte mand, kan skelne dem fra hinanden; den grønne for Operational og den røde for Offline, som monitorstatusser starter med, ser næsten ens ud for dem. En side, der er oprettet før disse regler eller via API'et eller Terraform, har ingen regler, før du tilføjer nogle: en tom tabel **Regler for bjælkefarver** og **Forhåndsvisning af bjælkefarver** tilbyder begge **Brug anbefalede regler**. Via API'et sender du `"miscDataProps": {"addRecommendedBarColorRules": true}` med den anmodning, der opretter statussiden.

Hvor mange dage diagrammet dækker, angives ikke her. Det er **Oppetidshistorik** på kortet **Hvad din statusside viser** under **Avanceret → Indstillinger**, fra 1 til 90 dage. Hvilke monitorstatusser der tæller som nede, er **Tæller som nedetid** i samme række på det kort.

**Sprog.** Sektionen **Sprog** angiver den sprogvælger, besøgende får i sidens sidefod. **Rediger sprog** åbner to felter:

| Felt | Hvad det gør |
| ----- | ------------ |
| **Standardsprog** | Det sprog, førstegangsbesøgende ser, valgt fra en liste, der nævner hvert sprog på sproget selv og på engelsk (`Deutsch (German)`). Standard er engelsk, og besøgende kan altid skifte fra sidefoden. Abonnenter får også deres beskeder på det, medmindre de læste siden på et andet sprog, da de abonnerede. |
| **Aktiverede sprog** | En flervalgsliste, pladsholder `All languages`. Lad den stå tom, så tilbydes alle understøttede sprog; vælg nogle få, så viser sidefoden kun dem. |

OneUptime leveres med atten sprog: engelsk, tysk, fransk, spansk, italiensk, portugisisk, nederlandsk, dansk, norsk, svensk, russisk, japansk, koreansk, kinesisk (forenklet), kinesisk (traditionelt), hindi, persisk og arabisk. Persisk og arabisk læses fra højre mod venstre, så en side vist på et af dem er bygget op fra højre, fra første øjeblik, når det sprog er dens standardsprog. Oppetidsbjælkerne begynder stadig til venstre med den ældste dag.

**Indeksering i søgemaskiner.** Én kontakt, **Tillad søgemaskiner at indeksere denne statusside**, afgør, om Google, Bing og andre søgemaskiner må vise siden. Den er slået til som standard. Der er ingen knap **Rediger**: kontakten gemmes i det øjeblik, du slår den om. Slå den fra, så serveres siden med `noindex, nofollow` (et robots-metatag og en header `X-Robots-Tag`); alle med linket kan stadig åbne den. Søgemaskiner kan være et par uger om at fjerne en side, de allerede har indekseret. Kontakten gælder kun siden på dens brugerdefinerede domæner. Dens forhåndsvisnings-URL serveres altid med `noindex, nofollow`, så en statusside først vises i søgeresultater, når den har et brugerdefineret domæne.

> [!TIP]
> Slå **Tillad søgemaskiner at indeksere denne statusside** fra, mens en side kun er intern eller stadig ved at blive sat op, så en halvfærdig side ikke begynder at rangere på dit varemærke.

## Oppetidsprocent og nedetidsstatusser

Begge ligger i rækken **Oppetidshistorik** på kortet **Hvad din statusside viser** under **Statussider → din side → Avanceret → Indstillinger** (`{id}/settings`). Der er ingen knap **Rediger**: hver indstilling gemmes i det øjeblik, du ændrer den.

- **Vis samlet oppetidsprocent**: en kontakt, slået fra som standard. Mens den er slået til, vælger **Præcision** ved siden af, hvor mange decimaler procenten viser: `99%`, `99.9%`, `99.99%` (standard) eller `99.999%`. På OneUptime Cloud kræver det planen **Scale** at slå procenten til; dens præcision kan ændres på alle planer.
- **Tæller som nedetid**: monitorstatusserne, som farvede mærker, hvis tid tæller mod oppetiden på denne side. Her afgør du for eksempel, om en forringet status tæller mod oppetiden. Mindst én status forbliver valgt.

De var tidligere to selvstændige kort, **Samlet oppetidsprocent** og **Nedetidsmonitorstatusser**, hver bag en knap **Rediger**. Se [At vælge hvad der vises på siden](/docs/status-pages/index#at-vælge-hvad-der-vises-på-siden) for resten af kortet.

## Brugerdefineret HTML, CSS og JavaScript

**Statussider → din side → Branding → HTML, CSS og JavaScript** (`{id}/custom-code`) har fire kort, der hver redigeres for sig og gemmes i en kolonne på statussiden:

| Kort | Kolonne | Hvad det indeholder |
| ---- | ------ | ------------- |
| **Header-HTML** | `headerHTML` | HTML, der vises i stedet for sidens header, dens logo og header-links (pladsholder `Insert Custom HTML here.`). |
| **Sidefods-HTML** | `footerHTML` | HTML, der vises i stedet for sidens sidefod med dens links og skift af sprog og tema. |
| **Brugerdefineret CSS** | `customCSS` | Typografi for hele siden (pladsholder `Insert Custom CSS here.`). |
| **Brugerdefineret JavaScript** | `customJavaScript` | Et script, siden kører (pladsholder `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> Brugerdefineret HTML, CSS og JavaScript serveres kun på et bekræftet brugerdefineret domæne. De er slået fra på standardadressen `/status-page/:id`, fordi den adresse deler oprindelse med det sted, hvor man er logget ind i OneUptime.

På OneUptime Cloud kræver det planen **Growth** at tilføje eller ændre nogen af dem. At tømme et af dem virker på alle planer, så brugerdefineret kode, der blev tilføjet i en prøveperiode, altid kan fjernes.

**Der er ingen vælger til brandfarve.** Ud over **Tema**, der gør siden lys eller mørk, er de eneste indbyggede farveindstillinger nogen steder **Standardbjælkefarve** og reglerne for historikdiagrammets bjælkefarver under **Yderligere indstillinger** på siden **Branding**. Skrifttyper, baggrundsfarver, accentfarver og justeringer af layoutet går alle gennem **Brugerdefineret CSS**. Hvis du har ledt efter et felt til en "brandfarve", er dette svaret: det findes ikke, og denne boks er måden at gøre det på.

**Brugerdefineret kode i det mørke tema.** Din brugerdefinerede CSS og HTML gælder i begge temaer. Mens siden er mørk, har dens `<html>`-element klassen `dark`, så en CSS-regel, der starter med `html.dark`, kun styler det mørke tema: `html.dark .my-banner { background: #1e293b; }`. En regel uden den gælder i begge, så en baggrunds- eller tekstfarve, du sætter til den lyse side, bevares også på den mørke: tjek din brugerdefinerede CSS i begge temaer. Har siden brugerdefineret CSS eller HTML i header eller sidefod, siger kortet **Tema** det under sine valg.

> [!WARNING]
> Brugerdefineret JavaScript kører i dine besøgendes browsere på en side, folk åbner netop, når de tror, noget er gået i stykker. Hold det lille, host selv det, det indlæser, hvor du kan, og test det, før du stoler på det.

## Brugerdefinerede domæner

Som standard kan en statusside nås på forhåndsvisnings-URL'en på dens skærm **Oversigt**. For at lægge den på dit eget værtsnavn går du til **Statussider → din side → Branding → Brugerdefinerede domæner** (`{id}/domains`).

Kortet **Brugerdefinerede domæner** siger, hvad du skal gøre: peg hvert domænes CNAME-post mod din installations CNAME-post til statussider, så udsteder OneUptime domænets SSL-certifikat og fornyer det for dig. Uden noget sat op siger tabellen **Ingen tilpassede domæner endnu** med **Tilføj brugerdefineret domæne** nedenunder. Tabellen har to kolonner, **Domæne** og **Status**, og filtre for **Domæne**, **CNAME gyldig** og **SSL provisioneret**.

At lægge siden på dit domæne tager tre trin, alle på denne side, og kun de to første er dine:

1. **Tilføj domænet**: skriv den adresse, folk skal åbne, såsom `status.yourcompany.com`.
2. **Tilføj dets DNS-poster** hos din DNS-udbyder. Dialogen **DNS-opsætning** viser dem: en CNAME-post for adressen og, første gang projektet bruger et domæne, en TXT-post, der viser, at projektet ejer det.
3. **Det gratis SSL-certifikat udstedes automatisk**, så snart posterne er fundet. Der er ingen knap at trykke på.

```mermaid title="Fra et nyt brugerdefineret domæne til HTTPS"
flowchart TB
    A["Skriv adressen"] --> B["DNS-opsætning viser posterne"]
    B --> C["Tilføj dem hos din DNS-udbyder"]
    C --> D{"Poster fundet?"}
    D -->|"Ikke endnu"| E["Tjek nu siger, hvad det fandt"]
    E --> D
    D -->|"Ja"| F["Domæne bekræftet"]
    F --> G["Gratis certifikat bestilt hos Let's Encrypt"]
    G --> H["Serveret over HTTPS, normalt inden for 15 minutter"]
```

### Før du starter

- **Din installation skal have en CNAME-post til statussider.** OneUptime Cloud har en. På en selvhostet installation sætter du den til et værtsnavn, der peger på din OneUptime-server (en A-post), og sørger for, at serveren svarer på port 80 og 443: besøgende og Let's Encrypt når hvert brugerdefineret domæne dér. Uden den siger kortet og dialogen **DNS-opsætning** "Custom Domains not enabled for this OneUptime installation" i stedet for at vise en post.
- **En selvhostet server tjekkes først.** **Tilføj brugerdefineret domæne** og **DNS-opsætning** siger, hvad serveren stadig mangler, før et brugerdefineret domæne kan virke, under "Denne server er endnu ikke klar til brugerdefinerede domæner": om indstillingen for CNAME-posten er sat, om dens værtsnavn kan slås op, om det når denne OneUptime-installation på port 80 og tager imod forbindelser på port 443, og om serveren udsteder gratis certifikater. Hver linje siger, hvad der skal ændres, og hvor. Tjekkene kører fra selve serveren, så folk uden for dit netværk skal kunne nå værtsnavnet på de samme porte.

:::tabs
@tab Docker Compose
```ini title="config.env"
STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com
```
@tab Kubernetes
```yaml title="values.yaml"
statusPage:
  cnameRecord: oneuptime.yourcompany.com
```
:::

### Tilføj domænet

:::steps
#### Åbn Tilføj brugerdefineret domæne

Klik på **Tilføj brugerdefineret domæne** under **Brugerdefinerede domæner**. Dialogen beder om én ting.

#### Skriv adressen

I **Domæne** (pladsholder `status.example.com`) skriver du hele den adresse, folk skal åbne, såsom `status.yourcompany.com`. Et indsat link virker også: kun dets værtsnavn beholdes. For at bruge roden af et domæne skriver du selve domænet.

#### Behold det gratis certifikat, eller upload dit eget

**Flere felter** er foldet sammen, og dets overskrift siger, hvilket certifikat domænet vil bruge: "Vi udsteder et gratis SSL-certifikat til dette domæne og fornyer det automatisk." Åbn det kun for at bruge dit eget certifikat: slå **Upload brugerdefineret certifikat** til, og indsæt derefter **Certifikat** og **Privat certifikatnøgle** i PEM-format. Begge er så påkrævede. Nøglen gemmes krypteret og vises aldrig igen. Et certifikat og en nøgle, der ikke hører sammen, afvises, med årsagen under det felt, der er forkert. Det samme gælder et certifikat, der er udløbet eller endnu ikke er gyldigt, og et, hvis navne ikke dækker domænet: et wildcard-certifikat dækker navnene ét niveau under sit eget.

#### Fortsæt

Klik på **Fortsæt**. Hvis projektet har bekræftet det domæne, adressen ligger på, tilføjes domænet, og dets **DNS-opsætning** åbner med den CNAME-post, der skal tilføjes. Hvis ikke, tilføjer OneUptime det domæne under **Projektindstillinger → Avanceret → Domæner**, og **DNS-opsætning** åbner med begge poster, så du bekræfter domænet lige dér uden at forlade siden.
:::

Et domænes fulde navn ligger fast, når du tilføjer det, så **Rediger** ændrer kun dets certifikat. På et domæne, der serverer dit eget certifikat, er **Privat certifikatnøgle** tom i dialogen **Rediger**: lad den stå tom for at beholde den gemte nøgle, hvilket er alt, hvad et certifikat fornyet med samme nøgle har brug for, eller indsæt en ny nøgle. På et domæne med det gratis certifikat beder **Upload brugerdefineret certifikat** om nøglen, når du slår det til. For at bruge en anden adresse tilføjer du den og sletter den gamle. Et navn, som et dashboard eller en formular allerede bruger, i et hvilket som helst projekt, afvises: ét domæne viser én statusside, ét dashboard eller én formular.

At tilføje et domæne til projektet kræver tilladelse til at oprette projektdomæner (**Create Domain**, eller Projektejer eller Projektadministrator), og at bekræfte det kræver **Edit Domain**. Uden dem siger dialogen, hvem der kan gøre det.

### DNS-opsætning og bekræftelse

Dialogen **DNS-opsætning** viser hver post, der stadig mangler hos din DNS-udbyder, ét felt pr. række, hvert med en kopiknap:

| Post | **Type** | **Navn** | **Værdi** |
| ------ | -------- | -------- | --------- |
| Viser, at projektet ejer domænet, indtil det er bekræftet | `TXT` | Domænet, for eksempel `yourcompany.com` | Dets bekræftelsestekst, `oneuptime-verification-…` |
| Peger adressen mod OneUptime | `CNAME` | Den fulde adresse, for eksempel `status.yourcompany.com` | Din installations CNAME-post til statussider |

Du tilføjer TXT-posten én gang pr. domæne: hver senere adresse på det behøver kun sin CNAME-post. For en adresse under domænet ligger de to på forskellige navne, fordi et navn med en CNAME-post ikke kan have nogen anden post; for selve roddomænet ligger ALIAS- eller CNAME-flattening-posten ved siden af TXT-posten.

> [!NOTE]
> For et roddomæne, uden underdomæne, tilføjer dialogen en bemærkning: mange DNS-udbydere tillader ikke en CNAME-post der. Brug i stedet din udbyders ALIAS-, ANAME- eller CNAME-flattening-post med samme værdi.

Klik på **Tjek nu** for at slå posterne op med det samme. Den tjekker TXT-posten først, og så snart den er fundet, tilføjer den domænet til statussiden og tjekker dets CNAME-post. Hver post viser derefter sin egen status, **Fundet**, **Forkert værdi**, **Ikke fundet endnu** eller **Kunne ikke tjekke**, og under den, hvad OneUptime slog op, og hvad der kom tilbage, med hvad der skal ændres:

- "Vi slog CNAME-posten for status.yourcompany.com op og fik intet." Posten er der ikke endnu, eller den er ikke synlig endnu: en ny post kan være et stykke tid om at dukke op.
- "Vi slog CNAME-posten for status.yourcompany.com op og fik other.example.net, men forventede oneuptime.yourcompany.com." Posten peger et andet sted hen: ret dens værdi.
- "Vi slog CNAME-posten for status.yourcompany.com op og fik intet, men navnet svarer med adressen 203.0.113.10." Navnet har en A-post, eller dets DNS-udbyder proxyer eller flader det ud (det gør Cloudflares orange sky), hvilket skjuler CNAME-posten for alle: erstat A-posten, eller sæt navnet til kun DNS.

OneUptime følger hele CNAME-kæden, så en post, der peger på et af dine egne navne, som igen peger på din installations post, tæller med. Det gør et navn, hvis forespørgsler når OneUptime, også, selv når dets DNS-udbyder skjuler CNAME-posten.

Så snart CNAME-posten er fundet, siger dialogen "Din CNAME-post er bekræftet." og hvad der derefter sker med certifikatet. Det gratis certifikat bestilles i det øjeblik. Hvis forespørgsler til adressen stadig ikke når OneUptime, for eksempel fordi en proxy foran en selvhostet server ikke sender adressen videre, siger dialogen det: certifikatet kan ikke udstedes, før de gør.

OneUptime tjekker CNAME-posten for hvert ubekræftet domæne og bekræfter dit, så snart den er live, uanset om du vender tilbage eller ej: hvert 15. minut den første time efter, at domænet er tilføjet, hver time det første døgn, dagligt de første 30 dage og ugentligt derefter. Hvis du redigerer domænet, eller et **Tjek nu** ikke finder nogen post, begynder det forfra. Indtil et domæne er bekræftet, og dets certifikat er på plads, har dets række handlingen **DNS-opsætning**, der åbner den samme dialog. På et bekræftet domæne, hvis certifikatbestilling bliver ved med at mislykkes, eller hvis certifikat er udløbet, bestiller **Tjek nu** der igen og viser, hvorfor den sidste bestilling mislykkedes. Den bestiller højst én gang pr. domæne hvert 15. minut; ind imellem bliver OneUptime selv ved med at prøve igen.

### SSL-certifikater

Hvert brugerdefineret domæne får et gratis certifikat fra Let's Encrypt, der udstedes og fornyes automatisk. Der er intet at klikke på:

- **Tjek nu** bestiller certifikatet i det øjeblik, posten findes. Dialogen siger derefter, at certifikatet normalt er live inden for 15 minutter.
- Når et planlagt tjek bekræfter et domæne, bestiller det domænets certifikat i samme tjek.
- Fornyelse sker automatisk, i god tid før certifikatet udløber. Hvis din DNS ikke svarer et øjeblik, mens et certifikat fornyes, bliver certifikatet ved med at blive serveret og fornyes ved et senere forsøg. Et mislykket DNS-tjek fjerner aldrig et certifikat, der stadig er gyldigt.

Et nyt certifikat serveres inden for 15 minutter efter udstedelsen, fordi certifikaterne så ofte skrives ud til de servere, der svarer for dit domæne. Kolonnen Status siger _normalt_ inden for 15 minutter: når mange domæner venter på én gang, behandles de nogle få ad gangen.

Hvert OneUptime-certifikat bestilles fra én delt Let's Encrypt-konto, og Let's Encrypt begrænser, hvor mange nye bestillinger én konto må afgive på kort tid, og hvor ofte en bestilling for det samme domæne må mislykkes. OneUptime holder alle sine bestillinger (nye domæner, **Tjek nu**, genudstedelser og fornyelser) inden for de grænser samlet, og fornyelser kommer altid først, så en bølge af nye domæner aldrig holder de fornyelser tilbage, der holder eksisterende domæner online.

Hvis en bestilling mislykkes, siger domænets kolonne Status det, med årsagen på linjen under, og **Tjek nu** i **DNS-opsætning** viser det også. OneUptime bliver selv ved med at prøve og venter lidt længere efter hver fejl i træk, så et domæne, hvis bestilling bliver ved med at mislykkes, ikke bruger de bestillinger, alle andre domæner har brug for. De almindelige årsager er en CAA-post på dit domæne, der ikke tillader `letsencrypt.org`, og, på en selvhostet installation, en server, som Let's Encrypt ikke kan nå på port 80; på en selvhostet installation står detaljerne i workerens logs. Når du har rettet årsagen, klikker du på **Tjek nu** for at bestille igen med det samme. Den afgiver højst én bestilling pr. domæne hvert 15. minut; et klik ind imellem viser, hvordan den sidste bestilling gik.

Hvis du har uploadet dit eget certifikat under **Flere felter**, serverer OneUptime det i stedet, inden for 15 minutter efter du har gemt. Upload dets afløser, før det udløber, ved at redigere domænet.

Når et domæne er ved at holde op med at åbne over HTTPS af en årsag, som kun dit projekt kan rette, får Projektejerne en e-mail, der nævner domænet, hvorfor, den dato, det holder op med at virke, og dets side **Brugerdefinerede domæner**, og projektets Opsætningens tilstand siger det øverst. Det er et gratis certifikat, der ikke er blevet fornyet i en dag med under tre uger tilbage, en CNAME-post, der ikke længere peger på OneUptime, mens certifikatet stadig leveres, eller et certifikat, du har uploadet, der udløber inden for 30 dage, og igen inden for 7. Hver af dem fortælles én gang, i højst én e-mail om dagen. En selvhostet server sender ingen sådan e-mail med `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` i Helm-chartet).

En selvhostet installation udsteder gratis certifikater, når den har en Let's Encrypt-kontonøgle. Med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet) laver OneUptime en og beholder den. Bag en proxy, du selv har, gør `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` i Helm-chartet) det samme: brugerdefinerede domæner skal så nå selve serveren på port 80 og 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` i Helm-chartet) sætter i stedet en nøgle, du selv vælger. Med ingen af disse udsteder den ingen gratis certifikater. Der er et domæne live, så snart dets CNAME-post er bekræftet, og dets Status-kolonne siger det: lever dets HTTPS via din egen proxy eller load balancer, eller upload et certifikat under **Flere felter**.

### Genudsted et certifikat

Automatisk fornyelse dækker det almindelige tilfælde, men nogle gange vil du have et helt nyt certifikat med det samme: en privat nøgle, du hellere ikke vil beholde, et certifikat, din egen scanner ikke bryder sig om, eller et domæne, der er ændret et andet sted. Så snart der er bestilt et gratis certifikat til et domæne, viser dets række handlingen **Reissue SSL**.

Dens dialog, **Reissue SSL Certificate for this Status Page**, beder Let's Encrypt om et nyt certifikat til domænet og erstatter det, der serveres, med det. Din statusside forbliver online med det eksisterende certifikat imens, og det nye certifikat serveres inden for 15 minutter. Klik på **Reissue SSL Certificate** for at bestille det.

> [!NOTE]
> Et domæne kan kun genudstedes én gang hver 24. time. Let's Encrypt begrænser, hvor ofte det samme domæne kan udstedes, og hvert OneUptime-certifikat bestilles fra én delt konto, også de automatiske fornyelser, der holder alle andres sider online. Inden for det vindue fortæller dialogen dig, hvor lang tid der er tilbage, i stedet for at bestille. Hvis der i det øjeblik bestilles et certifikat til domænet, eller hvis installationens Let's Encrypt-bestillinger er brugt op for nu, siger dialogen det, der bestilles intet, og trykket tæller ikke som din genudstedelse.

Handlingen vises ikke på et domæne, der bruger et certifikat, du har uploadet: der er intet Let's Encrypt-certifikat at genudstede, så upload i stedet et nyt ved at redigere domænet. Den vises heller ikke, før domænets første certifikat er bestilt, hvilket sker af sig selv, så snart dets CNAME-post er bekræftet.

Den samme knap, med den samme grænse på 24 timer, findes på dashboards' brugerdefinerede domæner under **Dashboards → dit dashboard → Offentligt link → Brugerdefinerede domæner**, som fungerer på samme måde som statussiders brugerdefinerede domæner: se [Deling & offentlige dashboards](/docs/dashboards/sharing#brugerdefinerede-domæner).

### Sådan læser du domænets kolonne Status

Kolonnen **Status** siger, hvor langt hvert domæne er på vej mod HTTPS, i en af ti tilstande. Når en bestilling mislykkedes, står årsagen på linjen under.

| Hvad kolonnen Status siger | Hvad det betyder |
| --------------------------- | ------------- |
| Venter på DNS: tilføj CNAME-posten. | CNAME-posten er ikke fundet endnu. Åbn **DNS-opsætning** for at se posten, tilføj den hos din DNS-udbyder, og klik derefter på **Tjek nu**, eller vent på det næste planlagte tjek. |
| Udsteder et gratis certifikat, normalt inden for 15 minutter. | Posten er bekræftet, og certifikatet bliver bestilt eller skrevet ud. Du skal ikke gøre noget. |
| Kunne endnu ikke udstede et gratis certifikat. Vi bliver ved med at prøve. | Posten er bekræftet, men bestillingen af dens certifikat mislykkedes af årsagen på linjen under. Ret årsagen, åbn derefter **DNS-opsætning**, og klik på **Tjek nu** for at bestille igen med det samme. |
| Certifikatet er udløbet. Vi bliver ved med at prøve at forny det. | Domænets certifikat er udløbet, fordi fornyelserne mislykkedes. Åbn **DNS-opsætning**, og klik på **Tjek nu** for at forny det med det samme og se hvorfor. |
| Certifikat udstedt, fornyes automatisk. | Færdig. Domænet serverer sit certifikat over HTTPS, og OneUptime fornyer det. |
| Certifikat udstedt, men fornyelsen mislykkedes. Vi bliver ved med at prøve. | Domænet serverer stadig et gyldigt certifikat, men dets seneste fornyelse mislykkedes af årsagen på linjen under. OneUptime prøver igen i god tid før certifikatet udløber. |
| Bruger dit uploadede certifikat. | Posten er bekræftet, og domænet serveres med det certifikat, du har uploadet. |
| Det uploadede certifikat udløber snart. Upload et fornyet. | Det certifikat, du uploadede, udløber inden for 30 dage, på datoen på linjen nedenunder. Rediger domænet, og indsæt dets fornyede certifikat inden da. Projektets Opsætningens tilstand siger det også. |
| Det uploadede certifikat er udløbet. Upload et fornyet. | Det certifikat, du uploadede, udløb på datoen på linjen nedenunder, så browsere afviser domænet. Rediger domænet, og indsæt dets fornyede certifikat. |
| Bekræftet. Bruger din egen proxys HTTPS. | På en selvhostet installation uden en Let's Encrypt-kontonøgle er posten bekræftet, og domænet er live. Dets HTTPS klarer din egen proxy, medmindre du uploader et certifikat. |

:::details Et domæne bliver stående på "Venter på DNS" længe efter, at jeg har tilføjet posten
Åbn **DNS-opsætning**, og klik på **Tjek nu**: under posten står, hvad OneUptime slog op, og hvad der kom tilbage. Tjek, at postens navn er det fulde domæne, såsom `status.yourcompany.com`, og at dens værdi matcher din installations CNAME-post. Hvis der står, at navnet svarer med en adresse, har navnet en A-post eller er proxyet af sin DNS-udbyder: erstat A-posten, eller sæt navnet til kun DNS. På et roddomæne bruger du en ALIAS-, ANAME- eller flattened CNAME-post.
:::

:::details Kolonnen Status siger, at den ikke kunne udstede et gratis certifikat
Kolonnen Status giver Let's Encrypts egen årsag, og hvad du skal gøre ved den: ofte en CAA-post på dit domæne, der udelader `letsencrypt.org`, eller, på en selvhostet installation, en server, der ikke svarer på port 80. Ret årsagen, og klik derefter på **Tjek nu** i **DNS-opsætning** for at bestille igen.
:::

### Hvem der kan tjekke og genudstede

**Tjek nu**, bestilling af et domænes certifikat og **Reissue SSL** ændrer domænet, så de kræver tilladelse til at redigere det: **Edit Status Page Domain** eller en rolle, der indeholder den (Projektejer, Projektadministrator, Projektmedlem, Statussideadministrator eller Statussidemedlem).

Den, der kun kan læse domænet, såsom en Seer eller en Statussideseer, ser stadig kolonnen **Status** og den post, der skal tilføjes, i **DNS-opsætning**. For dem er **Tjek nu** og **Reissue SSL** låst og siger, hvilken tilladelse der kræves. OneUptime bliver under alle omstændigheder selv ved med at tjekke hvert domæne og bestille dets certifikat.

Det samme gælder API-nøgler. En nøgle, der kun kan læse statussidedomæner, kan ikke kalde `verify-cname`, `check-dns`, `order-ssl` eller `reissue-ssl` på `/status-page-domain`. Giv den **Read Status Page Domain** og **Edit Status Page Domain**, hvis den har brug for det. Når posten ikke er fundet, afviser `verify-cname` med, hvad den slog op, og hvad der kom tilbage, med de samme ord, som **DNS-opsætning** viser; `check-dns` svarer for hver post, den slog op, uanset udfaldet.

## Powered by OneUptime

Linjen "Powered by OneUptime" er ikke en brandingindstilling. Den har sit eget kort, **Powered by OneUptime**, sammenklappet under **Yderligere indstillinger** under kortet **Hvad din statusside viser** under **Statussider → din side → Avanceret → Indstillinger** (`{id}/settings`): **Vis "Powered By OneUptime"-branding**, slået til som standard. Slå den fra for at skjule linjen; den gemmes med det samme. På OneUptime Cloud kræver det planen **Scale** at skjule den. Ved selvhosting er det en del af Enterprise Edition at skjule den: på Community Edition viser alle statussider linjen.

## Næste skridt

:::cards
- [Statussider – Oversigt](/docs/status-pages/index): Hvad siden viser, og hvem der kan se den.
- [Statusside – ressourcer og grupper](/docs/status-pages/resources-and-groups): Vælg, hvad besøgende faktisk ser på siden.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers): De e-mails, der bærer dit logo og linker til dit domæne.
- [Offentlig API](/docs/status-pages/public-api): Læs siden som JSON, også på dit eget domæne.
:::
