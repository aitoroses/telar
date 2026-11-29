# The trail store is its own crate, reached through the files power

## Status

Accepted.

2026-11-27 · build log, design decisions for the first engine slice.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose to put the SQLite trail store in its own crate, `telar-store`, beside `telar-std`, over putting it in `telar-std`. SQLite is a C build, and keeping it out leaves `telar-std` pure Rust and the core pure (rules A2 and A3, [ADR 0002](0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md)).

The store opens its database only through the files power, which returns a granted SQLite handle. That handle owns the scope of SQLite's side files (write-ahead log, shared memory, journal) and blocks attaching other databases, so SQLite cannot reach files the grant does not cover.

The trail is append-only, and the store enforces it in the database: triggers refuse updates and deletes, recursive triggers are on, and unique keys abort on conflict, so even an `INSERT OR REPLACE` cannot rewrite a fact.
