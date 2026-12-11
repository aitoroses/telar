# ADR 0042: A team writes `telar.config.ts`, and telar locks the installation and keeps its home

## Status

Amended. User, 2026-11-29. Amends [ADR 0037](0037-telar-loads-and-runs-installations.md).

## Context

ADR 0037 had a team write `telar.json` and its configuration. Each part of `telar.json` belongs to someone else. The installation and its version are a dependency of the configuration. The trail's location depends on the machine (the User's design record, decision 77). A seat works inside the code repository, so a file found by walking up from the working directory never reaches it.

## Decision

1. **A team writes one file, `telar.config.ts`.** Its default export comes from the installation, for example `guild.config({ name, … })`. It may import the team's own modules, such as its projects and queries (decisions 2 and 14).
2. **The configuration imports the installation from a GitHub Release,** for example `import { guild } from "github:aitoroses/telar-guild@v1.4.0"` (guild ADR 0063, C8). A relative import names a local installation, which is how an installation's author tests it.
3. **telar writes `telar.lock`** (`telar.lock/1`) with each import's source and sha256. No person writes a hash. A module whose hash does not match never runs.
4. **TypeScript runs with no toolchain.** telar type-checks the configuration and the installation with tsrs as a Rust library, strips the types with oxc and runs the result in QuickJS (`telar-js`). This is the map's "specs are TypeScript checked by tsrs" (the User's design record). `telar init <installation>` writes a `tsconfig.json` that points at the types in telar's cache, so an editor type-checks the file.
5. **Each installation has a home on the machine** (decision 77), named by the configuration's `name`. It follows XDG:
   - config holds which configuration checkout, references to secrets, and the machine id;
   - data holds `trail.sqlite` and the blobs;
   - state holds the workspaces and logs.

   telar creates the home, and nobody writes it by hand (decision 78).
6. **A seat is named by `TELAR_SEAT=<name>/<seat>`,** which the host sets. That names the home, and the home names the trail.

## Consequences

- The team needs no Node, no package manager, no build step, and neither telar's nor the installation's source.
- Upgrading an installation is a change of the import's version, followed by `telar check`, which rewrites the lock.
- `telar.json` and `telar.installation/1` are never introduced.
- Seating is part of the configuration, typed by `Seating` in `telar/spec`: per role, the runner, binary, provider, model and effort `telar host` spawns. An installation gives per-role defaults in `defineInstallation({ seating })`, and the team's `seating` overrides them field by field (W21).

## Amended

[ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) amends §1, §2, §3, §5 and §6. The configuration lives in a person's Home Repo, not a team's repository. It imports a self-contained `<name>.telar.json` bundle; `telar init` and `telar update` write the lock, and `telar check` never rewrites it. The home splits into config, share (durable), state (regenerable) and cache; workspaces leave it and become roots granted to the installation, and the blobs go. A command finds its seat from `TELAR_SEAT`, then the runner's identity, then `telar.config.ts` walking up, then `telar use`.
