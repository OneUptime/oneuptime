# Når OneUptime ikke modtager data

Mens OneUptime genstarter, bliver opgraderet eller arbejder sig igennem en kø, kan intet af det, dine agenter, collectors, sonder og heartbeat-afsendere sender, nå dine monitorer. OneUptime registrerer, hvornår det sker, og holder aldrig den tid imod en server, en vært eller nogen anden ressource: tiden blev ikke overvåget, så den er ikke nedetid.

## Sådan virker det

Hver OneUptime-proces, der tager imod data, registrerer hvert 30. sekund, at den modtager, så længe den kan nå de databaser, den gemmer data i. OneUptime udelader tre slags tid:

- Ingen modtagelse: ingen proces har registreret noget i mere end 90 sekunder. OneUptime var stoppet, genstartede, blev opgraderet eller kunne ikke nå en af sine databaser.
- Genforbindelse: de første 2 minutter efter, at OneUptime modtager igen, mens agenter genforbinder og sender det, de har holdt tilbage.
- Indhentning: så længe køen af data, der venter på behandling, er mere end et minut bagud, tiden siden de ældste data, der stadig venter i den. For monitorer, der læser telemetri, tæller data, der venter på at blive gemt, på samme måde, uanset hvilken server de venter på.

```mermaid title="Tid, som OneUptime udelader"
flowchart TB
    receiving["Modtager"] -->|"ingen registrering i 90 sekunder"| down["Ingen modtagelse"]
    down -->|"en proces registrerer igen"| grace["Genforbindelse i 2 minutter"]
    grace --> again["Modtager"]
```

Nogle er længere end disse 2 minutter om at rapportere igen, så OneUptime venter på dem, før de regnes for tavse:

- En infrastrukturagent fra en udgivelse før 18.8.0 kan holde pause i 5 minutter, før den prøver igen. Dens server regnes tidligst for offline 6 minutter efter, at OneUptime modtager igen. Det samme gælder en sonde fra en sådan udgivelse, der blev startet under hullet.
- Et cronjob, eller andet der sender efter en tidsplan, sender intet to gange. Det, der blev sendt under hullet, er tabt, og det næste kommer, når det er tid. Monitorer for indgående anmodninger og indgående e-mail venter på det lige så længe igen, som der intet var kommet, da OneUptime var tilbage, men ikke længere end minutterne i deres kriterier og højst en time.

Det, der allerede havde været tavst for længe før hullet, ventes der ikke på.

En genstart, der tager under 90 sekunder, er ikke et hul: collectors sender igen det, de ikke kunne levere.

## Hvad der ændrer sig i den tid

| Hvor | Hvad OneUptime gør |
| --- | --- |
| Server- / VM-monitorer | Filteret **Er online** tæller kun de minutter, hvor OneUptime modtog: som standard er en server offline efter 3 minutters stilhed, som OneUptime kunne have hørt. |
| Monitorer for indgående anmodninger og indgående e-mail | **Modtaget inden for minutter** og **Ikke modtaget inden for minutter** tæller kun de minutter, hvor OneUptime modtog. Når et sådant kriterium er opfyldt, oplyser dets årsag, hvor mange af minutterne der blev udeladt. |
| Værts-, Kubernetes-, Docker-, metrik-, log- og trace-monitorer og de andre monitorer, der læser telemetri | Et tjek, hvis vindue rummer tid uden modtagelse, venter, til den tid har forladt vinduet, og aldrig længere end 15 minutter efter, at den sluttede. Indtil da ændres intet: ingen statusændring, og ingen hændelse eller advarsel åbnes eller løses. Så længe OneUptime er bagud, læser et tjek op til de ældste data, der stadig venter, i stedet for op til nu. |
| Filtre med **Evaluér disse kriterier over en periode** | Når resultaterne af tidligere tjek har ventet mere end et minut på at blive gemt, bedømmes et sådant filter ikke: det åbner og løser intet. Filtre på det seneste tjek bedømmes som altid. |
| Værter, klynger og resten af inventaret | En ressource bliver først **Afbrudt**, når dens stilhedstærskel, 15 minutter for de fleste, er gået, mens OneUptime modtog. |
| Sonder og AI-agenter | Bliver **Afbrudt** efter 3 minutters stilhed, mens OneUptime modtog. |
| **Tilgængelighed**-diagrammer for værter, Docker- og Podman-værter og Kubernetes-klynger | Tiden skraveres som **Ikke overvåget**, og linjen brydes der i stedet for at falde til nede. Uptime-mærket udelader den tid; et interval med data tæller stadig som oppe. |
| Uptime på statussider og SLO'er | Begge beregnes ud fra monitorstatusser: uden falsk statusændring ingen falsk nedetid. |

