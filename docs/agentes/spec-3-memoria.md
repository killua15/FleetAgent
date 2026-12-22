# Spec 3 · Memoria por capas y roles de documentación

Estado: **implementada 22-12-2026 en la rama `feat/agents`** · falta la prueba con Outline real (solo lectura) · depende de las specs 0 y 1 · plan completo en `agentes-plan.html` (sección 7)

Todo es genérico: cualquier proyecto, cualquier fuente de documentación conectada a Hangar (hoy Outline y cualquier servidor MCP por HTTP) y el propio repo. Technomar solo sirve de ejemplo y de prueba.

## Decisiones (22-12-2026)

- **Tope:** 40.000 caracteres para lo que entra entero; lo demás, como índice.
- **Notas del agente:** las guarda libremente; tú las ves y las borras en su ficha.
- **Decisiones propuestas:** solo en Avisos (ni en la MR ni en otro sitio).

## Hecho

- **Datos** (migración 52): `agent_notes`, `proposed_decisions`, `memory_roles`, `memory_docs` (copia de lo leído, para no releer en 10 min y para tener algo si la fuente no responde) y `memory_loads`. Código en `src-tauri/src/agents/memory.rs`.
- **Composición** (`agents/recall.rs`): al abrir un agente, Hangar arma su sección «Your memory» después de su rol, en un archivo propio de ese terminal. Las reglas del equipo y el vocabulario van enteros (cada documento dentro de `<document>`) hasta 40.000 caracteres. Lo que no cabe, la feature, las tareas y las decisiones abiertas van como índice. Después van sus notas, primero las del proyecto, y una línea con las revisiones cargadas. Los documentos se leen sin bloquear la base de datos y con 8 s de tiempo máximo; si la fuente falla, se usa la copia guardada.
- **Fuentes:**
  - repo: archivo, carpeta o patrón (`docs/designs/**`); el recorrido empieza en la parte fija del patrón;
  - Outline: documento (enlace, id o urlId), colección o patrón sobre el árbol `Colección/Padre/Documento`, por `documents.info` y `collections.documents`; la revisión es el campo `revision`, y si falta, `updatedAt`;
  - otra fuente MCP: solo como índice;
  - `AGENTS.md` del repo entra si no hay `CLAUDE.md`.
- **MCP de Hangar:**
  - `remember`, con tope de 1.000 caracteres y 50 notas por ámbito;
  - `forget_note`, por el prefijo del id;
  - `propose_decision`: un aviso de tipo «Decisions», sin notificación del sistema;
  - `memory_status`.
- **Aviso de cambios:** el terminal del agente lleva un hook `UserPromptSubmit`. Cuando le escribes, pregunta a Hangar (como mucho cada 5 min) si cambió algo de lo cargado, y Claude Code añade la respuesta al turno. Cada cambio se avisa una sola vez.
- **Pantallas:**
  - **Ajustes del proyecto › Memoria de los agentes:** roles con «Proponer» (heurística de nombres, sin modelo), editar, Guardar y «Ver qué carga»;
  - **Agentes:** en cada ficha, «Notas» con la opción de borrar (se actualiza cuando el agente guarda una);
  - **Avisos:** cada decisión propuesta con «Copy text» y «Discard».

**Comprobado:**
- Tests: composición, tope, índice, `AGENTS.md`, patrones, copia y cambios, propuesta, respuestas de Outline. 949 de backend y 210 de frontend en verde.
- Con el CLI real, la sección llega en el archivo del agente, y el hook corre fuera del sandbox, llega a Hangar con el token y su texto entra en el turno («UserPromptSubmit hook success: …»).
- Con Hangar dev sobre datos de prueba y el agente real contra una API simulada:
  - `remember` guardó la nota;
  - `propose_decision` creó la propuesta y el aviso;
  - `memory_status` detectó una revisión distinta y la marcó como avisada.

**Pendiente:** leer el Outline real (solo lectura). En Hangar dev el llavero va aparte, así que hay que conectar la fuente allí. Hasta la spec 4 (tarea → feature), el rol «Vocabulario» con patrón carga el `CONTEXT` de todas las features hasta el tope, no solo el de la suya.

## Problema

Hoy un agente sabe lo que trae el repo (`CLAUDE.md`), tus preferencias y su rol. No sabe cómo trabaja el equipo (ramas, versiones, revisión), qué se construye en la feature, qué palabras evitar ni qué decisiones siguen abiertas, salvo que se lo pegues a mano en cada sesión. Y lo que aprende trabajando se pierde al cerrar.

