# Statuspagina – branding en domeinen

Uw statuspagina is het enige scherm van OneUptime waar uw klanten naar kijken, dus het moet eruitzien als het uwe en op uw eigen domein staan, zoals `status.yourcompany.com`. Deze pagina loopt de pagina **Huisstijl** kaart voor kaart door en zet daarna de statuspagina op uw domein: voeg het domein toe, voeg zijn DNS-records toe, en het gratis SSL-certificaat volgt vanzelf.

> [!TIP]
> Nieuw hier? Volg eerst de handleiding: [Een statuspagina publiceren](/docs/guides/status-page).

:::cards
- [De pagina Huisstijl](#de-pagina-huisstijl): Logo, thema, titel, favicon, links, footer, kleuren en talen.
- [Aangepaste HTML, CSS en JavaScript](#aangepaste-html-css-en-javascript): Alles wat de ingebouwde instellingen niet dekken.
- [Aangepaste domeinen](#aangepaste-domeinen): Uw eigen hostnaam, met een gratis certificaat.
- [De kolom Status](#de-kolom-status-van-het-domein-lezen): Hoe ver elk domein op weg is naar HTTPS.
:::

## Waar elke huisstijlinstelling staat

Open een statuspagina: de sectie **Huisstijl** van het zijmenu heeft drie items:

| Pagina | Wat u daar instelt |
| ---- | ------------------ |
| **Huisstijl** | Logo en omslagafbeelding, het thema (licht, donker, of zoals het apparaat van elke bezoeker is ingesteld), koptekstlinks, de introductietekst, de copyrightregel en de footerlinks. Ingeklapt onder **Meer instellingen**: de paginatitel en de zoekmachinebeschrijving, de favicon, de kleuren van de geschiedenisgrafiek, de talen en de indexering door zoekmachines. |
| **Aangepaste domeinen** | Uw eigen domein, het DNS-record ervan en het gratis SSL-certificaat ervan. |
| **HTML, CSS & JavaScript** | Koptekst-HTML, footer-HTML, aangepaste CSS, aangepaste JavaScript. |

Drie dingen die op huisstijl lijken, staan in plaats daarvan onder **Statuspagina's → uw pagina → Geavanceerd → Instellingen** (`{id}/settings`), omdat ze bepalen wat de pagina toont en niet hoe die eruitziet: het totale uptimepercentage, welke monitorstatussen tegen de uptime tellen, en de regel "Powered by OneUptime". De eerste twee zijn rijen van de kaart **Wat uw statuspagina toont** daar, en de regel heeft een eigen kaart, er direct onder, ingeklapt onder **Meer instellingen**.

De huisstijl was vroeger verdeeld over aparte schermen **Basishuisstijl**, **Koptekst**, **Footer**, **Overzichtspagina** en **Talen**. Hun oude adressen (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` en `{id}/languages`) openen nu de pagina **Huisstijl**, dus oude bladwijzers en links blijven werken.

## De pagina Huisstijl

**Statuspagina's → uw pagina → Huisstijl → Huisstijl** (`{id}/branding`). Elke kaart wordt apart opgeslagen. Na het logo en het thema volgen de kaarten uw statuspagina van boven naar beneden: de links in de koptekst, de introductietekst bovenaan het overzicht, en dan de footer. Wat weinig mensen wijzigen, staat ingeklapt onder **Meer instellingen**, onderaan: de titel en de zoekmachinebeschrijving, de favicon, de kleuren van de geschiedenisgrafiek, de talen en de indexering door zoekmachines.

### Logo en omslagafbeelding

De eerste kaart, **Logo en omslagafbeelding**, heeft een knop **Afbeeldingen bewerken** die twee stappen opent:

| Stap | Velden |
| ---- | ------ |
| **Logo** | De upload van het logo (plaatshouder `Upload logo`), **Logo voor donker thema** (plaatshouder `Upload logo for the dark theme`), een optioneel logo gemaakt voor een donkere achtergrond, en **Alternatieve tekst voor logo** (plaatshouder `Logo of My Company`). Laat de alt-tekst leeg en de titel van de statuspagina wordt in plaats daarvan gebruikt. |
| **Omslagafbeelding** | **Omslag**, een upload (plaatshouder `Upload cover image`) voor de brede banner achter de koptekst, en **Alternatieve tekst voor omslagafbeelding**. Laat de alt-tekst leeg als de omslag puur decoratief is. |

Het logo, het logo voor donker thema, de omslagafbeelding en de favicon zijn bestanden die in het eigen project van de statuspagina zijn geüpload, en dat wordt gecontroleerd telkens wanneer er een wordt opgeslagen, vanuit het dashboard, de API, Terraform of een workflow. Een bestand dat in een ander project is geüpload, wordt geweigerd met de woorden die een bestand krijgt dat niet meer bestaat: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." of "The favicon's file could not be found. Upload the favicon again." De afbeelding opnieuw uploaden vanaf de pagina lost het op.

Uw statuspagina toont alleen afbeeldingen van haar eigen project; een afbeelding die ze niet kan tonen, wordt weggelaten, alsof de pagina er geen had. Het dashboard, de API en Terraform lezen de afbeeldingen van de pagina op dezelfde manier: een afbeelding van een ander project komt terug als helemaal geen afbeelding. De e-mails die de pagina stuurt (aan abonnees, en aan privégebruikers over hun aanmelding) tonen haar logo op dezelfde manier: een logo dat de pagina niet kan tonen, wordt ook daaruit weggelaten in plaats van als kapotte afbeelding te verschijnen.

Die e-mails hebben het logo in zich, dus het verschijnt ook waar een e-mailprogramma geen afbeeldingen van internet laadt of OneUptime niet kan bereiken: een PNG-, JPEG-, GIF-, WebP- of SVG-logo gaat mee als een afbeelding op het formaat van de koptekst van de e-mail. Een SVG-logo waarvan de woorden tekst zijn in plaats van vormen, wordt in plaats daarvan vanaf zijn adres getoond, omdat de server geen lettertype heeft om de woorden mee te tekenen: zet de tekst in uw ontwerpprogramma om in contouren, of upload een PNG.

### Thema

De kaart **Thema**, direct onder het logo, bepaalt hoe de pagina er voor haar bezoekers uitziet. Kies een van de drie keuzes en die wordt meteen opgeslagen; er is geen knop **Bewerken**.

| Keuze | Wat bezoekers zien |
| ------ | ----------------- |
| **Licht** | De lichte pagina, hoe hun apparaat ook is ingesteld. Statuspagina's die gemaakt zijn voordat de instelling bestond, staan op **Licht**, dus ze zien eruit zoals altijd. |
| **Donker** | De donkere pagina, hoe hun apparaat ook is ingesteld. |
| **Zoals het apparaat van elke bezoeker** | Licht of donker, zoals hun apparaat is ingesteld, en de pagina wisselt mee met het apparaat zolang ze open is. Met een knop met een zon of een maan in de footer van de pagina kan een bezoeker wisselen, en hun browser onthoudt de keuze. |

Op de donkere pagina staat het logo op een lichte achtergrond, zodat ook een logo dat gemaakt is voor een witte pagina goed zichtbaar blijft. Een pagina met een **Logo voor donker thema** toont op de donkere pagina in plaats daarvan dat logo, zoals het is, zonder achtergrond, in de header en op de aanmeldpagina's. De e-mails die de pagina verstuurt, tonen altijd het logo.

Op het adres van de pagina bij OneUptime, `/status-page/:id`, heeft ook een pagina op **Licht** of **Donker** de knop met de zon of de maan in de footer, zodat u haar in het andere thema kunt zien, met haar **Logo voor donker thema**, voordat u kiest. Een keuze daar geldt tot de pagina opnieuw wordt geladen en wordt niet onthouden, dus de pagina opent altijd in haar eigen thema, voor u en voor iedereen die dat adres opent. Op de aangepaste domeinen van de pagina heeft een pagina op **Licht** of **Donker** geen knop.

Een statuspagina die vanaf nu wordt gemaakt, begint met **Zoals het apparaat van elke bezoeker**. Via de API en Terraform heet het veld `theme`, met een van de waarden `Light`, `Dark` of `System` (**Zoals het apparaat van elke bezoeker**), precies zo geschreven; elke andere waarde wordt geweigerd. Een Terraform-configuratie die geen `theme` instelt, krijgt `Light`, zodat een configuratie die vóór de instelling is geschreven nooit een wijziging plant op een pagina die ze beheert.

Het thema staat in de HTML van de pagina, dus de pagina wordt er vanaf het begin in getekend: een donkere pagina flitst niet wit tijdens het laden, en de browser stemt zijn schuifbalken, zijn formuliervelden en, op telefoons, zijn adresbalk erop af. Elk deel van de pagina volgt het, de aanmeldpagina van een privé-statuspagina inbegrepen. De uptimebalken houden de kleuren die u hebt gekozen. Op de donkere pagina krijgt tekst in een statuskleur een lichtere tint van die kleur waar de kleur zelf moeilijk leesbaar zou zijn, en een balk die te donker is om te zien, krijgt een lichtere rand.

Uw aangepaste CSS en HTML gelden in beide thema's; [Aangepaste HTML, CSS en JavaScript](#aangepaste-html-css-en-javascript) legt uit hoe u het donkere thema opmaakt.

### Koptekstlinks

De tabel **Koptekstkoppelingen** bevat de links in de koptekst van de statuspagina, zoals uw website, uw documentatie of een supportportaal. Elke link heeft een **Titel** en een **Koppeling** (een URL, plaatshouder `https://link.com`), en u herschikt ze door te slepen. Zonder links zegt de tabel waarvoor ze dienen, met **Koptekstkoppeling toevoegen** eronder.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Introductietekst

**Introductietekst** is het eerste wat bezoekers lezen op het overzicht van de statuspagina, boven de aankondigingen, de algemene status en uw resources. **Introductietekst bewerken** opent een markdownveld. Vroeger heette het **Beschrijving overzichtspagina**. Gebruik het voor een zin context: wat deze pagina beslaat en waar men terechtkan voor support. Een afbeelding die u erin zet, wordt aan elke bezoeker van de pagina getoond.

### Drie beschrijvingen, drie lezers

Een statuspagina heeft drie beschrijvingen, elk genoemd naar wie ze leest:

| Veld | Waar u het instelt | Wie het leest |
| --- | --- | --- |
| **Interne beschrijving** | De kaart **Statuspaginadetails** op het **Overzicht** van de pagina | Alleen uw team. Bezoekers zien het nooit. |
| **Zoekmachinebeschrijving** | **Titel en zoekmachinebeschrijving**, onder **Meer instellingen** op **Huisstijl** | Zoekmachines en linkvoorbeelden. |
| **Introductietekst** | **Introductietekst** op **Huisstijl** | Bezoekers, bovenaan de statuspagina. |

Om te wijzigen wat bezoekers op de pagina lezen, bewerkt u de **Introductietekst**.

### Footer

- **Copyrightinformatie**: **Copyright bewerken** opent één veld, **Copyrightinformatie**, met de plaatshouder `Acme, Inc.`.
- **Footerlinks**: hetzelfde paar **Titel** en **Koppeling** als bij de koptekstlinks, herschikt door te slepen en toegevoegd met **Footerlink toevoegen**.

Koptekstlinks zijn voor navigatie; footerlinks zijn voor de kleine lettertjes, zoals juridische informatie, privacy en voorwaarden.

### Meer instellingen

De laatste sectie van de pagina staat ingeklapt onder **Meer instellingen**, omdat weinig mensen ooit wijzigen wat erin staat. Ingeklapt noemt de kop de eerste vier secties (**Titel en zoekmachinebeschrijving**, **Favicon**, **Standaard balkkleur** en **Regels voor balkkleuren**), dan hoeveel er nog meer zijn (**Talen** en **Indexering door zoekmachines**), en toont hij elke sectie die afwijkt van hoe een nieuwe statuspagina begint: een paginatitel of zoekmachinebeschrijving, een favicon, een andere standaard balkkleur dan het groen waarmee elke pagina begint, andere regels voor balkkleuren dan de aanbevolen, een andere standaardtaal dan Engels, een kortere lijst talen, of indexering door zoekmachines die uit staat. Klik erop om hem te openen: het is één kaart, met de secties onder elkaar, elk met een eigen titel, gescheiden door scheidingslijnen.

**Titel en zoekmachinebeschrijving, en favicon.** U stelt ze eenmaal in, als het al nodig is, en geen van beide is wat bezoekers op de pagina lezen: dat is de **Introductietekst**.

- **Titel en zoekmachinebeschrijving**: de naam van de pagina in het browsertabblad en in e-mails aan abonnees, en de beschrijving die zoekmachines tonen. **Bewerken** opent **Paginatitel** (plaatshouder `e.g., Acme Status`) en **Zoekmachinebeschrijving**. Zoekmachines en linkvoorbeelden tonen deze teksten, dus schrijf ze voor een klant, niet voor uw team.
- **Favicon**: **Favicon bewerken** opent de upload **Favicon**: het kleine pictogram in het browsertabblad.

**Kleuren van de geschiedenisgrafiek.** Naast het **Thema** zijn dit de enige ingebouwde kleurinstellingen van een statuspagina. Elke balk van de uptimegeschiedenis is een dag.

- **Standaard balkkleur**: **Standaardkleur van balk bewerken** opent de kiezer **Standaard balkkleur**. Het is de kleur van een dag waarop geen balkkleurregel past. Elke nieuwe statuspagina begint met groen.
- **Regels voor balkkleuren**: een geordende tabel met regels die u door te slepen sorteert. Elke regel heeft **Wanneer uptime % groter is dan of gelijk is aan** en **Gebruik dan deze balkkleur**; de kolommen van de tabel heten `When Uptime Percent >=` en `Then, Bar Color is`. De regels worden van boven naar beneden gecontroleerd, en de eerste die de uptime van een dag bereikt, bepaalt de kleur; houd hogere percentages dus boven lagere: een regel onder een regel met hetzelfde of een lager percentage kleurt nooit een dag. De kleur van een nieuwe regel is al gekozen, een die de andere regels nog niet gebruiken; kies in plaats daarvan de kleur die u wilt.
- **Voorbeeld van balkkleuren**: elke kleur die een dag kan krijgen, zoals de meeste mensen die zien (**Volledig kleurenzicht**) en zoals mensen met rood-groenkleurenblindheid die zien (**Deuteranopie (rood-groen)**, **Protanopie (rood-groen)**). Het waarschuwt wanneer twee kleuren er voor hen hetzelfde uitzien en wanneer een regel nooit een dag kleurt.

Een dag waarvoor de pagina geen gegevens heeft, wordt altijd grijs met diagonale strepen getekend, wat de regels ook zeggen. Zonder regels krijgt een dag de kleur van de ernstigste monitorstatus die hij had, hoe kort ook: twee minuten Offline kleuren de hele dag in de kleur van Offline. Daarom begint een statuspagina die in het dashboard is gemaakt met de aanbevolen regels, die een dag kleuren naar hoe lang hij uit de lucht was:

| Wanneer uptime % minstens is | Balkkleur | Op een volle dag |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` groen | Geen uitval |
| 99 | `#fde047` lichtgeel | Tot 14 minuten 24 seconden uitval |
| 95 | `#c2410c` donkeroranje | Tot 72 minuten uitval |
| 0 | `#7f1d1d` zeer donkerrood | Meer dan 72 minuten uitval |

De uptime van een dag wordt gemeten over het deel van de dag waarvoor gegevens zijn, en telt de statussen die bij **Telt als downtime** zijn gekozen. De aanbevolen kleuren verschillen in helderheid én in tint, zodat mensen met rood-groenkleurenblindheid, ongeveer één op de twaalf mannen, ze uit elkaar kunnen houden; het groen van Operational en het rood van Offline waarmee monitorstatussen beginnen, zien er voor hen bijna hetzelfde uit. Een pagina die vóór deze regels, of via de API of Terraform, is gemaakt, heeft geen regels tot u er een toevoegt: een lege tabel **Regels voor balkkleuren** en **Voorbeeld van balkkleuren** bieden allebei **Aanbevolen regels gebruiken** aan. Stuur via de API `"miscDataProps": {"addRecommendedBarColorRules": true}` mee met het verzoek dat de statuspagina maakt.

Hoeveel dagen de grafiek beslaat, stelt u hier niet in. Dat is **Uptimegeschiedenis** op de kaart **Wat uw statuspagina toont** onder **Geavanceerd → Instellingen**, van 1 tot 90 dagen. Welke monitorstatussen als down tellen, is **Telt als downtime**, in dezelfde rij van die kaart.

**Talen.** De sectie **Talen** stelt de taalkeuze in die bezoekers in de footer van de pagina krijgen. **Talen bewerken** opent twee velden:

| Veld | Wat het doet |
| ----- | ------------ |
| **Standaardtaal** | De taal die bezoekers bij hun eerste bezoek zien, gekozen uit een lijst die elke taal in de eigen taal en in het Engels noemt (`Deutsch (German)`). Standaard is dat Engels, en bezoekers kunnen altijd wisselen via de footer. Abonnees krijgen hun berichten ook in deze taal, tenzij ze de pagina in een andere taal lazen toen ze zich abonneerden. |
| **Ingeschakelde talen** | Een meervoudige selectie, plaatshouder `All languages`. Laat die leeg en elke ondersteunde taal wordt aangeboden; kies er een paar en de footer toont alleen die. |

OneUptime wordt geleverd met achttien talen: Engels, Duits, Frans, Spaans, Italiaans, Portugees, Nederlands, Deens, Noors, Zweeds, Russisch, Japans, Koreaans, Chinees (vereenvoudigd), Chinees (traditioneel), Hindi, Perzisch en Arabisch. Perzisch en Arabisch lees je van rechts naar links, dus een pagina in een van die talen is vanaf rechts opgebouwd, vanaf het eerste moment als die taal de standaardtaal is. De uptimebalken beginnen nog steeds links met de oudste dag.

**Indexering door zoekmachines.** Eén schakelaar, **Zoekmachines toestaan deze statuspagina te indexeren**, bepaalt of Google, Bing en andere zoekmachines de pagina mogen opnemen. Hij staat standaard aan. Er is geen knop **Bewerken**: de schakelaar wordt opgeslagen op het moment dat u hem omzet. Zet hem uit en de pagina wordt geserveerd met `noindex, nofollow` (een robots-metatag en een header `X-Robots-Tag`); iedereen met de link kan de pagina nog steeds openen. Zoekmachines kunnen een paar weken nodig hebben om een pagina te laten vallen die ze al hebben geïndexeerd. De schakelaar geldt alleen voor de pagina op haar aangepaste domeinen. Haar voorbeeld-URL wordt altijd geserveerd met `noindex, nofollow`, dus een statuspagina verschijnt pas in zoekresultaten zodra ze een aangepast domein heeft.

> [!TIP]
> Zet **Zoekmachines toestaan deze statuspagina te indexeren** uit zolang een pagina alleen intern is of nog wordt ingericht, zodat een halfafgemaakte pagina niet gaat scoren op uw merknaam.

## Uptimepercentage en downtimestatussen

Beide staan in de rij **Uptimegeschiedenis** van de kaart **Wat uw statuspagina toont** onder **Statuspagina's → uw pagina → Geavanceerd → Instellingen** (`{id}/settings`). Er is geen knop **Bewerken**: elke instelling wordt opgeslagen op het moment dat u haar wijzigt.

- **Totaal uptimepercentage weergeven**: een schakelaar, standaard uit. Zolang hij aan staat, kiest **Precisie** ernaast hoeveel decimalen het percentage toont: `99%`, `99.9%`, `99.99%` (de standaard) of `99.999%`. Op OneUptime Cloud vereist het aanzetten van het percentage het plan **Scale**; de precisie ervan is in elk plan te wijzigen.
- **Telt als downtime**: de monitorstatussen, als gekleurde labels, waarvan de tijd op deze pagina tegen de uptime telt. Hier bepaalt u bijvoorbeeld of een verminderde status tegen de uptime telt. Er blijft altijd minstens één status gekozen.

Vroeger waren dit twee eigen kaarten, **Totaal uptimepercentage** en **Downtime-monitorstatussen**, elk achter een knop **Bewerken**. Zie [Kiezen wat er op de pagina komt](/docs/status-pages/index#kiezen-wat-er-op-de-pagina-komt) voor de rest van de kaart.

## Aangepaste HTML, CSS en JavaScript

**Statuspagina's → uw pagina → Huisstijl → HTML, CSS & JavaScript** (`{id}/custom-code`) heeft vier kaarten, die elk apart worden bewerkt en in een kolom van de statuspagina worden opgeslagen:

| Kaart | Kolom | Wat het bevat |
| ---- | ------ | ------------- |
| **Koptekst-HTML** | `headerHTML` | HTML die in plaats van de koptekst van de pagina wordt getoond, met het logo en de koptekstlinks (plaatshouder `Insert Custom HTML here.`). |
| **Footer-HTML** | `footerHTML` | HTML die in plaats van de footer van de pagina wordt getoond, met de links en de keuzes voor taal en thema. |
| **Aangepaste CSS** | `customCSS` | Stijlen voor de hele pagina (plaatshouder `Insert Custom CSS here.`). |
| **Aangepaste JavaScript** | `customJavaScript` | Een script dat de pagina uitvoert (plaatshouder `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> Aangepaste HTML, CSS en JavaScript worden alleen op een geverifieerd aangepast domein geserveerd. Op het standaardadres `/status-page/:id` staan ze uit, omdat dat adres de oorsprong deelt waarop u bij OneUptime bent aangemeld.

Op OneUptime Cloud vereist het toevoegen of wijzigen van een ervan het plan **Growth**. Een ervan leegmaken werkt in elk plan, dus aangepaste code die tijdens een proefperiode is toegevoegd, kan altijd worden verwijderd.

**Er is geen kiezer voor een merkkleur.** Naast het **Thema**, dat de pagina licht of donker maakt, zijn de enige ingebouwde kleurinstellingen, waar dan ook, **Standaard balkkleur** en de regels voor de balkkleuren van de geschiedenisgrafiek, onder **Meer instellingen** op de pagina **Huisstijl**. Lettertypen, achtergrondkleuren, accentkleuren en aanpassingen aan de opmaak lopen allemaal via **Aangepaste CSS**. Zocht u een veld voor een "merkkleur", dan is dit het antwoord: dat bestaat niet, en dit vak is de manier om het te doen.

**Aangepaste code in het donkere thema.** Uw aangepaste CSS en HTML gelden in beide thema's. Zolang de pagina donker is, heeft haar `<html>`-element de klasse `dark`, dus een CSS-regel die begint met `html.dark` maakt alleen het donkere thema op: `html.dark .my-banner { background: #1e293b; }`. Een regel zonder dat geldt in beide, dus een achtergrond- of tekstkleur die u voor de lichte pagina instelt, blijft ook op de donkere staan: controleer uw aangepaste CSS in beide thema's. Heeft de pagina aangepaste CSS of HTML in de koptekst of de footer, dan zegt de kaart **Thema** dat onder haar keuzes.

> [!WARNING]
> Aangepaste JavaScript draait in de browsers van uw bezoekers, op een pagina die mensen juist openen wanneer ze denken dat er iets stuk is. Houd het klein, host wat het laadt waar mogelijk zelf, en test het voordat u erop vertrouwt.

## Aangepaste domeinen

Standaard is een statuspagina bereikbaar op de voorbeeld-URL op het scherm **Overzicht** ervan. Om haar op uw eigen hostnaam te zetten, gaat u naar **Statuspagina's → uw pagina → Huisstijl → Aangepaste domeinen** (`{id}/domains`).

De kaart **Aangepaste domeinen** zegt wat u moet doen: laat het CNAME-record van elk domein naar het statuspagina-CNAME-record van uw installatie wijzen, en OneUptime geeft het SSL-certificaat van het domein uit en verlengt het voor u. Zonder iets ingesteld zegt de tabel **Nog geen aangepaste domeinen**, met **Aangepast domein toevoegen** eronder. De tabel heeft twee kolommen, **Domein** en **Status**, en filters voor **Domein**, **CNAME geldig** en **SSL geprovisioneerd**.

De pagina op uw domein zetten kost drie stappen, allemaal op deze pagina, en alleen de eerste twee zijn voor u:

1. **Het domein toevoegen**: typ het adres dat mensen gaan openen, zoals `status.yourcompany.com`.
2. **De DNS-records ervan toevoegen** bij uw DNS-provider. Het dialoogvenster **DNS-instelling** toont ze: een CNAME-record voor het adres en, de eerste keer dat het project een domein gebruikt, een TXT-record dat laat zien dat het domein van het project is.
3. **Het gratis SSL-certificaat wordt automatisch uitgegeven** zodra de records zijn gevonden. Er is geen knop om op te drukken.

```mermaid title="Van een nieuw aangepast domein naar HTTPS"
flowchart TB
    A["Het adres typen"] --> B["DNS-instelling toont de records"]
    B --> C["Ze toevoegen bij uw DNS-provider"]
    C --> D{"Records gevonden?"}
    D -->|"Nog niet"| E["Nu controleren zegt wat het vond"]
    E --> D
    D -->|"Ja"| F["Domein geverifieerd"]
    F --> G["Gratis certificaat besteld bij Let's Encrypt"]
    G --> H["Via HTTPS geserveerd, meestal binnen 15 minuten"]
```

### Voordat u begint

- **Uw installatie heeft een statuspagina-CNAME-record nodig.** OneUptime Cloud heeft er een. Stel het bij een zelfgehoste installatie in op een hostnaam die naar uw OneUptime-server wijst (een A-record), en zorg dat de server antwoordt op de poorten 80 en 443: daar bereiken bezoekers en Let's Encrypt elk aangepast domein. Zonder dat record zeggen de kaart en het dialoogvenster **DNS-instelling** "Custom Domains not enabled for this OneUptime installation" in plaats van een record te tonen.
- **Een zelfgehoste server wordt eerst gecontroleerd.** **Aangepast domein toevoegen** en **DNS-instelling** zeggen onder "This server is not ready for custom domains yet" wat de server nog nodig heeft voordat een aangepast domein kan werken: of de instelling voor het CNAME-record is ingesteld, of de hostnaam ervan wordt omgezet, of hij deze OneUptime bereikt op poort 80 en verbindingen accepteert op poort 443, en of de server gratis certificaten uitgeeft. Elke regel zegt wat u waar moet wijzigen. De controles draaien vanaf de server zelf, dus mensen buiten uw netwerk moeten de hostnaam via dezelfde poorten kunnen bereiken.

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

### Het domein toevoegen

:::steps
#### Aangepast domein toevoegen openen

Klik op **Aangepaste domeinen** op **Aangepast domein toevoegen**. Het dialoogvenster vraagt om één ding.

#### Het adres typen

Typ in **Domein** (plaatshouder `status.example.com`) het volledige adres dat mensen gaan openen, zoals `status.yourcompany.com`. Een geplakte link werkt ook: alleen de hostnaam ervan wordt bewaard. Om het hoofddomein te gebruiken, typt u gewoon het domein zelf.

#### Het gratis certificaat houden, of uw eigen uploaden

**Meer velden** is ingeklapt, en de kop zegt welk certificaat het domein gaat gebruiken: "We geven een gratis SSL-certificaat uit voor dit domein en verlengen het automatisch." Open het alleen om een eigen certificaat te gebruiken: zet **Aangepast certificaat uploaden** aan en plak dan het **Certificaat** en de **Privésleutel van certificaat** in PEM-formaat. Beide zijn dan verplicht. De sleutel wordt versleuteld opgeslagen en nooit meer getoond. Een certificaat en een sleutel die niet bij elkaar horen, worden geweigerd, met de reden onder het veld dat niet klopt. Dat geldt ook voor een certificaat dat is verlopen of nog niet geldig is, en voor een certificaat waarvan de namen het domein niet dekken: een wildcardcertificaat dekt de namen één niveau onder zijn eigen naam.

#### Doorgaan

Klik op **Doorgaan**. Als het project het domein waarop het adres staat al heeft geverifieerd, wordt het domein toegevoegd en opent de **DNS-instelling** ervan, met het CNAME-record dat u moet toevoegen. Zo niet, dan voegt OneUptime dat domein toe aan **Projectinstellingen → Geavanceerd → Domeinen** en opent de **DNS-instelling** met beide records, zodat u het domein meteen daar verifieert, zonder de pagina te verlaten.
:::

De volledige naam van een domein ligt vast zodra u het toevoegt, dus **Bewerken** wijzigt alleen het certificaat ervan. Bij een domein dat uw eigen certificaat aanbiedt, is **Privésleutel van certificaat** leeg in het venster **Bewerken**: laat het leeg om de opgeslagen sleutel te behouden, wat genoeg is voor een certificaat dat met dezelfde sleutel is verlengd, of plak een nieuwe sleutel. Bij een domein met het gratis certificaat vraagt het aanzetten van **Aangepast certificaat uploaden** om de sleutel. Om een ander adres te gebruiken, voegt u dat toe en verwijdert u het oude. Een naam die een dashboard of een formulier al gebruikt, in welk project ook, wordt geweigerd: één domein toont één statuspagina, dashboard of formulier.

Een domein aan het project toevoegen vereist de machtiging om projectdomeinen aan te maken (**Create Domain**, of Projecteigenaar of Projectbeheerder), en het verifiëren vereist **Edit Domain**. Zonder die machtigingen zegt het dialoogvenster wie het kan doen.

### DNS-instelling en verificatie

Het dialoogvenster **DNS-instelling** toont elk record dat nog nodig is bij uw DNS-provider, één veld per rij, elk met een kopieerknop:

| Record | **Type** | **Naam** | **Waarde** |
| ------ | -------- | -------- | --------- |
| Laat zien dat het domein van het project is, totdat het is geverifieerd | `TXT` | Het domein, bijvoorbeeld `yourcompany.com` | De verificatietekst ervan, `oneuptime-verification-…` |
| Laat het adres naar OneUptime wijzen | `CNAME` | Het volledige adres, bijvoorbeeld `status.yourcompany.com` | Het statuspagina-CNAME-record van uw installatie |

U voegt het TXT-record één keer per domein toe: elk later adres op dat domein heeft alleen zijn CNAME-record nodig. Voor een adres onder het domein staan de twee op verschillende namen, omdat een naam met een CNAME-record geen ander record kan hebben; voor het hoofddomein zelf staat het ALIAS- of CNAME-flattening-record naast het TXT-record.

> [!NOTE]
> Voor een hoofddomein, zonder subdomein, voegt het dialoogvenster een opmerking toe: veel DNS-providers staan daar geen CNAME-record toe. Gebruik in plaats daarvan het ALIAS-, ANAME- of CNAME-flattening-record van uw provider, met dezelfde waarde.

Klik op **Nu controleren** om de records meteen op te zoeken. Het controleert eerst het TXT-record en voegt, zodra dat is gevonden, het domein toe aan de statuspagina en controleert het CNAME-record ervan. Elk record toont dan zijn eigen status, **Gevonden**, **Verkeerde waarde**, **Nog niet gevonden** of **Kon niet controleren**, en daaronder wat OneUptime heeft opgezocht en wat er terugkwam, met wat u moet wijzigen:

- "We hebben het CNAME-record van status.yourcompany.com opgezocht en niets gekregen." Het record is er nog niet, of nog niet zichtbaar: een nieuw record kan even nodig hebben om zichtbaar te worden.
- "We hebben het CNAME-record van status.yourcompany.com opgezocht en other.example.net gekregen, maar verwachtten oneuptime.yourcompany.com." Het record wijst ergens anders heen: wijzig de waarde ervan.
- "We hebben het CNAME-record van status.yourcompany.com opgezocht en niets gekregen, maar de naam antwoordt met het adres 203.0.113.10." De naam heeft een A-record, of de DNS-provider ervan leidt hem via een proxy of vlakt hem af (de oranje wolk van Cloudflare doet dat), waardoor het CNAME-record voor iedereen verborgen blijft: vervang het A-record, of zet de naam op DNS only.

OneUptime volgt de hele CNAME-keten, dus een record dat naar een eigen naam wijst, die op zijn beurt naar het record van uw installatie wijst, telt ook. Net als een naam waarvan de verzoeken OneUptime bereiken, ook als de DNS-provider ervan het CNAME-record verbergt.

Zodra het CNAME-record is gevonden, zegt het dialoogvenster "Uw CNAME-record is geverifieerd." en wat er daarna met het certificaat gebeurt. Het gratis certificaat wordt op dat moment besteld. Als verzoeken aan het adres OneUptime nog steeds niet bereiken, bijvoorbeeld omdat een proxy voor een zelfgehoste server het adres niet doorgeeft, zegt het dialoogvenster dat: het certificaat kan pas worden uitgegeven als ze dat wel doen.

OneUptime controleert het CNAME-record van elk niet-geverifieerd domein en verifieert het uwe zodra het live is, of u nu terugkomt of niet: het eerste uur nadat het domein is toegevoegd elke 15 minuten, de eerste dag elk uur, de eerste 30 dagen dagelijks en daarna wekelijks. Bewerkt u het domein, of vindt **Nu controleren** geen record, dan begint dit opnieuw. Zolang een domein niet is geverifieerd en het certificaat er niet is, heeft de rij ervan een actie **DNS-instelling** die hetzelfde dialoogvenster opent. Bij een geverifieerd domein waarvan de certificaatbestelling steeds mislukt, of waarvan het certificaat is verlopen, bestelt **Nu controleren** daar opnieuw en toont het waarom de laatste bestelling mislukte. Het bestelt hoogstens één keer per domein per 15 minuten; daartussen blijft OneUptime het zelf opnieuw proberen.

### SSL-certificaten

Elk aangepast domein krijgt een gratis certificaat van Let's Encrypt, automatisch uitgegeven en verlengd. Er hoeft niets te worden aangeklikt:

- **Nu controleren** bestelt het certificaat op het moment dat het record wordt gevonden. Het dialoogvenster zegt daarna dat het certificaat meestal binnen 15 minuten live is.
- Wanneer een geplande controle een domein verifieert, bestelt ze in dezelfde controle het certificaat van het domein.
- Verlengen gebeurt automatisch, ruim voordat het certificaat verloopt. Als uw DNS even niet antwoordt terwijl een certificaat wordt verlengd, blijft het certificaat geserveerd en wordt het bij een latere poging verlengd. Een mislukte DNS-controle verwijdert nooit een certificaat dat nog geldig is.

Een nieuw certificaat wordt binnen 15 minuten na uitgifte geserveerd, omdat de certificaten zo vaak worden weggeschreven naar de servers die voor uw domein antwoorden. De kolom Status zegt _meestal_ binnen 15 minuten: wanneer veel domeinen tegelijk wachten, worden ze een paar tegelijk afgehandeld.

Elk OneUptime-certificaat wordt besteld via één gedeeld Let's Encrypt-account, en Let's Encrypt beperkt hoeveel nieuwe bestellingen één account in korte tijd mag plaatsen, en hoe vaak een bestelling voor hetzelfde domein mag mislukken. OneUptime houdt al zijn bestellingen (nieuwe domeinen, **Nu controleren**, heruitgiftes en verlengingen) samen binnen die limieten, en verlengingen gaan altijd voor, zodat een golf nieuwe domeinen nooit de verlengingen ophoudt die bestaande domeinen online houden.

Mislukt een bestelling, dan zegt de kolom Status van het domein dat, met de reden op de regel eronder, en **Nu controleren** in **DNS-instelling** toont het ook. OneUptime blijft het zelf proberen en wacht na elke opeenvolgende mislukking iets langer, zodat een domein waarvan de bestelling steeds mislukt, niet de bestellingen opmaakt die alle andere domeinen nodig hebben. De gebruikelijke oorzaken zijn een CAA-record op uw domein dat `letsencrypt.org` niet toestaat en, bij een zelfgehoste installatie, een server die Let's Encrypt niet op poort 80 kan bereiken; bij een zelfgehoste installatie staan de details in de logs van de worker. Hebt u de oorzaak verholpen, klik dan op **Nu controleren** om meteen opnieuw te bestellen. Het plaatst hoogstens één bestelling per domein per 15 minuten; een klik daartussen toont hoe de laatste bestelling verliep.

Hebt u onder **Meer velden** uw eigen certificaat geüpload, dan serveert OneUptime dat, binnen 15 minuten na het opslaan. Upload de vervanger ervan voordat het verloopt, door het domein te bewerken.

Staat een domein op het punt niet meer via HTTPS te openen door een oorzaak die alleen uw project kan verhelpen, dan krijgen de Projecteigenaren een e-mail met het domein, de reden, de datum waarop het niet meer werkt en de pagina **Aangepaste domeinen** ervan, en de Inrichtingsstatus van het project zegt het bovenaan. Dat is een gratis certificaat dat al een dag niet kon worden verlengd terwijl het nog minder dan drie weken geldig is, een CNAME-record dat niet meer naar OneUptime wijst terwijl het certificaat nog wordt geserveerd, of een certificaat dat u hebt geüpload en dat binnen 30 dagen verloopt, en nog eens binnen 7. Elk wordt één keer gemeld, in hoogstens één e-mail per dag. Een zelfgehoste server verstuurt zo'n e-mail niet met `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` in de Helm-chart).

Een zelfgehoste installatie geeft gratis certificaten uit wanneer ze een Let's Encrypt-accountsleutel heeft. Met `PROVISION_SSL=true` (`ssl.provision` in de Helm-chart) maakt OneUptime er een en bewaart die. Achter een eigen proxy doet `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` in de Helm-chart) hetzelfde: aangepaste domeinen moeten de server dan zelf bereiken op de poorten 80 en 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` in de Helm-chart) stelt in plaats daarvan een eigen sleutel in. Zonder een van deze geeft ze geen gratis certificaten uit. Daar is een domein bereikbaar zodra het CNAME-record is geverifieerd, en de kolom Status zegt dat: lever het HTTPS via uw eigen proxy of load balancer, of upload een certificaat onder **Meer velden**.

### Een certificaat opnieuw uitgeven

Automatisch verlengen dekt het gewone geval, maar soms wilt u nu meteen een gloednieuw certificaat: een privésleutel die u liever niet houdt, een certificaat waar uw eigen scanner niet blij mee is, of een domein dat elders is gewijzigd. Zodra er voor een domein een gratis certificaat is besteld, toont de rij ervan een actie **Reissue SSL**.

Het dialoogvenster ervan, **Reissue SSL Certificate for this Status Page**, vraagt Let's Encrypt om een nieuw certificaat voor het domein en vervangt daarmee het certificaat dat wordt geserveerd. Uw statuspagina blijft intussen online met het bestaande certificaat, en het nieuwe certificaat wordt binnen 15 minuten geserveerd. Klik op **Reissue SSL Certificate** om het te bestellen.

> [!NOTE]
> Een domein kan maar één keer per 24 uur opnieuw worden uitgegeven. Let's Encrypt beperkt hoe vaak hetzelfde domein mag worden uitgegeven, en elk OneUptime-certificaat wordt besteld via één gedeeld account, ook de automatische verlengingen die de pagina's van alle anderen online houden. Binnen dat venster vertelt het dialoogvenster hoeveel tijd er nog over is in plaats van te bestellen. Wordt er op dat moment een certificaat voor het domein besteld, of zijn de Let's Encrypt-bestellingen van de installatie voorlopig op, dan zegt het dialoogvenster dat, wordt er niets besteld en telt de klik niet als uw heruitgifte.

De actie verschijnt niet bij een domein dat een door u geüpload certificaat gebruikt: er is geen Let's Encrypt-certificaat om opnieuw uit te geven, dus upload in plaats daarvan een nieuw door het domein te bewerken. Ze verschijnt ook niet voordat het eerste certificaat van het domein is besteld, wat vanzelf gebeurt zodra het CNAME-record ervan is geverifieerd.

Dezelfde knop, met dezelfde limiet van 24 uur, staat bij de aangepaste domeinen van dashboards onder **Dashboards → uw dashboard → Openbare link → Aangepaste domeinen**, die net zo werken als aangepaste domeinen van statuspagina's: zie [Delen en publieke dashboards](/docs/dashboards/sharing#aangepaste-domeinen).

### De kolom Status van het domein lezen

De kolom **Status** zegt hoe ver elk domein op weg is naar HTTPS, in een van tien toestanden. Wanneer een bestelling mislukte, staat de reden op de regel eronder.

| Wat de kolom Status zegt | Wat het betekent |
| --------------------------- | ------------- |
| Wachten op DNS: voeg het CNAME-record toe. | Het CNAME-record is nog niet gevonden. Open **DNS-instelling** voor het record, voeg het toe bij uw DNS-provider en klik dan op **Nu controleren** of wacht op de volgende geplande controle. |
| Gratis certificaat wordt uitgegeven, meestal binnen 15 minuten. | Het record is geverifieerd, en het certificaat wordt besteld of weggeschreven. U hoeft niets te doen. |
| Gratis certificaat kon nog niet worden uitgegeven. We blijven het proberen. | Het record is geverifieerd, maar het bestellen van het certificaat is mislukt, om de reden op de regel eronder. Verhelp de oorzaak, open dan **DNS-instelling** en klik op **Nu controleren** om meteen opnieuw te bestellen. |
| Certificaat verlopen. We blijven proberen het te verlengen. | Het certificaat van het domein is verlopen omdat de verlengingen mislukten. Open **DNS-instelling** en klik op **Nu controleren** om het meteen te verlengen en te zien waarom. |
| Certificaat uitgegeven, wordt automatisch verlengd. | Klaar. Het domein serveert zijn certificaat via HTTPS, en OneUptime verlengt het. |
| Certificaat uitgegeven, maar verlengen is mislukt. We blijven het proberen. | Het domein serveert nog een geldig certificaat, maar de laatste verlenging is mislukt, om de reden op de regel eronder. OneUptime probeert het ruim voordat het certificaat verloopt opnieuw. |
| Gebruikt uw geüploade certificaat. | Het record is geverifieerd, en het domein wordt geserveerd met het certificaat dat u hebt geüpload. |
| Het geüploade certificaat verloopt binnenkort. Upload een vernieuwd certificaat. | Het certificaat dat u hebt geüpload, verloopt binnen 30 dagen, op de datum op de regel eronder. Bewerk het domein en plak het vernieuwde certificaat ervan voor die tijd. De Inrichtingsstatus van het project zegt het ook. |
| Het geüploade certificaat is verlopen. Upload een vernieuwd certificaat. | Het certificaat dat u hebt geüpload, is verlopen op de datum op de regel eronder, dus browsers weigeren het domein. Bewerk het domein en plak het vernieuwde certificaat ervan. |
| Geverifieerd. Gebruikt de HTTPS van uw eigen proxy. | Op een zelfgehoste installatie zonder Let's Encrypt-accountsleutel is het record geverifieerd en is het domein bereikbaar. Het HTTPS ervan is aan uw eigen proxy, tenzij u een certificaat uploadt. |

:::details Een domein blijft lang na het toevoegen van het record op "Wachten op DNS" staan
Open **DNS-instelling** en klik op **Nu controleren**: onder het record staat wat OneUptime heeft opgezocht en wat er terugkwam. Controleer of de naam van het record het volledige domein is, zoals `status.yourcompany.com`, en of de waarde overeenkomt met het CNAME-record van uw installatie. Staat er dat de naam antwoordt met een adres, dan heeft de naam een A-record of leidt de DNS-provider hem via een proxy: vervang het A-record, of zet de naam op DNS only. Gebruik op een hoofddomein een ALIAS-, ANAME- of afgevlakt CNAME-record.
:::

:::details De kolom Status zegt dat er geen gratis certificaat kon worden uitgegeven
De kolom Status geeft de eigen reden van Let's Encrypt en wat u eraan kunt doen: vaak een CAA-record op uw domein dat `letsencrypt.org` buitensluit, of, bij een zelfgehoste installatie, een server die niet op poort 80 antwoordt. Verhelp de oorzaak en klik dan op **Nu controleren** in **DNS-instelling** om opnieuw te bestellen.
:::

### Wie mag controleren en opnieuw uitgeven

**Nu controleren**, het bestellen van het certificaat van een domein en **Reissue SSL** wijzigen het domein, dus daarvoor is de machtiging nodig om het te bewerken: **Edit Status Page Domain**, of een rol die die machtiging bevat (Projecteigenaar, Projectbeheerder, Projectlid, Statuspaginabeheerder of Statuspaginalid).

Wie het domein alleen mag lezen, zoals een Kijker of een Statuspaginakijker, ziet nog steeds de kolom **Status** en het toe te voegen record in **DNS-instelling**. Voor hen zijn **Nu controleren** en **Reissue SSL** vergrendeld, en ze zeggen welke machtiging nodig is. OneUptime blijft hoe dan ook elk domein controleren en het certificaat ervan zelf bestellen.

Hetzelfde geldt voor API-sleutels. Een sleutel die domeinen van statuspagina's alleen mag lezen, kan `verify-cname`, `check-dns`, `order-ssl` of `reissue-ssl` op `/status-page-domain` niet aanroepen. Geef hem **Read Status Page Domain** en **Edit Status Page Domain** als hij dat nodig heeft. Als het record niet is gevonden, weigert `verify-cname` met wat het heeft opgezocht en wat er terugkwam, in de woorden die **DNS-instelling** toont; `check-dns` geeft hoe dan ook antwoord voor elk record dat het heeft opgezocht.

## Powered by OneUptime

De regel "Powered by OneUptime" is geen huisstijlinstelling. Hij heeft een eigen kaart, **Powered by OneUptime**, ingeklapt onder **Meer instellingen** onder de kaart **Wat uw statuspagina toont** onder **Statuspagina's → uw pagina → Geavanceerd → Instellingen** (`{id}/settings`): **'Powered By OneUptime'-branding weergeven**, standaard aan. Zet hem uit om de regel te verbergen; hij wordt meteen opgeslagen. Op OneUptime Cloud vereist het verbergen het plan **Scale**. Zelf gehost hoort het verbergen bij de Enterprise Edition: in de Community Edition toont elke statuspagina de regel.

## Volgende stappen

:::cards
- [Statuspagina's – Overzicht](/docs/status-pages/index): Wat de pagina toont, en wie haar mag zien.
- [Statuspagina – bronnen en groepen](/docs/status-pages/resources-and-groups): Kies wat bezoekers echt op de pagina zien.
- [Abonnees en aankondigingen](/docs/status-pages/subscribers): De e-mails die uw logo dragen en naar uw domein linken.
- [Publieke API](/docs/status-pages/public-api): Lees de pagina als JSON, ook op uw eigen domein.
:::
