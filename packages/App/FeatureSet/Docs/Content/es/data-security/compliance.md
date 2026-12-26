# Cumplimiento de Seguridad de datos

Seguridad de datos puntúa nueve marcos a partir de lo que encontraron sus escaneos. Cada marco abarca los almacenes de los que tratan sus normas (el RGPD, los almacenes que contienen datos personales; PCI DSS, los almacenes donde se encontraron datos de tarjetas; SOC 2, todos los almacenes), y cada uno de sus requisitos se cumple o no según las comprobaciones que son evidencia de él. **Seguridad de datos → Cumplimiento** muestra la puntuación de cada marco, cuántos almacenes abarca y cada requisito con cuántos problemas abiertos lo incumplen. Cada recurso que contiene almacenes de datos (un clúster de Kubernetes, un host de Docker o Podman, una base de datos, un servicio o un recurso en la nube) tiene su propia página como esta, donde puedes desactivar lo que no se aplica a él. Una puntuación es evidencia para una auditoría, no un certificado: dice lo que OneUptime puede ver de los almacenes que lee.

:::cards
- [Los marcos](#los-marcos): Los nueve, y qué almacenes abarca cada uno.
- [Cómo se puntúa un marco](#cómo-se-puntúa-un-marco): Requisitos que se cumplen, que no se cumplen y sin evaluar.
- [En la página de un recurso](#en-la-página-de-un-recurso): El cumplimiento de un clúster, un host, una base de datos, un servicio o un recurso en la nube, y lo que está desactivado para él.
- [Requisitos y sus comprobaciones](#requisitos-y-sus-comprobaciones): Cada requisito, y las comprobaciones que son evidencia de él.
- [Registro de actividades de tratamiento](#registro-de-actividades-de-tratamiento): El artículo 30 del RGPD, redactado a partir de tus almacenes, con los borradores de OneUptime AI para que los confirmes.
- [Evaluaciones de impacto](#evaluaciones-de-impacto): Una evaluación de impacto relativa a la protección de datos para cada almacén que la necesite.
- [Evidencias de auditoría](#evidencias-de-auditoría): Lo que lee un auditor en cada requisito, exportado con tu registro y el historial de problemas.
:::

## Los marcos

| Marco | Nombre completo | Almacenes en el alcance |
| --- | --- | --- |
| RGPD | Reglamento General de Protección de Datos de la UE | Los almacenes que contienen datos personales. |
| CCPA | Ley de Privacidad del Consumidor de California, modificada por la CPRA | Los almacenes que contienen información personal. |
| HIPAA | Regla de Seguridad de HIPAA | Los almacenes que contienen datos de salud. |
| PCI DSS | PCI DSS v4.0 | Los almacenes donde se encontraron números de tarjeta. |
| SOC 2 | Criterios de servicios de confianza de SOC 2 | Todos los almacenes de datos. |
| ISO 27001 | ISO/IEC 27001:2022 | Todos los almacenes de datos. |
| NIST CSF | Marco de Ciberseguridad 2.0 del NIST | Todos los almacenes de datos. |
| LGPD | Ley General de Protección de Datos de Brasil | Los almacenes que contienen datos personales de personas en Brasil. |
| DPDP | Ley de Protección de Datos Personales Digitales de la India, de 2023 | Los almacenes que contienen datos personales de personas en la India. |

## Qué almacenes abarca un marco

El alcance de un almacén sale de los datos encontrados en él, así que cambia a medida que los escaneos encuentran más:

- **SOC 2, ISO 27001 y NIST CSF** son marcos de seguridad: abarcan todos los almacenes, contengan lo que contengan.
- **RGPD, CCPA, HIPAA y PCI DSS** abarcan los almacenes que contienen un tipo de datos que protegen. Los datos personales incluyen un almacén en el RGPD y la CCPA; los datos de salud, también en HIPAA; y los números de tarjeta, los códigos de seguridad de tarjetas y las fechas de caducidad de tarjetas, en PCI DSS. Un almacén que solo contiene secretos o documentos de la empresa no está en ninguno de ellos.
- **LGPD y DPDP** son leyes propias de un país: abarcan los almacenes que contienen datos personales de personas en Brasil o en la India, deducidos de los tipos de datos que pertenecen a ese país, como un CPF brasileño o un número Aadhaar indio.

[Tipos de datos sensibles](/docs/data-security/data-types#tipos-de-datos-integrados) enumera cada tipo de datos, con su país.

## Cómo se puntúa un marco

```mermaid title="Cómo se decide un requisito"
flowchart TB
    start["Un requisito<br/>del marco"] --> evaluated{"¿Pueden sus comprobaciones<br/>valorar algún almacén del alcance?"}
    evaluated -->|"No"| none["Sin evaluar"]
    evaluated -->|"Sí"| open{"¿Hay un problema abierto<br/>de sus comprobaciones en<br/>un almacén del alcance?"}
    open -->|"Sí"| failing["No se cumple"]
    open -->|"No"| passing["Se cumple"]
```

- **Un requisito se cumple** cuando ningún problema abierto de las comprobaciones asociadas a él está en un almacén del alcance del marco, y **no se cumple** cuando alguno lo está.
- **No se evalúa** mientras no se haya leído la configuración ni escaneado el contenido de ningún almacén del alcance, o mientras ninguna de sus comprobaciones pueda saber nada de los que sí. El artículo 5(1)(e) del RGPD, limitación del plazo de conservación, no se evalúa hasta que se haya visto a uno de tus servicios usar un almacén del alcance.
- **Seguridad de datos cumple por sí misma dos requisitos**: el artículo 30 del RGPD, registro de las actividades de tratamiento, e ISO 27001 A.5.12, clasificación de la información. Se cumplen en cuanto se han leído o escaneado todos los almacenes del alcance, y no se cumplen mientras falte alguno.
- **Está desactivado** cuando todos los almacenes del alcance pertenecen a un recurso que desactivó el requisito (consulta [En la página de un recurso](#en-la-página-de-un-recurso)).
- **La puntuación** es la proporción de los requisitos evaluados de un marco que se cumplen, como porcentaje entero: uno desactivado no cuenta ni a favor ni en contra. Un marco sin nada evaluado no tiene puntuación.

Solo cuentan los problemas abiertos. Un problema cuyo riesgo se aceptó, o que no es un problema, no hace que sus requisitos dejen de cumplirse, así que un riesgo aceptado es una decisión que tu auditoría puede ver en el problema: quién lo aceptó, por qué y hasta cuándo.

## En la página de un recurso

El menú de un recurso tiene una sección **Seguridad**, plegada hasta que la abres, en cuanto el recurso contiene un almacén de datos que Seguridad de datos conoce, en un proyecto que usa Seguridad de datos y para quien pueda leer almacenes de datos:

| Recurso | Sus almacenes de datos |
| --- | --- |
| Clúster de Kubernetes | Las bases de datos que se ejecutan en él |
| Host de Docker o Podman | Las bases de datos que se ejecutan en él |
| Base de datos | La propia base de datos |
| Servicio | Su telemetría: los registros, las trazas y las excepciones que envía |
| Recurso en la nube | El propio recurso: un bucket, una base de datos o un data warehouse |

- **Seguridad de datos** enumera esos almacenes, primero los de mayor riesgo, y los problemas abiertos en ellos. Cada uno se abre en Seguridad de datos, donde se gestiona.
- **Cumplimiento** puntúa los marcos solo para esos almacenes. Primero aparecen los marcos que sus datos incluyen en el alcance; los desactivados, y aquellos para los que ninguno de esos almacenes contiene datos, aparecen plegados debajo.

Cada marco tiene un interruptor, **Se aplica aquí**, y también lo tiene cada uno de sus requisitos. Desactivar uno deja los almacenes del recurso fuera de ese marco, o de ese requisito, en la página del recurso y en **Seguridad de datos → Cumplimiento**, que indica cuántos almacenes se desactivaron en sus recursos. Volver a activarlo los incluye de nuevo. Cada interruptor se guarda al momento, y cada cambio queda en los [Registros de auditoría](/docs/configuration/audit-logs) del proyecto.

Desactivar uno pregunta después, justo debajo, **¿Por qué no se aplica aquí?** El motivo es opcional: escribe uno breve y elige **Guardar motivo**, o **Ahora no** para dejarlo. A partir de entonces indica quién lo desactivó y cuándo, y el motivo, con **Añadir motivo** o **Editar motivo** para escribirlo o cambiarlo más tarde. Igual que el interruptor, el motivo queda en el registro de auditoría.

**Seguridad de datos → Cumplimiento** indica lo mismo para cada recurso. Un marco elegido enumera, bajo **Desactivado para todo el marco**, los recursos que lo desactivaron por completo, y cada requisito nombra, bajo su estado, los recursos que desactivaron ese requisito: cada uno enlazado a su propia página de Cumplimiento, con quién lo desactivó, cuándo y por qué. Su **Exportar CSV** los incluye en una columna `Turned Off On`, y **Exportar JSON** en una lista `turnedOff`.

Un almacén sigue los interruptores de un solo recurso. Una base de datos que se ejecuta en un clúster de Kubernetes, o en un host de Docker o Podman, sigue los de ese clúster o host: desactiva un marco para el clúster y quedará desactivado para todas las bases de datos que se ejecutan en él. La propia página de Cumplimiento de la base de datos lo indica y enlaza a la del clúster o el host, con sus interruptores bloqueados.

Los Miembros de seguridad, los Administradores de seguridad, los Administradores del proyecto y los Propietarios del proyecto pueden activar y desactivar marcos y requisitos, igual que pueden ajustar una comprobación. Los Visores de seguridad ven lo que está desactivado, y por qué.

## Requisitos y sus comprobaciones

### RGPD

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| Art. 5(1)(c) | Minimización de datos | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 5(1)(e) | Limitación del plazo de conservación | `stale-sensitive-data` |
| Art. 25 | Protección de datos desde el diseño y por defecto | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 28 | Encargados del tratamiento | `sensitive-data-to-ai` |
| Art. 30 | Registro de las actividades de tratamiento | Lo cumple la propia Seguridad de datos |
| Art. 32 | Seguridad del tratamiento | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable`, `access-not-logged`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| Arts. 44-49 | Transferencias a terceros países | `residency-violation` |

### CCPA

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| 1798.100(c) | Recogida limitada a lo necesario | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| 1798.150 | Procedimientos de seguridad razonables | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### HIPAA

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| 164.308(a)(4) | Gestión del acceso a la información | `unused-access` |
| 164.308(a)(7) | Plan de contingencia | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| 164.312(a)(1) | Control de acceso | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 164.312(a)(2)(iv) | Cifrado y descifrado | `not-encrypted-at-rest`, `no-customer-managed-key` |
| 164.312(b) | Controles de auditoría | `access-not-logged` |
| 164.312(e)(1) | Seguridad de la transmisión | `encryption-in-transit-not-enforced`, `weak-tls` |

### PCI DSS

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| 3.3.1 | Los datos de autenticación sensibles no se conservan después de la autorización | `card-security-codes-stored` |
| 3.4.1 | Los números de tarjeta se enmascaran al mostrarse | `card-numbers-readable`, `sensitive-data-in-telemetry` |
| 3.5.1 | Los números de tarjeta son ilegibles dondequiera que se guarden | `not-encrypted-at-rest`, `no-customer-managed-key`, `card-numbers-readable` |
| 4.2.1 | Una criptografía robusta protege los datos de tarjetas en tránsito | `encryption-in-transit-not-enforced`, `weak-tls` |
| 7.2 | El acceso se define y se asigna según la necesidad | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 7.2.4 | Las cuentas y sus accesos se revisan | `unused-access` |
| 8.3.2 | Los factores de autenticación son ilegibles cuando se guardan | `plaintext-passwords` |
| 10.2 | Los registros de auditoría registran el acceso a los datos de tarjetas | `access-not-logged` |

### SOC 2

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| A1.2 | Copia de seguridad y recuperación | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| CC6.1 | Seguridad del acceso lógico | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| CC6.2 | El acceso se retira cuando ya no se necesita | `unused-access` |
| CC6.7 | Transmisión de la información | `encryption-in-transit-not-enforced`, `weak-tls` |
| CC7.2 | Supervisión de los componentes del sistema | `access-not-logged` |

### ISO 27001

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| A.5.9 | Inventario de la información y otros activos asociados | `no-owner` |
| A.5.12 | Clasificación de la información | Lo cumple la propia Seguridad de datos |
| A.5.15 | Control de acceso | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| A.5.18 | Derechos de acceso | `unused-access` |
| A.5.34 | Privacidad y protección de la PII | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.11 | Enmascaramiento de datos | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.12 | Prevención de la fuga de datos | `secrets-stored`, `secrets-in-telemetry` |
| A.8.13 | Copia de seguridad de la información | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| A.8.15 | Registro de eventos | `access-not-logged` |
| A.8.24 | Uso de la criptografía | `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `plaintext-passwords` |

### NIST CSF

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| ID.AM-07 | Se mantienen inventarios de datos y metadatos | `no-owner` |
| PR.AA-05 | Se gestionan los permisos de acceso | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access` |
| PR.DS-01 | Los datos en reposo están protegidos | `not-encrypted-at-rest`, `no-customer-managed-key`, `secrets-stored`, `secrets-in-telemetry` |
| PR.DS-02 | Los datos en tránsito están protegidos | `encryption-in-transit-not-enforced`, `weak-tls` |
| PR.DS-11 | Se hacen y se prueban copias de seguridad de los datos | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| DE.CM-09 | Se supervisan los datos y su uso | `access-not-logged` |

### LGPD

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| Art. 6 | Necesidad y limitación de la finalidad | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 33 | Transferencia internacional de datos | `residency-violation` |
| Art. 46 | Medidas de seguridad | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### DPDP

| Requisito | Qué pide | Comprobaciones |
| --- | --- | --- |
| Secc. 8(5) | Salvaguardas de seguridad razonables | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| Secc. 8(7) | Supresión cuando se ha cumplido la finalidad | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Secc. 16 | Transferencia fuera de la India | `residency-violation` |

## Registro de actividades de tratamiento

El artículo 30 del RGPD te pide llevar un registro de tus actividades de tratamiento. Seguridad de datos redacta la parte que trata de dónde se guardan los datos personales: una fila por cada almacén que contiene datos personales. Es la tarjeta **Registro de tratamiento** al final de **Seguridad de datos → Cumplimiento**, con **Exportar CSV** y **Exportar JSON**.

| Columna | De dónde sale |
| --- | --- |
| Almacén, tipo, proveedor y región | Descubrimiento |
| Entorno | Las etiquetas o el nombre del almacén, o lo que fijes tú |
| Sensibilidad, categorías y tipos de datos | Lo que encontraron los escaneos, o la sensibilidad que fijes tú |
| Propietarios | Los propietarios del almacén: personas y los miembros de sus equipos |
| Finalidad | Lo que escribas o confirmes en la **Finalidad** del almacén: por qué contiene datos personales. OneUptime la completa en los almacenes que conserva para tu seguridad |
| Retención | Lo que escribas o confirmes en la **Retención** del almacén: cuánto tiempo se guardan los datos en él. OneUptime la completa en los almacenes que conserva para tu seguridad, y en la telemetría de un servicio a partir de la retención de telemetría de tu proyecto |
| Quién puede leer | Quién puede leer un almacén que OneUptime conserva para tu seguridad |
| Marcos | Los marcos que sus tipos de datos incluyen en el alcance |
| Declarado por | OneUptime, en los almacenes que conserva para tu seguridad |
| Base jurídica | Lo que escribas o confirmes: la base jurídica del almacén según el artículo 6 del RGPD, una de consentimiento, contrato, obligación legal, intereses vitales, misión de interés público e intereses legítimos. Intereses legítimos en los almacenes que OneUptime conserva para tu seguridad |
| Interesados | Lo que escribas o confirmes: a quién se refieren los datos del almacén, como clientes, usuarios, empleados o pacientes |
| Destinatarios | Calculado a partir de los flujos de datos del almacén: los hosts externos y proveedores de IA a los que se envían sus datos, y los almacenes que guardan una copia de ellos |
| Transferencias | Calculado a partir de la región del almacén, las regiones a las que lo copia su nube y las regiones de sus copias, frente a los países en los que están los interesados: cada transferencia fuera de esos países, o por qué no se sabe |
| Evaluación de impacto | Si el almacén necesita una evaluación de impacto relativa a la protección de datos y en qué punto está: no necesaria, necesaria, redactada o editada |
| Pendiente de revisión | Los campos cuyo borrador espera a una persona. Un borrador nunca está en el registro, ni en sus exportaciones, hasta que alguien lo confirma |

En un almacén que encontró Seguridad de datos, ningún escaneo puede saber por qué contiene datos personales, durante cuánto tiempo, con qué base ni sobre quién: escríbelo en sus **Ajustes**, o confirma los borradores de OneUptime AI. La API de Seguridad de datos también devuelve el registro y las puntuaciones, en `/data-security/record-of-processing`, `/data-security/compliance` y, para un solo recurso, `/data-security/resource-compliance`, a quien pueda leer almacenes de datos (consulta [Integraciones de Seguridad de datos](/docs/data-security/integrations#api-terraform-y-mcp)).

### Los borradores de OneUptime AI

OneUptime AI redacta la **Finalidad**, la **Retención**, la **Base jurídica** y los **Interesados** de un almacén a partir de lo que Seguridad de datos sabe de él: los tipos de datos encontrados, su nombre, sus etiquetas y su descripción, los servicios que lo usan y para qué sirven según escribieron sus equipos, adónde van sus datos y dónde se guardan. Nunca ve un valor de tus datos (consulta [OneUptime AI en Seguridad de datos](/docs/data-security/ai)).

- **Un borrador lleva la marca Borrador** y dice por qué, con los hechos en los que se basa a un clic. No está en el registro hasta que pulsas **Confirmar**, o lo pasas a tus propias palabras con **Editar**.
- **Tus palabras nunca se sustituyen por un borrador.** Un campo que escribiste nunca se vuelve a redactar. Un borrador que confirmaste solo se vuelve a redactar cuando cambia un hecho en el que se basa, y entonces se propone, no se aplica: marcado como **Cambio propuesto**, con lo que cambió, **Usar el nuevo borrador** y **Conservar el valor actual**.
- **Revisar borradores**, en la tarjeta **Registro de tratamiento**, recorre uno a uno los almacenes cuyos borradores te esperan. Los **Ajustes** de un almacén tienen los mismos campos, con **Redactar con OneUptime AI** para los vacíos.
- **Por su cuenta**, OneUptime AI redacta una vez al día los campos vacíos de los almacenes más arriesgados, mientras **Trabajar en los problemas nuevos** está activado en **Seguridad de datos → IA**, según lo que permitan tus reglas de IA.

La retención de la telemetría de un servicio, los destinatarios y las transferencias se calculan con código simple, nunca se redactan. Los borradores son un punto de partida, no asesoramiento jurídico: haz que los revise quien responda de tu cumplimiento normativo.

### Almacenes que OneUptime conserva para tu seguridad

Cuatro almacenes contienen direcciones IP y nombres de usuario a propósito, para proteger tu red: **Eventos de seguridad**, **Flujos de red**, **Bóveda de direcciones de seguridad** y **Bóveda de usuarios de seguridad**. El registro incluye cada uno que tenga tu proyecto. OneUptime los declara en lugar de encontrarlos: lo que contienen se conoce por diseño, así que ningún escaneo los lee, ninguna comprobación se les aplica, y que contengan estas direcciones y nombres nunca es un problema, porque para eso existen. Llevan la marca **Declarado por OneUptime** en **Almacenes de datos**, y la **Vista general** y las puntuaciones de los marcos los dejan fuera.

| Almacén | Qué contiene | Retención | Quién puede leerlo |
| --- | --- | --- | --- |
| Eventos de seguridad | Las direcciones IP, nombres de usuario y direcciones de correo de quién actuó y de lo que tocó | La [retención de telemetría](/docs/telemetry/data-retention) de tu proyecto, leída cada vez que se lee el registro, así que un cambio se aplica enseguida | Propietarios del proyecto, Administradores del proyecto, Administradores de seguridad, Miembros de seguridad, Visores de seguridad y cualquiera con Read Security Event |
| Flujos de red | Las direcciones IP de quién se comunicó con quién | 30 días después de que llega un flujo | Quien pueda leer dispositivos de red |
| Bóveda de direcciones de seguridad | La dirección IP detrás de cada token que una regla de dirección IP que aplica hash dejó en los registros y las trazas que lee [Eventos de seguridad](/docs/telemetry/security-events) | 30 días desde la última vez que se vio una dirección | Solo los escaneos de Eventos de seguridad, dentro de OneUptime: ninguna persona, página, exportación, API ni herramienta de IA |
| Bóveda de usuarios de seguridad | El usuario detrás de cada token que una regla que aplica hash dejó donde [Eventos de seguridad](/docs/telemetry/security-events) lee un usuario en los registros y las trazas | 30 días desde la última vez que se vio a un usuario | Solo los escaneos de Eventos de seguridad, dentro de OneUptime: ninguna persona, página, exportación, API ni herramienta de IA |

La finalidad de cada uno es «Seguridad de la red y de la información (considerando 49 del RGPD)». Para escribir tu propia finalidad o retención, usa **Editar registro** en los **Ajustes** del almacén: un campo que dejes vacío conserva la de OneUptime.

Un almacén aparece mientras tu proyecto conserva sus datos: la bóveda de direcciones, mientras una regla de dirección IP activada aplica hash a los registros o las trazas que lee Eventos de seguridad, la bóveda de usuarios, mientras lo hace una regla activada de cualquier otro patrón, y cada una 31 días más (consulta [Depurar datos sensibles](/docs/telemetry/drop-filters-and-scrub-rules#depurar-datos-sensibles)). Cuando sus datos desaparecen, el almacén se archiva, y vuelve con tu finalidad y tu retención si vuelven los datos.

Para borrar a una persona de «Bóveda de usuarios de seguridad», y de los eventos y casos que la nombran a través de ella, presente una solicitud de borrado: consulte [Borrar a una persona](/docs/telemetry/security-events#borrar-a-una-persona).

## Evaluaciones de impacto

El artículo 35 del RGPD pide una evaluación de impacto relativa a la protección de datos antes de un tratamiento que probablemente entrañe un alto riesgo. Seguridad de datos dice qué almacenes la necesitan: un almacén que contiene categorías especiales de datos, como datos de salud, datos sobre muchas personas (unos 100.000 registros o más) o datos que salen de los países de los interesados.

La **Evaluación de impacto** de un almacén, en su menú bajo **Ajustes**, dice por qué el almacén la necesita, o que no la necesita. **Redactar la evaluación** pide a OneUptime AI las cuatro partes que exige el artículo 35(7), a partir del registro del almacén, sus problemas abiertos y los corregidos recientemente, lo expuesto que está, cuántos pueden acceder a él y su cifrado:

| Parte | Artículo |
| --- | --- |
| El tratamiento y sus fines | Art. 35(7)(a) |
| Necesidad y proporcionalidad | Art. 35(7)(b) |
| Riesgos para los interesados | Art. 35(7)(c) |
| Medidas para afrontar los riesgos | Art. 35(7)(d) |

Cada parte dice quién la escribió y cuándo, con los hechos en los que se basa una parte redactada. **Editar** hace tuya una parte, y nunca se vuelve a redactar; **Volver a redactar** solo redacta las partes que nadie editó. Una parte escrita sobre hechos que cambiaron desde entonces lo indica. **Exportar PDF** y **Exportar Markdown** descargan la evaluación.

## Evidencias de auditoría

Las **Evidencias de auditoría**, en el marco que elijas en **Seguridad de datos → Cumplimiento**, son lo que lee un auditor en cada uno de sus requisitos, en los últimos 30, 90, 180 o 365 días:

- los almacenes de su ámbito, y cómo están sus comprobaciones;
- los problemas de sus comprobaciones que se abrieron y se corrigieron en el periodo, y con qué rapidez se corrigieron;
- los riesgos aceptados en él, con sus motivos y su caducidad;
- los recursos que lo desactivaron, y por qué.

**Redactar las evidencias** pide a OneUptime AI un párrafo en cada requisito, ceñido a esos hechos; **Editar** hace tuyo un párrafo, y nunca se vuelve a redactar. Un requisito sin párrafo muestra sus evidencias tal como están. **Exportar PDF** y **Exportar Markdown** descargan las evidencias con dos anexos: el registro de actividades de tratamiento de los almacenes en el ámbito y el historial de problemas que citan.

## Próximos pasos

:::cards
- [Comprobaciones y problemas de Seguridad de datos](/docs/data-security/checks-and-issues): Las comprobaciones detrás de cada requisito, y cómo corregirlas.
- [Flujos de datos, acceso y residencia](/docs/data-security/flows-access-residency): Las reglas de residencia, para las transferencias del RGPD, la LGPD y la DPDP.
- [Tipos de datos sensibles](/docs/data-security/data-types): Los tipos de datos que incluyen un almacén en el alcance de un marco.
:::
