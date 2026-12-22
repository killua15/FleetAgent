# Spec 6 · Dependencias

Estado: **implementada 22-12-2026 en la rama `feat/agents`** · falta probarla en la interfaz con tareas de una lista de prueba · depende de las specs 4 y 5 · plan completo en `agentes-plan.html` (sección 5, «Las dependencias mandan» y «Reglas por estado de la tarea»)

Todo es genérico: cualquier proyecto y cualquier gestor de tareas que Hangar ya lea (hoy ClickUp e issues de GitHub). Technomar con ClickUp solo sirve de ejemplo.

## Decisiones (22-12-2026)

- **El grafo se aprueba solo en Hangar**, en el diálogo de Tareas o desde el aviso. La mesa propone, pero no aprueba.
- **El orden de las subtareas** de una tarea padre entra como dependencias propuestas.
- **Una dependencia que lleva un compañero** se respeta con las mismas reglas, pero nunca se apila sobre ella.
- **Si una dependencia pasa a pausa o vuelve a «espera»**, las dependientes que ya trabajan se pausan, y vuelven solas cuando la dependencia lo permite.

## Hecho

- **Datos** (migración 55):
  - tablas `task_deps`, `dep_rules` y `task_status_seen`;
  - `agent_cards.stacked_on`, `waiting` y `dep_paused`.
- **Código:** `src-tauri/src/agents/deps.rs`.
- **Lectura de ClickUp:**
  - `Task` gana `parent`, `depends_on` y `order`.
  - `parse_tasks_with_assignees` lee `dependencies`. Cada entrada `{task_id, depends_on}` cuenta solo en la tarea que espera, así que un mismo par no se cuenta dos veces.
  - Cada lectura del tablero de un proyecto (`fetch_project`: Tareas, la mesa y el vigilante) apunta los estados y propone las flechas nuevas, incluida la cadena de subtareas según su `orderindex`.
  - Las tareas de las que depende algo y que no están en el tablero (las de un compañero) se leen con `GET /task/{id}`.
  - Solo lectura.
- **Decisión:** la función pura `World::decide` cubre todos los casos:
  - lista para arrancar, apilada, espera, para o pregunta;
  - las flechas por aprobar, los ciclos y el tope de 4;
  - dos dependencias sin fusionar;
  - la tarea de un compañero (nunca se apila sobre ella);
  - «siempre esperar al merge»;
  - una tarea ilegible.
- **La cola** (`deps::startable`, que también usa `cards::startable`) recorre en orden. Salta las tarjetas que esperan, deja anotado el motivo en `waiting` y arranca las demás. Una tarjeta que espera no ocupa hueco.
- **Arranque apilado:**
  - la rama sale de la rama local de la tarjeta de abajo;
  - el prompt de arranque dice sobre qué está apilada;
  - el evento de la tarjeta dice «opened, stacked on …»;
  - `open_merge_request` sin `base` apunta a la rama de la tarjeta de abajo (o a la base que se le dio, sin `origin/`), y si no hay ninguna, a la rama principal.
  - Una tarjeta que vuelve (con conversación) conserva su rama.
- **Vigilante:**
  - Un hilo lee cada 2 minutos los proyectos con tarjetas activas (en cola, planificando, en marcha o en revisión) o pausadas por una dependencia. Se despierta antes cuando:
    - se dan tareas;
    - se aprueba el grafo;
    - una tarjeta mueve su tarea;
    - la mesa propone una flecha.
  - Al leer:
    - pausa las tarjetas en marcha cuya dependencia volvió atrás (con `board::pause_card`, que ahora comparte con la mesa), y su tarea pasa de en marcha a pausa;
    - devuelve a la cola, la primera, las que pausó él en cuanto la dependencia lo permite;
    - avisa de las flechas nuevas («Dependencies to approve») y de los estados con «te pregunto».
  - Una flecha por aprobar o un estado ilegible no pausa nunca a una tarjeta que ya trabaja.
