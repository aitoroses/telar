# ADR 0055: telar retire ends an installation and keeps its trail

## Status

Amended. Accepted 2026-12-05, production-ready design F6, outcome 5. Amends the verb table of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md). Keeps [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §2: the trail is what must survive.

## Context

An instance is registered on a machine by `host.json` in `<config root>/<instance>`, which `telar check` and `telar host` write. Nothing undoes it. To end an installation, an operator pauses it, ends each seat's runner thread by hand, edits or deletes `host.json` and moves directories. That can orphan runner threads, and it can delete the trail.

## Decision

1. **`telar retire <instance>` ends an installation on this machine.** The instance is a required argument. It never comes from the context, and `-i` is refused.
2. **It runs in this order.** It refuses under `TELAR_SEAT` (`SEAT_VIEW_REFUSED`). It holds `host.lock` for the whole run (`HOST_RUNNING` if another host holds it). It pauses the instance. It ends every active seat through the path the host uses for ended seats: the runner's `end`, then the cleared ref, then `seat-closed`. A manual seat is only closed. It then unregisters the instance.
3. **A failed end stops it before it unregisters.** If any seat is still active, it refuses with `RETIRE_SEATS_OPEN` and leaves the instance paused and registered.
4. **Unregistering is one rename.** `<config root>/<instance>` moves to `<config root>/_archive/<instance>-<YYYY-MM-DD>`, with `-2`, `-3` and so on when that name is taken. `context.json` is removed when it names the instance. The rename is the only inverse of registering.
5. **The trail stays.** The share directory, the state directory and the team's configuration checkout are not touched. `telar replay` on the trail still passes. When `<config root>/<instance>` lies on the way to the share directory, the trail, the state directory or the checkout, or is itself a symlink, it refuses with `RETIRE_HOME_OVERLAP` before it takes `host.lock`, and changes nothing.
6. **Overlap is decided by filesystem identity, never by comparing paths.** Retire takes the (device, inode) of `<config root>/<instance>`. It resolves each kept path one component at a time, as the OS does: a symlink's target continues from the directory already reached, and each symlink followed counts once against a budget of 40. It collects the (device, inode) of every directory the resolution passes through, including one that a later `..` leaves. A kept path overlaps when that set holds the config home. A symlink, a `..` or a case variant on a case-insensitive filesystem is one more spelling of the same directory, so it cannot pass. Path-string comparison failed one spelling at a time.
7. **It is idempotent.** Each step is a set or skips what is done, so a stopped run resumes. A run after success prints `RETIRED <instance> (already)` and exits 0.

## Consequences

- There is no un-retire verb. `telar check` or `telar host` in the checkout registers the instance again.
- A runner has no separate "installation ended" hook. Each seat's `end` is the cleanup.

## Amended

[ADR 0059](0059-a-registration-starts-paused-and-only-resume-lets-the-host-run-it.md): `telar check` or `telar host` in the checkout registers a retired instance again, paused, and `telar resume <instance>` lets `telar host --all` run it.
