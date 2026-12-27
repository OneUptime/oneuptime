# Active Directory

Sachez quand un contrôleur de domaine ou l'un de ses services s'arrête, quand les contrôleurs de domaine ne se copient plus l'annuaire et quand quelqu'un tente de prendre le contrôle du domaine. Vos contrôleurs de domaine exécutent le même collecteur que vos autres hôtes Windows. La configuration par défaut de OneUptime lit ce que seul un contrôleur de domaine possède : vous n'avez aucune configuration à écrire.

:::cards
- [Ce que OneUptime vous signale](#ce-que-oneuptime-vous-signale) : chaque panne d'un domaine, et l'alerte, le moniteur ou la règle qui vous l'annonce.
- [Mise en place](#mise-en-place) : six étapes, le collecteur d'abord.
- [Vérifier depuis le réseau](#vérifier-depuis-le-réseau) : le port, le certificat, les enregistrements DNS et l'horloge de l'annuaire.
- [Faire un essai](#faire-un-essai) : trois petits tests qui montrent que tout fonctionne dans votre domaine.
:::

## Ce que OneUptime vous signale

| Ce qui ne va pas | Ce qui vous l'annonce |
| --- | --- |
| Un contrôleur de domaine tombe, ou son disque se remplit | Les alertes **Host Stopped Reporting** et **High Filesystem Usage** |
| L'un de ses services s'arrête, comme Active Directory Domain Services, Kerberos, DNS ou Netlogon | L'alerte **Windows Service Stopped** |
| Les contrôleurs de domaine ne se copient plus l'annuaire ou ses stratégies de groupe | [Une alerte sur les erreurs qu'ils journalisent](#alerter-en-cas-déchec-de-réplication) |
| L'annuaire n'accepte pas les connexions, son certificat expire, ses enregistrements DNS ont disparu ou son horloge dérive | [Des moniteurs qui vérifient depuis le réseau](#vérifier-depuis-le-réseau) |
| Quelqu'un devine des mots de passe, copie leurs empreintes ou modifie un groupe d'administrateurs, une stratégie de groupe ou une relation d'approbation | [Des règles de sécurité](#activer-les-règles-de-sécurité) |

> [!NOTE]
> OneUptime lit les événements et les compteurs d'un contrôleur de domaine tels que Microsoft les documente. [Faites un essai](#faire-un-essai) dans votre propre domaine avant de vous y fier.

## Avant de commencer

- Des contrôleurs de domaine sous Windows Server 2019 ou plus récent, les droits d'administrateur sur chacun et le HTTPS sortant de chacun vers votre URL OneUptime.
- Le droit de modifier la stratégie de groupe de vos contrôleurs de domaine, si l'une d'elles définit [ce que Windows enregistre](#définir-ce-que-windows-enregistre).
- Une [sonde personnalisée](/docs/probe/custom-probe) dans le même réseau, pour les [vérifications depuis le réseau](#vérifier-depuis-le-réseau).

## Mise en place

:::steps
### Ajouter vos contrôleurs de domaine

Ouvrez **Produits → Infrastructure → Hôtes**, sélectionnez **Ajouter un hôte**, puis **Windows**. Exécutez la commande affichée sur chaque contrôleur de domaine, dans PowerShell lancé en tant qu'administrateur. [Ajouter un hôte](/docs/telemetry/hosts#ajouter-un-hôte) explique ses options.

Chaque contrôleur de domaine apparaît sous **Hôtes**. En plus de ce que chaque hôte Windows envoie, il envoie les erreurs et les avertissements de ses journaux d'événements Directory Service, DFS Replication et DNS Server, et cinq chiffres de l'annuaire : les sessions LDAP, les liaisons et les recherches par seconde, la durée de la dernière liaison réussie et les opérations de réplication en attente.

### Ouvrir le tableau de bord

Ouvrez **Produits → Tableaux de bord**, cliquez sur **Créer un tableau de bord** et choisissez **Active Directory Dashboard**. Il montre vos contrôleurs de domaine côte à côte : ces chiffres, si les services de l'annuaire tournent, les erreurs qu'ils journalisent et qui a modifié des comptes, des groupes et des stratégies.

### Activer les alertes

Ouvrez l'un des contrôleurs de domaine sous **Hôtes**, puis ses **Recommandations**. Choisissez **Toute la flotte (Tous les hôtes)**, sélectionnez **Host Stopped Reporting**, **High Filesystem Usage** et **Windows Service Stopped**, puis créez-les. Chacune est un seul moniteur pour tous vos hôtes, y compris ceux que vous ajouterez plus tard.

**Windows Service Stopped** surveille les services qui démarrent avec Windows. Pour voir lesquels des services de l'annuaire en font partie, exécutez ceci sur un contrôleur de domaine :

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Alerter en cas d'échec de réplication

Un contrôleur de domaine qui ne peut pas copier depuis les autres l'écrit dans ses journaux d'événements, avec l'un de ces événements :

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Soyez alerté de ceux-ci avec un [moniteur de journaux](/docs/monitor/logs-monitor) :

1. Allez dans **Moniteurs** et cliquez sur **Créer un moniteur**. Cliquez sur **Plus de types de moniteurs**, choisissez **Journaux** et saisissez un nom.
2. Choisissez **Un message apparaît** et laissez **Le message contient** vide.
3. Ouvrez **Plus de champs**. Dans **Filtrer par attributs**, ajoutez l'attribut `winlog.event_id`, choisissez **correspond à** et collez la ligne ci-dessus. Ajoutez `winlog.channel` de la même façon, avec `Directory Service OR DFS Replication` : le serveur DNS a son propre `4012`. Dans **Regrouper par attributs**, ajoutez `resource.host.name`.
4. Dans **Quand alerter**, gardez **Plus de** `0` et réglez **Fenêtre de temps** sur **Dernières 24 heures**.
5. Dans **Ce qui se passe**, gardez **Créer une alerte** et donnez à l'alerte le titre `Active Directory replication fails on {{resource.host.name}}`.

Chaque contrôleur de domaine a sa propre alerte, qui se résout dès qu'il n'a journalisé aucun de ces événements pendant un jour. Le texte de l'événement dit ce qui a échoué, et Microsoft explique [comment en trouver la cause](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` et `4012` viennent de DFS Replication, qui copie les stratégies de groupe.

### Activer les règles de sécurité

Dans **Produits → Événements de sécurité → Vue d'ensemble**, cliquez sur **Activer les recommandations**. OneUptime trouve alors les événements de sécurité dans les journaux de vos hôtes et vous prévient quand quelqu'un devine des mots de passe. Pour le reste, ouvrez **Détections → Bibliothèque de règles**, cherchez `Windows` et cliquez sur **Ajouter** à côté des règles voulues. Celles-ci concernent le domaine :

| Règle | Ce qu'elle vous signale |
| --- | --- |
| **Password hashes of a Windows domain requested** | Quelqu'un a demandé une copie des empreintes de tous les mots de passe, comme les contrôleurs de domaine le font entre eux (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Quelqu'un collecte des tickets d'où l'on peut casser les mots de passe des comptes de service (Kerberoasting) |
| **Group policy of a Windows domain changed** | Quelqu'un a créé, modifié, supprimé ou lié une stratégie de groupe |
| **Windows account policy changed** | Quelqu'un a modifié les règles des mots de passe ou du verrouillage des comptes |
| **Trust of a Windows domain changed** | Quelqu'un a ajouté, modifié ou supprimé une relation d'approbation avec un autre domaine |
| **Windows auditing turned off** | Quelqu'un a désactivé une partie de ce que Windows enregistre |
| **Member added to a Windows administrators group** | Quelqu'un est devenu administrateur |
| **Windows account locked out** | Un compte a été verrouillé après trop de mots de passe erronés |
| **Windows event log cleared** | Quelqu'un a effacé le journal Security ou System |

### Définir ce que Windows enregistre

Les règles lisent ce que Windows écrit dans le journal Security de chaque contrôleur de domaine. Windows Server laisse désactivés deux des paramètres dont elles ont besoin : les modifications de l'annuaire et les échecs de connexion Kerberos. Activez les quatre qui ne comptent que sur un contrôleur de domaine, dans PowerShell lancé en tant qu'administrateur :

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Si une stratégie de groupe définit la stratégie d'audit avancée de vos contrôleurs de domaine, ou si vous voulez qu'une le fasse, réglez-la plutôt là, sous **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows n'enregistre alors [que ce que les stratégies de groupe nomment](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq) : nommez donc tout ce que les règles lisent :

| Catégorie | Paramètres, et ce que chacun doit enregistrer |
| --- | --- |
| Account Logon | Kerberos Authentication Service : échecs. Kerberos Service Ticket Operations : réussites |
| Account Management | Security Group Management : réussites. User Account Management : réussites et échecs |
| DS Access | Directory Service Access : réussites. Directory Service Changes : réussites |
| Logon/Logoff | Logoff : réussites. Logon : réussites et échecs |
| Policy Change | Authentication Policy Change : réussites |

Le journal Security se remplit alors plus vite et écrase ses événements les plus anciens une fois plein : donnez-lui plus que ses 20 Mo de départ si vous y remontez dans le temps. L'essentiel reste sur le contrôleur de domaine. OneUptime ne prend aucune connexion réussie du réseau ou de service, seulement les tickets Kerberos que l'on peut casser, et aucune des copies de l'annuaire que font les contrôleurs de domaine ou Microsoft Entra Connect (`MSOL_…`).
:::

## Vérifier depuis le réseau

Un contrôleur de domaine peut sembler sain vu de l'intérieur alors que personne ne le joint. Ajoutez ces moniteurs, vérifiés par votre sonde personnalisée :

| Ce qu'il faut vérifier | Moniteur | Ce qu'il faut saisir |
| --- | --- | --- |
| L'annuaire répond | [Port](/docs/monitor/port-monitor) | `dc01.corp.example.com` et le port `389`, avec **Exiger une réponse LDAP** activé. Le port `3268` est le catalogue global, `88` est Kerberos |
| Son certificat pour LDAP sur TLS est valide et n'expire pas bientôt | [Certificat SSL](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. Pour un certificat de votre propre autorité, [modifiez les critères](/docs/monitor/ssl-certificate-monitor#dépannage) |
| Les ordinateurs trouvent les contrôleurs de domaine | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, le type d'enregistrement `SRV` et un contrôleur de domaine comme serveur DNS |
| Son horloge est à l'heure | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. Les critères par défaut alertent dès une seconde ; Kerberos refuse les connexions à partir de cinq minutes |

## Faire un essai

| Faites ceci | Ce qui suit |
| --- | --- |
| Arrêtez Active Directory Web Services, que seuls les outils d'administration utilisent, sur un contrôleur de domaine pendant dix minutes : `Stop-Service ADWS`, puis `Start-Service ADWS` | **Windows Service Stopped** ouvre une alerte au bout d'environ cinq minutes et la résout dès que le service tourne |
| Créez une stratégie de groupe vide, puis supprimez-la | **Group policy of a Windows domain changed** ouvre un dossier |
| Connectez-vous dix fois en cinq minutes avec un mot de passe erroné, sur un seul ordinateur et avec un compte de test | **Brute force from one IP address** ouvre un dossier |

## Dépannage

:::details Les chiffres de l'annuaire restent vides dans le tableau de bord
Le contrôleur de domaine exécute peut-être une configuration du collecteur à vous, qui ne lit que ce qu'elle nomme : [Changer ce que collectent les hôtes](/docs/telemetry/hosts#changer-ce-que-collectent-les-hôtes) indique quels récepteurs copier de la configuration par défaut de OneUptime. S'il exécute celle par défaut, regardez dans [le journal de son collecteur](/docs/telemetry/hosts#vérifier-le-collecteur-dun-hôte), qui dit à chaque démarrage quels journaux et compteurs il n'a pas trouvés.
:::

:::details La stratégie de groupe vide n'a ouvert aucun dossier
Cherchez les événements de sa création (`5137`) et de sa suppression (`5141`), sur le contrôleur de domaine où vous avez fait la modification :

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

S'il n'y en a aucun, le conteneur des stratégies de groupe n'a pas d'entrée d'audit. Dans **Active Directory Users and Computers**, activez **View → Advanced Features** et ajoutez-en une à **System → Policies**, pour **Everyone**, **Success**, sur **This object and all descendant objects**. Microsoft montre [chaque clic pour tout le domaine](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details L'un de nos services copie l'annuaire, et chaque copie ouvre un dossier
Une sauvegarde ou une synchronisation des mots de passe peut avoir une bonne raison de lire les empreintes. Ouvrez la règle **Password hashes of a Windows domain requested** sous **Détections → Règles de détection** et excluez son compte dans **Règle Sigma (YAML)** :

```yaml
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  filter_backup:
    SubjectUserName: svc-backup
  condition: selection and not filter_backup
```
:::

## Étapes suivantes

:::cards
- [Événements de sécurité](/docs/telemetry/security-events) : cherchez dans ce que vos contrôleurs de domaine ont enregistré et écrivez vos propres règles.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) : importez les connexions et les modifications du côté cloud de votre annuaire.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) : importez ses alertes, y compris celles de Defender for Identity sur vos contrôleurs de domaine.
- [Hôtes](/docs/telemetry/hosts) : changez ce que vos hôtes collectent et surveillez leurs collecteurs.
:::