- **Pantallas:**
  - En Tareas, «Give to the agent» abre antes el diálogo «Dependencias» si hay flechas nuevas o un ciclo. El diálogo tiene:
    - las tareas en orden, con su estado y el de su tarjeta;
    - cada flecha con su origen, una casilla y «siempre esperar al merge»;
    - «+ dependencia»;
    - los ciclos en rojo.
    El botón es «Aprobar y dar al agente».
  - El aviso «Dependencies to approve» abre el mismo diálogo desde el panel de avisos.
  - «Ajustes del proyecto › Dependencias» tiene la tabla de reglas por estado, con el valor por defecto marcado.
  - El chip de la tarjeta (Tareas y Agentes) dice por qué espera, en español («espera a CU-102 (em andamento)», «grafo por aprobar», «tope de apilado»…), o «apilada sobre CU-101».
- **Mesa:**
  - `dependencies` enseña el grafo en texto;
  - `propose_dependency` deja una flecha propuesta y crea el aviso. No la aprueba, y no puede volver a proponer una que rechazaste;
  - `cards` y `give_cards` dicen por qué espera cada tarjeta, y `resume_card` también;
  - su regla nueva: «nunca tomes un sí en esta conversación como aprobación».

### Comprobado

- `cargo test --lib`: 978 en verde. `npm test`: 217 en verde. Sin avisos de clippy en lo nuevo.
- Tests nuevos:
  - la decisión en todos sus casos;
  - la lectura de `dependencies`, `parent` y `orderindex` de ClickUp;
  - que una flecha rechazada no vuelve y que la mesa no puede traerla de vuelta;
  - la cola, que salta la tarjeta que espera, arranca la de detrás y luego apila sobre la rama de la primera;
  - la rama a la que apunta la MR;
  - un worktree que sale de la rama local de otra tarjeta, con un commit sin subir, en un repo git real;
  - contra el ClickUp simulado: la dependencia vuelve a backlog, la tarjeta se pausa y su tarea pasa a «pausa» (la única escritura es sobre esa tarea); la dependencia se termina y la tarjeta vuelve sola a la cola;
  - frontend: los motivos en español, el chip y lo que manda el diálogo.
- La documentación oficial de ClickUp confirma que `GET /list/{id}/task` trae `dependencies`, `parent` y `orderindex`.
- Con Hangar dev sobre datos de prueba:
  - la migración 55 se aplica;
  - la mesa ve sus 2 herramientas nuevas;
  - `propose_dependency` crea la flecha propuesta y el aviso, con destino `deps`;
  - `dependencies` la enseña;
  - con la flecha aprobada, `resume_card` deja la tarjeta en cola con «waits for 78 (em andamento)», y no se creó ninguna rama ni worktree.
  - Hangar dev se cerró una vez durante esa prueba, sin error ni panic en el log. Al repetir los mismos pasos no volvió a pasar.

### Sin comprobar todavía, o fuera

- Una lectura real de la lista de prueba de ClickUp con dependencias, y la prueba en la interfaz.
- El «blocked by» de GitHub no se lee: en issues de GitHub, las flechas son solo las que añades tú o propone la mesa.
- Abrir una tarjeta a mano («open» en su chip) no mira las dependencias, porque lo pides tú.

## Problema

- **La cola no sabe que una tarea espera a otra.** La cola de la spec 4 arranca las tarjetas por orden de llegada en cuanto hay hueco. Si le das a la vez la 101 (modelo), la 102 (servicio que usa ese modelo) y la 103 (pantalla), las tres arrancan juntas, y la 102 y la 103 trabajan sobre un código que aún no existe.
- **Hangar no lee las dependencias del gestor.**
  - ClickUp tiene «espera a / bloquea» en cada tarea, y Hangar las ignora. Del padre solo lo usa para que `task_status` rechace una tarea padre.
  - En GitHub pasa lo mismo con «blocked by» y las sub-issues.