La documentación del equipo ya es la memoria del proyecto. Hace falta que el agente la lea sin copiarla ni mantener una versión paralela que se desincronice, y que nada dependa de un tipo de documento concreto.

## Objetivos

1. **Seis capas**, de la más general a la más concreta. La más concreta afina a la de arriba:

   | Capa | Qué | De dónde | Quién la escribe |
   |---|---|---|---|
   | 1 Tú | idioma, estilo, cómo trabajas | tus preferencias de Hangar (ya existe) | tú |
   | 2 Equipo | cómo se trabaja: ramas, versiones, revisión | las fuentes del rol «Reglas del equipo» | nadie desde aquí: solo lectura |
   | 3 Proyecto | lo que trae el repo y los ajustes de Hangar | `CLAUDE.md`/`AGENTS.md` del repo; política, rebase o merge… | el repo · tú |
   | 4 Feature | qué se construye y por qué | el rol «Contexto de la feature» | solo lectura |
   | 5 Tarea | la tarjeta y su bloque en el documento de tareas | spec 4 (aquí se deja el hueco) | solo lectura |
   | 6 Agente | sus notas de trabajo, generales y por proyecto | Hangar | el agente; tú las ves y las borras |

   Si una nota del agente choca con la documentación, gana la documentación y el agente te lo marca.

2. **Roles, no tipos de documento.** Hangar no sabe qué es un «PRD». Sabe de roles, y en cada proyecto dices qué cumple cada uno. Todos son opcionales:

   | Rol | Para qué | Cómo se carga |
   |---|---|---|
   | Reglas del equipo | cómo se trabaja | siempre, entero |
   | Vocabulario | términos y palabras a evitar en código, textos y commits | siempre, entero |
   | Contexto de la feature | qué se construye y por qué | como índice; lo lee cuando lo necesita |
   | Tareas y dependencias | orden, de qué depende, cuándo está hecha | el bloque de su tarea (spec 4) |
   | Decisiones abiertas | lo que nadie ha cerrado | como índice; si toca su tarea, pregunta |

3. **Hangar propone, tú confirmas.** En los ajustes del proyecto, una sección «Memoria» con un renglón por rol. Hangar mira las fuentes conectadas y el repo y propone qué cumple cada rol (por ejemplo: «las carpetas `FT-*` parecen features; dentro, `CONTEXT` parece el vocabulario»). Lo corriges una vez y queda guardado.
   - Un rol puede apuntar a: un documento, una carpeta o colección, un patrón («cada carpeta `FT-*` bajo Features es una feature»), o una ruta del repo (`CONTRIBUTING.md`, `docs/designs/**`).
   - Si a una feature le falta un documento de un rol, ese rol queda vacío solo para ella.

4. **Notas del agente (capa 6).** Herramienta MCP `remember` (general o de este proyecto). Las ves y las borras en la ficha del agente. Tienen tope de tamaño, y el agente no puede usarlas para contradecir las capas 2–5.

5. **Las decisiones nuevas solo se proponen.** Herramienta MCP `propose_decision` (texto y dónde iría). Hangar te lo enseña como aviso, con el texto listo para copiar. El agente no escribe en la documentación: mientras no esté allí, la decisión no existe para él.

6. **Revisiones.** Hangar apunta qué revisión de cada documento cargó en cada sesión. Si cambia mientras la sesión sigue abierta, se lo dice al agente la próxima vez que le escribas o lo despiertes. El aviso automático en segundo plano llega con el latido (spec 7).

## No objetivos

- La capa 5 (tarjeta → tarea → su bloque en el documento de tareas): spec 4. Aquí solo queda el hueco en el archivo de instrucciones.
- Preguntar y pasar la tarea a pausa cuando una decisión abierta toca su tarea: spec 5 (preguntas) y spec 4 (estados).
- Escribir en la documentación del equipo: nunca, en ninguna spec.
- Resúmenes hechos por un modelo: no se generan. Se carga el texto tal cual o un índice.

## Enfoque

