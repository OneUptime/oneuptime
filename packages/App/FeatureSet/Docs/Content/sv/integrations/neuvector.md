# NeuVector

Ta emot larm från containerkörning och CVE-skanningsrapporter från [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) i OneUptimes Säkerhetshändelser när de inträffar, koppla fynden till de Kubernetes-kluster och noder du övervakar, och sätt komprometterade containrar i karantän från Säkerhetsplaybooks. NeuVectors JSON-webhook skickar händelser utgående över HTTPS till en NeuVector-anslutning med HTTP Basic Auth, så ingenting avsöks och din controller behöver aldrig inkommande internetåtkomst om du inte slår på containerkarantän.

:::cards
- [Konfigurera anslutningen](#konfigurera-anslutningen): Skapa en NeuVector-anslutning, konfigurera dess JSON-webhook och koppla Response Rules.
- [Vad som tas emot](#vad-som-tas-emot): Hur NeuVectors hot, incidenter, överträdelser, CVE-rapporter och efterlevnadsfynd mappas till OCSF-händelser och Entitetsrisk.
- [Sätt containrar i karantän med playbooks](#sätt-containrar-i-karantän-med-playbooks): Isolera komprometterade containrar och Kubernetes-poddar med godkännande, Skyddade entiteter och frigöring med ett klick.
- [Felsökning](#felsökning): Vad varje fel betyder och hur du åtgärdar det.
:::

## Så fungerar det

```mermaid title="Från en NeuVector-händelse till ett säkerhetsärende och karantän"
flowchart TB
    nv["NeuVector utlöser ett<br/>larm eller CVE-rapport"] --> rule["En Response Rule utlöser<br/>webhooken oneuptime"]
    rule --> ingest["POST till OneUptime<br/>med Basic Auth"]
    ingest --> event["Sparas som OCSF,<br/>knuten till kluster"]
    event --> play["Öppnar ett ärende eller<br/>uppdaterar Entitetsrisk"]
```

NeuVectors Response Rules skickar matchande säkerhetshändelser och CVE-skanningsrapporter via en JSON-webhook till OneUptimes intag för Säkerhetshändelser (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Eftersom NeuVectors webhooks autentiserar med HTTP Basic Auth i stället för anpassade huvuden godtar OneUptime användarnamnet `oneuptime` med din intagningsnyckel för servertelemetri som lösenord, så att hemligheten hålls borta från URL:en.

- Hot, incidenter, nätverkspolicyöverträdelser i körningstid och nekade admission control-händelser lagras som [OCSF](https://schema.ocsf.io/)-händelser av typen Detection Finding (klass `2004`) och öppnar ärenden vid anslutningens nivå för **Öppna ärenden från**.
- CVE-skanningsrapporter (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) lagras som händelser av typen Vulnerability Finding (klass `2002`). De öppnar inte ett brusigt ärende vid varje skanning; i stället lägger de till riskpoäng en gång per rapporttyp till den berörda nodens **Entitetsrisk**, så att CVE:er med hög allvarlighetsgrad kombineras med körningslarm och öppnar ett ärende när risken passerar ditt tröskelvärde.
- Efterlevnadsöverträdelser lagras som händelser av typen Compliance Finding (klass `2003`) och bidrar till **Entitetsrisk** på samma sätt.
- Händelserna `Container.Quarantined` och `Container.Unquarantined` lagras som Informational-händelser och öppnar aldrig ärenden, vilket förhindrar återkopplingsslingor när OneUptime sätter en arbetslast i karantän.

## Innan du börjar

- I OneUptime rollen Projektägare, Projektadministratör eller Säkerhetsadministratör. Säkerhetsmedlem och Säkerhetstittare kan se anslutningar, men inte ändra dem.
- NeuVector 5.x (skriven mot NeuVector v5.7.0) med åtkomst till `Settings > Configuration > Webhooks` och `Policy > Response Rules`.
- Utgående HTTPS från NeuVector-controllern till din OneUptime-installation.
- För att även sätta containrar i karantän från playbooks: att OneUptime kan nå NeuVector-controllerns REST-API (vanligtvis port `10443`) och en NeuVector API-nyckel (eller ett användarkonto) med behörighet att visa och sätta arbetslaster i karantän.

## Konfigurera anslutningen

:::steps
### Lägg till anslutningen i OneUptime

Öppna **Produkter → Säkerhetshändelser → Anslutningar** (`/dashboard/{projectId}/security-events/connections`), klicka på **Lägg till anslutning**, välj **NeuVector** och klicka på **Nästa**. För att bara ta emot larm och CVE-rapporter lämnar du varje controller-inställning tom; för att slå på containerkarantän fyller du i controller-inställningarna nedan.

### Testa den innan du sparar

Klicka på **Testa de här inställningarna** under **Testa innan du sparar**. Utan någon Controller-URL angiven bekräftar testet enbart push-läge utan att göra utgående begäranden. Med en Controller-URL angiven kontrollerar OneUptime anslutning, TLS-verifiering, autentisering och läsåtkomst till arbetslaster. Klicka på **Nästa**, ge anslutningen ett **Namn** i steget **Larm**, välj **Öppna ärenden från** och spara.

### Lägg till JSON-webhooken i NeuVector

När du sparar anslutningen öppnas **Skicka larm** (som du kan öppna igen från anslutningens rad). Välj en intagningsnyckel för servern, öppna sedan `Settings > Configuration > Webhooks` i NeuVector-konsolen, klicka på `Add`, slå på `Use Basic Auth` och ange:

| NeuVector-fält | Värde |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Din OneUptime-intagningsnyckel för servertelemetri |

### Koppla Response Rules

Öppna `Policy > Response Rules` och lägg till regler vars `Actions` inkluderar `webhook` riktad mot `oneuptime`:

- Regeln `Security Event`: matchar körningshot, process-/fil-/behörighetsincidenter och nätverkspolicyöverträdelser.
- Regeln `CVE Report` (valfri): vidarebefordrar sårbarhetsrapporter för containrar, värdar, register och plattformar.

Så snart en matchande händelse utlöses rapporterar **Skicka larm** ankomsttiden och länkar direkt till **Visa larm**.
:::

| Inställning | Vad du anger |
| --- | --- |
| **Controller-URL** | Bara för att sätta containrar i karantän: var OneUptime når NeuVector-controllerns REST-API över `https` (vanligtvis port `10443`), till exempel `https://neuvector-controller.example.com:10443`. |
| **Användarnamn** | Under **Fler fält**, valfritt: bara vid inloggning med ett NeuVector-användarkonto i stället för en API-nyckel. Kräver en roll som får sätta arbetslaster i karantän. |
| **API-nyckel** | Bara för att sätta containrar i karantän: en NeuVector API-nyckel i formatet `name:secret` med behörighet att visa och sätta arbetslaster i karantän. Rekommenderas framför användarnamn och lösenord; krypteras i vila och returneras aldrig av API:t. |
| **Lösenord** | Under **Fler fält**, valfritt: lösenordet för NeuVector-användarkontot ovan när ingen API-nyckel används. Krypteras i vila och returneras aldrig av API:t. |
| **CA-certifikat** | Under **Fler fält**, valfritt: ditt klusters eller din privata CA:s certifikat i PEM-format när den har signerat controllerns certifikat. OneUptime kontrollerar controllerns TLS-certifikat mot det och hoppar aldrig över TLS-verifiering. |

## Vad som tas emot

Varje NeuVector-händelse lagras med leverantören och produkten `NeuVector` och mappas till OCSF:

| NeuVector-nyttolast | OCSF-klass | Öppnar ärenden | Matar Entitetsrisk |
| --- | --- | --- | --- |
| Hot (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Vid **Öppna ärenden från** | Ja |
| Körningsincidenter (process, behörighet, fil, tunnel, paket) | Detection Finding (`2004`) | Vid **Öppna ärenden från** | Ja |
| Nätverkspolicyöverträdelser (`policy_action`) | Detection Finding (`2004`) | Vid **Öppna ärenden från** | Ja |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Vid **Öppna ärenden från** | Ja |
| CVE-skanningsrapporter (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Via tröskelvärde för Entitetsrisk | Ja (en gång per rapporttyp) |
| Efterlevnadsöverträdelser (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Via tröskelvärde för Entitetsrisk | Ja (en gång per kontrolltyp) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Aldrig | Nej |
| `Exposure.Report` (om vidarebefordrad via JSON-syslog) | Network Activity (`4001`, Informational) | Aldrig | Nej |

Varje händelse knyts tillbaka till den infrastruktur som OneUptime redan övervakar:

- `host_name` fyller **Källvärd** och **Målvärd**, med direkt koppling till OneUptimes **Värdar**, **Kubernetes-noder** och **Entitetsrisk**.
- `cluster_name` lagras i observables och `k8s.cluster.name`, med koppling till ditt **Kubernetes-kluster** och eventuella **Incident** som påverkar det.
- Container- och poddarbetslaster kopplas som **Container**-entiteter i formatet `<namespace>/<workload_name>` (eller `<workload_name>` för fristående containrar), så att ärenden grupperas per komprometterad podd i stället för att slå samman orelaterade poddar på samma nod.
- Kritiska och höga CVE-ID:n från skanningsrapporter lagras i attributen `neuvector.cve.*` och i observables så att du kan söka efter valfri CVE över alla kluster.

## Sätt containrar i karantän med playbooks

När din NeuVector-anslutning har **Controller-URL** och autentiseringsuppgifter konfigurerade kan Säkerhetsplaybooks isolera och frigöra komprometterade containrar:

- **Sätt containern i karantän i NeuVector** — slår upp ärendets **Container**-entitet i NeuVector och anropar `PATCH /v1/workload/{id}` med `{"config": {"quarantine": true}}`, vilket blockerar all nätverkstrafik till och från den podden. Eftersom det är en ingripande åtgärd väntar den som standard på godkännande.
- **Släpp containern fri i NeuVector** — häver karantänen (`{"config": {"quarantine": false}}`), även tillgänglig som en ångra-knapp **Frigör** med ett klick direkt på playbook-körningen.

Viktiga säkerhetsbeteenden:

- **Endast containrar och poddar:** NeuVectors REST-API sätter container- och poddarbetslaster i karantän, inte Kubernetes-arbetsnoder eller Linux-värdar. Larm som bara gäller värdar skickas aldrig till NeuVector-karantän.
- **Uppslag av poddcontainer:** I Kubernetes godtar NeuVector bara karantän på poddcontainern (där `share_ns_with` är tomt). Om ett container-ID pekar på en underordnad applikationscontainer följer OneUptime automatiskt `share_ns_with` för att sätta poddcontainern i karantän.
- **Skydd mot tvetydighet:** Om ett enkelt containernamn utan namnrymd matchar flera körande poddar i olika namnrymder vägrar OneUptime att gissa och låter steget misslyckas tydligt i stället för att sätta fel podd i karantän.
- **Skyddade entiteter:** Lägg till kritiska namnrymder eller arbetslaster under **Säkerhetshändelser → Skyddade entiteter** med typen **Container** (till exempel `kube-system/*` eller `neuvector/*`) så att playbooks aldrig sätter dem i karantän.

## Felsökning

| Symptom | Orsak och åtgärd |
| --- | --- |
| Webhooken returnerar HTTP `401` | Kontrollera att `Use Basic Auth` är aktiverat i NeuVector med användarnamnet `oneuptime` och en aktiv intagningsnyckel för servertelemetri som lösenord. |
| Webhooken returnerar HTTP `400` | Kontrollera att URL:en innehåller `?connection=<id>&format=neuvector` kopierad från **Skicka larm**, och att NeuVector-webhookens `Type` är inställd på `JSON`. |
| Controllertestet misslyckas med ett fel om ej betrott certifikat | NeuVector-controllers använder ofta ett självsignerat certifikat eller ett kluster-CA-certifikat på port `10443`. Klistra in den signerande CA:ns certifikat (PEM) under **Fler fält → CA-certifikat**. |
| Karantän returnerar HTTP `401` eller `403` | Kontrollera att **API-nyckel** har formatet `name:secret`, inte har gått ut och hör till en NeuVector-roll med behörighet att visa och sätta arbetslaster i karantän. |
| Karantän rapporterar att arbetslasten inte kan sättas i karantän | Poddar med värdnätverk (`hostNetwork: true`) och NeuVectors egna systemcontainrar har `cap_quarantine: false` i NeuVector och kan inte sättas i karantän. |

:::details NeuVector skickar sina larm, men inget sparas
OneUptime sparar det NeuVector skickar inom den begäran som bär det, oavsett om det körs bakgrundsworkers: inget sparas senare. När ett larm inte kan sparas svarar OneUptime `503` med `Retry-After`, och **Testa anslutningen** visar en misslyckad kontroll **Security event storage**. På en egenvärdad installation kontrollerar du att ClickHouse körs och att appen kan nå den.
:::

## Nästa steg

:::cards
- [Säkerhetshändelser](/docs/telemetry/security-events): Sök, korrelera och larma på det NeuVector skickar.
- [Säkerhetsärenden](/docs/telemetry/security-cases): Arbeta med ärendena som NeuVectors detektioner öppnar, och sätt containrar i karantän från playbooks.
- [Översikt över integrationer](/docs/integrations/index): De andra verktygen du kan ansluta.
:::