- **Toda tarjeta sale de la misma base.** No hay forma de que la 102 salga de la punta de la 101 cuando la MR de la 101 está abierta pero sin fusionar. La única alternativa es esperar al merge, y con revisores lentos el agente se queda parado.
- **`open_merge_request` apunta por defecto a la rama principal.** Una parte apilada abriría su MR contra `dev`, y el revisor vería también todo lo de la parte de abajo.
- **Si una tarea de la que dependen otras se para o vuelve atrás**, nadie para a las que dependen de ella.

## Objetivos

1. **Un grafo de dependencias por proyecto**, con flechas «la 102 espera a la 101». Salen de:
   - **el gestor de tareas**: en ClickUp, «espera a / bloquea» (`dependencies`); en GitHub, «blocked by», si la API del repo lo da;
   - **el orden de las subtareas de una tarea padre**, solo como propuesta (ver pregunta 2);
   - **el agente**: la mesa lee las tareas y la documentación (el documento del rol «Tareas» de la spec 3, el TDD…) y propone las que falten («la 104 usa la tabla que crea la 102») con una herramienta nueva, `propose_dependency`;
   - **tú**: puedes añadir o quitar flechas a mano.
2. **Tú apruebas el grafo antes de que arranque nada.** Al dar tareas a un agente, si entre ellas (o con otras tareas) hay flechas sin aprobar, Hangar te enseña el grafo:
   - en orden;
   - con el origen de cada flecha;
   - con los ciclos y las tareas que no puede leer marcados.
   Apruebas, quitas o añades flechas. Lo aprobado se queda en el proyecto y no se vuelve a preguntar. Una flecha que quitas tampoco vuelve aunque siga en el gestor.
3. **Reglas por estado, que configuras tú por proyecto.** Hangar lee los estados reales de las listas, como en «Estados para los agentes» de la spec 4, y para cada uno eliges qué pasa con las tarjetas que dependen de una tarea en ese estado:

   | Acción | Qué hace la tarjeta dependiente |
   |---|---|
   | **espera** | no arranca |
   | **puede arrancar apilada** | sale de la punta de la rama de la tarea de la que depende, sin esperar al merge |
   | **arranca desde la base** | sale de su base normal (`origin/dev`, la base de la feature…), porque lo anterior ya está fusionado |
   | **espera y para a las que dependen** | no arranca, y si ya estaba trabajando, se pausa (ver pregunta 4) |
   | **te pregunto** | te llega un aviso: seguir sin esa dependencia, esperar o quitar la tarjeta |

   Valores por defecto, que puedes cambiar:
   - los estados de tipo «hecho» o «cerrado» → arranca desde la base;
   - el estado con papel «en revisión» (spec 4) → puede arrancar apilada;
   - el de papel «pausa» → espera y para a las que dependen;
   - el resto → espera.
   Nada pasa a «te pregunto» si no lo eliges tú.
4. **Excepción por flecha:** «esta, siempre esperar al merge» (por ejemplo, un cambio de contrato). Con esa marca, «puede arrancar apilada» cuenta como «espera».
5. **La cola respeta el grafo.** «En paralelo: N» es un máximo, no un objetivo:
   - una tarjeta en cola solo arranca cuando todas sus dependencias lo permiten;
   - las que no dependen de nada siguen arrancando, aunque haya otras bloqueadas delante en la cola;
   - una tarjeta bloqueada no ocupa hueco.
6. **Arranque apilado.** Una tarjeta que arranca apilada:
   - sale de la rama de la tarjeta de la que depende (la rama local, que todos los worktrees del repo comparten);
   - su brief le dice «estás apilada sobre `feat/…/CU-101`: tu MR apunta a esa rama»;
   - `open_merge_request` usa por defecto la base de la tarjeta en vez de la rama principal.
