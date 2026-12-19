# Statusside – merkevare og domener

Statussiden din er den ene skjermen i OneUptime kundene dine ser på, så den bør ligne din egen og ligge på ditt eget domene, som `status.yourcompany.com`. Denne siden går gjennom siden **Merkevare** kort for kort og legger deretter statussiden på domenet ditt: legg til domenet, legg til DNS-postene dets, så følger det gratis SSL-sertifikatet av seg selv.

> [!TIP]
> Ny her? Følg guiden først: [Publiser en statusside](/docs/guides/status-page).

:::cards
- [Siden Merkevare](#siden-merkevare): Logo, tema, tittel, favicon, lenker, bunntekst, farger og språk.
- [Egendefinert HTML, CSS og JavaScript](#egendefinert-html-css-og-javascript): Alt de innebygde innstillingene ikke dekker.
- [Egendefinerte domener](#egendefinerte-domener): Ditt eget vertsnavn, med et gratis sertifikat.
- [Kolonnen Status](#slik-leser-du-domenets-kolonne-status): Hvor langt hvert domene har kommet på vei mot HTTPS.
:::

## Hvor hver merkevareinnstilling ligger

Åpne en statusside: seksjonen **Merkevare** i sidemenyen har tre elementer:

| Side | Hva du angir der |
| ---- | ------------------ |
| **Merkevare** | Logo og forsidebilde, temaet (lyst, mørkt eller slik hver besøkendes enhet er innstilt), topptekstlenker, introteksten, opphavsrettslinjen og bunntekstlenker. Sammenslått under **Flere innstillinger**: sidetittelen og søkemotorbeskrivelsen, faviconet, historikkdiagrammets farger, språk og indeksering i søkemotorer. |
| **Egendefinerte domener** | Ditt eget domene, DNS-posten og det gratis SSL-sertifikatet. |
| **HTML, CSS og JavaScript** | Topptekst-HTML, bunntekst-HTML, egendefinert CSS, egendefinert JavaScript. |

Tre ting som ligner merkevare, ligger i stedet under **Statussider → siden din → Avansert → Innstillinger** (`{id}/settings`), fordi de avgjør hva siden viser, og ikke hvordan den ser ut: den samlede oppetidsprosenten, hvilke monitorstatuser som teller mot oppetiden, og linjen «Powered by OneUptime». De to første er rader på kortet **Hva statussiden din viser** der, og linjen har sitt eget kort rett under, sammenfoldet under **Flere innstillinger**.

Merkevaren var tidligere delt på separate skjermer for **Grunnleggende merkevare**, **Topptekst**, **Bunntekst**, **Oversiktsside** og **Språk**. De gamle adressene deres (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` og `{id}/languages`) åpner nå siden **Merkevare**, så gamle bokmerker og lenker virker fortsatt.

## Siden Merkevare

**Statussider → siden din → Merkevare → Merkevare** (`{id}/branding`). Hvert kort lagres for seg. Etter logoen og temaet følger kortene statussiden din fra topp til bunn: lenkene i toppteksten, introteksten øverst i oversikten og deretter bunnteksten. Det få endrer, ligger sammenslått under **Flere innstillinger** nederst: tittelen og søkemotorbeskrivelsen, faviconet, historikkdiagrammets farger, språkene og indeksering i søkemotorer.

### Logo og forsidebilde

Det første kortet, **Logo og forsidebilde**, har knappen **Rediger bilder**, som åpner to trinn:

| Trinn | Felt |
| ---- | ------ |
| **Logo** | Opplastingen av logoen (plassholder `Upload logo`), **Logo for mørkt tema** (plassholder `Upload logo for the dark theme`), en valgfri logo laget for en mørk bakgrunn, og **Alternativ tekst for logo** (plassholder `Logo of My Company`). La alt-teksten stå tom, så brukes statussidens tittel i stedet. |
| **Forsidebilde** | **Forside**, en opplasting (plassholder `Upload cover image`) for det brede banneret bak toppteksten, og **Alternativ tekst for forsidebilde**. La alt-teksten stå tom hvis forsiden bare er pynt. |

Logoen, logoen for mørkt tema, forsidebildet og faviconet er filer som er lastet opp i statussidens eget prosjekt, og det sjekkes hver gang ett av dem lagres, fra dashbordet, API-et, Terraform eller en arbeidsflyt. En fil som er lastet opp i et annet prosjekt, avvises med ordene en fil som ikke lenger finnes, får: «The logo's file could not be found. Upload the logo again.», «The dark theme logo's file could not be found. Upload the dark theme logo again.», «The cover image's file could not be found. Upload the cover image again.» eller «The favicon's file could not be found. Upload the favicon again.» Å laste opp bildet på nytt fra siden løser det.

Statussiden din viser bare bilder fra sitt eget prosjekt; et bilde den ikke kan vise, utelates, som om siden ikke hadde noe. Dashbordet, API-et og Terraform leser sidens bilder på samme måte: et bilde fra et annet prosjekt kommer tilbake som ikke noe bilde i det hele tatt. E-postene siden sender (til abonnenter, og til private brukere om påloggingen deres), viser logoen på samme måte: en logo siden ikke kan vise, utelates også fra dem i stedet for å vises som et ødelagt bilde.

Disse e-postene har logoen inne i seg, så den vises selv der et e-postprogram ikke laster bilder fra internett eller ikke når OneUptime: en PNG-, JPEG-, GIF-, WebP- eller SVG-logo kommer med som et bilde i størrelse med e-postens topptekst. En SVG-logo der ordene er tekst og ikke former, vises i stedet fra adressen sin, fordi serveren ikke har noen skrift å tegne ordene med: gjør teksten om til konturer i designverktøyet ditt, eller last opp en PNG.

### Tema

Kortet **Tema**, rett under logoen, bestemmer hvordan siden ser ut for de besøkende. Velg ett av de tre valgene, så lagres det med en gang; det finnes ingen knapp **Rediger**.

| Valg | Hva de besøkende ser |
| ------ | ----------------- |
| **Lyst** | Den lyse siden, uansett hvordan enheten deres er innstilt. Statussider som ble laget før innstillingen fantes, er **Lyst**, så de ser ut som de alltid har gjort. |
| **Mørkt** | Den mørke siden, uansett hvordan enheten deres er innstilt. |
| **Som hver besøkendes enhet** | Lyst eller mørkt, slik enheten deres er innstilt, og siden skifter med enheten mens den er åpen. En sol- eller måneknapp i sidens bunntekst lar en besøkende bytte, og nettleseren deres husker valget. |

På den mørke siden står logoen på en lys bakgrunn, så en logo som er laget for en hvit side, fortsatt synes godt. En side med en **Logo for mørkt tema** viser i stedet den på den mørke siden, som den er, uten bakgrunn, i toppteksten og på påloggingssidene. E-postene siden sender, viser alltid logoen.

På sidens adresse hos OneUptime, `/status-page/:id`, har også en side med **Lyst** eller **Mørkt** knappen med sol eller måne i bunnteksten, så du kan se den i det andre temaet, med sin **Logo for mørkt tema**, før du velger. Et valg der varer til siden lastes inn på nytt, og huskes ikke, så siden åpner alltid i sitt eget tema, for deg og for alle andre som åpner den adressen. På sidens egendefinerte domener har en side med **Lyst** eller **Mørkt** ingen knapp.

En statusside som lages fra nå av, starter med **Som hver besøkendes enhet**. Gjennom API-et og Terraform heter feltet `theme`, med en av verdiene `Light`, `Dark` eller `System` (**Som hver besøkendes enhet**), skrevet nøyaktig slik; enhver annen verdi avvises. En Terraform-konfigurasjon som ikke angir noe `theme`, får `Light`, så en konfigurasjon som ble skrevet før innstillingen, planlegger aldri en endring på en side den styrer.

Temaet ligger i sidens HTML, så siden tegnes i det fra starten: en mørk side blinker ikke hvitt mens den lastes, og nettleseren tegner rullefeltene, skjemafeltene og, på telefoner, adressefeltet sitt slik at de passer. Alle deler av siden følger det, også innloggingssiden til en privat statusside. Oppetidsstolpene beholder fargene du har valgt. På den mørke siden får tekst i en statusfarge en lysere nyanse av fargen der fargen selv ville vært vanskelig å lese, og en stolpe som er for mørk til å synes, får en lysere kant.

Den egendefinerte CSS-en og HTML-en din gjelder i begge temaene; [Egendefinert HTML, CSS og JavaScript](#egendefinert-html-css-og-javascript) forteller hvordan du styler det mørke.

### Topptekstlenker

Tabellen **Topptekstlenker** inneholder lenkene i statussidens topptekst, som nettstedet ditt, dokumentasjonen din eller en kundestøtteportal. Hver lenke har en **Tittel** og en **Lenke** (en URL, plassholder `https://link.com`), og du endrer rekkefølgen ved å dra. Uten lenker sier tabellen hva de er til, med **Legg til Topptekstlenke** under.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Introtekst

**Introtekst** er det første besøkende leser på statussidens oversikt, over kunngjøringene, den samlede statusen og ressursene dine. **Rediger introtekst** åpner et markdown-felt. Den het tidligere **Beskrivelse av oversiktsside**. Bruk den til en setning med kontekst: hva siden dekker, og hvor man får hjelp. Et bilde du legger i den, vises til alle som besøker siden.

### Tre beskrivelser, tre lesere

En statusside har tre beskrivelser, hver oppkalt etter hvem som leser den:

| Felt | Hvor det angis | Hvem som leser det |
| --- | --- | --- |
| **Intern beskrivelse** | Kortet **Detaljer for statusside** på sidens **Oversikt** | Bare teamet ditt. Besøkende ser den aldri. |
| **Søkemotorbeskrivelse** | **Tittel og søkemotorbeskrivelse**, under **Flere innstillinger** på **Merkevare** | Søkemotorer og forhåndsvisninger av lenker. |
| **Introtekst** | **Introtekst** på **Merkevare** | Besøkende, øverst på statussiden. |

For å endre hva besøkende leser på siden, rediger **Introtekst**.

### Bunntekst

- **Opphavsrettsinformasjon**: **Rediger opphavsrett** åpner ett felt, **Opphavsrettsinformasjon**, med plassholderen `Acme, Inc.`.
- **Bunntekstlenker**: det samme paret **Tittel** og **Lenke** som topptekstlenkene, sortert ved å dra og lagt til med **Legg til Bunntekstlenke**.

Topptekstlenker er for navigering; bunntekstlenker er for det med liten skrift, som juridisk informasjon, personvern og vilkår.

### Flere innstillinger

Sidens siste seksjon ligger sammenslått under **Flere innstillinger**, fordi få noen gang endrer det som står der. Sammenslått nevner overskriften de fire første seksjonene (**Tittel og søkemotorbeskrivelse**, **Favicon**, **Standard stolpefarge** og **Regler for stolpefarger**), deretter hvor mange flere det er (**Språk** og **Indeksering i søkemotorer**), og viser hver av dem som avviker fra det en ny statusside starter med: en sidetittel eller søkemotorbeskrivelse, et favicon, en annen standard stolpefarge enn den grønne alle sider starter med, andre regler for stolpefarger enn de anbefalte, et annet standardspråk enn engelsk, en kortere liste over språk eller indeksering i søkemotorer slått av. Klikk på den for å åpne den: det er ett kort med seksjonene under hverandre, hver med egen tittel, atskilt med skillelinjer.

**Tittel og søkemotorbeskrivelse, og favicon.** De angis én gang, om i det hele tatt, og ingen av dem er det besøkende leser på siden: det er **Introtekst**.

- **Tittel og søkemotorbeskrivelse**: sidens navn i nettleserfanen og i e-poster til abonnenter, og beskrivelsen søkemotorer viser. **Rediger** åpner **Sidetittel** (plassholder `e.g., Acme Status`) og **Søkemotorbeskrivelse**. Søkemotorer og forhåndsvisninger av lenker viser dem, så skriv dem for en kunde, ikke for teamet ditt.
- **Favicon**: **Rediger favikon** åpner opplastingen **Favicon**: det lille ikonet i nettleserfanen.

**Historikkdiagrammets farger.** Utenom **Tema** er dette de eneste innebygde fargeinnstillingene på en statusside. Hver stolpe i oppetidshistorikken er en dag.

- **Standard stolpefarge**: **Rediger standardfarge for stolper** åpner velgeren **Standard stolpefarge**. Det er fargen til en dag som ingen stolpefargeregel samsvarer med. Alle nye statussider starter med grønn.
- **Regler for stolpefarger**: en ordnet tabell med regler du sorterer ved å dra. Hver regel har **Når oppetid % er større enn eller lik** og **Bruk så denne stolpefargen**; tabellens kolonner heter `When Uptime Percent >=` og `Then, Bar Color is`. Reglene sjekkes ovenfra, og den første som en dags oppetid når, bestemmer fargen, så hold høyere prosenter over lavere: en regel under en med samme eller lavere prosent farger aldri en dag. Fargen på en ny regel er allerede valgt, en som de andre reglene ikke bruker ennå; velg heller den du vil ha.
- **Forhåndsvisning av stolpefarger**: hver farge en dag kan få, slik de fleste ser den (**Fullt fargesyn**), og slik personer med rød-grønn fargeblindhet ser den (**Deuteranopi (rød-grønn)**, **Protanopi (rød-grønn)**). Den advarer når to farger ser like ut for dem, og når en regel aldri farger en dag.

En dag siden ikke har data for, tegnes alltid grå med diagonale striper, uansett hva reglene sier. Uten regler får en dag fargen til den mest alvorlige monitorstatusen den hadde, uansett hvor kort: to minutter Offline farger hele dagen i Offline-fargen. Derfor starter en statusside som er opprettet i dashbordet, med de anbefalte reglene, som farger en dag etter hvor lenge den var nede:

| Når oppetid % er minst | Stolpefarge | På en hel dag |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` grønn | Ingen nedetid |
| 99 | `#fde047` lysegul | Opptil 14 minutter 24 sekunder nede |
| 95 | `#c2410c` mørk oransje | Opptil 72 minutter nede |
| 0 | `#7f1d1d` svært mørk rød | Mer enn 72 minutter nede |

En dags oppetid måles over den delen av dagen som har data, og teller statusene som er valgt i **Teller som nedetid**. De anbefalte fargene skiller seg i lyshet så vel som i fargetone, så personer med rød-grønn fargeblindhet, omtrent én av tolv menn, kan skille dem fra hverandre; den grønne for Operational og den røde for Offline som monitorstatuser starter med, ser nesten like ut for dem. En side som er opprettet før disse reglene, eller via API-et eller Terraform, har ingen regler før du legger til noen: en tom tabell **Regler for stolpefarger** og **Forhåndsvisning av stolpefarger** tilbyr begge **Bruk anbefalte regler**. Via API-et sender du `"miscDataProps": {"addRecommendedBarColorRules": true}` med forespørselen som oppretter statussiden.

Hvor mange dager diagrammet dekker, angis ikke her. Det er **Oppetidshistorikk** på kortet **Hva statussiden din viser** under **Avansert → Innstillinger**, fra 1 til 90 dager. Hvilke monitorstatuser som teller som nede, er **Teller som nedetid**, i samme rad på det kortet.

**Språk.** Seksjonen **Språk** angir språkvelgeren besøkende får i sidens bunntekst. **Rediger språk** åpner to felt:

| Felt | Hva det gjør |
| ----- | ------------ |
| **Standardspråk** | Språket førstegangsbesøkende ser, valgt fra en liste som nevner hvert språk på språket selv og på engelsk (`Deutsch (German)`). Standard er engelsk, og besøkende kan alltid bytte fra bunnteksten. Abonnenter får også meldingene sine på det, med mindre de leste siden på et annet språk da de abonnerte. |
| **Aktiverte språk** | En flervalgsliste, plassholder `All languages`. La den stå tom, så tilbys alle støttede språk; velg noen få, så viser bunnteksten bare dem. |

OneUptime leveres med atten språk: engelsk, tysk, fransk, spansk, italiensk, portugisisk, nederlandsk, dansk, norsk, svensk, russisk, japansk, koreansk, kinesisk (forenklet), kinesisk (tradisjonell), hindi, persisk og arabisk. Persisk og arabisk leses fra høyre mot venstre, så en side som vises på et av dem, er bygget opp fra høyre, fra første øyeblikk når det språket er standardspråket. Oppetidsstolpene begynner fortsatt til venstre med den eldste dagen.

**Indeksering i søkemotorer.** Én bryter, **Tillat søkemotorer å indeksere denne statussiden**, avgjør om Google, Bing og andre søkemotorer kan vise siden. Den er slått på som standard. Det finnes ingen knapp **Rediger**: bryteren lagres i det øyeblikket du slår den om. Slå den av, så serveres siden med `noindex, nofollow` (en robots-metatag og hodet `X-Robots-Tag`); alle med lenken kan fortsatt åpne den. Søkemotorer kan bruke noen uker på å fjerne en side de allerede har indeksert. Bryteren gjelder bare siden på dens egendefinerte domener. Forhåndsvisnings-URL-en dens serveres alltid med `noindex, nofollow`, så en statusside vises først i søkeresultater når den har et egendefinert domene.

> [!TIP]
> Slå av **Tillat søkemotorer å indeksere denne statussiden** mens en side bare er intern eller fortsatt settes opp, slik at en halvferdig side ikke begynner å rangere på merkenavnet ditt.

## Oppetidsprosent og nedetidsstatuser

Begge ligger i raden **Oppetidshistorikk** på kortet **Hva statussiden din viser** under **Statussider → siden din → Avansert → Innstillinger** (`{id}/settings`). Det finnes ingen knapp **Rediger**: hver innstilling lagres i det øyeblikket du endrer den.

- **Vis samlet oppetidsprosent**: en bryter, slått av som standard. Mens den er slått på, velger **Presisjon** ved siden av hvor mange desimaler prosenten viser: `99%`, `99.9%`, `99.99%` (standard) eller `99.999%`. På OneUptime Cloud krever det planen **Scale** å slå på prosenten; presisjonen kan endres på alle planer.
- **Teller som nedetid**: monitorstatusene, som fargede merker, der tiden teller mot oppetiden på denne siden. Her avgjør du for eksempel om en redusert status teller mot oppetiden. Minst én status forblir valgt.

De var tidligere to egne kort, **Samlet oppetidsprosent** og **Monitorstatuser for nedetid**, hvert bak en knapp **Rediger**. Se [Å velge hva som vises på siden](/docs/status-pages/index#å-velge-hva-som-vises-på-siden) for resten av kortet.

## Egendefinert HTML, CSS og JavaScript

**Statussider → siden din → Merkevare → HTML, CSS og JavaScript** (`{id}/custom-code`) har fire kort, som hvert redigeres for seg og lagres i en kolonne på statussiden:

| Kort | Kolonne | Hva det inneholder |
| ---- | ------ | ------------- |
| **Topptekst-HTML** | `headerHTML` | HTML som vises i stedet for sidens topptekst, med logoen og topptekstlenkene (plassholder `Insert Custom HTML here.`). |
| **Bunntekst-HTML** | `footerHTML` | HTML som vises i stedet for sidens bunntekst, med lenkene og valgene for språk og tema. |
| **Egendefinert CSS** | `customCSS` | Stiler for hele siden (plassholder `Insert Custom CSS here.`). |
| **Egendefinert JavaScript** | `customJavaScript` | Et skript siden kjører (plassholder `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> Egendefinert HTML, CSS og JavaScript serveres bare på et verifisert egendefinert domene. De er slått av på standardadressen `/status-page/:id`, fordi den adressen deler opprinnelse med stedet der man er logget på OneUptime.

På OneUptime Cloud krever det planen **Growth** å legge til eller endre noen av dem. Å tømme ett av dem fungerer på alle planer, så egendefinert kode som ble lagt til i en prøveperiode, alltid kan fjernes.

**Det finnes ingen velger for merkevarefarge.** Utenom **Tema**, som gjør siden lys eller mørk, er de eneste innebygde fargeinnstillingene noe sted **Standard stolpefarge** og reglene for historikkdiagrammets stolpefarger, under **Flere innstillinger** på siden **Merkevare**. Skrifttyper, bakgrunnsfarger, aksentfarger og justeringer av oppsettet går alle gjennom **Egendefinert CSS**. Hvis du har lett etter et felt for en «merkevarefarge», er dette svaret: det finnes ikke, og denne boksen er måten å gjøre det på.

**Egendefinert kode i det mørke temaet.** Den egendefinerte CSS-en og HTML-en din gjelder i begge temaene. Mens siden er mørk, har `<html>`-elementet klassen `dark`, så en CSS-regel som starter med `html.dark`, styler bare det mørke temaet: `html.dark .my-banner { background: #1e293b; }`. En regel uten den gjelder i begge, så en bakgrunns- eller tekstfarge du setter for den lyse siden, blir også stående på den mørke: sjekk den egendefinerte CSS-en din i begge temaene. Har siden egendefinert CSS eller HTML i topptekst eller bunntekst, sier kortet **Tema** det under valgene sine.

> [!WARNING]
> Egendefinert JavaScript kjører i nettleserne til de besøkende, på en side folk åpner nettopp når de tror noe er ødelagt. Hold det lite, host selv det det laster inn, der du kan, og test det før du stoler på det.

## Egendefinerte domener

Som standard kan en statusside nås på forhåndsvisnings-URL-en på skjermen **Oversikt**. For å legge den på ditt eget vertsnavn går du til **Statussider → siden din → Merkevare → Egendefinerte domener** (`{id}/domains`).

Kortet **Egendefinerte domener** sier hva du skal gjøre: pek hvert domenes CNAME-post til installasjonens CNAME-post for statussider, så utsteder OneUptime domenets SSL-sertifikat og fornyer det for deg. Uten noe satt opp sier tabellen **Ingen egendefinerte domener ennå**, med **Legg til egendefinert domene** under. Tabellen har to kolonner, **Domene** og **Status**, og filtre for **Domene**, **CNAME gyldig** og **SSL klargjort**.

Å legge siden på domenet ditt tar tre trinn, alle på denne siden, og bare de to første er dine:

1. **Legg til domenet**: skriv inn adressen folk skal åpne, som `status.yourcompany.com`.
2. **Legg til DNS-postene** hos DNS-leverandøren din. Dialogen **DNS-oppsett** viser dem: en CNAME-post for adressen og, første gang prosjektet bruker et domene, en TXT-post som viser at prosjektet eier det.
3. **Det gratis SSL-sertifikatet utstedes automatisk** så snart postene er funnet. Det finnes ingen knapp å trykke på.

```mermaid title="Fra et nytt egendefinert domene til HTTPS"
flowchart TB
    A["Skriv inn adressen"] --> B["DNS-oppsett viser postene"]
    B --> C["Legg dem til hos DNS-leverandøren"]
    C --> D{"Poster funnet?"}
    D -->|"Ikke ennå"| E["Sjekk nå sier hva den fant"]
    E --> D
    D -->|"Ja"| F["Domene verifisert"]
    F --> G["Gratis sertifikat bestilt fra Let's Encrypt"]
    G --> H["Servert over HTTPS, vanligvis innen 15 minutter"]
```

### Før du starter

- **Installasjonen din trenger en CNAME-post for statussider.** OneUptime Cloud har en. På en egendriftet installasjon setter du den til et vertsnavn som peker på OneUptime-serveren din (en A-post), og sørger for at serveren svarer på port 80 og 443: besøkende og Let's Encrypt når hvert egendefinerte domene der. Uten den sier kortet og dialogen **DNS-oppsett** «Custom Domains not enabled for this OneUptime installation» i stedet for å vise en post.
- **En egendriftet server sjekkes først.** **Legg til egendefinert domene** og **DNS-oppsett** sier hva serveren fortsatt trenger før noe egendefinert domene kan fungere, under «Denne serveren er ikke klar for egendefinerte domener ennå»: om innstillingen for CNAME-posten er satt, om vertsnavnet kan slås opp, om det når denne OneUptime-installasjonen på port 80 og tar imot tilkoblinger på port 443, og om serveren utsteder gratis sertifikater. Hver linje sier hva som må endres, og hvor. Sjekkene kjøres fra selve serveren, så folk utenfor nettverket ditt må nå vertsnavnet på de samme portene.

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

### Legg til domenet

:::steps
#### Åpne Legg til egendefinert domene

Klikk på **Legg til egendefinert domene** under **Egendefinerte domener**. Dialogen ber om én ting.

#### Skriv inn adressen

I **Domene** (plassholder `status.example.com`) skriver du hele adressen folk skal åpne, som `status.yourcompany.com`. En innlimt lenke fungerer også: bare vertsnavnet beholdes. For å bruke roten av et domene skriver du selve domenet.

#### Behold det gratis sertifikatet, eller last opp ditt eget

**Flere felt** er slått sammen, og overskriften sier hvilket sertifikat domenet skal bruke: «Vi utsteder et gratis SSL-sertifikat for dette domenet og fornyer det automatisk.» Åpne det bare for å bruke ditt eget sertifikat: slå på **Last opp tilpasset sertifikat**, og lim deretter inn **Sertifikat** og **Sertifikatets private nøkkel** i PEM-format. Begge er da påkrevd. Nøkkelen lagres kryptert og vises aldri igjen. Et sertifikat og en nøkkel som ikke hører sammen, avvises, med årsaken under feltet som er feil. Det samme gjelder et sertifikat som er utløpt eller ikke er gyldig ennå, og et sertifikat der navnene ikke dekker domenet: Et wildcard-sertifikat dekker navnene ett nivå under sitt eget.

#### Fortsett

Klikk på **Fortsett**. Hvis prosjektet har verifisert domenet adressen ligger på, legges domenet til, og **DNS-oppsett** for det åpnes, med CNAME-posten som skal legges til. Hvis ikke, legger OneUptime til det domenet under **Prosjektinnstillinger → Avansert → Domener**, og **DNS-oppsett** åpnes med begge postene, så du verifiserer domenet der og da, uten å forlate siden.
:::

Et domenes fulle navn ligger fast når du legger det til, så **Rediger** endrer bare sertifikatet. På et domene som serverer ditt eget sertifikat, er **Sertifikatets private nøkkel** tom i dialogen **Rediger**: la den stå tom for å beholde den lagrede nøkkelen, som er alt et sertifikat fornyet med samme nøkkel trenger, eller lim inn en ny nøkkel. På et domene med det gratis sertifikatet ber **Last opp tilpasset sertifikat** om nøkkelen når du slår det på. For å bruke en annen adresse legger du til den og sletter den gamle. Et navn som et dashbord eller et skjema allerede bruker, i hvilket som helst prosjekt, avvises: ett domene viser én statusside, ett dashbord eller ett skjema.

Å legge til et domene i prosjektet krever tillatelse til å opprette prosjektdomener (**Create Domain**, eller Prosjekteier eller Prosjektadministrator), og å verifisere det krever **Edit Domain**. Uten dem sier dialogen hvem som kan gjøre det.

### DNS-oppsett og verifisering

Dialogen **DNS-oppsett** viser hver post som fortsatt trengs hos DNS-leverandøren din, ett felt per rad, hvert med en kopieringsknapp:

| Post | **Type** | **Navn** | **Verdi** |
| ------ | -------- | -------- | --------- |
| Viser at prosjektet eier domenet, til det er verifisert | `TXT` | Domenet, for eksempel `yourcompany.com` | Verifiseringsteksten, `oneuptime-verification-…` |
| Peker adressen til OneUptime | `CNAME` | Hele adressen, for eksempel `status.yourcompany.com` | Installasjonens CNAME-post for statussider |

Du legger til TXT-posten én gang per domene: hver senere adresse på det trenger bare sin egen CNAME-post. For en adresse under domenet ligger de to på forskjellige navn, fordi et navn med en CNAME-post ikke kan ha noen annen post; for selve rotdomenet ligger ALIAS- eller CNAME-flattening-posten ved siden av TXT-posten.

> [!NOTE]
> For et rotdomene, uten underdomene, legger dialogen til en merknad: mange DNS-leverandører tillater ikke en CNAME-post der. Bruk i stedet leverandørens ALIAS-, ANAME- eller CNAME-flattening-post med samme verdi.

Klikk på **Sjekk nå** for å slå opp postene med en gang. Den sjekker TXT-posten først, og så snart den er funnet, legger den domenet til statussiden og sjekker CNAME-posten. Hver post viser deretter sin egen status, **Funnet**, **Feil verdi**, **Ikke funnet ennå** eller **Kunne ikke sjekke**, og under den hva OneUptime slo opp og hva som kom tilbake, med hva som må endres:

- «Vi slo opp CNAME-posten for status.yourcompany.com og fikk ingenting.» Posten er ikke der ennå, eller ikke synlig ennå: en ny post kan bruke litt tid på å dukke opp.
- «Vi slo opp CNAME-posten for status.yourcompany.com og fikk other.example.net, men forventet oneuptime.yourcompany.com.» Posten peker et annet sted: endre verdien.
- «Vi slo opp CNAME-posten for status.yourcompany.com og fikk ingenting, men navnet svarer med adressen 203.0.113.10.» Navnet har en A-post, eller DNS-leverandøren proxyer eller flater det ut (det gjør Cloudflares oransje sky), noe som skjuler CNAME-posten for alle: erstatt A-posten, eller sett navnet til bare DNS.

OneUptime følger hele CNAME-kjeden, så en post som peker på et av dine egne navn, som igjen peker på installasjonens post, teller. Det gjør også et navn der forespørslene når OneUptime, selv når DNS-leverandøren skjuler CNAME-posten.

Så snart CNAME-posten er funnet, sier dialogen «CNAME-posten din er verifisert.» og hva som skjer med sertifikatet videre. Det gratis sertifikatet bestilles i det øyeblikket. Hvis forespørsler til adressen fortsatt ikke når OneUptime, for eksempel fordi en proxy foran en egendriftet server ikke sender adressen videre, sier dialogen fra om det: sertifikatet kan ikke utstedes før de gjør det.

OneUptime sjekker CNAME-posten til hvert uverifiserte domene og verifiserer ditt så snart den er aktiv, enten du kommer tilbake eller ikke: hvert 15. minutt den første timen etter at domenet er lagt til, hver time det første døgnet, daglig de første 30 dagene og ukentlig etter det. Redigerer du domenet, eller finner **Sjekk nå** ingen post, begynner dette på nytt. Til et domene er verifisert og sertifikatet er på plass, har raden handlingen **DNS-oppsett**, som åpner den samme dialogen. På et verifisert domene der sertifikatbestillingen stadig mislykkes, eller der sertifikatet er utløpt, bestiller **Sjekk nå** der på nytt og viser hvorfor den siste bestillingen mislyktes. Den bestiller høyst én gang per domene hvert 15. minutt; i mellomtiden fortsetter OneUptime selv å prøve på nytt.

### SSL-sertifikater

Hvert egendefinerte domene får et gratis sertifikat fra Let's Encrypt, som utstedes og fornyes automatisk. Det er ingenting å klikke på:

- **Sjekk nå** bestiller sertifikatet i det øyeblikket posten blir funnet. Dialogen sier deretter at sertifikatet vanligvis er aktivt innen 15 minutter.
- Når en planlagt sjekk verifiserer et domene, bestiller den domenets sertifikat i samme sjekk.
- Fornyelse skjer automatisk, i god tid før sertifikatet utløper. Hvis DNS-en din ikke svarer et øyeblikk mens et sertifikat fornyes, fortsetter sertifikatet å bli servert og fornyes i et senere forsøk. En mislykket DNS-sjekk fjerner aldri et sertifikat som fortsatt er gyldig.

Et nytt sertifikat serveres innen 15 minutter etter at det er utstedt, fordi sertifikatene så ofte skrives ut til serverne som svarer for domenet ditt. Kolonnen Status sier _vanligvis_ innen 15 minutter: når mange domener venter samtidig, behandles de noen få om gangen.

Hvert OneUptime-sertifikat bestilles fra én delt Let's Encrypt-konto, og Let's Encrypt begrenser hvor mange nye bestillinger én konto kan legge inn på kort tid, og hvor ofte en bestilling for det samme domenet kan mislykkes. OneUptime holder alle bestillingene sine (nye domener, **Sjekk nå**, nyutstedelser og fornyelser) innenfor de grensene samlet, og fornyelser kommer alltid først, så en bølge av nye domener aldri holder igjen fornyelsene som holder eksisterende domener tilkoblet.

Hvis en bestilling mislykkes, sier domenets kolonne Status det, med årsaken på linjen under, og **Sjekk nå** i **DNS-oppsett** viser det også. OneUptime fortsetter selv å prøve og venter litt lenger etter hver feil på rad, så et domene der bestillingen stadig mislykkes, ikke bruker opp bestillingene alle andre domener trenger. De vanlige årsakene er en CAA-post på domenet ditt som ikke tillater `letsencrypt.org`, og, på en egendriftet installasjon, en server Let's Encrypt ikke når på port 80; på en egendriftet installasjon står detaljene i workerens logger. Når du har rettet årsaken, klikker du på **Sjekk nå** for å bestille på nytt med en gang. Den legger inn høyst én bestilling per domene hvert 15. minutt; et klikk i mellomtiden viser hvordan den siste bestillingen gikk.

Hvis du har lastet opp ditt eget sertifikat under **Flere felt**, serverer OneUptime det i stedet, innen 15 minutter etter at du lagret. Last opp erstatningen før det utløper, ved å redigere domenet.

Når et domene er i ferd med å slutte å åpnes over HTTPS av en årsak bare prosjektet ditt kan rette, får Prosjekteierne en e-post som nevner domenet, hvorfor, datoen det slutter å virke og siden **Egendefinerte domener**, og Oppsettets helse for prosjektet sier det øverst. Det gjelder et gratis sertifikat som ikke har latt seg fornye på et døgn med under tre uker igjen, en CNAME-post som ikke lenger peker til OneUptime mens sertifikatet fortsatt serveres, eller et sertifikat du lastet opp som utløper innen 30 dager, og igjen innen 7. Hver av dem meldes én gang, i høyst én e-post om dagen. En selvdriftet server sender ingen slik e-post med `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` i Helm-chartet).

En selvdriftet installasjon utsteder gratis sertifikater når den har en Let's Encrypt-kontonøkkel. Med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet) lager OneUptime en og tar vare på den. Bak en egen proxy gjør `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` i Helm-chartet) det samme: Egendefinerte domener må da nå selve serveren på port 80 og 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` i Helm-chartet) setter i stedet en egen nøkkel. Uten noen av disse utsteder den ingen gratis sertifikater. Der er et domene i drift så snart CNAME-posten er verifisert, og Status-kolonnen sier det: lever HTTPS via din egen proxy eller lastbalanserer, eller last opp et sertifikat under **Flere felt**.

### Utsted et sertifikat på nytt

Automatisk fornyelse dekker det vanlige tilfellet, men noen ganger vil du ha et helt nytt sertifikat med en gang: en privat nøkkel du helst ikke vil beholde, et sertifikat din egen skanner ikke liker, eller et domene som er endret et annet sted. Så snart det er bestilt et gratis sertifikat for et domene, viser raden handlingen **Reissue SSL**.

Dialogen, **Reissue SSL Certificate for this Status Page**, ber Let's Encrypt om et nytt sertifikat for domenet og erstatter det som serveres, med det. Statussiden din forblir tilkoblet med det eksisterende sertifikatet i mellomtiden, og det nye sertifikatet serveres innen 15 minutter. Klikk på **Reissue SSL Certificate** for å bestille det.

> [!NOTE]
> Et domene kan bare utstedes på nytt én gang hver 24. time. Let's Encrypt begrenser hvor ofte det samme domenet kan utstedes, og hvert OneUptime-sertifikat bestilles fra én delt konto, også de automatiske fornyelsene som holder alle andres sider tilkoblet. Innenfor det vinduet sier dialogen hvor lang tid som gjenstår, i stedet for å bestille. Hvis et sertifikat for domenet bestilles i det øyeblikket, eller installasjonens Let's Encrypt-bestillinger er brukt opp for øyeblikket, sier dialogen det, ingenting bestilles, og trykket teller ikke som nyutstedelsen din.

Handlingen vises ikke på et domene som bruker et sertifikat du har lastet opp: det finnes ikke noe Let's Encrypt-sertifikat å utstede på nytt, så last heller opp et nytt ved å redigere domenet. Den vises heller ikke før domenets første sertifikat er bestilt, noe som skjer av seg selv så snart CNAME-posten er verifisert.

Den samme knappen, med den samme grensen på 24 timer, finnes på dashbordenes egendefinerte domener under **Dashbord → dashbordet ditt → Offentlig lenke → Egendefinerte domener**, som fungerer på samme måte som statussidenes egendefinerte domener: se [Deling & offentlige dashbord](/docs/dashboards/sharing#egendefinerte-domener).

### Slik leser du domenets kolonne Status

Kolonnen **Status** sier hvor langt hvert domene har kommet på vei mot HTTPS, i én av ti tilstander. Når en bestilling mislyktes, står årsaken på linjen under.

| Hva kolonnen Status sier | Hva det betyr |
| --------------------------- | ------------- |
| Venter på DNS: legg til CNAME-posten. | CNAME-posten er ikke funnet ennå. Åpne **DNS-oppsett** for å se posten, legg den til hos DNS-leverandøren din, og klikk deretter på **Sjekk nå**, eller vent på den neste planlagte sjekken. |
| Utsteder et gratis sertifikat, vanligvis innen 15 minutter. | Posten er verifisert, og sertifikatet bestilles eller skrives ut. Du trenger ikke gjøre noe. |
| Kunne ikke utstede et gratis sertifikat ennå. Vi fortsetter å prøve. | Posten er verifisert, men bestillingen av sertifikatet mislyktes, av årsaken på linjen under. Rett årsaken, åpne deretter **DNS-oppsett** og klikk på **Sjekk nå** for å bestille på nytt med en gang. |
| Sertifikatet er utløpt. Vi fortsetter å prøve å fornye det. | Domenets sertifikat er utløpt fordi fornyelsene mislyktes. Åpne **DNS-oppsett** og klikk på **Sjekk nå** for å fornye det med en gang og se hvorfor. |
| Sertifikat utstedt, fornyes automatisk. | Ferdig. Domenet serverer sertifikatet sitt over HTTPS, og OneUptime fornyer det. |
| Sertifikat utstedt, men fornyelsen mislyktes. Vi fortsetter å prøve. | Domenet serverer fortsatt et gyldig sertifikat, men den siste fornyelsen mislyktes, av årsaken på linjen under. OneUptime prøver igjen i god tid før sertifikatet utløper. |
| Bruker det opplastede sertifikatet ditt. | Posten er verifisert, og domenet serveres med sertifikatet du lastet opp. |
| Det opplastede sertifikatet utløper snart. Last opp et fornyet. | Sertifikatet du lastet opp, utløper innen 30 dager, på datoen på linjen under. Rediger domenet, og lim inn det fornyede sertifikatet før da. Oppsettets helse for prosjektet sier det også. |
| Det opplastede sertifikatet er utløpt. Last opp et fornyet. | Sertifikatet du lastet opp, utløp på datoen på linjen under, så nettlesere avviser domenet. Rediger domenet, og lim inn det fornyede sertifikatet. |
| Bekreftet. Bruker HTTPS fra din egen proxy. | På en selvdriftet installasjon uten Let's Encrypt-kontonøkkel er posten verifisert og domenet i drift. HTTPS-en står din egen proxy for, med mindre du laster opp et sertifikat. |

:::details Et domene blir stående på «Venter på DNS» lenge etter at jeg la til posten
Åpne **DNS-oppsett** og klikk på **Sjekk nå**: under posten står det hva OneUptime slo opp og hva som kom tilbake. Sjekk at postens navn er hele domenet, som `status.yourcompany.com`, og at verdien samsvarer med installasjonens CNAME-post. Hvis det står at navnet svarer med en adresse, har navnet en A-post eller proxyes av DNS-leverandøren: erstatt A-posten, eller sett navnet til bare DNS. På et rotdomene bruker du en ALIAS-, ANAME- eller flattened CNAME-post.
:::

:::details Kolonnen Status sier at den ikke kunne utstede et gratis sertifikat
Status-kolonnen gir Let's Encrypts egen årsak og hva du kan gjøre med den: ofte en CAA-post på domenet ditt som utelater `letsencrypt.org`, eller, på en egendriftet installasjon, en server som ikke svarer på port 80. Rett årsaken, og klikk deretter på **Sjekk nå** i **DNS-oppsett** for å bestille på nytt.
:::

### Hvem som kan sjekke og utstede på nytt

**Sjekk nå**, bestilling av et domenes sertifikat og **Reissue SSL** endrer domenet, så de krever tillatelse til å redigere det: **Edit Status Page Domain**, eller en rolle som inneholder den (Prosjekteier, Prosjektadministrator, Prosjektmedlem, Statussideadministrator eller Statussidemedlem).

Den som bare kan lese domenet, som en Leser eller en Statussideleser, ser fortsatt kolonnen **Status** og posten som skal legges til, i **DNS-oppsett**. For dem er **Sjekk nå** og **Reissue SSL** låst og sier hvilken tillatelse som trengs. OneUptime fortsetter uansett selv å sjekke hvert domene og bestille sertifikatet.

Det samme gjelder API-nøkler. En nøkkel som bare kan lese statussidedomener, kan ikke kalle `verify-cname`, `check-dns`, `order-ssl` eller `reissue-ssl` på `/status-page-domain`. Gi den **Read Status Page Domain** og **Edit Status Page Domain** hvis den trenger det. Når posten ikke er funnet, avviser `verify-cname` med hva den slo opp og hva som kom tilbake, med de samme ordene som **DNS-oppsett** viser; `check-dns` svarer for hver post den slo opp, uansett utfall.

## Powered by OneUptime

Linjen «Powered by OneUptime» er ikke en merkevareinnstilling. Den har sitt eget kort, **Powered by OneUptime**, sammenfoldet under **Flere innstillinger** under kortet **Hva statussiden din viser** under **Statussider → siden din → Avansert → Innstillinger** (`{id}/settings`): **Vis «Powered By OneUptime»-merkevarebygging**, slått på som standard. Slå den av for å skjule linjen; den lagres med en gang. På OneUptime Cloud krever det planen **Scale** å skjule den. Selvhostet er det en del av Enterprise Edition å skjule den: på Community Edition viser alle statussider linjen.

## Neste steg

:::cards
- [Statussider – Oversikt](/docs/status-pages/index): Hva siden viser, og hvem som kan se den.
- [Statusside – ressurser og grupper](/docs/status-pages/resources-and-groups): Velg hva besøkende faktisk ser på siden.
- [Abonnenter og kunngjøringer](/docs/status-pages/subscribers): E-postene som bærer logoen din og lenker til domenet ditt.
- [Offentlig API](/docs/status-pages/public-api): Les siden som JSON, også på ditt eget domene.
:::
