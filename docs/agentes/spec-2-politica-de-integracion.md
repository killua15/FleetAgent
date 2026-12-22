# Spec 2 · Política de integración por proyecto

Estado: **implementada 22-12-2026 · por probar** (rama `feat/agents`) · depende de la spec 1 · plan completo en `agentes-plan.html` (sección 8, «Política del proyecto: llegar a una rama protegida»)

Todo es genérico: cualquier proyecto, en GitLab o GitHub. Technomar con TMS solo sirve de ejemplo.

**Esta spec no fusiona nada.** Guarda la política, la valida contra la forja y comprueba, solo leyendo, si una MR la cumpliría. Fusionar llega con la spec 9, y solo donde tú lo configures. Por defecto, en todo proyecto: **nunca fusionar, nunca tags**.

## Decisiones (22-12-2026)

- **Sin modo «libre»:** cada regla es «nunca» o «con condiciones».
- **Aprobadores:** una lista para todo el proyecto, y cada regla marca si hacen falta.
- **En las ramas que publican una build**, «aprobadores» y «pipeline en verde» son obligatorias, sin excepción.
- **Si la forja y la política no coinciden**, el comprobador exige la más estricta de las dos.

## Problema

- **Las reglas de integración están fijas en el código.**
  - `git_push` rechaza una lista que no se puede cambiar (`main`, `master`, `dev`, `develop`, `staging`, `production`, `release/*`, `hotfix/*`), la rama por defecto y lo que la forja protege.
  - No hay forma de decir, por proyecto, «`feat/*/base` también está protegida», que es lo que necesita una feature grande.
- **No hay ningún sitio donde decir qué haría falta para fusionar.** Hablamos de a qué ramas, con qué aprobadores, con qué condiciones (pipeline, comentarios contestados, sin conflictos, una etiqueta como «QA ok»), de qué forma (merge commit, squash) y qué pasa con los tags. La spec 9 (fusionar) y la 7 (cómo se resuelven los hilos) lo necesitan antes de poder hacer nada.
- **Hangar no sabe qué dice la propia forja.** Si el repo exige dos aprobaciones en `dev`, o solo admite fast-forward, la política de Hangar podría decir otra cosa sin que nadie se entere.
- **El agente no puede saber qué le falta a su MR.** Hoy de una MR solo se lee el estado y los comentarios. No se leen las aprobaciones, el pipeline, los conflictos, las etiquetas, si es borrador ni los hilos sin resolver.

## Objetivos

1. **Una política por proyecto**, en «Ajustes del proyecto › Integración»:
   - **Ramas protegidas** son la unión de:
     - las fijas de Hangar, que no se pueden quitar;
     - la rama por defecto;
     - las que protege la forja (leídas);
     - las que añadas tú, con patrón (`feat/*/base`).
     `git_push` usa esa unión: a una rama protegida solo se llega por MR.
   - **Fusionar por rama de destino:** una lista de reglas «patrón → **nunca** | **con condiciones**» (por ejemplo `feat/*/base`, `dev`, `main`). Lo que no encaja en ninguna regla es **nunca**. Un proyecto nuevo no tiene reglas: nunca fusiona nada.
   - **Aprobadores:** usuarios de la forja (con autocompletado desde los miembros del proyecto, solo leyendo) y cuántos hacen falta: **todos** o **al menos N** (ver pregunta 2).
   - **Condiciones**, que se marcan por cada regla «con condiciones»:
     - aprobada por los aprobadores;
     - todos los comentarios contestados, también los que llegan con la aprobación o después;
     - pipeline en verde;
     - sin conflictos con el destino;
     - lleva una etiqueta concreta (por ejemplo `QA ok`);
     - no es borrador.
   - **Cómo fusionaría:** merge commit, squash o fast-forward, y si borra la rama después. Por defecto, merge commit sin squash y borrando la rama.
   - **Hilos de la MR:** el agente marca el hilo como resuelto al contestar (por defecto, como hace tu equipo) o solo lo resuelve quien comentó. Lo usará la spec 7.
   - **Tags: nunca.** Es la única opción en esta spec: no existe ninguna herramienta para crearlos, y un tag publica en producción.
