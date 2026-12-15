# Contrat d'interface wasm4s / worker

Statut : brouillon v0, à relire avant toute ligne de code.
Portée : ce qui circule sur le socket Unix entre wasm4s (JVM) et le worker Rust, et l'ABI que le worker attend d'un module wasm.

Le plan de travail est dans [worker-plan.md](worker-plan.md).

## 1. Vue d'ensemble

```
JVM : Otoroshi + wasm4s                 worker Rust (1 process durable)
┌──────────────────────────┐            ┌─────────────────────────────────┐
│ API wasm4s (WasmVm, pool)│            │ 1 thread par connexion          │
│ client socket            │  socket    │ cache de modules compilés       │
│  - pool de connexions    │◄──Unix────►│ profils (config par plugin)     │
│  - timer par appel       │            │ instances (neuves ou durables)  │
│  - file d'attente bornée │            │ drivers : native, extism, opa,  │
│ host functions callback  │            │           coraza                │
│ superviseur du process   │            │ ticker d'epoch (1 ms)           │
└──────────────────────────┘            └─────────────────────────────────┘
```

Règles de base :

- Un seul process worker par instance Otoroshi. Il vit aussi longtemps qu'Otoroshi.
- Une connexion porte au plus un appel à la fois. Pas d'identifiant de requête, pas d'entrelacement.
- Le nombre de connexions est la limite de concurrence des appels wasm.
- Annuler un appel, c'est fermer sa connexion.
- La JVM ne lit ni n'écrit jamais la mémoire d'un module. Un appel logique est un message.
- Tout ce que le worker demande à la JVM pendant un appel (module inconnu, profil inconnu, host function) passe sur la connexion de cet appel.

## 2. Transport

- Socket Unix de type stream. Chemin choisi par la JVM, dans un dossier créé en `0700`, socket en `0600`.
- La JVM lance le worker en lui passant le chemin du socket et attend un `HELLO_OK` sur une première connexion avant de le déclarer prêt.
- Les connexions sont persistantes et réutilisées. La JVM les ouvre à la demande jusqu'à la taille maximale du pool.

### Trame

Tous les entiers sont en little-endian.

```
u32  length    taille du corps (sans le type)
u8   type      type de message
...  body      selon le type
```

Types de champs utilisés plus bas :

| Notation | Encodage |
|---|---|
| `u8`, `u16`, `u32`, `u64` | entier non signé little-endian |
| `hash` | 32 octets, sha256 |
| `str` | `u16` longueur + UTF-8 |
| `bytes` | `u32` longueur + octets bruts |
| `val` | `u8` type (1 i32, 2 i64, 3 f32, 4 f64) + 8 octets |

Taille maximale du corps d'une trame : constante partagée par le worker et wasm4s (256 Mio, pour laisser passer un module comme Coraza en une trame). Une longueur plus grande est une erreur de protocole et ferme la connexion. Une longueur de 0 est valide (corps vide, par exemple `PING`).

## 3. Messages

| Type | Nom | Sens | Quand |
|---|---|---|---|
| `0x01` | `HELLO` | JVM → worker | premier message d'une connexion |
| `0x02` | `HELLO_OK` | worker → JVM | réponse à `HELLO` |
| `0x10` | `CALL` | JVM → worker | connexion libre |
| `0x20` | `NEED_PROFILE` | worker → JVM | pendant un appel |
| `0x21` | `PROFILE` | JVM → worker | réponse à `NEED_PROFILE` |
| `0x22` | `NEED_MODULE` | worker → JVM | pendant un appel |
| `0x23` | `MODULE` | JVM → worker | réponse à `NEED_MODULE` |
| `0x24` | `HOSTCALL` | worker → JVM | pendant un appel |
| `0x25` | `HOSTRESULT` | JVM → worker | réponse à `HOSTCALL` |
| `0x26` | `LOG` | worker → JVM | pendant un appel, sans réponse |
| `0x30` | `RESULT` | worker → JVM | fin d'appel, succès |
| `0x31` | `ERROR` | worker → JVM | fin d'appel, échec |
| `0x40` | `RELEASE` | JVM → worker | connexion libre |
| `0x41` | `RELEASED` | worker → JVM | réponse à `RELEASE` |
| `0x50` | `PING` | JVM → worker | connexion libre |
| `0x51` | `PONG` | worker → JVM | réponse à `PING` |
| `0x52` | `STATS` | JVM → worker | connexion libre |
| `0x53` | `STATS_OK` | worker → JVM | réponse à `STATS` |
| `0x54` | `EVICT` | JVM → worker | connexion libre |
| `0x55` | `EVICTED` | worker → JVM | réponse à `EVICT` |

