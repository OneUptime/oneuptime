# Etiket- og ejerregler

Etiketregler og ejerregler holder orden på dine ressourcer for dig. En **etiketregel** sætter etiketter på hver ny ressource, den matcher, og en **ejerregel** tilføjer brugere og teams som ejere: så får en ny databasehændelse etiketten _Database_ og ejes af databaseteamet, uden at nogen skal huske det.

:::cards
- [Opret en regel](#opret-en-regel): To trin: hvad reglen matcher, og derefter hvad den tilføjer.
- [Nedarv etiketter og ejere](#nedarv-etiketter-og-ejere): Giv videre, hvad en begivenheds monitorer, værter og tjenester bærer.
- [Hvornår regler kører](#hvornår-regler-kører): Nye ressourcer, og **Kør nu** til dem, du allerede har.
:::

## Sådan fungerer det

Regler kører, når en ressource oprettes. Hver aktiveret regel tjekker sine betingelser mod den nye ressource, og hver regel, der matcher, tilføjer det, den tilføjer.

```mermaid title="Hvad der sker, når en ressource oprettes"
flowchart TB
    C["En ressource oprettes"] --> R["Hver aktiveret regel<br/>for den slags ressource"]
    R --> M{"Matcher betingelserne?"}
    M -->|"Nej"| X["Intet tilføjet"]
    M -->|"Ja"| A["Etiketter eller ejere tilføjet"]
    A --> N["Ejere underrettet, hvis<br/>Underret ejere er slået til"]
```

Etiketter og ejere er det, du filtrerer og grupperer ressourcer efter, de afgør, hvem OneUptime underretter om dem, og hvad [tilladelser begrænset til etiketter eller egne ressourcer](/docs/permissions/index) når. Regler holder dem ensartede, uden at nogen skal huske det.

## Hvor du finder reglerne

Hvert produkt med etiketter og ejere har begge slags under sine **Indstillinger** (for monitorer, statussider, hændelser, advarsler, planlagt vedligeholdelse og Datasikkerhed under **Regler**): monitorer, hændelser og hændelsesepisoder, advarsler og advarselsepisoder, vedligeholdelseshændelser, statussider, tjenester, værter, Kubernetes-klynger, Docker-værter, Docker Swarm-klynger, Podman-værter, Proxmox-klynger, OpenStack-skyer, VMware vCentre, Ceph-klynger, storage-arrays, databaser, datalagre, tabeller, køer, IoT-flåder, serverless-funktioner, cloud-ressourcer, RUM-applikationer, dashboards, vagtpolitikker, vagtplaner, politikker for indgående opkald, arbejdsgange, runbooks, netværksenheder og SLO'er.

Etiketregler for monitorer ligger for eksempel under **Monitorer → Regler → Etiketregler**, og etiketregler for SLO'er under **SLOs → Indstillinger → Etiketregler**. **Indstillinger** og **Regler** er foldet sammen i sidemenuen fra start: klik på sektionens titel for at åbne den. Siderne for hændelser og advarsler har en fane **Hændelsesregler** (eller **Advarselsregler**) og en fane **Episoderegler**.

## Opret en regel

Alle etiket- og ejerregler oprettes på samme måde, i to trin.

:::steps
### Åbn listen over regler

Åbn produktets side **Etiketregler** eller **Ejerregler**, og klik på knappen til at oprette, som er opkaldt efter reglen, for eksempel **Opret Monitor Label Rule**.

### Vælg, hvad reglen matcher

I trinnet **Match** starter **Gælder for** på alle nye ressourcer, for eksempel **Alle værter** i en værtsregel. For at indsnævre reglen vælger du **Kun værter, der opfylder betingelserne** og udfylder den betingelse, der åbnes; klik på **Tilføj betingelse** for hver anden betingelse, ressourcen skal opfylde. Med to eller flere vælger du **Alle skal matche** eller **Én skal matche**. En etiketregel for hændelser eller advarsler kan også matche på **Monitortype**, så alt, hvad dine certifikatmonitorer melder, får den samme etiket.

### Vælg, hvad reglen tilføjer

I trinnet **Etiketter** vælger du **Etiketter at tilføje**. I en ejerregel hedder trinnet **Ejere**: **Tilføj ejer** åbner én liste med personer og teams.

**Navn** udfyldes ud fra det, du vælger (_Tilføj Production_, _Tilføj Platform som ejere_), og følger dine valg, indtil du skriver et navn selv. En regel, der kun nedarver, får i stedet navn efter det, den nedarver fra (se nedenfor).

### Tjek de sammenfoldede felter

**Flere felter** indeholder den valgfri **Beskrivelse** og, i en ejerregel, **Underret ejere**, som er slået til som standard: de ejere, en regel tilføjer, får samme underretning "du er blevet tilføjet som ejer" som en ejer, der tilføjes manuelt. Slå den fra for at tilføje ejere uden at underrette dem.

### Gem reglen

I det sidste trin klikker du igen på knappen, der er opkaldt efter reglen, for eksempel **Opret Monitor Label Rule**. Reglen starter som aktiveret, og listen viser den med et grønt mærke **Aktiveret**.
:::

En ny regel skal tilføje noget: mindst én etiket (eller ejer) eller, i en regel for hændelser, advarsler eller planlagt vedligeholdelse, noget den nedarver (se nedenfor). For at sætte en regel på pause uden at slette den slår du **Aktiveret** fra i dens redigeringsformular; listen viser så et gråt mærke **Deaktiveret**. På en ejerregel for hændelser eller advarsler er et team under **Opretterens team** også nok.

### Uanset hvordan reglen oprettes

Det samme gælder for en regel, der oprettes via API'et, Terraform, en arbejdsgang eller en [import af etiketregler](/docs/configuration/label-rule-import-export): OneUptime afviser en ny regel, der ikke tilføjer noget, med én besked, der nævner de felter, der skal udfyldes. Beskederne er på engelsk på alle sprog.

| Regel | Besked |
| --- | --- |
| Etiketregel | This label rule adds nothing. Choose at least one label in Labels to Add. |
| Etiketregel for hændelser, advarsler eller planlagt vedligeholdelse | This label rule adds nothing. Choose at least one label in Labels to Add, or turn on an Inherit Labels switch. |
| Ejerregel | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams. |
| Ejerregel for hændelser eller advarsler | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, a team in Creator's Teams, or turn on an Inherit Owners switch. |
| Ejerregel for planlagt vedligeholdelse | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, or turn on an Inherit Owners switch. |

- **API**: sæt `labelsToAdd` (eller `ownerUsers` / `ownerTeams`) til mindst én post i projektet, eller en af reglens kontakter `inheritLabelsFrom…` (`inheritOwnersFrom…`) til `true`, en JSON-boolean. På en ejerregel for hændelser eller advarsler er et team i `creatorTeams` også nok.
- **Terraform**: en ressource for en etiket- eller ejerregel, der ikke tilføjer noget, fejler ved `terraform apply` med beskeden ovenfor. Giv den `labels_to_add` (eller `owner_users` / `owner_teams`), eller slå en af dens nedarvningskontakter til.

Regler, du allerede har, røres ikke: se [Rediger en regel](#rediger-en-regel).

## Nedarv etiketter og ejere

Regler for hændelser, advarsler og planlagt vedligeholdelse kan også give videre, hvad de ressourcer, en begivenhed berører, bærer. Under **Etiketter at tilføje** (eller **Ejere**) indeholder den sammenfoldede sektion **Nedarv etiketter** (eller **Nedarv ejere**) seks kontakter:

- **Nedarv etiketter fra monitorer**: hver etiket på hændelsens monitorer sættes også på hændelsen. En advarsel har én monitor, så i en advarselsregel hedder kontakten **Nedarv etiketter fra monitor** (og i en ejerregel for advarsler **Nedarv ejere fra monitor**).
- **Nedarv etiketter fra værter**, **Nedarv etiketter fra Kubernetes-klynger**, **Nedarv etiketter fra Docker-værter**, **Inherit Labels From Podman Hosts** og **Nedarv etiketter fra tjenester** gør det samme for de ressourcer.

Ejerregler har de samme seks kontakter for ejere (**Nedarv ejere fra monitorer** og så videre). Så længe ingen kontakt er slået til, fortæller den sammenfoldede sektion, hvad den bruges til; i en regel, der nedarver, åbner den af sig selv. Episoderegler har ingen nedarvningskontakter.

En regel, der nedarver, kan lade **Etiketter at tilføje** (eller **Ejere**) være tom: den tilføjer det, den nedarver. Sådan en regel får navn efter det, den nedarver fra:

| Kontakter slået til | Navn |
| --- | --- |
| **Nedarv etiketter fra monitorer** | _Nedarv etiketter fra: monitorer_ |
| **Nedarv etiketter fra monitorer** og **Nedarv etiketter fra værter** | _Nedarv etiketter fra: monitorer, værter_ |
| **Nedarv etiketter fra monitor**, i en advarselsregel | _Nedarv etiketter fra: monitor_ |

Navnet følger kontakterne, indtil du vælger en etiket (så får reglen navn efter sine etiketter) eller skriver et navn selv.

### Opretterens team

En ejerregel for hændelser eller advarsler har én post mere, sidst i sin sektion **Nedarv ejere**: **Opretterens team**, en liste over teams. Når den person, der erklærer en matchende hændelse eller opretter en matchende advarsel, er medlem af et team på listen, bliver det team også ejer. Det er en liste og ikke alle personens teams, fordi folk som standard kommer i projektets team **Medlemmer**, og det hjælper ingen at gøre alle til ejere. En hændelse eller advarsel, som en monitor, en arbejdsgang, en formular eller en API-nøgle opretter, har ingen opretter og får ingen af disse teams. De får besked, som reglens **Underret ejere** siger, og en regel, der kun tilføjer dem, hedder _Tilføj opretterens team som ejer_. Gennem API'et er listen `creatorTeams`.

Den person, der erklærer en hændelse eller opretter en advarsel, bliver én af dens ejere, uanset hvad reglerne siger, og oprettelsesformularerne nævner i deres opsummering hver ejerregel, der vil køre, og hvem den vil tilføje: se [Hvem der ejer den](/docs/incidents/declaring-incidents#hvem-der-ejer-den).

## Rediger en regel

En regels redigeringsformular har de samme to trin og tilføjer kontakten **Aktiveret**. Den insisterer ikke på, hvad reglen tilføjer: en regel, der blev gemt, før OneUptime spurgte (via API'et, Terraform, en import eller den gamle formular), tilføjer måske slet ingenting, og en redigering kan fjerne alt, hvad en regel tilføjer.

Sådan en regel kan stadig omdøbes, slås fra eller slettes, også via API'et og Terraform. Listen markerer en regel, der ikke tilføjer noget, med **Tilføjer intet** ved siden af dens status, og det samme gør reglens egen side. Rediger den for at vælge, hvad den tilføjer, eller slet den.

En regel, hvis matchende etiketter alle er slettet, slås fra i stedet for at matche alle ressourcer, og listen markerer den med **Begrænset til slettede poster** ved siden af dens status. Rediger den for at vælge, hvad den matcher, og slå den derefter til. Se [Når de poster, en regel er begrænset til, slettes](/docs/incidents/settings#når-de-poster-en-regel-er-begrænset-til-slettes).

## Hvornår regler kører

Hver aktiveret regel kører, når en ressource oprettes, fra dashboardet eller via API'et, og hver regel, der matcher, tilføjer det, den tilføjer:

- Matcher flere regler, tilføjer de alle deres etiketter og ejere.
- En regel fjerner aldrig noget: hverken etiketter eller ejere, som nogen har tilføjet manuelt, eller dem, den selv har tilføjet.
- En deaktiveret regel gør ingenting.

En regel, du skriver i dag, gælder for de ressourcer, der oprettes bagefter. For at anvende den på dem, du allerede har, bruger du **Kør nu**: se [Kør regler på eksisterende ressourcer](/docs/configuration/run-rules-now). Etiketregler kan også kopieres mellem projekter: se [Import og eksport af etiketregler](/docs/configuration/label-rule-import-export).

## Mønstre

Et mønster i en regels betingelser er et regulært udtryk i JavaScripts syntaks, som `^checkout-.*`, og skelner ikke mellem store og små bogstaver. OneUptime kører det på en tid, der kun vokser med den tekst, det læser, uanset hvordan mønstret er skrevet. Lookaheads og lookbehinds virker, som `^prod-(?!test)` og `(?<=db-)\d+`.

To slags mønstre kan ikke køres på den måde. En regel med et af dem afvises, når du gemmer den, fra dashboardet, API'et, Terraform eller en import, med en besked, der siger, hvad du skal ændre:

- En tilbagehenvisning, som `\1` eller `\k<name>`, der matcher igen, hvad en tidligere gruppe matchede.
- Et mønster, der er for stort til at blive kørt, som et, der gentager en del tusindvis af gange.

En regel, der tidligere er gemt med et af dem, matcher intet, indtil du ændrer dens mønster. Det gælder for alle slags regler med mønstre, ikke kun etiket- og ejerregler.

Et projekts regler af én slags deler også en arbejdskvote for hver ressource, de tjekker. Den er langt større, end rigtige regler har brug for: ti tusind enkle mønstre kan være i den, og hver tekst, som reglerne læser, f.eks. en lang beskrivelse, øger den i forhold til sin længde. En regel, hvis mønstre kræver mere, end der er tilbage, matcher ikke den ressource, heller ikke når dens betingelse er, at en tekst ikke matcher. En privatlivsregel, der ikke kan tjekkes helt, tæller i stedet som et match: hændelsen, advarslen eller episoden gøres privat, og dens feed nævner de regler, der ikke kunne tjekkes.

## Regler skrevet via API'et eller Terraform

Dashboardet gemmer, hvad en regel gælder for, som betingelser i reglens felt `criteria`. API'et, Terraform, CLI'en og arbejdsgange kan også skrive dem, eller skrive én indstilling for hver ting, reglen ser på, som `hostNamePattern` eller `hostLabels` i en værtsregel. Disse to siger det samme:

```json
{ "hostNamePattern": "^db-" }
```

```json
{
  "criteria": {
    "schemaVersion": 1,
    "filterCondition": "All",
    "filters": [
      {
        "field": "hostNamePattern",
        "operator": "MatchesPattern",
        "value": "^db-"
      }
    ]
  }
}
```

En regel, der har `criteria`, følger kun dem, og det, der blev skrevet sidst, gælder. Sådan er det for alle slags regler, ikke kun etiket- og ejerregler:

- **En indstilling, der skrives til en regel med betingelser**, erstatter det, de sagde om den. `criteria` bliver `null`, og reglens andre indstillinger rummer det, betingelserne sagde.
- **Indstillinger kan ikke sige alt**: for eksempel hverken **Én skal matche** eller **Indeholder ikke**. En ændring, der ville miste sådan en betingelse, afvises med en besked, der siger, hvad du skal sende i stedet.
- **`criteria` og indstillinger sendt sammen** skal sige det samme, ellers afvises anmodningen.
- **For at følge indstillinger igen** sender du dem sammen med `criteria` som `null`.

At gemme en regel i dashboardet ændrer kun, hvad den gælder for, hvis du ændrer dens betingelser. Gør nogen det, og Terraform styrer reglen, viser den næste plan forskellen, og den næste `terraform apply` sætter reglen tilbage til det, filen siger. Afvises den, fordi de nye betingelser siger noget, indstillinger ikke kan, så sæt `criteria` i filen, eller erstat reglen med en ny: `terraform apply -replace`.

## Næste trin

:::cards
- [Kør regler på eksisterende ressourcer](/docs/configuration/run-rules-now): Anvend en regel på de ressourcer, du allerede har.
- [Import og eksport af etiketregler](/docs/configuration/label-rule-import-export): Kopiér etiketregler mellem projekter som JSON.
- [Hændelsesindstillinger og automatisering](/docs/incidents/settings): De andre regler, en hændelse kan køre.
- [Etiket- og ejerregler for SLO'er](/docs/slo/label-and-owner-rules): Hvad SLO-regler matcher på.
:::