2. **Las ramas que publican una build llevan protección obligatoria** (ver pregunta 3). Son las fijas de Hangar y la rama por defecto. Si les pones «con condiciones», «aprobadores» y «pipeline en verde» quedan marcadas y no se pueden quitar.
3. **Validar contra la forja (solo leyendo).** El botón «Comprobar con la forja» lee:
   - las ramas protegidas;
   - las reglas de aprobación (GitLab: `approval_rules`; GitHub: las revisiones obligatorias de la protección de rama);
   - los checks obligatorios;
   - el método de merge que admite el repo;
   - los miembros del proyecto.
   Y avisa de lo que no cuadra, por ejemplo:
   - «la forja exige 2 aprobaciones en `dev`; tu política, 1: manda la más estricta» (ver pregunta 4);
   - «`@ana` no es miembro del proyecto»;
   - «el repo solo admite fast-forward: elegiste merge commit»;
   - «`main` no está protegida en la forja».
   No cambia nada en la forja.
4. **«¿Se podría fusionar?»**, solo leyendo. Para una MR abierta de una tarjeta, Hangar la lee en la forja y enseña cada condición en verde o en rojo, con lo que falta:
   - «falta la aprobación de @ana»;
   - «pipeline en curso»;
   - «2 hilos sin resolver»;
   - «este proyecto no fusiona a `dev`: lo hace una persona».
   Se ve:
   - en Agentes, en cada tarjeta en revisión;
   - en la tarjeta, con una herramienta nueva de solo lectura, `merge_check`;
   - en la mesa, con `cards`.
   **No hay ningún botón ni herramienta para fusionar.**
5. **La regla fija sigue igual:** fusionar o aprobar no tiene herramienta (spec 1). Esta spec no la abre.

## No objetivos

- **Fusionar** (`merge_request_merge`): la spec 9, que usará esta política y el mismo comprobador.
- **Contestar y resolver hilos, y llevar la cuenta de cada comentario:** la spec 7.
  - Hasta entonces, «todos los comentarios contestados» se comprueba con lo que dice la forja: los hilos que se pueden resolver, resueltos.
  - La spec 7 lo cambia por la cuenta de Hangar: contestado por el agente y sin respuestas nuevas.
- **Crear tags o publicar versiones.**
- **Cambiar nada en la forja:** ni la protección de ramas, ni las reglas de aprobación, ni las etiquetas.
- **Aprobar MRs.** Nunca: ni ahora ni en la spec 9.

## Enfoque

### Datos (migración 56)
`integration_policies`: el proyecto, la política en JSON (con versión) y la fecha. Sin fila, se usa la política por defecto (nunca fusionar, nunca tags). La política tiene esta forma:

```
protected: ["feat/*/base"]                 // además de las fijas, la rama por defecto y las de la forja
targets: [{ pattern: "dev", merge: "never" | "conditions",
            conditions: { approvals, comments, pipeline, noConflicts, notDraft, labels: ["QA ok"] } }]
approvers: { users: ["ana", "pm"], need: "all" | { atLeast: 1 } }
method: "merge" | "squash" | "ff", deleteBranch: true
threads: "agent_resolves" | "author_resolves"
tags: "never"
```

### Código
- **`agents/policy.rs`:**
  - el modelo;
  - la política por defecto;
  - las validaciones locales:
    - patrones válidos;
    - una regla «con condiciones» con al menos una condición;
    - en las ramas que publican build, «aprobadores» y «pipeline» son obligatorias;
    - «al menos N» no puede ser mayor que el número de aprobadores;
  - `protected_for(project)`, que devuelve la unión de ramas protegidas para `git_push`;
  - `target_rule(project, branch)`, la regla que se aplica a una rama de destino.
- **`git_tools::push`** recibe la unión de ramas protegidas en lugar de solo `ALWAYS_PROTECTED` más las de la forja. Las fijas siguen dentro, así que nada de lo que hoy está protegido deja de estarlo.
- **Lectura de la MR** (`forges::merge_facts`). Lee: aprobaciones (quién), estado del pipeline, conflictos, borrador, etiquetas, hilos resolubles sin resolver, rama de destino y estado. Por forja:
  - GitLab: `merge_requests/:iid`, `/approvals` y `/discussions`, con `glab api`;
  - GitHub: `gh pr view --json reviews,statusCheckRollup,mergeable,isDraft,labels,baseRefName,state`, más los `reviewThreads` por GraphQL para los hilos.
- **Lectura de las reglas de la forja** (`forges::branch_rules`):
  - GitLab: `protected_branches`, `approval_rules`, el `merge_method` del proyecto y `members/all`;
  - GitHub: la protección de cada rama (revisiones y checks obligatorios), los métodos de merge permitidos y los colaboradores.