### HELLO / HELLO_OK

```
HELLO      u16 protocol_version
HELLO_OK   u16 protocol_version
```

Les deux côtés vérifient la version : le worker celle du `HELLO`, la JVM celle du `HELLO_OK`. C'est ce qui détecte un binaire d'une autre version (vieux binaire extrait sur le disque, mode externe). Le worker et wasm4s sortent du même repo : la taille maximale d'une trame est une constante partagée, pas un champ du protocole.

Si le worker ne parle pas la version demandée, il répond `ERROR` code `protocol` et ferme. wasm4s et le worker sont publiés ensemble : une seule version du protocole est supportée à la fois.

### CALL

```
CALL   hash  profile_id
       u32   deadline_ms       0 = délai par défaut du profil
       u64   lease             0 = pas de bail
       u8    flags             bit 0 : garder l'instance (ouvre ou prolonge un bail)
       str   function
       u8    mode              0 = bytes, 1 = raw
       mode 0 : bytes input
       mode 1 : u8 nb_params, val[nb_params], u8 nb_results
```

- `profile_id` désigne la configuration complète du plugin (voir section 4).
- `mode 0` : l'entrée et la sortie sont des octets (le JSON du contexte Otoroshi, tel quel).
- `mode 1` : appel d'un export wasm avec des valeurs brutes. Conservé pour `callWithParamsAndResult` et ses variantes.
- `lease` : si non nul, l'appel doit être servi par l'instance réservée sous ce bail.

### RESULT

```
RESULT   u64   lease              0 si l'instance n'est pas gardée
         u32   exec_us            temps passé dans le wasm, en microsecondes
         u8    mode
         mode 0 : bytes output
         mode 1 : u8 nb_results, val[nb_results]
```

### ERROR

```
ERROR   u16  code
        str  message
```

| Code | Nom | Sens | Connexion après |
|---|---|---|---|
| 1 | `timeout` | l'échéance d'epoch a coupé le wasm | réutilisable |
| 2 | `trap` | trap wasm (unreachable, dépassement de pile, division par zéro) | réutilisable |
| 3 | `plugin_error` | le plugin a signalé une erreur lui-même | réutilisable |
| 4 | `invalid_module` | compilation ou liaison impossible (import inconnu, wasm invalide) | réutilisable |
| 5 | `function_not_found` | l'export demandé n'existe pas | réutilisable |
| 6 | `memory_limit` | le module a dépassé `memory_pages` | réutilisable |
| 7 | `lease_invalid` | bail inconnu ou expiré | réutilisable |
| 8 | `busy` | aucune instance disponible avant l'échéance | réutilisable |
| 9 | `hostcall_failed` | une host function a échoué et le plugin n'a pas géré l'erreur | réutilisable |
| 10 | `protocol` | trame invalide ou message inattendu | fermée |
| 11 | `internal` | erreur du worker | fermée |

Après `timeout`, `trap`, `memory_limit` et `plugin_error`, l'instance est détruite, même si elle était durable ou sous bail.

### Échanges pendant un appel

Entre `CALL` et `RESULT`/`ERROR`, le worker peut envoyer, dans cet ordre ou non :

```
NEED_PROFILE   hash profile_id
PROFILE        bytes json                    (section 4)

NEED_MODULE    hash module_sha256
MODULE         hash module_sha256, bytes wasm

HOSTCALL       str name, bytes payload
HOSTRESULT     u8 status (0 ok, 1 erreur), bytes payload

LOG            u8 level (0 trace .. 4 error), str message
```

- La JVM répond à `NEED_PROFILE`, `NEED_MODULE` et `HOSTCALL` sur la même connexion. Le thread du worker attend la réponse.
- `LOG` n'attend pas de réponse. Le worker regroupe les logs d'un appel et les envoie juste avant `RESULT` ou `ERROR`, ou plus tôt si son tampon est plein.
- Le temps passé à attendre la JVM compte dans l'échéance de l'appel.
- Si la JVM ne peut pas fournir un profil ou un module, elle ferme la connexion et l'appel échoue de son côté.

### RELEASE

```
RELEASE    u64 lease
RELEASED   (vide)
```

Rend l'instance sous bail. Idempotent : libérer un bail inconnu ou expiré répond `RELEASED`.

### PING, STATS, EVICT

