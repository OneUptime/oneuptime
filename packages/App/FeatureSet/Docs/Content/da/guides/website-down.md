# Få besked, når dit websted eller API går ned

Når du har fulgt denne guide, tjekker OneUptime dit websted eller API hvert 5. minut, åbner en hændelse, når det holder op med at svare eller svarer med en fejl, og giver dig besked. Et testkald, du har kvitteret for, viser, at beskeden når frem til dig. Undervejs følger du den guidede opsætning **Vide, når mit website eller API er nede**, og det tager omkring 5 minutter.

```mermaid title="Det, du har, når du er færdig"
flowchart TB
    probes["OneUptimes sonder"] -->|"hvert 5. minut"| site["Dit websted eller API"]
    site -->|"intet svar eller en fejl"| incident["En hændelse"]
    incident --> you["Dig og de personer,<br/>du vælger"]
```

## Det skal du bruge

- Et OneUptime-projekt, hvor du må oprette monitorer: det må ejere, administratorer og medlemmer. For at oprette en konto og et projekt følger du første del af [Hurtigstart](/docs/introduction/quickstart#opret-et-projekt).
- Adressen, der skal tjekkes, for eksempel `https://example.com`. Til et API vælger du et endpoint, der svarer på et almindeligt `GET` uden nøgle, for eksempel et sundhedstjek: et svar som `401` tæller som nede.

:::tabs
@tab OneUptime Cloud
Sonder i flere regioner tjekker adressen, så den skal kunne nås fra internettet, og der åbnes kun en hændelse, når de alle finder den nede. Free-planen har plads til 10 aktive monitorer. De faktureres efter forbrug, så projektet skal først have en betalingsmetode: uden en siger det første trin det, med **Tilføj betalingsmetode**.
@tab Selvhostet
Adressen tjekkes fra din servers egen sonde, så den skal kunne nås derfra. For at du kan få e-mails, skal serveren kunne sende dem: dens masteradministrator sætter det op på `/admin/setup`, som [Selv-hosting-guide](/docs/installation/self-hosting-guide) viser.
:::

## Trin

:::steps
### Åbn den guidede opsætning

![Hjem spørger »Hvad vil du gøre først?«, med »Vide, når mit website eller API er nede« markeret](screen:home-goal-website)

Siden **Hjem** i et nyt projekt spørger først **Hvad vil du gøre først?**: sæt flueben ved **Vide, når mit website eller API er nede**, og klik på **Fortsæt**. Klik derefter på **Opret din første monitor** i tjeklisten **Velkommen til OneUptime 👋**. Mangler trinnet i tjeklisten, så tryk på `Ctrl+K` (`Cmd+K` på en Mac), skriv `website down`, og vælg **Vide, når mit website eller API er nede**. **Monitorer** tilbyder den også: **Guidet opsætning** på den tomme liste og under **Sådan fungerer det**, og en linje på **Opret monitor**, når du vælger **Websted** eller **API**. Eller klik på **Beskriv det i stedet**: Spørg AI åbner med opgaven skrevet i feltet, klar til at sende.

### Indtast adressen

![Trinnet »Hvad skal vi tjekke?«, med »Start tjekket« fremhævet](screen:website-down-address)

Under **Hvad skal vi tjekke?** siger trinnet, fra hvor mange placeringer adressen bliver tjekket. Skriv den i **Adresse på website eller API**. Er det et API-endpoint, så sæt flueben ved **Dette er et API-endpoint**. Klik på **Start tjekket**: sonderne tjekker adressen med det samme, og en sætning fortæller, hvad de fandt. Klik på **Fortsæt**.

Tjekker en kollegas monitor allerede adressen, eller en monitor, som API'et, Terraform eller en import har oprettet, siger trinnet det, før det opretter noget. Klik på **Åbn monitoren** for at se, hvem den giver besked, eller på **Opret min egen monitor** for at fortsætte med din egen. Det nævner kun en monitor, du må åbne.

### Vælg, hvem der får besked

![Trinnet »Hvem skal have besked?«, med »Gem og fortsæt« fremhævet](screen:website-down-who)

Under **Hvem skal have besked?** afhænger det af projektet, hvad du ser:

- Har projektet endnu ingen vagtpolitik eller vagtregel, er du allerede med i **Hvem der tilkaldes**. Klik på **Tilføj teammedlemmer** for at tilføje personer, der allerede er med i projektet, og klik derefter på **Gem og fortsæt**. Dermed oprettes **Standardvagtpolitik**, som tilkalder dem ved hver ny hændelse og advarsel i projektet. Hver person tilkaldes, som deres **Sådan når man mig** siger: linket åbner dit i en ny fane.
- Har projektet en vagtpolitik eller vagtregel, afgør projektets egne regler, hvem der tilkaldes: klik på **Fortsæt**.
- Som medlem må du ikke sætte tilkaldelse op, men monitoren er din. E-mailen **Monitorstatus ændret** er som standard slået fra: er den også slået fra for dig, siger trinnet det og tilbyder at slå den til med det samme, før du klikker på **Fortsæt**; lader du den være slået fra, får du ingen e-mail, når monitorens status ændrer sig.

### Send dig selv en test

![Trinnet »Send en test«, med »Send mig et testkald« fremhævet](screen:website-down-test)

Under **Send en test** klikker du på **Send mig et testkald**. Vælg en **Alvorlighed**: linjen under den siger, at testen når dig, som dit **Sådan når man mig** siger for den alvorsgrad. Klik på **Send testkald**. Testen når dig på samme måde som et rigtigt tilkald, og der står TEST i hver besked. Der oprettes ingen hændelse.

### Kvittér for testkaldet

Åbn linket i e-mailen, og kvittér for tilkaldet dér. Et bekræftet telefonnummer virker også, så snart sms og opkald er slået til for projektet: åbn linket i sms'en, eller tryk 1 under opkaldet. Klik derefter på **Færdig** i dialogen og på **Fortsæt**.

### Vis den til kunderne

Har projektet en statusside, og må du føje monitorer til den, følger der ét trin mere. Under **Vise den til kunderne?** vælger du siden i **Statusside** og klikker på **Føj til statusside**, eller du klikker på **Ikke nu**. Et projekt uden statusside springer det over: oversigten tilbyder i stedet **Vis den på en statusside**, med din monitor allerede markeret.
:::

## Tjek, at det virker

![Oversigten, læst fra posterne: »Tjekket«, »Når den går ned«, »Hvem der får besked« og »Testet«](screen:website-down-summary)

- Opsætningen slutter med en oversigt, hentet fra det, der faktisk er gemt: **Tjekket**, **Når den går ned**, **Hvem der får besked** og **Testet**, og **Statusside**, så snart en side viser monitoren.
- Under **Næste trin** åbner **Få kald via SMS eller telefonopkald** den guidede opsætning **Tilkalde den rette person, når noget går ned**, som tilføjer din telefon.
- Klik på **Åbn monitoren** og derefter på **Vis kæden** på kortet **Når den går ned**: så vises kæden fra monitoren til de personer, den når, og der står **Intet stopper kæden.**, når intet ville stoppe den.
- På **Hjem** markerer tjeklisten **Opret din første monitor** som udført, så snart det første tjek kommer ind. Var det det sidste trin, er tjeklisten væk.

Vil du senere sætte en anden adresse op, så åbn opsætningen igen, og klik på **Tjek en anden adresse**.

## Hvad der kan gå galt

:::details Det første tjek melder aldrig tilbage
Siger sætningen, at ingen placering tjekker adressen, har monitoren ingen sonde; bliver den ved med at sige, at adressen tjekkes, er monitorens sonde ikke forbundet. Åbn **Monitorer → Indstillinger → Sonder** for at se hver sondes status. På en selvhostet server tjekker masteradministratoren serverens sonde på `/admin/setup`. Åbn derefter monitoren, tilføj en forbundet sonde til den, og åbn opsætningen igen.
:::

:::details Webstedet virker, men monitoren siger, at det er nede
Monitoren tæller det som nede, når der ikke kommer noget svar, eller når svaret ligger uden for 200 til 399. En firewall, der blokerer sonderne, ser ud som manglende svar: på OneUptime Cloud tillader du adresserne på [IP-adresser](/docs/configuration/ip-addresses); på en selvhostet server tillader du den maskine, sonden kører på. Hvordan du ændrer reglen, står i [Websted-monitor](/docs/monitor/website-monitor) eller [API-monitor](/docs/monitor/api-monitor).
:::

:::details Der kan ikke kvitteres for testkaldet
Der er ikke kommet nogen besked, du kan kvittere fra, hvilket på en selvhostet server som regel betyder, at serveren endnu ikke kan sende e-mail: trinnet siger det, og masteradministratoren ser **Opsæt e-mail**. Sæt det op, og klik derefter på **Send endnu en test**, eller klik på **Spring testen over**, og kom tilbage senere. Efter en test lukker du dialogen med **Færdig** og klikker på **Jeg modtog den ikke**: den siger, hvad du skal tjekke.
:::

## Næste skridt

:::cards
- [Bliv tilkaldt via opkald, SMS eller push](/docs/guides/paging): Bliv tilkaldt på din telefon, og tilkald den næste person, hvis ingen svarer.
- [Udgiv en statusside](/docs/guides/status-page): Vis monitoren for dine kunder, på dit eget domæne.
- [Kriterier og statusser](/docs/monitor/criteria-and-statuses): Bestem præcis, hvornår en monitor tæller som nede.
:::
