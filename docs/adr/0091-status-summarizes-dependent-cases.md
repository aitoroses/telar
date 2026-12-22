# ADR 0091: Status summarizes dependent cases

## Status

Accepted. 2026-12-15, user decision. Amends [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and [ADR 0066](0066-each-noun-has-a-list-a-describe-and-a-story-rendered-from-one-versioned-document.md).

## Context

A chain of dependent cases can fill a terminal even when nobody is waiting for capacity. A shared prerequisite can also appear on several paths. Counting paths overstates the number of cases waiting.

## Decision

The default text of `telar status` and its watch mode count cases with the same set of outstanding prerequisites together. Keep each action, incident and other kind of wait visible. Summarize idle cases and offer `--all-cases` for the complete text. The existing `--all` selects instances independently.

Keep the structured case references from the same observation that produces each waiting reason. Never infer a relationship from a title, an installation's fields or a formatted string. Group only within one instance. If the references do not lead to an unambiguous set of visible prerequisites, show the individual waits.

## Consequences

When several idle cases appear as a count, their titles disappear. Show the idle case at the end of a dependency chain with its title and state, even for one dependent. A state of idle identifies the absence of a current action. It says nothing about whether an operator may close the case. Keep any recorded activity visible until the working seat and its turn cease to agree on the case.

The complete text retains the field coverage of ADR 0066. The shorter text is a projection of the same document. Its counts are derived from rows. The presentation references stay out of `telar.status/2`. JSON, checks, scheduling, trail data and surface plugins are unchanged.