```
PING / PONG      (vides)
STATS            (vide)
STATS_OK         bytes json     modules, profils, instances, baux, mémoire, compteurs
EVICT            hash profile_id
EVICTED          (vide)
```

`EVICT` supprime un profil et ses instances durables libres. Les instances occupées sont détruites à leur libération. La JVM l'envoie quand une configuration de plugin change ou disparaît.

## 4. Profil

Un profil est la configuration d'exécution d'un plugin. Son identifiant est le sha256 de son JSON canonique (clés triées, sans espaces), calculé par la JVM.

```json
{
  "module": "<sha256 hex du .wasm>",
  "plugin_id": "<identifiant stable du plugin côté Otoroshi>",
  "kind": "auto | native | extism | opa | coraza",
  "lifetime": "auto | call | durable",
  "instances": 4,
  "memory_pages": 100,
  "timeout_ms": 10000,
  "wasi": false,
  "allowed_hosts": ["*.example.com"],
  "allowed_paths": { "/tmp": "/tmp" },
  "config": { "key": "value" },
  "authorizations": {
    "http": false,
    "global_map": { "read": false, "write": false },
    "plugin_map": { "read": false, "write": false },
    "global_datastore": { "read": false, "write": false },
    "plugin_datastore": { "read": false, "write": false },
    "proxy_state": false,
    "configuration": false
  },
  "kill": { "max_calls": 0, "max_memory_usage": 0.0, "max_unused_ms": 300000 },
  "lease_ttl_ms": 60000,
  "init": { }
}
```

- `kind: auto` : le worker regarde les imports et exports du module (section 6).
- `lifetime: auto` : `call` pour `native`, `durable` pour `extism`, `opa` et `coraza`.
- `instances` : nombre maximal d'instances simultanées de ce profil. Au-delà, l'appel attend jusqu'à son échéance, puis reçoit `busy`.
- `kill` ne s'applique qu'aux instances durables.
- `init` : données d'initialisation propres au driver (directives Coraza, données OPA). L'initialisation est faite par le worker à la création de chaque instance durable.
- Changer n'importe quel champ change l'identifiant, donc crée un nouveau profil. L'ancien est supprimé par `EVICT` ou par inactivité.

## 5. Instances, baux et limites

- **Instance neuve par appel** (`lifetime: call`) : créée à partir du module compilé, détruite à la fin de l'appel. Aucun état ne passe d'un appel à l'autre.
- **Instance durable** (`lifetime: durable`) : réutilisée. Le driver remet à zéro ce qu'il sait remettre à zéro entre deux appels (pour Extism : `reset` du kernel).
- **Bail** : un `CALL` avec le flag « garder » réserve l'instance et rend un `lease` dans `RESULT`. Les appels suivants présentent ce `lease`. `RELEASE` rend l'instance. Sans activité pendant `lease_ttl_ms`, le worker détruit l'instance et le bail. Les baux ne sont pas liés à une connexion.
- **Temps** : le worker incrémente l'epoch de Wasmtime toutes les millisecondes. Chaque appel pose son échéance avant d'entrer dans le wasm. La précision du délai est donc de l'ordre de la milliseconde.
- **Mémoire** : `memory_pages` est la limite de croissance de la mémoire linéaire, appliquée par instance.
- **Pas de rejeu** : un appel en erreur n'est jamais rejoué par le worker.

## 6. ABI des modules

Le worker choisit un driver par module :

| Driver | Détection (`kind: auto`) | Usage |
|---|---|---|
| `native` | le module exporte `oto_abi_version` | nouveaux plugins |
| `extism` | le module importe le namespace `extism:host/env` | plugins existants |
| `opa` | jamais automatique, `kind: opa` | politiques Rego compilées |
| `coraza` | jamais automatique, `kind: coraza` | module Coraza livré avec Otoroshi |

### 6.1 ABI native (brouillon, figée à l'étape 3 du plan)

Module core, WASI preview1 autorisé.

Exports attendus :

| Export | Signature | Rôle |
|---|---|---|
| `memory` | mémoire | mémoire linéaire du plugin |
| `oto_abi_version` | `() -> i32` | rend `1` |
| `oto_alloc` | `(len: i32) -> i32` | alloue `len` octets, rend le pointeur |
| `oto_free` | `(ptr: i32, len: i32)` | libère un tampon |
| un export par point d'entrée | `(ptr: i32, len: i32) -> i64` | reçoit l'entrée, rend la sortie |

Le résultat `i64` d'un point d'entrée contient le pointeur dans les 32 bits de poids fort et la longueur dans les 32 bits de poids faible. `0` signifie sortie vide.