7. **Tope de apilado: 4.** Como mucho 4 partes sin fusionar una encima de otra. La quinta espera a que se fusione la de abajo.
8. **Una tarjeta con dos dependencias** (en rombo) no puede salir de dos ramas a la vez. Solo arranca apilada si como mucho una de ellas sigue sin fusionar. Si no, espera.
9. **El tablero dice por qué espera.** El chip de la tarjeta (Tareas y Agentes) dice, por ejemplo:
   - «espera a CU-102 (em andamento)»;
   - «apilada sobre CU-101»;
   - «grafo por aprobar»;
   - «ciclo: 102 → 103 → 102».
   La mesa lo ve con `cards` y `board`, y una herramienta nueva, `dependencies`, le enseña el grafo en texto.
10. **Cambios a mitad de camino.**
    - Si una tarea de la que dependen otras vuelve a un estado de «espera» o de «para», o si aparece una flecha nueva en el gestor, las tarjetas afectadas que aún no arrancaron se quedan esperando.
    - Te llega un aviso («CU-101 volvió a backlog: CU-102 y CU-103 esperan» o «hay una dependencia nueva por aprobar»).
    - A la mesa le llega también, la próxima vez que le escribes.
11. **Leer no es mover.** Para saber en qué estado está cada tarea, Hangar lee sin gastar cuota: no usa ningún modelo, solo la API del gestor.
    - Lo hace cada 2 minutos mientras haya tarjetas que esperan o que están apiladas, y en cuanto cambia una tarjeta.
    - No escribe nada en el gestor. Las únicas tareas que se mueven son las de las propias tarjetas, con las 5 transiciones de la spec 4.

## No objetivos

- **Actualizar las partes de arriba cuando la de abajo cambia o se fusiona**: redirigir la MR, actualizar en cascada con merge o rebase, y los conflictos. Es la spec 8. Aquí una parte apilada solo **arranca** bien. Si la de abajo cambia después, la de arriba sigue sobre la punta vieja hasta la spec 8.
- **Vigilar la MR** (comentarios, merge): es la spec 7. Aquí «fusionada» se sabe por el estado en el gestor («hecho» o «cerrado»), como pediste: las dependencias se rigen por el estado de las tareas.
- **Crear la rama de integración de una feature grande** (por ejemplo `feat/<feature>/base`). La primera parte sale de la base que elijas al darle la tarea, como en la spec 4, y esa rama tiene que existir.
- **Escribir dependencias en el gestor.** Las flechas que propone el agente o que añades tú se quedan en Hangar.
- **Dependencias entre proyectos.**
- **Jira y Linear**: el modelo vale para ellos, pero Hangar aún no los lee como fuente de tareas.

## Enfoque

### Datos (migración 55)
- `task_deps`: una flecha por fila, con:
  - proyecto, fuente, tarea dependiente y tarea de la que depende (ids del gestor);
  - origen: `tracker` | `subtasks` | `agent` | `user`;
  - estado: `proposed` | `approved` | `rejected`;
  - modo: `auto` | `merge` («siempre esperar al merge»);
  - motivo (el texto del agente);
  - fechas.
  Una flecha del gestor que rechazas se queda como `rejected` para que no vuelva a proponerse.
- `dep_rules`: proyecto, fuente, estado (tal como lo da el gestor) y acción: `wait` | `stack` | `base` | `stop` | `ask`. Si un estado no tiene fila, se usan los valores por defecto del objetivo 3.
- `task_status_seen`: el último estado leído de cada tarea que interviene en el grafo, con la hora. Sirve para no releer en cada vuelta de la cola y para notar los cambios entre una lectura y otra.
- `agent_cards.stacked_on`: la tarjeta sobre la que arrancó apilada, si es el caso. Su `base_branch` pasa a ser la rama de esa tarjeta.

### Leer dependencias del gestor (solo lectura)
- **ClickUp:** `parse_tasks_with_assignees` lee también `dependencies` (`depends_on` / `task_id`), `parent` y `orderindex`.
  - Las flechas nuevas entran como `proposed` con origen `tracker`.
  - Una flecha hacia una tarea que no está en las listas del proyecto se lee con `GET /task/{id}`, como ya hace `task_state`.
