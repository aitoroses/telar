# The machine is an installation of std

## Status

Accepted.

2026-11-27 · [telar-proto#14](https://github.com/aitoroses/telar-proto/issues/14).

On 2026-11-27 the User (Aitor) chose that what several installations on one machine share is held by the machine, and that the machine is itself an installation of std, not a new concept.

- **The machine holds only what is shared:** accounts with their real quota (references, never secrets), how many seats may run at once, and the list of installations by name and location. Plugin grants and rosters stay with each installation.
- **A lease is a case.** A lease (an account and a slot for one seat's turn) follows the protocol requested → granted → returned or expired, with its bound and class. It is granted when quota is under its stop and a slot is free, and it expires when the turn's time runs out. An installation asks for it through the one way in and returns it when the turn ends. Quota is the machine's measure, so it sees every installation's spend together. It works the same for a remote machine.
- **Priority is a role of the machine.** When two installations want the last of something, the priority role picks. Its debt has a closed answer, one of the waiting requests, so its seats can be ordered: Jev, a decision engine, first; then a model when Jev's probability is under its floor (0.8 in the example); then the User. Jev's accuracy against the later answers is a measure, so catalog installation 7 can compare it with a model.
- **Everything is programmable** like any installation. Reading each provider's quota is a world check, so a new provider is a plugin. Accounts and slots are the roster part, so they change while running.

The human interface holds the person's seats in every installation the machine lists: one inbox, filtered by installation.

## Guild prototype history

The resolution named guild's conductor as the seat of the priority role. guild's later redesign has no conductor ([guild ADR 0004](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0004-seven-roles-and-the-hubs-four-jobs-go-to-four-places.md)), so guild's configuration names the seats of the machine's priority role.
