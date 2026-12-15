# Plan : sortir le runtime wasm de la JVM

Statut : plan validé en discussion le 2026-12-13, rien n'est encore écrit.
Le contrat d'interface est dans [worker-contract.md](worker-contract.md).

## Objectif

Garantir qu'un problème dans l'exécution wasm ne puisse pas faire tomber Otoroshi, ce que la pile actuelle ne garantit pas :

- le runtime natif (fork Extism, Wasmtime 26) est chargé dans la JVM par JNA : un crash natif tue Otoroshi ;
- aucun délai ni annulation n'existe : dans le fork, l'incrément d'epoch est commenté (`runtime/src/timer.rs`), une boucle infinie occupe un thread sans fin ;
- les queues de wasm4s peuvent jeter un appel sans jamais répondre.

Budget accepté : moins d'une milliseconde de surcoût par requête sur le chemin gateway.

## Décisions

### Architecture

- Un seul process worker en Rust, durable, qui embarque Wasmtime 48 (LTS). Otoroshi le lance et le supervise sur la même machine. Le mode externe (sidecar, systemd) viendra plus tard.
- Communication par socket Unix. Pas de FFM direct, pas de mémoire partagée.
- Cibles : Linux x86_64 et arm64, macOS arm64 pour le développement. Pas de Windows.
- Pool de connexions persistantes, un appel par connexion, un thread worker par connexion. Pas de runtime async dans le worker.
- Le pool d'instances vit dans le worker. Instance neuve par appel pour la nouvelle ABI, instances durables pour Extism, OPA et Coraza.
- Délai d'exécution par epoch dans le worker, doublé d'un timer côté JVM. 10 s par défaut, réglable par plugin.
- En cas de panne ou de dépassement, l'appel échoue. Option par plugin pour laisser passer.

### Plugins

