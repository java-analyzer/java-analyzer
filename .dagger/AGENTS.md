# Dagger Module Conventions (`.dagger/`)

1. **Three-Layer Structure**: Keep `.dagger/src/` organized by responsibility:
   - `index.ts`: Thin `@object()` / `@func()` entrypoint facade preserving `dagger call` CLI signatures.
   - `pipelines/`: High-level multi-step workflows composing `jobs/` and `utils/`.
   - `jobs/`: Individual pipeline nodes (single build, check, evaluation, or packaging actions).
   - `utils/`: Shared config constants, reusable container builders, archive/GitHub helpers, concurrency helpers, and selectors.
2. **Compact & Declarative Style**: Keep each file concise and single-purpose; extract repeated container setup (e.g., `xtaskContainer`, `gitCliffContainer`) into `utils/containers.ts` instead of duplicating builder chains.
3. **Verification**: Typecheck edits with `tsc --ignoreDeprecations 6.0 -p .dagger/tsconfig.json --noEmit` (passing `--ignoreDeprecations 6.0` when host `tsc` is TypeScript 6.x against `"moduleResolution": "Node"`), and verify module introspection with `dagger functions` when a Dagger engine is available.