- **GitHub:** «blocked by» de cada issue, si la API del repo lo da. Si no, nada: las flechas serán las que añadas tú o proponga el agente.
- `Task` gana campos opcionales `parent` y `depends_on`, sin romper lo que ya los ignora.

### Decidir si una tarjeta puede arrancar
Lo decide una función pura en `agents/deps.rs`, que recibe el grafo aprobado, las reglas y los estados leídos. Para cada tarjeta en cola devuelve una de estas respuestas:
- `Ready { base }`: arranca desde su base;
- `Stacked { on: card }`: arranca apilada sobre esa tarjeta;
- `Waiting { reason }`, con el motivo:
  - «espera a CU-102 (em andamento)»;
  - «grafo por aprobar»;
  - «ciclo: …»;
  - «tope de apilado»;
  - «dos dependencias sin fusionar»;
  - «CU-200 no se puede leer».

`cards::startable` filtra con esa función: recorre la cola en orden, salta las que esperan y arranca las que pueden, hasta llenar los huecos.

- **Apilar** solo es posible sobre una tarea que sea una tarjeta de Hangar en el mismo proyecto, porque es la única de la que se conoce la rama. Si la dependencia es una tarea de otra persona, «puede arrancar apilada» cuenta como «espera» hasta que esté hecha (ver pregunta 3).
- **El tope de 4** cuenta cuántas tarjetas apiladas sin fusionar hay por debajo.
- **Ciclos:** se detectan al proponer el grafo y al leerlo. Una tarjeta dentro de un ciclo no arranca hasta que quitas una de sus flechas.

### Vigilar estados
- Un hilo ligero por proyecto lee las listas con `fetch_project`, el mismo de Tareas: una llamada por lista. Lee también las tareas sueltas de las que depende algo.
- Lo hace cada 2 minutos mientras haya tarjetas esperando, apiladas o trabajando con dependencias, y al pulsar «Releer» en Tareas. Cuando ya no queda nada que vigilar, se para.
- Lo que cambia vuelve a pasar por la cola (`kick`).
- Las acciones «para» y «te pregunto» crean avisos, de tipo `task`.
- **«Espera y para a las que dependen»** con tarjetas que ya trabajan: según la pregunta 4, las pausa o solo te avisa. Pausar significa cerrar su terminal conservando la conversación, mover su tarea de en marcha a pausa y anotar el motivo, como hace `pause_card` de la mesa.

### Aprobar el grafo
- **En Tareas, «Give to the agent».** Si hay flechas `proposed` que tocan esas tareas, sale primero un diálogo «Dependencias»:
  - lista en orden (las de arriba primero, con sangría) con el origen de cada flecha («ClickUp», «subtareas», «propuesta por Dev TMS: usa la tabla que crea la 102»);
  - una casilla por flecha para aprobarla o no, y la marca «siempre esperar al merge»;
  - «+ dependencia» para añadir una a mano;
  - ciclos y tareas ilegibles en rojo.
  Al confirmar, las tarjetas entran en la cola con el grafo ya aprobado.
- **Flechas nuevas más tarde** (las propone la mesa o aparecen en el gestor): llega un aviso «Dependencias por aprobar» que abre el mismo diálogo. Mientras tanto, las tarjetas afectadas que no han arrancado esperan («grafo por aprobar»).
- **«Ajustes del proyecto › Dependencias»:** la tabla de reglas por estado, con los estados leídos de las listas, junto a «Estados para los agentes».

### La mesa y las tarjetas
- **Mesa, herramientas nuevas:**
  - `dependencies` enseña el grafo del proyecto en texto: qué espera a qué, por qué y qué falta aprobar;
  - `propose_dependency(task, depends_on, reason)` deja una flecha propuesta y crea el aviso. **No la aprueba** (ver pregunta 1).
