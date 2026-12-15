# Workshop worker (phase 1 du plan)

Bac à sable d'apprentissage : worker Rust/Wasmtime (`worker/`) et pilote Node (`playground/`). L'état d'avancement, le `CALL` simplifié et les prochaines étapes sont dans `docs/worker-plan.md`, section « Avancement » de la phase 1. Les lire avant de proposer quoi que ce soit.

## Façon de travailler

- On avance par petits changements. Pour chaque changement, dans la même réponse : le bloc de code (10 lignes au plus) montré dans le chat, 3 à 6 puces courtes qui expliquent les termes et le pourquoi, puis l'Edit correspondant, que l'utilisateur valide ou refuse. On enchaîne le changement suivant sans attendre qu'il dise « continue ».
- Une explication couvre un seul Edit. Jamais plusieurs Edits d'un coup.
- Avant un nouveau message du protocole, expliquer d'abord dans le chat ce qui est envoyé, ce qui est reçu, dans quel ordre, et le format octet par octet, avec un exemple.
- Donner les explications directement, pas d'exercices « devine pourquoi ».
- Suivre la documentation de Wasmtime à la lettre et la citer (les sources du crate sont dans `~/.cargo/registry/src`). Penser aux performances : modules précompilés, `InstancePre`, allocateur en pool.
- Réponses en français, code et commentaires en anglais, commentaires seulement si nécessaires.
