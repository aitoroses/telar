# The machine is an installation of std

2026-11-27 · [telar-proto#14](https://github.com/aitoroses/telar-proto/issues/14).

On 2026-11-27 the User (Aitor) chose that what several installations on one machine share is held by the machine, and that the machine is itself an installation of std, not a new concept.

- **The machine holds only what is shared:** accounts with their real quota (references, never secrets), how many seats may run at once, and the list of installations by name and location. Plugin grants and rosters stay with each installation.
- **A lease is a case.** A lease (an account and a slot for one seat's turn) follows the protocol requested → granted → returned or expired, with its bound and class. An installation asks for it through the one way in and returns it when the turn ends. Quota is the machine's measure, so it sees every installation's spend together. It works the same for a remote machine.
- **Priority is a role of the machine.** When two installations want the last of something, the priority role picks. Its debt has a closed answer, one of the waiting requests, so its seats can be ordered: a decision engine first, then a model when the engine's confidence is under its floor, then the User.
- **Everything is programmable** like any installation. Reading each provider's quota is a world check, so a new provider is a plugin. Accounts and slots are the roster part, so they change while running.

The human interface holds the person's seats in every installation the machine lists: one inbox, filtered by installation.

## Superseded

The resolution named guild's conductor as the seat of the priority role. guild's later redesign has no conductor (telar-proto#29, decision 6), so guild's configuration names the seats of the machine's priority role.