### Cómo se arma la memoria al abrir un agente
- Se amplía el archivo de instrucciones que ya existe (`agent-instructions/…`):
  1. Tú.
  2. Las reglas fijas del agente (spec 1).
  3. Su rol.
  4. «Reglas del equipo» y «Vocabulario», enteros.
  5. Índice de la feature y de las decisiones abiertas: título y referencia de cada documento, para leerlo con las herramientas `docs_*`.
  6. Sus notas, primero las del proyecto y luego las generales.
  7. Una línea con las revisiones cargadas.
- **Tope de tamaño** para lo que entra entero (propuesta: 40.000 caracteres, unos 10.000 tokens). Lo que se pasa entra como índice, con un aviso.
- **Leer los documentos:**
  - **Outline:** su API REST (`documents.info`, `documents.list`), que ya usa Hangar para verificar la fuente. Da el texto y la revisión (`updatedAt`/`revision`).
  - **Repo:** archivos del disco, con el commit como revisión.
  - **Una fuente MCP genérica:** Hangar no sabe qué herramienta trae un documento, así que esos roles entran solo como índice y el agente los lee con `docs_*`.
- La capa 3 la lee Claude Code solo (`CLAUDE.md`). Si el repo solo tiene `AGENTS.md`, Hangar lo añade.

### Datos (migraciones nuevas)
- `memory_roles` (proyecto, rol, fuente, tipo de localizador, valor, confirmado): lo que dice cada proyecto.
- `agent_notes` (agente, proyecto o ninguno, texto, fechas).
- `memory_loads` (sesión, documento, revisión, fecha): qué se cargó.
- `proposed_decisions` (agente, proyecto, texto, dónde iría, estado: nueva, copiada o descartada).

### MCP de Hangar
- `remember(text, scope: "project"|"general")`: guarda una nota con tope de tamaño.
- `forget_note(id)`: borra una de sus notas.
- `propose_decision(text, where)`: la deja como propuesta. No escribe en ningún sitio.
- `memory_status()`: las revisiones que cargó y si alguna cambió desde entonces.

### Proponer los roles
- Heurística sin modelo sobre los nombres:
  - **Outline:** colecciones y carpetas como `Processes`, `Features/FT-*`; documentos como `CONTEXT`, `TASKS`, `REVIEW`, `OPEN-QUESTIONS`, `Git`.
  - **Repo:** `CONTRIBUTING.md`, `docs/`, `GLOSSARY.md`, `docs/designs/`.
- Solo lee títulos y estructura. Lo propuesto queda como borrador hasta que lo confirmes.

### Pantallas
- **Ajustes del proyecto › Memoria:** los roles con la propuesta, cada uno con «Ver qué carga» (el texto que recibirá el agente y su tamaño).
- **Ficha del agente › Notas:** las notas, con la opción de borrar.
- **Avisos:** las decisiones propuestas, con «Copiar» y «Descartar».

## Criterios de aceptación

1. Con un proyecto con Outline y repo, Hangar propone los roles y, tras confirmarlos, «Ver qué carga» muestra las reglas del equipo y el vocabulario enteros, y la feature como índice.
2. Un agente abierto en ese proyecto cita una regla del equipo sin que se la pegues, y lee un documento de la feature con `docs_*` cuando lo necesita.
3. Pasado el tope de tamaño, lo que sobra entra como índice y se avisa.
4. `remember` guarda una nota que aparece en la siguiente sesión y en la ficha. `forget_note` y el botón de borrar la quitan.
5. `propose_decision` crea un aviso con el texto. No se escribe nada en la documentación: comprobado con la parte C de la spec 1, porque el agente no tiene herramientas de escritura.
6. Al cambiar un documento cargado, `memory_status` lo indica y el agente lo sabe en su siguiente turno.
7. Un proyecto sin fuentes ni roles abre igual que hoy.
8. Tests de la composición (orden, tope, índice), de la heurística de propuesta y de las herramientas nuevas. `cargo test` y `npm test` en verde.
9. Prueba real **solo de lectura** con la documentación de un proyecto.

## Preguntas abiertas

1. **Tope de lo que entra entero:** ¿40.000 caracteres por agente te parece bien, o prefieres otro número (o uno por proyecto)?
2. **Notas del agente:** ¿las escribe libremente y tú las revisas cuando quieras, o cada nota nueva te pide permiso antes de guardarse?
3. **Decisiones propuestas:** ¿basta con verlas en Avisos y en el panel «Ahora», o también quieres que el agente las deje anotadas en la MR cuando la abra?
