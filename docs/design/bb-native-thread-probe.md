# Can a bb thread show work started by telar?

2026-12-13 · [#544](https://github.com/aitoroses/telar/issues/544) · [ADR 0086](../adr/0086-attach-opens-the-existing-conversation-in-the-chosen-interface.md)

**A bb provider bridge can record external turns in a native thread.** The built-in ACP provider alone did not recover them in the thread history. Neither result proves the full user experience.

## What ran

An isolated bb 0.52.0 server and its local daemon ran a disposable project. The initial telar build from `25283b14` used the installation from its live-seat tests with a deterministic ACP runtime and a scripted native resume command. Both read one fixture session. No model or real installation took part.

With bb's built-in ACP provider, a prompt from the thread used `telar attach` and the next terminal interaction saw it. On reconnect the fixture emitted earlier user and assistant messages during `session/load`. The next reply knew those messages, but the bb thread log omitted the external turns.

A second probe used a local bb provider bridge with version 3 of the `thread/delta` grammar. It followed the fixture transcript and emitted external input and assistant items. It used the existing terminal attach process for each new chat request. This tests the bb event path independently of the future surface port.

An initial handoff hit a filesystem watcher error. After freeing local watcher capacity, the full bridge sequence passed on both modes with the unchanged telar 6.41.2 binary from `9cea5071`. The first terminal handoff ran between passes. In a second run, the host stayed up from step 4 through the final reply and shut down cleanly. The fixture never forced two simultaneous writers.

## What the thread recorded

Repeat the sequence with `live` and `turn`. Start an isolated instance, run one host pass, then create the bb thread with a fixture-only connection message. That message does no model work.

| Step | Action | Observable result |
| --- | --- | --- |
| 1 | Load the earlier host turn into the thread. | The first background reply is present. |
| 2 | Send through the bb thread. | The resume command sees the earlier host turn. |
| 3 | Attach from a terminal and send another marker. | The terminal sees the bb marker. The bridge adds the terminal exchange. |
| 4 | Run the next host pass while the thread stays open. | The case closes and the bridge adds the second background exchange. |
| 5 | Stop the bb provider and use the terminal again. | The session advances with the provider offline. |
| 6 | Send from the same bb thread. | The bridge catches up on resume. The reply sees the offline exchange. |

In each run the fixture saw one session creation, two host prompts and four native resumes. The JSON event log from `bb thread log --all --json` for one thread contained all four external inputs as user items and all six replies once, in reply order, excluding the connection message. Catching up only after the new reply put the last two replies in the wrong order. Catching up on provider resume fixed reply order.

## Can bb create the first thread without a message?

On 2026-12-14 an isolated bb 0.52.0 server ran a second test with a disposable project and a registered provider. The provider reported each `turn/start` and the text it received back to the test thread. It never invoked a model. The plugin called `bb.sdk.threads.spawn` three times with the same project, host, provider and model, varying only the initial input.

| Initial input | Result |
| --- | --- |
| `input: []` | HTTP 400, `input must contain at least one entry`. No thread was created. |
| `prompt: ""` | bb created a thread and dispatched `turn/start` with an empty string. |
| `prompt: "Control message"` | bb created a thread and dispatched `turn/start` with the control text. |

For each created id, the plugin called `bb.sdk.threads.open({ threadId, file: null })` twice. Both calls reported delivery. The project still had two threads. `bb thread log <id> --all --json` showed the provider's report for each. Delivery alone cannot verify which thread a user sees.

[ADR 0087](../adr/0087-native-conversation-surface-contract.md) requires opening a conversation without a prompt. An empty prompt still starts a bb turn. To verify a future client, start with a seat that has history and no bb thread. Open it twice and check for one visible thread, both sides of the history in order, a ready composer and zero new prompts or model work.

## What remains unproved

The compact bb log omitted external user text and displayed the returning user's request before the offline reply. The test read events through bb's CLI. It did not verify the sidebar, composer, message order on screen or opening a thread without a synthetic first message. The fixture used a scripted terminal and a local transcript. It did not test Rex itself, real adapter history, cost reconciliation, overlapping interventions or disconnect recovery during a write. The acceptance check must exercise these paths with the shipped binaries.
