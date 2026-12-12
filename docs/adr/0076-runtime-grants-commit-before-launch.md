# ADR 0076. Runtime grants commit before launch

## Status

Accepted. Refines ADRs 0015, 0071 and 0075 for #599.

## Decision

A role can name a registered shared installation in its seating. The runtime host takes the requesting installation and seat from its own context. It sends eligible account groups to the shared installation's allocation hook. A group can contain several accounts for the same runtime and settings. Each account identifies a single profile within the role.

The host holds the shared trail's write transaction while evaluating the current observations, policy answers and outstanding grants. A successful request opens one granted lease case and binds its allocator. A refusal opens no case. The installation, seat and attempt identify a request across retries. The host saves the pending grant reference in private seat state before committing the shared transaction. A process may launch only after commit.

The host renews while watching the prompt. The external draft hook refuses manual settlement. The host records a return after confirmed exit and includes a retry deadline when a provider reports a limit. A fallback needs a fresh grant after the host checks for remaining work.

## Consequences

The shared trail serializes admission across hosts without holding a lock during execution. After a restart a pending reference without a committed grant can be discarded. A committed grant stays occupied while exit is uncertain, even after its deadline. A confirmed exit permits idempotent settlement. Returning the grant preserves case occupancy in the team's build slot.

The shared installation must be registered locally and have an initialized trail. Roles without this setting keep their existing launch path.
