# ADR 0075. Observe allowance in the shared installation

## Status

Accepted. Refines ADR 0015 for #599.

## Decision

The shared installation owns the account list and installation grants. An account id names a provider adapter and a policy. The adapter receives that reference and the powers granted to the source. It returns an observation time and all applicable quota windows, or reports that allowance is unavailable. The adapter keeps credentials and provider responses private.

Each enabled account has a polling cursor. The cursor carries the earliest future reset, so the first host pass after a reset can poll before the regular interval. The trail records an observation case even when a reader fails. No elapsed time or turn cost implies new allowance. A missing, stale or reset reading excludes the account until a fresh observation arrives.

The owner can inspect observations in the shared installation. The policy filters an installation's requested candidates through its grant before exposing any reasons. It honors compatible profile groups in order, then spending tiers, earliest reset and input order. Every window must leave room under both the cap and reserve.

## Consequences

The core has no provider vocabulary. A team can change adapters independently of case ordering. A policy explanation is advisory. Only a recorded lease authorizes execution.
