# NeuVector

Modtag container-runtime-advarsler og CVE-scanningsrapporter fra [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) i OneUptimes Sikkerhedshændelser, efterhånden som de opstår, knyt fund til de Kubernetes-klynger og -noder, du overvåger, og sæt kompromitterede containere i karantæne fra Sikkerhedsplaybooks. NeuVectors JSON-webhook sender begivenheder udgående over HTTPS til en NeuVector-forbindelse med HTTP Basic Auth, så intet polles, og din controller behøver aldrig indgående internetadgang, medmindre du slår containerkarantæne til.

:::cards
- [Opsæt forbindelsen](#opsæt-forbindelsen): Opret en NeuVector-forbindelse, konfigurér dens JSON-webhook, og tilknyt Response Rules.
- [Hvad der modtages](#hvad-der-modtages): Hvordan NeuVectors trusler, hændelser, overtrædelser, CVE-rapporter og compliance-fund mappes til OCSF-begivenheder og Entitetsrisiko.
- [Sæt containere i karantæne med playbooks](#sæt-containere-i-karantæne-med-playbooks): Isolér kompromitterede containere og Kubernetes-pods med godkendelse, Beskyttede entiteter og frigivelse med ét klik.
- [Fejlfinding](#fejlfinding): Hvad hver fejl betyder, og hvordan du retter den.
:::

## Sådan fungerer det

```mermaid title="Fra en NeuVector-begivenhed til en sikkerhedssag og karantæne"
flowchart TB
    nv["NeuVector udløser<br/>advarsel/CVE-rapport"] --> rule["Response Rule starter<br/>webhooken oneuptime"]
    rule --> ingest["POST til OneUptime<br/>med Basic Auth"]
    ingest --> event["Gemt som OCSF,<br/>knyttet til klynge"]
    event --> play["Åbner en sag eller<br/>øger Entitetsrisiko"]
```

NeuVectors Response Rules sender matchende sikkerhedsbegivenheder og CVE-scanningsrapporter gennem en JSON-webhook til OneUptimes indtagelse af sikkerhedsbegivenheder (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Fordi NeuVector-webhooks godkender med HTTP Basic Auth i stedet for brugerdefinerede headere, accepterer OneUptime brugernavnet `oneuptime` med din indtagelsesnøgle for servertelemetri som adgangskode, så hemmeligheden holdes ude af URL'en.

- Runtime-trusler, hændelser, overtrædelser af netværkspolitikker og afviste admission control-begivenheder gemmes som [OCSF](https://schema.ocsf.io/) Detection Finding-begivenheder (klasse `2004`) og åbner sager ved forbindelsens alvorlighedsniveau for **Åbn sager fra**.
- CVE-scanningsrapporter (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) gemmes som Vulnerability Finding-begivenheder (klasse `2002`). De åbner ikke en støjende sag ved hver scanning; i stedet tilføjer de risikopoint én gang pr. rapporttype til den berørte nodes **Entitetsrisiko**, så CVE'er med høj alvorlighed kombineres med runtime-advarsler og åbner en sag, når risikoen krydser din tærskel.
- Compliance-overtrædelser gemmes som Compliance Finding-begivenheder (klasse `2003`) og indgår i **Entitetsrisiko** på samme måde.
- Begivenhederne `Container.Quarantined` og `Container.Unquarantined` gemmes som Informational-begivenheder og åbner aldrig sager, hvilket forhindrer feedback-loops, når OneUptime sætter en workload i karantæne.

## Før du går i gang

- I OneUptime rollen Projektejer, Projektadministrator eller Sikkerhedsadministrator. Sikkerhedsmedlem og Sikkerhedsseer kan se forbindelser, men ikke ændre dem.
- NeuVector 5.x (skrevet ud fra NeuVector v5.7.0) med adgang til `Settings > Configuration > Webhooks` og `Policy > Response Rules`.
- Udgående HTTPS fra NeuVector-controlleren til din OneUptime-installation.
- For også at sætte containere i karantæne fra playbooks: OneUptime skal kunne nå NeuVector-controllerens REST-API (typisk port `10443`) og have en NeuVector API-nøgle (eller brugerkonto) med tilladelse til at se og sætte workloads i karantæne.

## Opsæt forbindelsen

:::steps
### Tilføj forbindelsen i OneUptime

Åbn **Produkter → Sikkerhedshændelser → Forbindelser** (`/dashboard/{projectId}/security-events/connections`), klik på **Tilføj forbindelse**, vælg **NeuVector**, og klik på **Næste**. For kun at modtage advarsler og CVE-rapporter skal du lade alle controllerindstillinger være tomme; for at slå containerkarantæne til skal du udfylde controllerindstillingerne nedenfor.

### Test den, før du gemmer

Klik på **Test disse indstillinger** under **Test, før du gemmer**. Uden en angivet Controller-URL bekræfter testen push-only-tilstand uden at foretage udgående forespørgsler. Med en angivet Controller-URL kontrollerer OneUptime forbindelse, TLS-verificering, godkendelse og læseadgang til workloads. Klik på **Næste**, giv forbindelsen et **Navn** i trinnet **Advarsler**, vælg **Åbn sager fra**, og gem.

### Tilføj JSON-webhooken i NeuVector

Når du gemmer forbindelsen, åbnes **Send advarsler** (som du kan åbne igen fra forbindelsens række). Vælg en serverindtagelsesnøgle, åbn derefter `Settings > Configuration > Webhooks` i NeuVector-konsollen, klik på `Add`, slå `Use Basic Auth` til, og indtast:

| NeuVector-felt | Værdi |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Din OneUptime-indtagelsesnøgle til servertelemetri |

### Tilknyt Response Rules

Åbn `Policy > Response Rules`, og tilføj regler, hvis `Actions` inkluderer `webhook`, der peger på `oneuptime`:

- `Security Event`-regel: matcher runtime-trusler, proces-/fil-/rettighedshændelser og overtrædelser af netværkspolitikker.
- `CVE Report`-regel (valgfri): videresender sårbarhedsscanningsrapporter for containere, værter, registries og platforme.

Så snart en matchende begivenhed udløses, viser **Send advarsler** ankomsttidspunktet og linker direkte til **Vis advarsler**.
:::

| Indstilling | Hvad du skal angive |
| --- | --- |
| **Controller-URL** | Kun til at sætte containere i karantæne: hvor OneUptime når NeuVector-controllerens REST-API over `https` (typisk port `10443`), fx `https://neuvector-controller.example.com:10443`. |
| **Brugernavn** | Under **Flere felter**, valgfrit: kun ved login med en NeuVector-brugerkonto i stedet for en API-nøgle. Kræver en rolle med tilladelse til at sætte workloads i karantæne. |
| **API-nøgle** | Kun til at sætte containere i karantæne: en NeuVector API-nøgle i formatet `name:secret` med tilladelse til at se og sætte workloads i karantæne. Anbefales frem for brugernavn og adgangskode; krypteret i hvile og returneres aldrig af API'et. |
| **Adgangskode** | Under **Flere felter**, valgfrit: adgangskoden til NeuVector-brugerkontoen ovenfor, når der ikke bruges en API-nøgle. Krypteret i hvile og returneres aldrig af API'et. |
| **CA-certifikat** | Under **Flere felter**, valgfrit: din klynges eller private CA's certifikat i PEM-format, når den har signeret controllerens certifikat. OneUptime kontrollerer controllerens TLS-certifikat mod det og springer aldrig TLS-verificering over. |

## Hvad der modtages

Hver NeuVector-begivenhed gemmes med leverandør og produkt `NeuVector` og mappes til OCSF:

| NeuVector-payload | OCSF-klasse | Åbner sager | Indgår i Entitetsrisiko |
| --- | --- | --- | --- |
| Trusler (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Ved **Åbn sager fra** | Ja |
| Runtime-hændelser (proces, rettighed, fil, tunnel, pakke) | Detection Finding (`2004`) | Ved **Åbn sager fra** | Ja |
| Overtrædelser af netværkspolitik (`policy_action`) | Detection Finding (`2004`) | Ved **Åbn sager fra** | Ja |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Ved **Åbn sager fra** | Ja |
| CVE-scanningsrapporter (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Via tærskel for Entitetsrisiko | Ja (én gang pr. rapporttype) |
| Compliance-overtrædelser (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Via tærskel for Entitetsrisiko | Ja (én gang pr. kontroltype) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Aldrig | Nej |
| `Exposure.Report` (hvis videresendt via JSON-syslog) | Network Activity (`4001`, Informational) | Aldrig | Nej |

Hver begivenhed knyttes tilbage til den infrastruktur, OneUptime allerede overvåger:

- `host_name` udfylder **Kildevært** og **Målvært** og linker direkte til **Værter**, **Kubernetes-noder** og **Entitetsrisiko** i OneUptime.
- `cluster_name` gemmes i observables og `k8s.cluster.name` og linker til din **Kubernetes-klynge** og enhver **Hændelse**, der påvirker den.
- Container- og pod-workloads tilknyttes som **Container**-entiteter formateret som `<namespace>/<workload_name>` (eller `<workload_name>` for enkeltstående containere), så sager grupperes pr. kompromitteret pod i stedet for at sammenlægge urelaterede pods på samme node.
- Kritiske og høje CVE-ID'er fra scanningsrapporter gemmes i `neuvector.cve.*`-attributter og observables, så du kan søge efter enhver CVE på tværs af klynger.

## Sæt containere i karantæne med playbooks

Når din NeuVector-forbindelse har en **Controller-URL** og loginoplysninger konfigureret, kan Sikkerhedsplaybooks isolere og frigive kompromitterede containere:

- **Sæt containeren i karantæne i NeuVector** — slår sagens **Container**-entitet op i NeuVector og kalder `PATCH /v1/workload/{id}` med `{"config": {"quarantine": true}}`, hvilket blokerer al netværkstrafik til og fra den pågældende pod. Da det er en indgribende handling, afventer den som standard godkendelse.
- **Frigiv containeren i NeuVector** — ophæver karantænen (`{"config": {"quarantine": false}}`), også tilgængelig som en **Frigiv**-fortrydelse med ét klik direkte på playbook-kørslen.

Vigtig sikkerhedsadfærd:

- **Kun containere og pods:** NeuVectors REST-API sætter container- og pod-workloads i karantæne, ikke Kubernetes-workernoder eller Linux-værter. Værtsspecifikke advarsler sendes aldrig til NeuVector-karantæne.
- **Opløsning af pod-containere:** I Kubernetes accepterer NeuVector kun karantæne på pod-containeren (`share_ns_with` tom). Hvis et container-ID peger på en underordnet applikationscontainer, følger OneUptime automatisk `share_ns_with` for at sætte pod-containeren i karantæne.
- **Beskyttelse mod tvetydighed:** Hvis et rent containernavn uden et namespace matcher flere kørende pods på tværs af namespaces, nægter OneUptime at gætte og lader trinnet fejle tydeligt i stedet for at sætte den forkerte pod i karantæne.
- **Beskyttede entiteter:** Tilføj kritiske namespaces eller workloads under **Sikkerhedshændelser → Beskyttede entiteter** med typen **Container** (for eksempel `kube-system/*` eller `neuvector/*`), så playbooks aldrig sætter dem i karantæne.

## Fejlfinding

| Symptom | Årsag og løsning |
| --- | --- |
| Webhook returnerer HTTP `401` | Kontrollér, at `Use Basic Auth` er slået til i NeuVector med brugernavnet `oneuptime` og en aktiv indtagelsesnøgle til servertelemetri som adgangskode. |
| Webhook returnerer HTTP `400` | Bekræft, at URL'en indeholder `?connection=<id>&format=neuvector` kopieret fra **Send advarsler**, og at NeuVector-webhookens `Type` er sat til `JSON`. |
| Controllertest mislykkes med fejl om utroværdigt certifikat | NeuVector-controllere bruger ofte et selvsigneret certifikat eller et klynge-CA-certifikat på port `10443`. Indsæt den signerende CA's certifikat (PEM) under **Flere felter → CA-certifikat**. |
| Karantæne returnerer HTTP `401` eller `403` | Bekræft, at **API-nøgle** er formateret som `name:secret`, ikke er udløbet, og tilhører en NeuVector-rolle med tilladelse til at se og sætte workloads i karantæne. |
| Karantæne rapporterer, at workloaden ikke kan sættes i karantæne | Host-network-pods (`hostNetwork: true`) og NeuVectors egne systemcontainere har `cap_quarantine: false` i NeuVector og kan ikke sættes i karantæne. |

:::details NeuVector sender sine advarsler, men ingen gemmes
OneUptime gemmer det, NeuVector sender, inden for den anmodning, der bringer det, uanset om der kører baggrundsworkere: intet gemmes senere. Når en advarsel ikke kan gemmes, svarer OneUptime `503` med `Retry-After`, og **Test forbindelse** viser en mislykket kontrol **Security event storage**. På en selvhostet installation skal du kontrollere, at ClickHouse kører, og at appen kan nå den.
:::

## Næste trin

:::cards
- [Sikkerhedsbegivenheder](/docs/telemetry/security-events): Søg, korrelér og advar på det, NeuVector sender.
- [Sikkerhedssager](/docs/telemetry/security-cases): Arbejd med de sager, NeuVectors registreringer åbner, og sæt containere i karantæne fra playbooks.
- [Oversigt over integrationer](/docs/integrations/index): De andre værktøjer, du kan forbinde.
:::