Import unique, namespace `otoroshi` :

| Import | Signature |
|---|---|
| `host_call` | `(name_ptr: i32, name_len: i32, in_ptr: i32, in_len: i32) -> i64` |

- Le résultat a la même forme pointeur/longueur. Le tampon est alloué par le worker avec `oto_alloc`. Son premier octet est le statut (`0` ok, `1` erreur), le reste est le payload.
- Les noms réservés sont listés en section 7.
- Un plugin signale une erreur en appelant `host_call("error", message)` puis en rendant `0`. Le worker répond alors `ERROR plugin_error`.

Les auteurs de plugins ne voient jamais cette ABI : les PDK Rust, Go et JS l'enveloppent dans des handlers typés.

### 6.2 Driver Extism (rétrocompatibilité)

- Le worker lie le kernel Extism (module wasm de 3,4 Ko, repris tel quel, licence BSD-3) sous le namespace `extism:host/env` et fournit les 12 host functions du PDK : `config_get`, `var_get`, `var_set`, `http_request`, `http_status_code`, `http_headers`, `log_trace`, `log_debug`, `log_info`, `log_warn`, `log_error`, `get_log_level`.
- Les host functions Otoroshi que ces plugins importent (`proxy_*`, namespace `env` ou `env/Otoroshi`) sont fournies par des adaptateurs qui lisent la mémoire du kernel et appellent les mêmes implémentations que `host_call` (section 7).
- Séquence d'un appel : `reset`, `alloc` et écriture de l'entrée, `input_set`, appel de l'export, lecture de la sortie ou de l'erreur.
- Les `Var` Extism vivent dans l'instance durable, comme aujourd'hui.

### 6.3 Driver OPA

- Imports fournis : `env.memory`, `opa_abort`, `opa_println`, `opa_builtin0` à `opa_builtin4`.
- Initialisation par instance : chargement des données (`init.data`, défaut `{}`), lecture du pointeur de tas.
- Un `CALL` (fonction `execute`, mode 0) fait une évaluation complète : écriture de l'entrée, `opa_eval`, lecture du résultat JSON en entier.
- Aucun bail.

### 6.4 Driver Coraza

Effort minimum : la voie recommandée est le Coraza en Scala.

- Initialisation par instance avec `init` (`directives`, `inspect_input_bodies`, `inspect_output_bodies`).
- `CALL evaluate` avec le flag « garder » : crée la transaction, rend le verdict et un `lease`.
- `CALL evaluateResponse` avec ce `lease`, puis `RELEASE`.
- Sortie identique à aujourd'hui : `{"response": "...", "errors": "..."}`.

## 7. Host functions

Chaque fonction a un nom unique, utilisé par `host_call` (ABI native) et par les adaptateurs `proxy_*` (driver Extism). Le payload et la réponse gardent les formats JSON actuels.

| Nom | Ancien nom | Exécutée | Autorisation |
|---|---|---|---|
| `log` | `proxy_log` | worker (envoi par `LOG`) | aucune |
| `error` | (nouveau) | worker | aucune |
| `config.get` | Extism `config_get` | worker | aucune |
| `map.global.get/set/del/all` | `proxy_global_map*` | worker | `global_map` |
| `map.plugin.get/set/del/all` | `proxy_plugin_map*` | worker | `plugin_map` |
| `log.event` | `proxy_log_event` | JVM | aucune |
| `http.call` | `proxy_http_call` | JVM | `http` + `allowed_hosts` |
| `datastore.global.*` (10) | `proxy_datastore_*` | JVM | `global_datastore` |
| `datastore.plugin.*` (10) | `proxy_plugin_datastore_*` | JVM | `plugin_datastore` |
| `state.all` | `proxy_state` | JVM | `proxy_state` |
| `state.value` | `proxy_state_value` | JVM | `proxy_state` |
| `config.global` | `proxy_global_config` | JVM | `proxy_state` |
| `config.static` | `proxy_config` | JVM | `configuration` |
| `cluster.state` | `proxy_cluster_state` | JVM | `configuration` |
| `cluster.state.value` | `proxy_cluster_state_value` | JVM | `configuration` |

Les dix opérations de datastore : `keys`, `get`, `exists`, `pttl`, `set`, `setnx`, `del`, `incrby`, `pexpire`, `all_matching`.

Règles :

