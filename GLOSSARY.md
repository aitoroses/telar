# Glossary

## Core

The words telar knows. None of them belongs to an organization, a kind of work or a kind of
participant.

**telar**:
The engine. It knows the words of this section and nothing else (User, 2026-11-27, [ADR 0004](docs/adr/0004-the-system-is-called-telar.md)).
_Avoid_: op (that is another repository), operator (that is an installation).

**Installation**:
One system specified for telar: its roles, classes, protocols, its world and the
class that governs changes to it. Our way of working, guild, is one. A factory, a desk, a single
User or a factory of factories are things an installation may define, not words of telar (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: factory (one kind of installation).

**Case**:
One piece of work with one outcome, such as a change or a plan. Its state follows from its
trail alone. A closed case stays closed; more work is a new case that follows it. Cancelling a case
cancels its children; no child outlives its parent (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: task, job, workstream, use case.

**Protocol**:
The kind of a case: its states and the steps between them. A step moves the case when
its needs hold, and at most one step can move it at a time. Parallel work is child cases (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Step**:
A move from one state to another, with its needs (what must hold) and its effects (what
then happens) (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Bound**:
The most times a step may move a case; past it, the role named for the limit decides.
Every loop passes a bound, so every case can end (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Role**:
What a participant answers for, and the answers it may give (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Debt**:
What a role owes now on a case, and the shape of the answer (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Answer**:
What pays a debt, in the shape the debt declares (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Message**:
A fact of the trail addressed to a role on a case. It is what travels between
installations (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Seat**:
A credential to answer for a role on a case. Whoever holds it answers: a person, an agent
or a program; telar does not tell them apart. A seat can carry labels its role declares, and an
answer need can require one ([ADR 0029](docs/adr/0029-a-seat-label-is-a-source-of-authority.md)) (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: thread, session, turn.

**View**:
What a seat sees of the trail. [ADR 0033](docs/adr/0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md) defines which cases a blind seat sees (User, 2026-11-27, [ADR 0014](docs/adr/0014-a-seats-view-is-declared-by-the-installation.md)).
_Avoid_: None recorded.

**Effect**:
What a step makes happen: a check or an action (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Check**:
An effect that reads the world and gives evidence, such as "CI is green on this head". A check is observed from the world, or computed by an evaluator the spec names ([ADR 0028](docs/adr/0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)) (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Action**:
An effect that changes the world, such as opening a draft PR. Each action has a class,
and says how it is reverted when its case is cancelled and released when its case ends (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Source**:
The part of the world that starts work: it turns events into cases, each event recorded as the `case-opened` fact it causes ([ADR 0047](docs/adr/0047-a-world-event-opens-a-case.md)).
_Avoid_: trigger, cron.

**Class**:
Who must authorize an action, such as the User's yes. The installation names its classes;
telar enforces them (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Revert**:
Undoing an action because its case was cancelled (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: undo.

**Release**:
Cleaning up after an action when its case ends, however it ends (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**World**:
Everything outside telar that an installation acts on and reads: its actions and checks.
Each installation programs its own (User, 2026-11-27, [ADR 0007](docs/adr/0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md)).
_Avoid_: None recorded.

**Trail**:
The append-only record of everything that happened. It is the only state (User, 2026-11-27, [ADR 0007](docs/adr/0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md)).
_Avoid_: None recorded.

**Version**:
One state of an installation's spec, named by its content, in two parts. The cases
part (protocols, classes, schemas, effects) versions cases: every fact carries it, and a case ends on
the version it started on unless a migration moves it. The roster part (who holds seats, caps)
applies to every case at once (User, 2026-11-27, [ADR 0009](docs/adr/0009-a-version-has-a-cases-part-and-a-roster-part.md)).
_Avoid_: None recorded.

**Schema**:
The type of what an installation works with: a protocol's case data, a debt's answer, an
effect's input and output, a measure. Part of the spec as data (User, 2026-11-27, [ADR 0010](docs/adr/0010-the-spec-is-data-with-no-expression-language.md)).
_Avoid_: None recorded.

**Migration**:
The move of open cases from the previous version to the next: each old state to a
new one and each case's data to its new shape. It is total or refused, and it goes once no case is
left to move (User, 2026-11-27, [ADR 0008](docs/adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)).
_Avoid_: None recorded.

**Adoption**:
Making a version govern new cases, an action of the class that governs the
installation. Reverting it sends new cases back to the previous version (User, 2026-11-27, [ADR 0008](docs/adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)).
_Avoid_: None recorded.

**Ref**:
A claim on the trail that something exists elsewhere, such as a URL, a commit, a pull request, a case, a fact or a path. telar validates its shape only, and never checks, stores or reads what it names. When something must exist, a check asks the world (User, 2026-11-30, W70 revised by W71 H, [ADR 0051](docs/adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).
_Avoid_: blob, attachment, artifact.

## std

Good defaults built on the core. An installation may use them, change them or write its own.

**Verdict**:
An answer from a fixed set, such as keep, change or rethink (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Reading**:
One role's blind judgment of a result, as a child case whose seat has a blind view (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

**Plan**:
A spec and its tickets from a grilling. Each ticket becomes a case that starts when its
blockers have closed (User, 2026-11-27, [ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
_Avoid_: None recorded.

## The binary

Words of the `telar` binary and its host. They name places and processes on one machine, so the core does not use them.

**Instance**:
One installation running on one machine under the name its configuration gives. It has its own config, share, state and cache folders, and one trail (User, 2026-11-30, [ADR 0051](docs/adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).
_Avoid_: installation (that is the spec the instance runs), team.

**Home Repo**:
A person's own repository of context. It holds `telar.config.ts` and `telar.lock` beside the person's instructions, docs and skills. telar reads it and never writes its instructions (User, 2026-11-30, [ADR 0051](docs/adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).
_Avoid_: team configuration, config repo.

**Granted root**:
A folder under an instance's state that telar grants to the installation and its runners. The `process` and `files` powers may work inside it. What the installation keeps there, such as worktrees, is the installation's (User, 2026-11-30, [ADR 0051](docs/adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).
_Avoid_: workspace (an installation's word).

## Installation words

The User assigned host, desk, factory, lane, turn, runtime, human, and User to
installations on 2026-11-27 ([ADR 0006](docs/adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)). Guild defines the ones it uses.
