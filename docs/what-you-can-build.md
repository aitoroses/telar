# What you can build with telar

This guide illustrates how to use telar with sketches of possible installations.

telar runs cases: pieces of work, each with one outcome, that move through the steps of a protocol
as their needs hold. Everything below is built from those words (see [GLOSSARY.md](../GLOSSARY.md)),
so every pattern here is something your installation can write, change or replace. telar's std
package ships some of them as defaults, and std uses only the public API, the same API your plugins
use.

The code sketches show the shape of each idea. They are not the final API.

## The three needs

A step moves a case when its needs hold. telar knows three kinds of need:

- **Check**: an effect reads the world and returns evidence, such as "CI is green on this head".
- **Answer**: a debt is paid with an answer of a declared shape, by whoever holds a seat for the
  role: a person, an agent or a program.
- **Authorization**: a class gives its yes, such as "a maintainer approves the merge".

Each pattern below combines these three. Why there are only three: [ADR 0011](adr/0011-the-core-knows-three-kinds-of-need.md)
and [ADR 0012](adr/0012-std-is-user-land-and-that-is-checked.md).

## Judgment: a closed question with a ladder of seats

A judgment is an answer whose shape is one option from a fixed list. Each option comes with a
one-line description, because option names alone change the answers a model gives.

```ts
const split = judgment({
  id: "split",
  version: 3,
  question: "Can this change be reviewed as one?",
  options: {
    one: "Cohesive: splitting it would leave broken intermediate states",
    split: "At least two changes can ship separately",
  },
  input: Schema.Struct({ design: Schema.String, diffSummary: Schema.String }),
});
```

A ladder decides who answers. The cheapest seat goes first, and an answer under its threshold moves
the debt to the next seat:

```ts
judgments: {
  split: ladder([
    seat("classifier", { above: 0.8 }), // a small decision model: milliseconds, fractions of a cent
    seat("architect", { above: 0.7 }), // a strong model
    seat("owner"), // a person
  ]),
}
```

Every answer is a fact: the question and its version, a hash of the input, the seat, the option, its
probability and its cost. When a higher seat or a person later overrides an answer, that override is
the truth for that case. A query over these facts gives each question's accuracy above its
threshold, so a prompt is improved with evidence, not by feel.

The ladder is one policy. Majority votes, agreement between two seats, or a cost-aware ladder are
plugins with the same contract.

## Other kinds of answer

The same mechanism gives other shapes:

- **score**: a grade from 1 to 5 with a reason, to follow design quality over time;
- **ranking**: order N proposals by value;
- **vote**: N seats and a rule (majority, unanimity, veto);
- **auction**: seats bid cost and time to take a piece of work;
- **estimate**: a number with an interval, compared later with the real value.

## Reactions: automations that route events

A case can start from a world event, a schedule or a condition on a query. A reaction is a protocol
that does three things when it fires: it classifies with a judgment, routes the result, and keeps a
dedupe key and a bound. A source plugin (GitHub, CI, a chat, a cron) turns each event into a typed
fact at the boundary.

```text
source: ci.run.completed {repo, branch, sha, conclusion, failedJobs, logExcerpt}
reaction "ci-red-on-main"   when branch = main and conclusion = failure
  dedupe (repo, sha)        at most one open case per commit
  1. judgment "classify"
       flaky            the same head passed before          → rerun once, on the current head
       our-break        a change of ours broke it            → open a fix case for the project's owner
       infra            runner, network or machine failure   → a case for the role that runs machines
       upstream-outage  an outside service is down           → wait for recovery, then rerun
```

Each firing is a case, so it can be traced (why it was routed that way, and by whom), it is bounded
(no rerun loops), and it can be measured (how often "flaky" was right).

Other reactions built the same way:

- **Design triage.** A new feature request is classified by complexity, and each class starts a
  different protocol: a small fix goes to a short protocol, a feature to the full one, and an
  architectural change to one with a design review first.
- **A first review pass on a pull request.** A cheap seat reads the diff and classifies its risk.
  Low risk gets one review; high risk gets the full set of blind readings.
- **Issue and message triage.** Incoming issues or chat messages are classified and turned into
  cases for the right role, or ignored, with the reason kept.

## Alerts

An alert is a reaction whose trigger is a condition on a named query, such as "cost per merged
change rose 30 % this week" or "the classifier's accuracy fell under 90 %". When it fires it opens
one case for the role that owns it. While that case is open, the alert does not fire again.

## Programmable approvals

An action's authorization is a class, and a class names who may pay it: an owner, a program, or a
person pressing "approve" in a user interface. Moving an approval from a person to a program, or
back, is a configuration change, not a code change. See [Actions](reference/actions.md) for action
declarations, grants, and built-in std actions.

## Seen in production

"Released" and "working in production" are different states. The need between them is met either
by a program (a version endpoint, a health check, a log query) or by an agent's judgment that ran
the checks and brings back evidence.

## Measures, queries and views

Every fact is typed and stored in the append-only trail (see [Trail](reference/trail.md) for the
`telar.trail/1` tables and fact kinds, and [Queries](reference/queries.md) for built-in std queries
and `defineQuery`). Measures (cost, tokens,
durations, review findings, check results) are read by named queries over those facts, with fixed
dimensions: case, project, role, seat, model, account and spec version. So questions like "which
model's changes need the fewest review rounds?" or "does the new protocol version reach production
sooner?" are one query each. A view is a query plus a chart kind, and any user interface can render
it.

## Changing a running installation

An installation's spec is versioned by its content. Open cases end on the version they started on.
A candidate version can replay real cases and be compared with the current one on its measures
before it is adopted, and adopting it can be reverted. An installation can improve itself this way,
with evidence ([ADR 0008](adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)).

## Whole installations

Putting the patterns together:

- **A software factory.** Conversations with the people it serves, cases that go from order to
  production, blind readings, health rounds that keep each codebase near its ideal, and reactions
  that triage CI and incoming work.
- **One person's desk.** A single seat of a person, a few protocols and reminders.
- **A factory of factories.** An installation whose cases create and govern other installations.

Each installation has its own roles, protocols, world and configuration. telar knows none of them.
