# lean-ruff — index d'architecture

Linter, minimiseur d'imports et auto-correcteur de syntaxe pour Lean 4 / Mathlib, inspiré de Ruff et ty. Analyse purement lexicale et graphe d'imports ; Lean n'est lancé qu'avec `--verify`.

## Entrées

| Chemin | Rôle |
|---|---|
| `README.md` | Pitch, quickstart, commandes, règles, limites, performances mesurées. |
| `Cargo.toml` | Crate `lean-ruff` 0.2.0, binaire unique, dépendances (clap, rayon, regex, bincode, ignore, memchr, similar, sha2). |
| `src/main.rs` | Shell impératif : CLI, découverte des fichiers, écriture, diff, vérification et rollback. |
| `src/lib.rs` | Surface publique du crate. |
| `docs/` | Architecture, règles, vérification, intégration `lean-math-cli`, benchmark. |
| `tests/cli.rs` | 7 tests bout-en-bout sur un workspace Lake temporaire. |
| `.github/workflows/ci.yml` | fmt, clippy `-D warnings`, tests, build release. |
| `LICENSE` | MIT. |

## Arborescence

| Module | Contenu |
|---|---|
| `src/text_size.rs` | `TextSize(u32)`, `TextRange`, `LineIndex` (`memchr`), conversion `(ligne, colonne)` seulement à l'affichage. |
| `src/diagnostics.rs` | `Diagnostic`, `Edit`, `Fix`, `Severity`, `Applicability` (`Safe < Unsafe < DisplayOnly`). |
| `src/lexer.rs` | Masquage commentaires/chaînes à offsets constants, imports, identifiants qualifiés, délimiteurs, pile `namespace`/`section`/`end`. |
| `src/metadata.rs` | Scan rapide imports + déclarations pour indexer 6 000 fichiers Mathlib sans tokeniser les preuves. |
| `src/index.rs` | DAG des modules, fermeture transitive en `BitSet`, table de symboles compacte (`SymbolId u32`, recherche binaire), cache zstd des packages et fusion des modules locaux `lean/` à la volée. |
| `src/rules/syntax.rs` | SYN001 doublon `:= by`, SYN002 collage corrompu, SYN003 lambda Lean 3, SYN006 structure, UP001 `push_neg`. |
| `src/rules/imports.rs` | I001 éclatement des umbrella, I002 réduction transitive, F401 tactiques mortes et cône exclusif, SYN005 imports mal placés. |
| `src/rules/symbols.rs` | TY001 renommages curatés, suffixe `₀`, suggestions Levenshtein (pedantic). |
| `src/rules/soundness.rs` | PERF002 `nlinarith`, PERF003 `norm_num` clos, SOUND001 `sorry`/`native_decide`/`unsafe`. |
| `src/fixer.rs` | Application atomique des `Fix` sans chevauchement, tri droite-gauche, boucle de point fixe (5 passes). |

## Flux

1. Découverte des cibles (`lean/` par défaut, `.lake` ignoré).
2. Chargement ou construction de l'index (`.autoresearch/lean_ruff_index.bin`).
3. Lexing d'un fichier : masquage, imports, identifiants, structure.
4. Règles : syntaxe → imports → symboles → soundness.
5. Filtrage par applicabilité : `Safe` par défaut, `Unsafe` avec `--unsafe-fixes`.
6. Écriture (ou diff), puis `--verify` séquentiel : `lean-math-cli check --strict --no-lint`, rollback safe-only puis original.

## Commandes

```bash
cargo build --release
cargo test
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --check

lean-ruff lean/
lean-ruff lean/ --fix
lean-ruff lean/ --fix --unsafe-fixes --verify
lean-ruff lean/ --format json --quiet

lean-math-cli lint lean/ --fix
lean-math-cli check lean/Core/T132_AffinePortal.lean
```

## Points d'attention

- `I001`, le pruning de feuilles `F401`, `TY001-C` et `PERF003` sont **Unsafe** : heuristiques, à valider avec `--verify`.
- `I001` ignore les modules absents d'un Mathlib indexé (`omega`, `norm_cast` sont des tactiques core) ; il ne garde l'umbrella que si un module existe sans `.olean` construit, ou si aucun module mappé n'est disponible.
- `I002` est sûr : `import` est transitif en Lean 4 ; le DAG est construit depuis les sources `.lean`.
- `SYN006`, `SYN005` et `SOUND001` restent des erreurs bloquantes ; `lean-math-cli check` refuse de compiler tant qu'elles sont présentes.
- Pas de SYN004 : `[1, 2,]` est valide en Lean 4 v4.33.1 (vérifié avec le binaire réel).
- Le cache des packages pèse ~5,2 Mo compressés (38 Mo logiques) ; le premier build prend 15–24 s avec l'encodage zstd. Une édition dans `lean/` ne l'invalide plus : les runs suivants font ~0,19–0,4 s pour 67 fichiers.
- `--format json` est le contrat machine ; le texte et le diff restent pour l'humain.
