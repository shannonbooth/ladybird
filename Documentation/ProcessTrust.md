# What the Hub believes of renderers

A renderer or worker process runs arbitrary web content, so it may be compromised. **Hub** is the one authority on
origins, sites and environment settings, and on the IDs of the objects it shares between processes. A message that a
renderer sends Hub says what it is about, and Hub decides what that means from its own records.

## The five classes

Every value that a renderer sends Hub is in exactly one of these classes.

| Class | What it is | What Hub does with it |
| --- | --- | --- |
| **Introduced** | An object the sender just created, such as a document, a navigable or a session history entry | Hub admits it with `WebContentClient::admit_introduced_ids()`, once. What must be unguessable alongside it, such as a child frame's origin nonce, Hub derives from the admitted ID rather than taking it from the sender. |
| **Referenced** | An object the sender hosts, or one it may name | Hub resolves it against the page that sent it, with `hosted_navigable()`, `hosted_environment()` and the like, and drops the message if that page does not host it. Hub looks across the whole process only where the spec lets a document reach other pages, such as `postMessage()` through an opener. |
| **Derived** | An origin, a site, environment settings, a blob URL entry's origin | Hub never reads it. It computes the value from its record of the object that the message names, and the value does not cross IPC. In a struct that goes both ways, Hub overwrites it. |
| **Self-restricting** | A Content Security Policy, sandboxing flags, the target origin of `postMessage()` | Hub accepts it, because it restricts only the sender. The code says why at each place that takes one. |
| **Continuation** | An answer to something Hub asked, or a request to resume something Hub paused | It names a pending record that Hub issued, and Hub uses that record's parameters, not the message's. |

## When a check fails

- Hub calls `did_misbehave()`, which ends the sender, only when the check depends on nothing but what the sender
  itself did: the namespace of its IDs, the messages it sent before, the syntax of what it sent.
- Hub drops the message when its own state may have changed under an honest sender, such as a navigation that
  committed, history that was pruned or a document that moved to another process.
- Hub silently replaces only Derived values.

## How this is enforced

- The endpoints that renderers send Hub are marked `[UntrustedSender]` in their `.ipc` files, and those whose answers
  renderers give are marked `[UntrustedReceiver]`. Their messages decode as claims: an opaque origin loses its type and
  precursor, and a blob URL entry gets a new opaque origin that is same origin with nothing. A handler that still reads
  a Derived value from a renderer then fails closed rather than open.
- A renderer allocates the IDs of what it introduces from a namespace of its own, in order, so Hub can tell an ID it
  introduces from one it reuses.

## Known gaps

- A `URL::URL` is a claim too, as its origin follows from its scheme, host and port. Each handler checks the URLs it
  reads against Hub's records.
- Endpoints that both Hub and renderers send, such as `ServiceWorkerFetchClient`, and messages that Rust decodes, still
  decode in full ([#15205](https://github.com/LadybirdBrowser/ladybird/issues/15205)).
