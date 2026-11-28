# Glossary

## Core

The words telar knows. None of them belongs to an organization, a kind of work or a kind of
participant.

**telar** — the engine. It knows the words of this section and nothing else.
_Avoid_: op (that is another repository), operator (that is an installation).

**Installation** — one system specified for telar: its roles, classes, protocols, its world and the
class that governs changes to it. Our way of working, guild, is one. A factory, a desk, a single
User or a factory of factories are things an installation may define, not words of telar.
_Avoid_: factory (one kind of installation).

**Case** — one piece of work with one outcome, such as a change or a plan. Its state follows from its
trail alone. A closed case stays closed; more work is a new case that follows it. Cancelling a case
cancels its children; no child outlives its parent.
_Avoid_: task, job, workstream, use case.

**Protocol** — the kind of a case: its states and the steps between them. A step moves the case when
its needs hold, and at most one step can move it at a time. Parallel work is child cases.

**Step** — a move from one state to another, with its needs (what must hold) and its effects (what
then happens).

**Bound** — the most times a step may move a case; past it, the role named for the limit decides.
Every loop passes a bound, so every case can end.

**Role** — what a participant answers for, and the answers it may give.

**Debt** — what a role owes now on a case, and the shape of the answer.

**Answer** — what pays a debt, in the shape the debt declares.

**Message** — a fact of the trail addressed to a role on a case. It is what travels between
installations.

**Seat** — a credential to answer for a role on a case. Whoever holds it answers: a person, an agent
or a program; telar does not tell them apart. A seat can carry labels its role declares, and an
answer need can require one ([ADR 0029](docs/adr/0029-a-seat-label-is-a-source-of-authority.md)).
_Avoid_: thread, session, turn.

**View** — what a seat sees of the trail. A blind reader's view is its own case and its parent.

**Effect** — what a step makes happen: a check or an action.

**Check** — an effect that reads the world and gives evidence, such as "CI is green on this head". A check is observed from the world, or computed by an evaluator the spec names ([ADR 0028](docs/adr/0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)).

**Action** — an effect that changes the world, such as opening a draft PR. Each action has a class,
and says how it is reverted when its case is cancelled and released when its case ends.

**Class** — who must authorize an action, such as the User's yes. The installation names its classes;
telar enforces them.

**Revert** — undoing an action because its case was cancelled.
_Avoid_: undo.

**Release** — cleaning up after an action when its case ends, however it ends.

**World** — everything outside telar that an installation acts on and reads: its actions and checks.
Each installation programs its own.

**Trail** — the append-only record of everything that happened. It is the only state.

**Version** — one state of an installation's spec, named by its content, in two parts. The cases
part (protocols, classes, schemas, effects) versions cases: every fact carries it, and a case ends on
the version it started on unless a migration moves it. The roster part (who holds seats, caps)
applies to every case at once.

**Schema** — the type of what an installation works with: a protocol's case data, a debt's answer, an
effect's input and output, a measure. Part of the spec as data.

**Migration** — the move of open cases from the previous version to the next: each old state to a
new one and each case's data to its new shape. It is total or refused, and it goes once no case is
left to move.

**Adoption** — making a version govern new cases, an action of the class that governs the
installation. Reverting it sends new cases back to the previous version.

## std

Good defaults built on the core. An installation may use them, change them or write its own.

**Verdict** — an answer from a fixed set, such as keep, change or rethink.

**Reading** — one role's blind judgment of a result, as a child case whose seat has a blind view.

**Plan** — a spec and its tickets from a grilling. Each ticket becomes a case that starts when its
blockers have closed.

## Installation words

Words that belong to an installation, never to telar: host, desk, factory, lane, turn, runtime,
human, User. guild defines the ones it uses.