- Le worker vérifie l'autorisation dans le profil avant d'exécuter ou de transmettre. Une fonction non autorisée rend le statut `1` sans appeler la JVM.
- La JVM revérifie l'autorisation à la réception d'un `HOSTCALL`.
- Côté JVM, une host function a la forme `(pluginId, name, payload: bytes) => Future[bytes]`. Aucun `Await`.
- Les maps du worker sont locales au process, comme le `TrieMap` actuel est local à la JVM. Elles sont perdues si le worker redémarre.
- Supprimées : `proxy_get_attrs`, `proxy_get_attr`, `proxy_set_attr`, `proxy_del_attr`, `proxy_clear_attrs`. Les attributs passent par le champ `attrs` du JSON de sortie, comme aujourd'hui.

## 8. Comportement attendu de la JVM

- **Timer par appel** : `timeout_ms` du profil plus une marge. S'il expire, le `Future` échoue, la connexion est fermée et remplacée.
- **File d'attente bornée** : quand toutes les connexions sont occupées, l'appel attend dans une file de taille fixe, avec son propre délai. File pleine ou délai dépassé : l'appel échoue tout de suite.
- **Supervision** : si le process meurt, tous les appels en cours échouent, le worker est relancé avec un délai croissant, les profils et modules sont renvoyés à la demande.
- **Disjoncteur** : après N échecs de connexion consécutifs, les appels échouent sans attendre jusqu'au prochain `PING` réussi.
- **Politique d'échec** : par défaut une panne rend une erreur à l'appelant (`Left`). Un plugin marqué « laisser passer » rend à la place le résultat neutre de son type.

## 9. Correspondance avec l'API wasm4s actuelle

| API wasm4s | Message |
|---|---|
| `callExtismFunction(fn, in)` | `CALL` mode 0 |
| `callWithParamsAndResult`, `callWithNoParams`, `callWithNoResult` | `CALL` mode 1 |
| `callOpa("execute", in)` | `CALL` mode 0, profil `opa` |
| `ensureOpaInitialized` | sans effet, fait par le worker |
| `callCorazaNext("evaluate", in)` | `CALL` mode 0, flag « garder » |
| `callCorazaNext("evaluateResponse", in)` | `CALL` mode 0 avec `lease` |
| `ensureCorazaNextInitialized`, `finitialize` | sans effet, `init` du profil |
| `getPooledVm` | aucun message : rend un objet léger lié au profil |
| `vm.release()` | `RELEASE` si un bail est ouvert, sinon rien |
| `WasmVmKillOptions` | champ `kill` du profil |
| `Left(JsValue)` | `ERROR`, traduit en `{"error": message, "code": nom}` |

## 10. Points à vérifier avant de figer

Aucun de ces points n'a été vérifié par un essai.

- L'API Rust de Wasmtime 48 pour l'epoch, les limites mémoire et l'allocateur d'instances : à relire dans la documentation de la version 48 avant d'écrire le worker.
- Javy : possibilité d'exposer l'import `otoroshi.host_call` au code JS et de produire des exports nommés avec la signature de la section 6.1.
- TinyGo : exports avec paramètres en mode `wasip1` sans passer par `_start` à chaque appel.
- Le kernel Extism lié depuis un Wasmtime nu (il utilise un global `externref`).
- Le module Coraza actuel : la liste exacte des exports appelés par le fork (`get_stdin`, `process_transaction`, etc.) est à reprendre depuis `runtime/src/extension/sdk.rs` du fork.
- Le coût réel d'un aller-retour sur le socket et d'une instanciation par appel : objet de l'étape 2 du plan.

## 11. Observabilité (à concevoir)

Le superviseur doit pouvoir dire à tout moment ce qui se passe. Comme une connexion porte un seul appel, la plupart des chiffres sont connus côté JVM sans interroger le worker :

| Chiffre | Source |
|---|---|
| connexions ouvertes, appels en cours | pool de connexions de la JVM |
| appels en attente d'une connexion libre | file de la JVM |
| durée de chaque appel en cours | timer de la JVM |
| mémoire et CPU du process worker | OS, via le pid |
| modules en cache, instances vivantes, mémoire wasm | worker, `STATS` |
| délais dépassés, traps, crashs de module | worker, compteurs de `STATS` |

Connexion d'administration : `STATS` et `PING` passent par une connexion libre. Si toutes les connexions du pool sont bloquées, on ne peut plus interroger le worker au moment où on en a besoin. Proposition : une connexion réservée hors du pool, qui ne porte que `PING` et `STATS`. Elle sert aussi de sonde de vie : pas de `PONG` sur cette connexion veut dire worker bloqué, pas seulement occupé. Elle suppose le thread par connexion (étape 1.8 du plan).
