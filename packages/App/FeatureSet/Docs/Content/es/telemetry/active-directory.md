# Active Directory

Entérate de cuándo se detiene un controlador de dominio o uno de sus servicios, cuándo los controladores de dominio dejan de copiarse el directorio y cuándo alguien intenta hacerse con el dominio. Tus controladores de dominio ejecutan el mismo recolector que tus demás hosts Windows. La configuración predeterminada de OneUptime lee lo que solo tiene un controlador de dominio, así que no hay ninguna configuración que escribir.

:::cards
- [Qué te avisa OneUptime](#qué-te-avisa-oneuptime): Cada fallo de un dominio y la alerta, el monitor o la regla que lo cuenta.
- [Configurarlo](#configurarlo): Seis pasos, primero el recolector.
- [Comprobar desde la red](#comprobar-desde-la-red): El puerto, el certificado, los registros DNS y el reloj del directorio.
- [Probarlo](#probarlo): Tres pruebas pequeñas que muestran que funciona en tu dominio.
:::

## Qué te avisa OneUptime

| Qué va mal | Qué te avisa |
| --- | --- |
| Un controlador de dominio se cae o se le llena el disco | Las alertas **Host Stopped Reporting** y **High Filesystem Usage** |
| Se detiene uno de sus servicios, como Active Directory Domain Services, Kerberos, DNS o Netlogon | La alerta **Windows Service Stopped** |
| Los controladores de dominio dejan de copiarse el directorio o sus directivas de grupo | [Una alerta sobre los errores que registran](#alerta-de-una-replicación-fallida) |
| El directorio no acepta conexiones, su certificado caduca, sus registros DNS han desaparecido o su reloj se desvía | [Monitores que comprueban desde la red](#comprobar-desde-la-red) |
| Alguien adivina contraseñas, copia sus hashes o cambia un grupo de administradores, una directiva de grupo o una relación de confianza | [Reglas de seguridad](#activa-las-reglas-de-seguridad) |

> [!NOTE]
> OneUptime lee los eventos y los contadores de un controlador de dominio tal como los documenta Microsoft. [Pruébalo](#probarlo) en tu propio dominio antes de confiar en ello.

## Antes de empezar

- Controladores de dominio con Windows Server 2019 o posterior, derechos de administrador en cada uno y HTTPS saliente desde ellos hasta tu URL de OneUptime.
- Permiso para editar la directiva de grupo de tus controladores de dominio, si alguna define [qué registra Windows](#define-qué-registra-windows).
- Una [sonda personalizada](/docs/probe/custom-probe) en la misma red, para las [comprobaciones desde la red](#comprobar-desde-la-red).

## Configurarlo

:::steps
### Añade tus controladores de dominio

Abre **Productos → Infraestructura → Hosts**, selecciona **Añadir host** y elige **Windows**. Ejecuta el comando que muestra en cada controlador de dominio, en PowerShell como administrador. [Añadir un host](/docs/telemetry/hosts#añadir-un-host) explica sus opciones.

Cada controlador de dominio aparece en **Hosts**. Además de lo que envía cualquier host Windows, envía los errores y las advertencias de sus registros de eventos Directory Service, DFS Replication y DNS Server, y cinco números del directorio: sesiones LDAP, enlaces y búsquedas por segundo, cuánto tardó el último enlace correcto y las operaciones de replicación en espera.

### Abre el panel

Abre **Productos → Paneles**, haz clic en **Crear panel** y elige **Active Directory Dashboard**. Muestra tus controladores de dominio uno junto a otro: estos números, si funcionan los servicios del directorio, los errores que registran y quién ha cambiado cuentas, grupos y directivas.

### Activa las alertas

Abre uno de los controladores de dominio en **Hosts** y luego sus **Recomendaciones**. Elige **Toda la flota (Todos los hosts)**, selecciona **Host Stopped Reporting**, **High Filesystem Usage** y **Windows Service Stopped**, y créalas. Cada una es un solo monitor para todos tus hosts, incluidos los que añadas más adelante.

**Windows Service Stopped** vigila los servicios que arrancan con Windows. Para ver cuáles de los servicios del directorio lo hacen, ejecuta esto en un controlador de dominio:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Alerta de una replicación fallida

Un controlador de dominio que no puede copiar de los demás lo dice en sus registros de eventos, con uno de estos eventos:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Recibe una alerta de ellos con un [monitor de registros](/docs/monitor/logs-monitor):

1. Ve a **Monitores** y haz clic en **Crear monitor**. Haz clic en **Más tipos de monitor**, elige **Registros** y escribe un nombre.
2. Elige **Aparece un mensaje** y deja **El mensaje contiene** vacío.
3. Abre **Más campos**. En **Filtrar por atributos**, añade el atributo `winlog.event_id`, elige **coincide con** y pega la línea de arriba. Añade `winlog.channel` del mismo modo, con `Directory Service OR DFS Replication`: el servidor DNS tiene su propio `4012`. En **Agrupar por atributos**, añade `resource.host.name`.
4. En **Cuándo alertar**, deja **Más de** `0` y pon **Ventana de tiempo** en **Últimas 24 horas**.
5. En **Qué pasa**, deja **Crear una alerta** y pon a la alerta el título `Active Directory replication fails on {{resource.host.name}}`.

Cada controlador de dominio tiene su propia alerta, que se resuelve cuando lleva un día sin registrar ninguno de estos eventos. El texto del evento dice qué falló, y Microsoft explica [cómo encontrar la causa](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` y `4012` son de DFS Replication, que copia las directivas de grupo.

### Activa las reglas de seguridad

En **Productos → Eventos de seguridad → Vista general**, haz clic en **Activar lo recomendado**. OneUptime encuentra entonces eventos de seguridad en los registros de tus hosts y te avisa cuando alguien adivina contraseñas. Para lo demás, abre **Detecciones → Biblioteca de reglas**, busca `Windows` y haz clic en **Añadir** en las reglas que quieras. Estas tratan del dominio:

| Regla | Qué te dice |
| --- | --- |
| **Password hashes of a Windows domain requested** | Alguien pidió una copia del hash de cada contraseña, como hacen los controladores de dominio entre sí (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Alguien reúne tickets de los que se pueden descifrar las contraseñas de cuentas de servicio (Kerberoasting) |
| **Group policy of a Windows domain changed** | Alguien creó, cambió, eliminó o vinculó una directiva de grupo |
| **Windows account policy changed** | Alguien cambió las reglas de las contraseñas o del bloqueo de cuentas |
| **Trust of a Windows domain changed** | Alguien añadió, cambió o quitó una relación de confianza con otro dominio |
| **Windows auditing turned off** | Alguien desactivó parte de lo que Windows registra |
| **Member added to a Windows administrators group** | Alguien pasó a ser administrador |
| **Windows account locked out** | Una cuenta se bloqueó tras demasiadas contraseñas incorrectas |
| **Windows event log cleared** | Alguien borró el registro Security o System |

### Define qué registra Windows

Las reglas leen lo que Windows escribe en el registro Security de cada controlador de dominio. Windows Server deja desactivados dos de los ajustes que necesitan: los cambios en el directorio y los inicios de sesión de Kerberos fallidos. Activa los cuatro que solo importan en un controlador de dominio, en PowerShell como administrador:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Si una directiva de grupo define la directiva de auditoría avanzada de tus controladores de dominio, o quieres que una lo haga, defínela allí, en **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows registra entonces [solo lo que nombran las directivas de grupo](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), así que nombra todo lo que leen las reglas:

| Categoría | Ajustes, y qué debe registrar cada uno |
| --- | --- |
| Account Logon | Kerberos Authentication Service: errores. Kerberos Service Ticket Operations: aciertos |
| Account Management | Security Group Management: aciertos. User Account Management: aciertos y errores |
| DS Access | Directory Service Access: aciertos. Directory Service Changes: aciertos |
| Logon/Logoff | Logoff: aciertos. Logon: aciertos y errores |
| Policy Change | Authentication Policy Change: aciertos |

El registro Security se llena entonces más deprisa y sobrescribe sus eventos más antiguos cuando está lleno: dale más que los 20 MB con los que empieza si lo consultas hacia atrás. La mayor parte se queda en el controlador de dominio. OneUptime no toma ningún inicio de sesión correcto de red o de servicio, de los tickets de Kerberos solo los que se pueden descifrar, y ninguna copia del directorio que hagan los controladores de dominio o Microsoft Entra Connect (`MSOL_…`).
:::

## Comprobar desde la red

Un controlador de dominio puede parecer sano desde dentro mientras nadie llega a él. Añade estos monitores, comprobados por tu sonda personalizada:

| Qué comprobar | Monitor | Qué escribir |
| --- | --- | --- |
| El directorio responde | [Puerto](/docs/monitor/port-monitor) | `dc01.corp.example.com` y el puerto `389`, con **Exigir una respuesta LDAP** activado. El puerto `3268` es el catálogo global, `88` es Kerberos |
| Su certificado para LDAP sobre TLS es válido y no caduca pronto | [Certificado SSL](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. Para un certificado de tu propia autoridad, [cambia los criterios](/docs/monitor/ssl-certificate-monitor#solución-de-problemas) |
| Los equipos encuentran los controladores de dominio | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, el tipo de registro `SRV` y un controlador de dominio como servidor DNS |
| Su reloj está en hora | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. Los criterios predeterminados avisan a partir de un segundo; Kerberos rechaza los inicios de sesión a partir de cinco minutos |

## Probarlo

| Haz esto | Qué ocurre |
| --- | --- |
| Detén Active Directory Web Services, que solo usan las herramientas de administración, en un controlador de dominio durante diez minutos: `Stop-Service ADWS`, luego `Start-Service ADWS` | **Windows Service Stopped** abre una alerta al cabo de unos cinco minutos y la resuelve cuando el servicio funciona |
| Crea una directiva de grupo vacía y elimínala | **Group policy of a Windows domain changed** abre un caso |
| Inicia sesión diez veces en cinco minutos con una contraseña incorrecta, en un solo equipo y con una cuenta de prueba | **Brute force from one IP address** abre un caso |

## Solución de problemas

:::details Los números del directorio siguen vacíos en el panel
Puede que el controlador de dominio ejecute una configuración del recolector propia, que solo lee lo que nombra: [Cambiar lo que recopilan los hosts](/docs/telemetry/hosts#cambiar-lo-que-recopilan-los-hosts) dice qué receptores copiar de la predeterminada de OneUptime. Si ejecuta la predeterminada, mira en [el registro de su recolector](/docs/telemetry/hosts#revisar-el-recolector-de-un-host), que dice en cada arranque qué registros y contadores no encontró.
:::

:::details La directiva de grupo vacía no abrió ningún caso
Busca los eventos de su creación (`5137`) y de su eliminación (`5141`) en el controlador de dominio donde hiciste el cambio:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Si no hay ninguno, el contenedor de las directivas de grupo no tiene ninguna entrada de auditoría. En **Active Directory Users and Computers**, activa **View → Advanced Features** y añade una a **System → Policies**, para **Everyone**, **Success**, en **This object and all descendant objects**. Microsoft muestra [cada clic para todo el dominio](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details Un servicio nuestro copia el directorio, y cada copia abre un caso
Una copia de seguridad o una sincronización de contraseñas puede tener un buen motivo para leer los hashes. Abre la regla **Password hashes of a Windows domain requested** en **Detecciones → Reglas de detección** y excluye su cuenta en **Regla Sigma (YAML)**:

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

## Próximos pasos

:::cards
- [Eventos de seguridad](/docs/telemetry/security-events): Busca en lo que registraron tus controladores de dominio y escribe tus propias reglas.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importa los inicios de sesión y los cambios del lado en la nube de tu directorio.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importa sus alertas, incluidas las de Defender for Identity en tus controladores de dominio.
- [Hosts](/docs/telemetry/hosts): Cambia lo que recopilan tus hosts y vigila sus recolectores.
:::
