# Omnibar providers

A provider is a tool that adds rows to the omnibar's launcher. It is found
and reached as every tool is (`docs/controls.md`): a manifest under
`springchick/controls/` in the XDG data directories, a socket of its own,
lines of JSON. It needs none of springchick's code and no part in its
build. What makes a tool a provider is a `[search]` table in its manifest
and two calls it answers, `query` and `pick`.

A provider is sent what is typed in the launcher, as it is typed. That is
more than a drawer's tool hears, and "Who is asked" below says what limits
it.

## The manifest

```toml
id = "no.azf.fjordxy.apps"
name = "Apps"
socket = "fjordxy-apps.sock"

[search]
group = "install"        # the label over its rows
min = 2                  # the shortest query it is sent; 2 unless said, 1 at least
```

`group` is 1 to 16 characters, and is lowercased. Without one, or with one
that can't be read, the label is the manifest's short name. A label the
omnibar has for its own rows (`apps`, `web`, `recent`, `results` and the
rest) or one another provider already has is not given: the tool's short
name stands in, and its id if that is taken too. A `[search]` that isn't a
table leaves the tool a plain drawer.

A provider may have a drawer as well. One that has none answers `subscribe`
with a model that is `absent` and `unlisted`, which keeps it out of the
omnibar's drawer rows.

## `query`

```
→ {"id":12,"call":"query","args":{"seq":7,"text":"firef","limit":3}}
← {"id":12,"ok":null}
← {"event":"results","seq":7,"rows":[
     {"id":"pkg:firefox","name":"Install Firefox","meta":"nixpkgs · 133.0","verb":"install"},
     {"id":"pkg:firefox-esr","name":"Install Firefox ESR","meta":"nixpkgs · 128.5","verb":"install"}
   ]}
```

`seq` is the shell's counter on this connection and only goes up. `text` is
what was typed, trimmed. `limit` is how many rows the shell keeps. The reply
only says the query was taken: the rows come as a `results` event, to the
client that asked and to no other.

A tool may send `results` for one `seq` more than once, the fast rows first.
Each replaces that tool's rows whole. `"more": true` says another is coming,
and all the shell does with it is wait longer. No rows is `"rows": []`, or
nothing at all.

| field | | |
|---|---|---|
| `id` | required | The tool's own, at most 256 bytes. It comes back in `pick`. |
| `name` | required | The row's text, cut to 80 characters. |
| `meta` | optional | The dim text at the row's end, cut to 60. |
| `verb` | optional | What Enter does, as the ledger says it: `install`. Cut to 16; `run` when there is none. |
| `note` | optional | A line in the ledger under that, cut to 160. |
| `confirm` | optional | `true`: Enter has to be pressed twice. |

All of it is cleaned before it is drawn: no control characters, no
direction overrides. A row with no `id`, or no `name`, is dropped. An `id`
has to mean something to the tool only until the next `query`.

There is no call to cancel. A newer `query` takes the place of every older
one on that connection, and the tool need not answer those. When there is
nothing to ask any more (the sheet closed, the field went under `min`, the
mode changed) the shell sends a `query` with an empty `text` and a `limit`
of 0, and the tool stops and sends nothing. The shell drops `results` whose
`seq` isn't the last it sent, so a tool that ignores all this is still
right, and only wasteful.

## `pick`

```
→ {"id":14,"call":"pick","args":{"id":"pkg:firefox","text":"firef"}}
← {"id":14,"ok":null}
```

Enter on a provider's row closes the sheet and sends the row's `id` back,
with the `text` it answered for a tool that keeps nothing between the two
calls. What the row means is the tool's alone: the shell runs nothing.

The reply can ask one thing of the shell. `{"ok":{"then":"drawer"}}` opens
the tool's drawer, which is where a long job shows how it goes. Over a
fullscreen app there is no rail to hang a drawer by, and a notice says
`Apps wants to show its drawer` in its place. Anything else in `ok` is
ignored. The omnibar has no row that waits or spins: a tool that does
something quick says so in a desktop notification if it wants to.