- **El comprobador** es una función pura: recibe la política, la regla del destino y los datos de la MR, y devuelve una lista de condiciones (`ok`, el texto, lo que falta). La forja y la política se combinan como diga la pregunta 4. Es la misma función que usará la spec 9 antes de fusionar.

### Pantallas, tarjeta y mesa
- **«Ajustes del proyecto › Integración»:**
  - ramas protegidas (las fijas y las de la forja se ven, pero no se pueden tocar);
  - las reglas por destino, con sus condiciones;
  - los aprobadores, con autocompletado;
  - cómo fusionaría, los hilos y los tags (nunca);
  - «Comprobar con la forja», con los avisos;
  - «Guardar».
- **Agentes › Tarjetas:** en las que están en revisión, «¿Se podría fusionar?» enseña las condiciones.
- **Tarjeta:** `merge_check` (solo lectura) contesta qué le falta a su MR. Las reglas de la tarjeta añaden: «cuando tu MR esté en revisión, usa `merge_check` para saber qué falta; no puedes fusionar ni aprobar».
- **Mesa:** `cards` añade una línea con lo que falta en las MRs en revisión, de la última comprobación, sin volver a leer la forja en cada llamada.

### Por comprobar al empezar (solo lectura)
- Con `glab` y `gh` contra un repo de prueba: que las rutas de aprobaciones, hilos, pipeline y protección de ramas devuelven lo esperado con la sesión que ya usa Hangar. Si alguna exige un permiso que la sesión no tiene (por ejemplo, la protección de rama en GitHub sin ser admin), el comprobador lo dice («no se puede leer: …») en lugar de dar la condición por buena.

## Criterios de aceptación

1. Un proyecto sin política:
   - «¿Se podría fusionar?» dice «este proyecto no fusiona a `<destino>`»;
   - `git_push` sigue rechazando todo lo que rechaza hoy.
2. Al añadir `feat/*/base` a las ramas protegidas, `git_push` a `feat/editor/base` se rechaza con «solo por MR».
3. Una regla `dev → con condiciones` sin aprobadores no se puede guardar, porque `dev` publica build. Con aprobadores, pipeline y comentarios, se guarda.
4. «Comprobar con la forja», contra datos de forja de prueba, avisa de:
   - una aprobación de menos respecto a la forja;
   - un aprobador que no es miembro;
   - un método de merge que el repo no admite;
   - una rama de la política que no está protegida en la forja.
5. El comprobador, con datos de MR de prueba de GitLab y de GitHub, marca bien cada condición:
   - aprobaciones (todos / al menos N);
   - pipeline (verde, en curso, fallido);
   - conflictos;
   - borrador;
   - etiqueta;
   - hilos.
   Lo que no puede leer sale como «no se puede leer», nunca en verde.
6. `merge_check` desde una tarjeta devuelve la misma lista. No existe ninguna herramienta ni botón para fusionar ni aprobar.
7. En la forja no se escribe nada: solo lecturas con `glab api` / `gh`.
8. Tests de:
   - las validaciones;
   - la unión de ramas protegidas;
   - el emparejamiento de patrones de destino;
   - el comprobador (con datos de GitLab y GitHub);
   - la lectura de las reglas de la forja.
   `cargo test` y `npm test` en verde, y una lectura real de una MR de un repo de prueba.

## Preguntas abiertas

1. **¿Hace falta un modo «libre»** (fusionar sin condiciones, como en la maqueta del plan)?
   - No (lo que recomiendo): solo «nunca» y «con condiciones». Quien quiera menos condiciones marca solo las que quiera, salvo en las ramas que publican build.
   - Sí, como tercera opción por regla.
2. **Aprobadores:**
   - una lista para todo el proyecto, y en cada regla solo se marca si hacen falta (lo que recomiendo: es lo que enseña la maqueta, y es lo más simple);
   - una lista por regla de destino (por ejemplo, un compañero para `feat/*/base` y el PM para `dev`).
3. **En las ramas que publican una build** (las fijas de Hangar y la rama por defecto), con «con condiciones»:
   - «aprobadores» y «pipeline en verde» son obligatorias, sin excepción (lo que recomiendo, porque fusionar ahí publica una build);
   - se pueden quitar, con un aviso y una confirmación tuya.
