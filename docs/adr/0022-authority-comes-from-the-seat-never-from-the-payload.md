# Authority comes from the seat, never from the payload

2026-11-27 · build log, a design decision for the engine slice of guild's first protocol.

An installation such as guild lets one seat decide in the User's name when the User is away, except for some classes. If an answer could carry a field saying under whose authority it is given, any seat could claim any authority.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose that authorization is derived only from the seat that answers: the roles a class authorizes, and the roles delegated to decide when the User is away. An answer's payload carries no authority flag at all. The class an answer needs is taken strictly from its typed operations, or from the class pinned on the pending decision, never from what the answer says about itself.