- **Novedades de la mesa** (spec 5): se añaden «CU-103 arrancó apilada sobre CU-102», «CU-102 espera: CU-101 volvió a backlog» y «dependencia nueva por aprobar».
- **Reglas de la mesa:** antes de dar varias tareas, que mire el grafo y proponga las dependencias que falten.
- **Tarjeta apilada:**
  - su brief y su memoria («Your task») dicen sobre qué está apilada y que su MR apunta a esa rama;
  - `open_merge_request` sin `base` usa la base de la tarjeta (con la rama principal del repo como alternativa, como hoy);
  - `git_push` no cambia.

### Por comprobar al empezar (solo lectura)
- Que `GET /list/{id}/task` de ClickUp trae `dependencies` en cada tarea. Si no, se lee con `GET /task/{id}`, una llamada por tarea del tablero que se da a un agente. Se comprueba con la lista de prueba, sin cambiar nada.
- Que la API de GitHub da «blocked by» en un repo de prueba.

## Criterios de aceptación

1. Las tareas A, B y C, con «B espera a A» y «C espera a B» en el ClickUp simulado:
   - al dárselas al agente, sale el diálogo con las dos flechas y no arranca nada hasta que confirmas;
   - con «en paralelo: 3», solo A arranca;
   - una D independiente que le des a la vez también arranca.
2. A pasa a «verificar» (MR abierta):
   - B arranca apilada, sale de la rama de A, y su MR apunta a la rama de A;
   - C sigue esperando, con el chip «espera a B».
3. Con la regla de «verificar» cambiada a «espera», o la flecha marcada «siempre esperar al merge», B espera hasta que A esté en un estado de tipo «hecho», y entonces arranca desde la base.
4. Con una pila de 4 sin fusionar, la quinta espera con el motivo «tope de apilado». Una tarjeta con dos dependencias sin fusionar espera.
5. Un ciclo se marca en el diálogo, y sus tarjetas no arrancan hasta que quitas una flecha.
6. A vuelve a backlog: las tarjetas que aún no arrancaron esperan y llega un aviso. Con la opción de la pregunta 4, las que trabajaban se pausan, y su tarea pasa de en marcha a pausa.
7. `propose_dependency` de la mesa crea una flecha propuesta y un aviso. No arranca nada hasta que la apruebas en Hangar.
8. Una flecha rechazada no vuelve en la siguiente lectura del gestor.
9. En el gestor no se escribe nada salvo las transiciones de la spec 4 de las propias tarjetas. En las pruebas, contra el ClickUp simulado. En tu cuenta, solo lecturas.
10. Tests de:
    - la función de decisión: espera, apilada, base, para, pregunta, tope, rombo, ciclo y tarea ilegible;
    - la lectura de `dependencies`;
    - la cola con dependencias;
    - el arranque apilado con un repo git real;
    - la base por defecto de la MR.
    `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **¿Dónde se aprueba el grafo?**
   - Solo en Hangar (lo que recomiendo): el diálogo de Tareas y el aviso. La mesa propone, pero no puede aprobar en tu nombre, aunque le digas «sí» en su conversación.
   - También desde la mesa: si le dices «apruébalo», lo aprueba ella, con la herramienta `approve_dependencies`.
2. **El orden de las subtareas de una tarea padre, ¿cuenta como dependencias?**
   - Como propuesta (lo que recomiendo): Hangar propone la cadena 1 → 2 → 3 según el orden en ClickUp, y tú apruebas o quitas flechas.
   - No: solo cuentan las dependencias explícitas del gestor, las que propone el agente y las tuyas.
3. **Si una tarjeta depende de una tarea que no es de un agente (la lleva un compañero):**
   - se respeta su estado con las mismas reglas, pero nunca se apila sobre ella (lo que recomiendo): Hangar no conoce su rama, así que espera hasta que esté hecha;
   - te pregunto cada vez.
4. **Cuando una tarea de la que dependen otras pasa a pausa o vuelve a backlog, ¿qué pasa con las dependientes que ya trabajan?**
   - Se pausan (lo que recomiendo, y lo que decía el plan): terminal cerrado, conversación guardada, tarea en pausa. Vuelven solas cuando la dependencia lo permite otra vez.
   - Solo te aviso y siguen trabajando.