4. **Si la forja y la política no coinciden** (por ejemplo, la forja pide 2 aprobaciones y la política 1):
   - el comprobador exige la más estricta de las dos (lo que recomiendo: de todos modos la forja bloquearía el merge);
   - solo avisa en «Comprobar con la forja» y el comprobador usa la de Hangar.

## Hecho

- **Datos:** migración 56, `integration_policies` (proyecto, política en JSON con versión, fecha). Sin fila, la política por defecto: nunca fusionar, nunca tags.
- **`agents/policy.rs`:**
  - el modelo (sin modo «libre»; aprobadores por proyecto; tags: nunca);
  - las validaciones;
  - qué ramas publican una build (las fijas de Hangar, la rama por defecto y `*`): ahí «aprobadores» y «pipeline» son obligatorias;
  - la regla de un destino (gana el nombre exacto, si no el patrón más largo);
  - la comparación con la forja (`compare`);
  - el comprobador (`check`), una función pura que exige la más estricta de la forja y la política y que usará la spec 9;
  - `describe`, el texto para el agente.
- **`forges/merge.rs`** (solo lectura):
  - `merge_facts` lee aprobaciones, pipeline, conflictos, borrador, etiquetas y hilos sin resolver;
  - `branch_rules` lee las protegidas, las aprobaciones obligatorias, el pipeline y los hilos obligatorios, los métodos de merge y los miembros;
  - `find_open` busca la MR abierta de una rama;
  - GitLab va con `glab api` y GitHub con `gh` (más GraphQL para los hilos).
- **`git_push`** suma las protegidas del proyecto (por ejemplo `feat/*/base`) a la lista fija y a las de la forja. El rechazo dice que a esa rama «solo se llega por MR».
- **Herramienta `merge_check`** en la tarjeta, de solo lectura. La regla de la tarjeta dice cuándo usarla. La prueba «nada fusiona» ahora exige que toda herramienta con «merge» o «approve» en el nombre, salvo `open_merge_request`, sea de solo lectura.
- **Mesa:** `cards` añade «MR !N still needs: …» con la última comprobación, sin volver a leer la forja.
- **Pantallas:**
  - «Ajustes del proyecto › Integración» con:
    - ramas protegidas (las fijas, la por defecto y las de la forja, con candado);
    - reglas por destino con sus condiciones (las obligatorias, con candado);
    - aprobadores con autocompletado de miembros;
    - cómo fusionaría, quién resuelve los hilos, y tags: nunca;
    - «Comprobar con la forja», «Guardar» y «Descartar».
  - En Agentes, cada tarjeta en revisión tiene «¿Se podría fusionar?», con cada condición en ✓ / ✗ / ?.

## Comprobado

- `cargo test --lib`: 989 en verde. Tests nuevos de:
  - las validaciones;
  - las ramas que publican build;
  - la regla de destino;
  - el comprobador (todas las condiciones, «no se puede leer», la más estricta);
  - la comparación con la forja;
  - guardar y cargar;
  - la lectura de GitLab y de GitHub con datos de prueba;
  - el rechazo de `git_push` a `feat/*/base`.
- Clippy no da avisos en el código nuevo. `tsc` no da errores y `npm test` da 220 en verde (con los textos en español).
- **Lectura real, solo lectura** (test ignorado `reads_a_real_merge_request`, con el repo por variables de entorno):
  - **un PR de GitHub ya fusionado:** estado, destino, pipeline fallido (cuadra con `gh`), hilos, métodos de merge y colaboradores;
  - **una MR abierta de GitLab:** destino, sin conflictos, hilos, protegidas, métodos y miembros. Las reglas de aprobación no existen en ese plan de GitLab, y Hangar lo dice en lugar de darlas por buenas.
  - En los dos casos, con la política por defecto, el veredicto es «este proyecto no fusiona a …». En la forja no se escribió nada.
- Hangar en modo dev sobre datos de prueba: aplica la migración 56 y arranca.

## Sin comprobar todavía, o fuera

- **La pantalla de «Integración» y «¿Se podría fusionar?», a mano.** Están compiladas y probadas en sus textos, pero nadie las ha usado todavía en la app.
- **`merge_check` desde una tarjeta real con una MR abierta.** La lectura está probada, pero no a través de una sesión de agente.
- **Fusionar:** spec 9. **Contestar y resolver hilos, y llevar la cuenta de los comentarios:** spec 7. Hasta entonces, «comentarios contestados» se comprueba con los hilos resueltos de la forja.