- Nouvelle ABI à nous : module core, un seul import générique `otoroshi.host_call`, WASI preview1 minimal (horloge, aléa, stdout et stderr vers le log, fichiers seulement si `allowedPaths`).
- Mêmes contextes JSON et mêmes noms d'exports qu'aujourd'hui : porter un plugin revient à changer de PDK.
- Trois PDK avec handlers typés : Rust, Go (TinyGo d'abord), JS (Javy, un `.wasm` par plugin). Ils vivent dans un repo à part.
- Rétrocompatibilité : les `.wasm` compilés avec un PDK Extism tournent sans recompilation grâce à un shim dans le worker, détecté aux imports. Une date de fin sera annoncée pour ce shim.

### wasm4s

- On part de `main`. Première étape : migration Scala 3, Pekko, Play 3, pour s'aligner sur Otoroshi (`master` est sur Pekko 1.6).
- Rupture ciblée (version 6.0) : les host functions changent de type. Les signatures d'appel et de pool sont conservées.
- Flag global `extism` ou `worker`, avec surcharge possible par plugin. Défaut `extism` au début, puis `worker`, puis suppression du backend Extism.
- Le worker vit dans ce repo (dossier `worker/`) et est publié avec wasm4s : une seule version du protocole à la fois.

## Ce qu'on retire

| Élément | Remplacé par |
|---|---|
| Jar `lib/extism-e1.7.2.jar`, JNA, libs natives par plateforme, `update-extism.sh` | binaire worker par plateforme |
| Fork MAIF d'Extism | driver Extism du worker (kernel repris tel quel) |
| Queue Akka par VM, `wasmExecutor`, queues du pool | client socket non bloquant, file bornée |
| `Await` dans les host functions et les initialisations OPA et Coraza | callbacks en `Future`, `init` du profil |
| Lecture et écriture de la mémoire du module depuis la JVM (OPA, `LinearMemory`, `ExtismCurrentPlugin`) | drivers dans le worker |
| Les cinq fonctions Coraza natives du fork | driver Coraza |
| Rejeu automatique d'un appel en erreur (ajout du fork) | rien, un appel n'est jamais rejoué |
| proxy-wasm et http-wasm, flag `httpWasm` | rien, déjà supprimés d'Otoroshi en 2025 |
| `proxy_get_attrs`, `proxy_get_attr`, `proxy_set_attr`, `proxy_del_attr`, `proxy_clear_attrs` | rien, elles ne font rien aujourd'hui |
| Types Extism dans l'API publique (`HostFunction`, `HostUserData`, `Plugin`, `LinearMemory`) | types wasm4s |

## Défauts actuels à ne pas reproduire

Relevés dans le code, à couvrir par des tests sur le nouveau backend.

- wasm4s : `queue.offer` ignoré avec `dropTail`, un appel jeté ne répond jamais (`impl/runtimev2.scala`).
- wasm4s : `creatingRef` reste à `true` si la création d'une VM échoue, les appels suivants bouclent.
- wasm4s : remise en file sans délai quand aucune VM n'est libre.
- wasm4s : lecture du résultat OPA sur 65 356 octets fixes, résultats plus longs tronqués (`impl/opa.scala`).
- wasm4s : le job de nettoyage filtre `availableVms` par `isAquired()`, donc ne tue presque jamais de VM inutilisée.
- wasm4s : `destroyCurrentVms` ne détruit pas les VM en cours d'utilisation, qui reviennent ensuite dans le pool.
- Fork : le module est réinstancié à chaque appel normal dans le même Store, les instances s'accumulent.
- Fork : trois déclarations JNA ne correspondent pas aux signatures natives (`extism_memory_new`, `wasm_plugin_call_without_params`, `linear_memory_size`).
- Otoroshi : `proxy_log_event`, `proxy_global_config` et `proxy_cluster_state_value` lèvent une `ClassCastException` (`app/wasm/host.scala`). À réparer dans la nouvelle version.
- Otoroshi : `WasmRouter` appelle `vm.release()` deux fois ; le validateur Coraza libère la VM avant la fin de l'évaluation ; le corps de requête renvoyé à Coraza en phase réponse est limité au premier fragment (`Sink.head`).

## Étapes

Chaque étape se termine par un critère vérifiable. On ne passe pas à la suivante avant.

### Phase 1. Bac à sable : pilote Node.js et worker minimal

Avant tout travail en Scala. But : comprendre ce qui circule sur le socket et vérifier que le contrat tient, sans les contraintes de wasm4s. On l'écrit ensemble, une sous-étape à la fois, et chaque sous-étape se termine par quelque chose qu'on voit dans le terminal.

Deux parties, dans ce repo :

- `worker/` : le worker Rust. C'est le début du vrai worker, il sera gardé.
- `playground/` : un pilote Node.js sans dépendance (`node:net`, `node:child_process`), qui affiche chaque trame envoyée et reçue. Il sera jeté ou gardé comme outil de debug.

Prérequis : Rust 1.95 au minimum (exigé par Wasmtime 48, la machine de dev est en 1.80), Node 26.

| # | On écrit côté worker | On écrit côté Node | Ce qu'on observe |
|---|---|---|---|
| 1.1 | écoute sur un socket Unix, renvoie les octets reçus | connexion, envoi de deux messages à la suite | un stream n'a pas de frontière de message : les deux messages peuvent arriver collés ou coupés. D'où la trame |
| 1.2 | lecture et écriture de trames (`u32` longueur, `u8` type), `HELLO`, `PING` | encodeur, décodeur, trace de chaque trame | `HELLO` / `HELLO_OK`, `PING` / `PONG`, et une trame invalide qui ferme la connexion |
| 1.3 | chemin du socket en argument, arrêt propre | lancement du process, attente qu'il soit prêt, détection de sa mort, relance | on tue le worker à la main, le pilote le voit et le relance |
| 1.4 | Wasmtime, cache de modules, `NEED_MODULE` / `MODULE`, `CALL` mode 0, `RESULT` | envoi d'un module de test en WAT, appel de `echo` | le premier appel déclenche `NEED_MODULE`, le second non |
| 1.4b | le même `echo` en composant (WIT, `bindgen!`), à côté du module core | rien de nouveau | coût d'instanciation et d'appel, taille, core contre composant. Sert à trancher l'ABI des nouveaux plugins (étape 3) : ABI maison ou Component Model. À vérifier aussi : Javy sait-il produire un composant |
| 1.5 | ticker d'epoch, échéance par appel, `ERROR` avec ses codes | timer côté pilote, fermeture de la connexion | une boucle infinie coupée à l'échéance, un trap, un export absent, et la connexion qui reste utilisable après |
| 1.6 | profils, `NEED_PROFILE` / `PROFILE`, limite mémoire | calcul de l'identifiant de profil | un module qui réclame trop de mémoire reçoit `memory_limit` |
| 1.7 | import `otoroshi.host_call`, `log` local, `HOSTCALL` / `HOSTRESULT` | réponse aux `HOSTCALL` depuis une `Map` | les trames échangées au milieu d'un appel, dans l'ordre |
| 1.8 | un thread par connexion | plusieurs connexions, appels en parallèle | une boucle infinie sur une connexion ne ralentit pas les appels des autres |
| 1.9 | rien | boucle de mesure | latence d'un `PING`, d'un `echo` avec instance neuve, débit sur N connexions. Chiffres notés ici |

Le module de test est écrit en WAT à la main (Wasmtime le compile directement), pour ne dépendre d'aucun PDK : `echo`, une boucle infinie, un trap, un appel à `host_call`, une croissance mémoire sans fin.

Hors périmètre de la phase 1 : baux, mode 1 (valeurs brutes), `STATS`, `EVICT`, WASI, drivers Extism, OPA et Coraza.

**Fini quand** : les neuf sous-étapes tournent, les chiffres de 1.9 sont écrits, et les écarts constatés avec [worker-contract.md](worker-contract.md) y sont reportés. La phase 1 couvre la partie worker de l'étape 2 ; il restera à refaire la mesure contre la pile actuelle.

#### Avancement (2026-12-15)

Le code est dans `workshop/` : `workshop/worker` (paquet Cargo, binaire `workshop`) et `workshop/playground` (Node, sans dépendance).

- **1.1 à 1.3 faits.** Trames, `HELLO`/`HELLO_OK` avec vérification de `protocol_version` des deux côtés, `PING`/`PONG`, décodeur Node, superviseur Node (lancement, attente du `HELLO_OK`, relance avec backoff exponentiel). Le worker s'arrête quand son stdin (un pipe tenu par le superviseur) se ferme, pour ne jamais rester orphelin.
- **1.4, partie Wasmtime faite** (Wasmtime 51.0.1 dans le workshop, le plan vise la LTS 48) : `Engine` avec allocateur en pool, `InstancePre` par module, `Store` neuf par appel, ABI `ptr`/`len` de la section 6.1, nom de la fonction passé en argument. Cache de modules par sha256 en mémoire puis sur disque (`.cwasm` précompilés, dossier `0700`, écriture `.tmp` puis `rename`, hash de compatibilité de l'`Engine` dans le nom du fichier), sans recompilation d'un module déjà connu. 4 tests (`cargo test`).
- **1.4, reste à faire : le `CALL` sur le socket.** Les constantes `CALL`, `NEED_MODULE`, `MODULE`, `RESULT` sont dans `main.rs`, et `src/body.rs` contient le squelette du lecteur de corps (pas encore déclaré avec `mod body;`).

Le `CALL` du workshop, simplifié en attendant les profils (1.6) : il porte directement le sha256 du module au lieu du `profile_id`.

```
CALL          hash module_sha256, str function, bytes input
NEED_MODULE   hash module_sha256
MODULE        hash module_sha256, bytes wasm
RESULT        u64 lease (0), u32 exec_us, u8 mode (0), bytes output
```

```
premier appel                              appels suivants, ou après redémarrage
client ── CALL ──────────► worker          client ── CALL ──────────► worker
client ◄── NEED_MODULE ─── worker            (module en mémoire ou .cwasm sur disque)
client ── MODULE ────────► worker          client ◄── RESULT ──────── worker
         (vérifie le sha, compile, .cwasm)
client ◄── RESULT ──────── worker
```

Les champs de taille variable portent leur longueur (`str` : `u16` + UTF-8, `bytes` : `u32` + octets), d'où un lecteur séquentiel qui vérifie à chaque champ qu'il reste assez d'octets. Exemple, `CALL(sha, "echo", "hi")` : `2c 00 00 00 | 10 | sha (32) | 04 00 "echo" | 02 00 00 00 "hi"`. `MODULE` répète le sha256 : le worker vérifie qu'il reçoit le module demandé, puis recalcule le sha256 des octets. Jusqu'à 1.5, une erreur (fonction absente, trap) ferme la connexion.

Prochaines étapes, dans l'ordre :

1. `body.rs` : `take(n)` (découpe avec vérification de taille), puis `hash()`, `str()`, `bytes()` ; `mod body;` dans `main.rs`.
2. `main` crée l'`Engine` et le `ModuleCache` (dossier du cache en deuxième argument), et les passe à `serve`.
3. `handle_call` : décode le `CALL`, `get_or_load`, sinon `fetch_module`, exécute, répond `RESULT` avec `exec_us`.
4. `fetch_module` : envoie `NEED_MODULE`, attend `MODULE` sur la même connexion, vérifie le sha256, `insert`.
5. Node : sha256 du `.wat` avec `node:crypto`, encodage du `CALL`, réponse au `NEED_MODULE`.

Points ouverts notés en route : éviction des anciens modules (mémoire et `.cwasm`, avec `EVICT`), ménage du dossier de cache au démarrage, le décodeur Node recopie tout son tampon à chaque chunk (à corriger avant d'envoyer de gros modules), le superviseur doit vérifier que le corps du `HELLO_OK` fait 2 octets.

### 0. Migration de wasm4s

- Scala 3, Pekko, Play 3, à partir de `main` (la branche `pr-6` contient déjà une tentative à reprendre).
- Récupérer le `WasmIntegrationSpec.scala` des branches `check` ou `pr-6`.
- **Fini quand** : les tests actuels passent sur le backend Extism et Otoroshi compile avec cette version.

### 1. Contrat d'interface

- Relire et figer [worker-contract.md](worker-contract.md), y compris les points de sa section 10.
- **Fini quand** : le contrat est validé et les points de la section 10 qui bloquent l'étape 2 sont levés (API Wasmtime 48).

### 2. Worker minimal et mesure

- Worker Rust : socket, `HELLO`, `NEED_MODULE`/`MODULE`, `CALL` mode 0 sur un module de test, epoch, `RESULT`/`ERROR`.
- Client Scala minimal hors de wasm4s.
- Mesure sur deux colonnes, même module, même entrée : pile actuelle (wasm4s 5.0.3) contre worker. Latence médiane et p99, débit par cœur, avec instance neuve et instance durable.
- **Fini quand** : les chiffres sont écrits ici. Si le surcoût dépasse le budget d'une milliseconde, on s'arrête et on en reparle.
- **Limite** : la mesure porte sur un module de test, pas sur Coraza ni sur un plugin existant, puisque le shim Extism arrive à l'étape 6.

### 3. Nouvelle ABI et PDK

- Figer l'ABI native (section 6.1 du contrat).
- Driver `native` dans le worker, WASI minimal, fonctions locales (`log`, `error`, `config.get`, maps).
- PDK Rust, puis Go (TinyGo), puis JS (Javy), chacun avec un plugin d'exemple par type de point d'entrée courant (`access`, `transform_request`, `transform_response`, `call_backend`).
- **Fini quand** : le même plugin d'exemple, écrit dans les trois langages, rend la même sortie sur le worker.

### 4. Backend worker dans wasm4s

- Client socket : pool de connexions, timer par appel, file bornée, disjoncteur.
- Superviseur : extraction du binaire, lancement, relance avec délai croissant.
- Profils : calcul de l'identifiant, réponse à `NEED_PROFILE` et `NEED_MODULE`, `EVICT` au changement de configuration.
- Flag global et surcharge par plugin.
- **Fini quand** : la suite de conformité passe sur le worker pour les modules natifs, et les tests de panne passent (worker tué pendant un appel, boucle infinie, file pleine, worker muet).

### 5. Callbacks de host functions

- Nouveau type de host function côté JVM : `(pluginId, name, payload) => Future[bytes]`.
- `HOSTCALL`/`HOSTRESULT` dans le worker et le client.
- Vérification des autorisations des deux côtés.
- **Fini quand** : un plugin natif lit et écrit le datastore et fait un `http.call` à travers le worker.

### 6. Shim Extism

- Lier le kernel, écrire les 12 host functions du PDK.
- Adaptateurs `proxy_*` (namespaces `env` et `env/Otoroshi`) vers les implémentations de l'étape 5.
- **Fini quand** : la suite de conformité donne les mêmes sorties sur les deux backends pour les modules Extism de test, dont `basic.wasm` et le runtime QuickJS de l'extension LLM.

### 7. Drivers OPA et Coraza

- OPA : évaluation complète en un message, résultat non tronqué.
- Coraza : initialisation, `evaluate` avec bail, `evaluateResponse`, expiration du bail. Effort minimum.
- **Fini quand** : `opa.wasm` et `coraza.wasm` des tests donnent les mêmes sorties sur les deux backends.

### 8. Intégration

- Otoroshi : réécriture des host functions de `app/wasm/host.scala` au nouveau type, réparation des trois fonctions cassées, suppression des cinq fonctions d'attributs, champ `timeout` et politique d'échec dans la configuration des plugins.
- Extension LLM : passage à wasm4s 6, délai sur les tool functions.
- Wasmo : nouveaux templates pour les trois PDK.
- Documentation : mise à jour de `wasm-usage.mdx`.
- **Fini quand** : Otoroshi passe ses tests avec le flag sur `worker`.

### 9. Bascule

- Défaut du flag sur `worker` quand la suite de conformité est verte sur une release.
- Suppression du backend Extism une release plus tard.

## Suite de conformité

Un seul jeu de tests, exécuté sur les deux backends :

- mêmes modules, mêmes entrées, sorties comparées octet par octet ;
- cas d'erreur : export absent, module invalide, erreur signalée par le plugin, dépassement mémoire ;
- cas réservés au worker, que la pile actuelle ne sait pas traiter : délai dépassé, worker tué, connexion coupée, file pleine, bail expiré.

## Évolutions de l'API wasm4s

À discuter après l'étape 4, dans cet ordre.

Sans casser l'API :

- entrée et sortie en octets en plus des `String` (`callBytes`) ;
- `timeout` et politique d'échec dans `WasmConfiguration` ;
- erreurs typées en plus du `JsValue` (code du contrat) ;
- statistiques par plugin tirées de `STATS`.

Avec une nouvelle API :

- disparition de `getPooledVm` / `release` au profit d'un `plugin.call(function, input)` direct, puisque la JVM ne gère plus de VM ;
- le bail devient un objet explicite (`plugin.session()`), utilisé seulement par Coraza ;
- suppression de `WasmFunctionParameters` et de ses variantes au profit de deux méthodes (octets, valeurs brutes).

## Risques

- **Performance non mesurée.** Tous les chiffres discutés jusqu'ici sont des estimations. L'étape 2 décide.
- **Toolchains.** Javy et TinyGo doivent produire des exports nommés avec paramètres et accepter notre import. Non vérifié.
- **Shim Extism.** Le comportement exact du kernel et des 12 host functions doit être reproduit, y compris les cas d'erreur. La suite de conformité est le garde-fou.
- **Instances durables.** Elles gardent un état entre appels (`Var` Extism), donc le même risque de fuite entre appelants qu'aujourd'hui pour les plugins existants.
- **Un seul worker.** Un plugin qui sature la machine ralentit tous les autres. Le cgroup séparé demande le mode externe, reporté.
- **Failles de Cranelift.** Un module malveillant compilé par une version vulnérable peut sortir du sandbox (exemples : GHSA-wpp4-fx5c-2pjv en décembre 2026, corrigée en 48.0.11 et 51.0.1 ; CVE-2026-115889 et CVE-2026-115893 en octobre 2026, dont une sur ARM64 avec la configuration par défaut, versions corrigées à vérifier). Il faut suivre les avis de sécurité de Wasmtime et pouvoir mettre à jour vite, ce qui plaide pour la LTS. Le cache `.cwasm` est invalidé à chaque mise à jour grâce au hash de compatibilité dans le nom des fichiers. (La CVE-2023-4275 parfois citée est rejetée et ne concerne pas Wasmtime.)