## When a provider is asked

- In the launcher only. Not in the overview, a rename, the notices, attach
  or hosts, and not while the session is locked.
- Not for an empty field, and not for text shorter than its `min`.
- 150 ms after the last edit (`sc_omnibar::provider::DEBOUNCE`). Every edit
  drops the providers' rows at once, so a row on screen always answers the
  text beside it.
- A tool is connected to the first time there is something to ask it, which
  is what starts one systemd has a socket for.

Rows that come more than 2 s after the query are dropped: a list that
changes long after the typing stopped is worse than a missing row.

## Where the rows go

Under the omnibar's own rows, never among or above them, each provider's
under its own label. The omnibar's own rows are found and cut as they are
with no provider. Up to 3 rows are kept from one provider and 6 from all of
them (`sc_omnibar::PROVIDED`, `PROVIDED_ALL`). Providers come in the order
of `[omnibar] providers` when that is a list, and by id otherwise.

## What goes wrong

| what happens | what the shell does |
|---|---|
| `query` is answered `method_not_found` | The tool isn't asked again on this connection. Logged once. |
| `query` is answered another error | Nothing is shown. Logged at debug. |
| No `results` within 2 s | Rows that come later are dropped. |
| The socket is gone | No rows from that tool. It is tried again, less and less often, while there is something to ask. |
| `pick` is answered `unknown_row` | A notice: `Apps: that result is gone`. |
| `pick` is answered another error | A notice with the tool's name and the error's `message`. |
| `pick` isn't answered in 5 s | A notice: `Apps didn't answer`. |

The notices are kept, so they are in the omnibar's notices afterwards.

## Who is asked

A provider is sent every query typed in the launcher, as it is typed,
and it runs as you. Anything that can write a manifest into an XDG data
directory can be one: a package, or any program running as you. Such a
program can already do worse, but this is a quiet way to read what is
typed.

- `[omnibar] providers` in the configuration is `"all"`, `"none"` or a list
  of tool ids, which are then the only ones asked. A value that can't be
  read asks nobody.
- The first time a tool is sent a query the shell says so, once, in a
  notice that is kept: `Apps now adds results to the omnibar`. The ids it
  has said are in `state.toml`.
- Only the launcher's text goes to a provider. What is typed into a
  drawer's prompt goes to that drawer's tool, as before.
- A provider's text is cleaned and cut, its rows are few and under its own
  label, and it can't take a label of the omnibar's. It can't make the
  shell run anything.

It can't be kept from lying in a row's text. `Install Firefox` is the
tool's claim, and the label over it is all that says who is speaking.

## Writing one

In Rust, `sc_controls_server::Tool` has three methods for it. `searches`
says the tool answers at all; `query` is handed an `Asker`, which the tool
answers through from any thread when it is ready, and `pick` returns what
the shell is to do next:

```rust
fn searches(&self) -> bool { true }
fn query(&self, asker: Asker, text: &str, limit: usize) { /* asker.results(rows, more) */ }
fn pick(&self, id: &str, text: &str) -> Result<Option<Then>, Error> { Ok(None) }
```

`asker.current()` is false once a newer query has come, for a tool that
wants to stop early.

`crates/sc-controls/examples/hello-provider.py` is a provider with none of
this code: it offers to shout what is typed, and does so in a desktop
notification. Its manifest is in the comment at its top.

From a terminal, `sc-controls` asks a provider what the omnibar would:

```bash
sc-controls shout search hello          # the rows, one a line: ID  NAME  META
sc-controls shout search hello --json
sc-controls shout pick 'HELLO!'         # prints "then: drawer" when that is the answer
```

## Not built yet

A `keyword` and `always = false` in `[search]`, for a provider that is
asked only when its word is typed first. Both keys are ignored today.