> [!NOTE]
> At udelade tid er ikke at udfylde den. En ressource vises aldrig som oppe for tid, hvor OneUptime ikke kunne høre den: den tid bliver simpelthen ikke bedømt. Så snart OneUptime modtager igen, bedømmes en ressource, der virkelig er nede, fra da af på det, den sender eller undlader at sende.

## Selvhostede installationer

### Ved opstart

Mens en OneUptime-proces starter, besvarer den alle anmodninger undtagen sine statustjek med `503 Service Unavailable` og `Retry-After: 5`, og en browser får en side, der genindlæser sig selv. OpenTelemetry-collectors og -SDK'er sender en sådan anmodning igen i stedet for at kassere dataene. `/status/ready` fejler, indtil processen er klar, så Kubernetes sender den ingen trafik før da.

### Worker-replikaer

En proces registrerer kun, at OneUptime modtager, når indgående trafik kan nå den. Hvis du kører replikaer, der kun arbejder sig gennem køer, uden ingress foran, så sæt `RECEIVES_INGRESS_TRAFFIC` til `false` på dem. Ellers bliver de ved med at registrere, mens alle replikaer, der tager imod trafik, er nede, og det nedbrud tæller igen imod dine ressourcer. Helm-chartet sætter det allerede på sine worker-pods, og en enkelt OneUptime-container behøver intet.

```yaml title="Worker-container"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Hvad der registreres

OneUptime begynder at føre denne registrering, når du opgraderer til en version, der har den; tid før det bedømmes som altid. Så længe ingen proces registrerer, at den modtager, behandles tiden siden den seneste registrering som et hul i højst en time; derefter tæller stilhed igen, så en registrering, der ikke længere skrives, ikke længe kan skjule et nedbrud af dine ressourcer. Starter OneUptime efter et længere fravær, begynder timen med starten, så dens første kontroller ikke kalder noget offline på grund af den tid, den selv var væk. Registreringer gemmes i 400 dage. Så længe OneUptime ikke kan læse dem, kalder den intet tavst eller offline, og serverens log siger hvorfor.

Data, der venter, har en lignende grænse. Køen tæller, så længe OneUptime arbejder på den. Telemetri, der venter på at blive gemt, tæller i en time, og i en time mere, når ClickHouse tager imod den igen. Derefter bedømmer monitorer uden det, der stadig venter, så en kø eller database, der sidder fast, ikke længe kan gøre dem tavse, og serverens log siger, hvornår de ikke længere venter på telemetri.

OneUptime registrerer også telemetri, den tog imod og derefter mistede, fordi ClickHouse afviste den, indtil OneUptime gav op. Den tid udelades ligesom resten. Udgivelser før 18.8.0 holdt modtaget telemetri og job i kø i Valkey, så deres registreringer kan også sige, at telemetri ventede der for længe, at Valkey mistede det, den indeholdt, med de køer, der havde job på det tidspunkt, eller at et projekts scrub-regler ikke kunne læses. OneUptime-tilstand i Admin Dashboard viser begge registreringer for den seneste uge, hver gang med hvornår den startede og sluttede, hvor længe den varede, og hvorfor. Dens liste over det, der kræver opmærksomhed, `npm run doctor` og `diagnose.sh` nævner hver enkelt i et døgn efter, og supportpakken indeholder den seneste måned af begge.

## Næste trin

:::cards
- [Værts-monitor](/docs/monitor/host-monitor): Advar på en værts metrikker.
- [Server- / VM-monitor](/docs/monitor/server-monitor): Få besked, når en servers agent holder op med at rapportere.
- [Indgående anmodning-monitor](/docs/monitor/incoming-request-monitor): Gør et heartbeat til en dødmandskontakt.
- [Opgradering](/docs/installation/upgrading): Opgrader en selvhostet installation.
:::
