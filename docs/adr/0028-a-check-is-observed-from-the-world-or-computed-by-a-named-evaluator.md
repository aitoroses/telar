# A check is observed from the world or computed by a named evaluator

## Status

Accepted.

2026-11-28 · [telar#53](https://github.com/aitoroses/telar/issues/53) (T7a); [ADR 0010](0010-the-spec-is-data-with-no-expression-language.md), [ADR 0012](0012-std-is-user-land-and-that-is-checked.md), [ADR 0023](0023-an-installation-extends-a-scenario-run-through-a-stdio-hook.md), [ADR 0024](0024-replay-and-live-share-one-evidence-reducer.md).

A judgment's ladder stops when a confidence reaches a threshold. That is a comparison, and [ADR 0010](0010-the-spec-is-data-with-no-expression-language.md) says comparisons are named checks. Until now every check was observed: the world reported it. A comparison has no world to report it. The engine has the arguments and needs a function.

On 2026-11-28 the maintainer, running the T7a build on the User's (Aitor) handover, chose that a check is one of two kinds, and that the spec names which.

- **Observed** is the check as it was: a world event gives its evidence.
- **Computed** names an evaluator in the spec (`checks[id].evaluator`). A registered function takes the check's arguments, validated against its `input` schema, and says whether it holds. A world event for a computed check is refused.
- **The kind is decided once, at admission.** An evaluator id shaped `namespace/name/version` is a std evaluator, which registers at the runner boundary like a value validator ([ADR 0026](0026-the-core-validates-values-through-a-seam-std-fills.md)), so the core never names it. An id shaped `namespace.name` is a plugin evaluator, filled through the stdio hook ([ADR 0023](0023-an-installation-extends-a-scenario-run-through-a-stdio-hook.md)). An evaluator no runner registers is reported unsupported, as an unregistered validator is.
- **Replay recomputes std evaluators and trusts plugin ones from the trail.** A std check is evaluated again and must give the same answer. A plugin check is read from the trail when the case listens for its recorded arguments, so a fact for other arguments justifies no step ([ADR 0024](0024-replay-and-live-share-one-evidence-reducer.md)). Live and replay choose steps through one function, so a plugin check with no recorded fact counts as not held on replay. A replay never needs the plugin.

The spec stays data. The evaluator is a name, and its behavior lives in std or in the installation's plugin.
