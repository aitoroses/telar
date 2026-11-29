# JavaScript plugins require Effect, and stdio stays free

## Status

Accepted.

2026-11-27 · [telar-proto#25](https://github.com/aitoroses/telar-proto/issues/25) and [telar-proto#5](https://github.com/aitoroses/telar-proto/issues/5).

On 2026-11-27 the User (Aitor) chose that plugins written in JavaScript for the embedded engine must use Effect, over leaving their style free. Agents write most plugins, and Effect gives them stronger types and safer effects. Plugins import Effect by subpath only: 80 KB, against 354 KB with the barrel import.

A plugin that does not want Effect, or is not written in JavaScript, uses stdio: line-delimited JSON over a process's standard input and output, in any language. It is started lazily and kept alive while the installation's process lives. stdio is the free way in, so the Effect requirement never locks a language out.
