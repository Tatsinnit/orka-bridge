# Discovering Orka through Bridge

Status: proposed engineering direction

Bridge already has the core activation loop: a person can describe a job, set
up a local Orka workspace, run the job, inspect a reviewed result and keep the
checked instructions as an agent. The next discovery work should make useful
outcomes easy to find before asking people to understand agents, tools or
Kubernetes.

This document defines that discovery loop. It carries the first-run and
edit-and-test goals in the [Bridge roadmap](happy-path.md) into the implemented
job-first flow; the roadmap's original stage statuses and mockups are historical.
It is not a proposal for a remote template marketplace, hosted execution or
automatic import of third-party agent files.

## Problem

The current app has two useful but separate sets of starters:

- `app/src/setup/Welcome.tsx` offers three complete first jobs. Choosing one
  fills the editable job field and the existing first-job flow takes over.
- `app/src/home/Home.tsx` offers five Navigator messages. Depending on the
  message, the Navigator can propose a Task or Agent that requires confirmation,
  or return an explanation that creates nothing.

Both lists are hard-coded at their rendering surface. They have no stable
identity, shared content contract, provenance or public representation. A web
page cannot point Bridge at a known starter, and a person cannot browse more
examples without first knowing what to ask. The bundled `web-reader` proves an
execution mechanism, but one example does not communicate the range of jobs
that Orka can perform.

The first screen is already a strong setup funnel. The missing layer is a
small, trustworthy catalog of outcomes that can feed that funnel.

## Goal

Make this path obvious and repeatable:

1. Find a concrete job that looks useful.
2. Inspect what it will do, what it can use and what will count as evidence.
3. Edit it before anything is saved or run.
4. Run it through the existing Orka path.
5. Read the answer, tool evidence and review.
6. Keep a successful result as an agent.
7. Later, share the checked agent and its test without making it run on open.

The product should introduce Orka through a result, then reveal the Agent,
Task, Tool and test concepts as the person needs them.

## Non-goals

- A community marketplace in the first version.
- Downloading live starter prompts into the app.
- Running a starter, importing files or connecting a credential from a link.
- Claiming that a scripted browser preview ran Orka, a model or a test.
- Expanding the current public preview support boundary for remote Send.
- Adding product analytics without a separate privacy decision.

## Principles

### Outcomes before primitives

Starter titles describe work, such as "Check the current Kubernetes release",
not an Orka resource or tool. Details may explain that the result came from an
Agent using `web_fetch` and was checked by a test.

### Evidence is part of the promise

Every starter says what a qualified successful run is intended to demonstrate.
Intended capabilities and proof are not evidence of a live run. In Bridge,
evidence comes from the existing native run and review boundaries. External
pages label rendered output as an example.

### Curated and bundled first

The app resolves only starters shipped in that build. Catalog changes receive
normal code review and release verification. There is no remote catalog fetch,
remote prompt update or server-selected replacement.

### Selection is not consent to run

Choosing a starter fills an editable prompt or opens a preview without
contacting AI. In Home this is a deliberate change from today's direct-send
buttons: selection fills and focuses the composer, and only the existing Send
action contacts the AI connection for the current place. Reuse the existing
**runs on** and **thinks with** presentation, but source it from the current
route rather than the last answer: on this computer it names the selected
provider and model; on a cluster it names the cluster, chosen AI connection and
model. Before a cluster Send, native code resolves the model again for the exact
target and provider IDs the request will use. Before a local Send, it resolves
the current native AI connection and model again. If either route is unreadable
or differs from the disclosure, Bridge invalidates it and keeps Send unavailable
until the current destination is shown. Before Send on this computer, the UI
also discloses that saved agent names and descriptions are included as Navigator
context. They are not included for a cluster. When the Navigator cannot send,
starters are not shown as actionable; the existing unavailable or recovery
state remains in their place.

Welcome has a different existing consent boundary. **Save job and set up**
stores the editable text and starts setup. The person's **Connect the AI**
action sends that saved job to the chosen provider and, once the workspace is
ready, starts the first run automatically. There is no separate initial **Run**
confirmation. Creating a Task or Agent from a Home card, running again and
keeping a result remain explicit actions. No link skips these boundaries.

### Capabilities stay finite

The initial catalog uses only capabilities supported by the shipped workspace.
For the current preview that means short model-only jobs and jobs using
`web_fetch`. A capability label is descriptive, not an authorization boundary:
effective tools come from the validated proposal or saved Agent. For a first
job, the model currently drafts those tools and the check, so the label remains
a qualification expectation until that draft is compared with the catalog.
Declaring `web_fetch` also does not constrain network destinations. A starter
must not imply that Bridge can schedule work, monitor a repository, modify
source code or configure a cluster unless that path is implemented and
verified.

## Starter catalog

Create one repository-owned catalog and derive Welcome, Home and public starter
metadata from it. A small TypeScript module under `app/src/starters/` is enough
for the first implementation. Do not introduce a service or database.

A record needs a stable identity, explicit entry points and source metadata for
every network-capable starter:

```ts
type StarterSource =
  | { kind: 'fixed'; urls: readonly [string, ...string[]] }
  | { kind: 'person-supplied' };

type FirstJob<Expected> = { prompt: string; expectedDraft: Expected };

type StarterDefinition = {
  id: string;
  revision: number;
  title: string;
  summary: string;
  outcome: string;
  proof: string;
  navigator?: {
    message: string;
    expected: 'task' | 'agent' | 'explanation';
  };
} & (
  | {
      capabilities: readonly ['model'];
      source?: never;
      firstJob?: FirstJob<{
        tools: readonly [];
        check: { kind: 'contains'; value: string };
      }>;
    }
  | {
      capabilities: readonly ['model', 'web_fetch'];
      source: StarterSource;
      firstJob?: FirstJob<{
        tools: readonly ['web_fetch'];
        check: { kind: 'toolCalled'; tool: 'web_fetch' };
      }>;
    }
);
```

The exact field names may change during implementation, but these properties
are required:

- `id` is a permanent lowercase kebab-case name. An ID is never reused for a
  different outcome.
- `revision` changes when the prompt, expected execution, source, action or
  proof promise changes materially.
- `title` and `summary` are outcome-oriented and suitable for both the app and
  an indexable public page.
- `outcome` says what the person receives.
- `proof` says what Bridge can actually check or display after a run.
- `capabilities` is a closed descriptive list, not arbitrary tool configuration
  or execution authority.
- `source` distinguishes exact public URLs bundled into a curated job from a
  source the person will supply later. Fixed URLs support disclosure and
  qualification; they are not a network allow-list unless the execution layer
  separately enforces one. A person-supplied source must be concrete and its
  scheme, URL and host disclosed before execution, not guessed from catalog
  metadata. It is required whenever `capabilities` contains `web_fetch` and
  absent for model-only starters; a fixed-source list cannot be empty.
- `firstJob.expectedDraft` is the catalog-owned, machine-readable tool and check
  requirement used for exact comparison with the validated model draft.
  Human-readable `capabilities` and `proof` fields never become enforcement
  policy. The expected tools and check are type-coupled to the declared
  capability set.
- `firstJob` and `navigator` are separate because those surfaces have different
  admission and confirmation semantics. A definition appears only where it has
  a matching entry point.

The catalog must not contain credentials, private URLs, model-specific secrets
or remote code. Prompts must fit the existing first-job and Navigator limits.

For `firstJob`, `capabilities`, `proof` and fixed-source metadata describe the
qualified expectation, not authority the catalog has today. On the first
uncached draft for a prompt, the selected model chooses the agent instructions,
tools and check; exact-prompt reruns may reuse that draft. The current native
path validates the shape but does not compare the semantic choices with a
starter. Until that comparison exists, Welcome and public copy describe what an
observed run actually used and checked, not what the starter guarantees in
advance.

Before first-job metadata is presented as a guarantee, Bridge must retain the
starter ID and revision and compare an unchanged prompt's validated draft
with `expectedDraft` before starting the automatic run. A matching tool set and
check continue through the existing flow. A broader or different tool set, or a
weaker or incompatible check, does not run as that starter: Bridge explains the
mismatch and returns the original job to the editable field. Instructions
remain model-drafted text, so result copy describes only the instructions and
behavior actually observed. Editing the prompt clears the catalog association
and makes it an ordinary first job.

Even after draft comparison, source metadata remains disclosure and release
qualification rather than proof of the destination actually contacted. It
cannot become a runtime guarantee until Orka enforces the destination policy
and returns structured evidence that Bridge retains.

## Starter quality bar

The initial catalog should contain five to eight starters, not dozens. Each one
must meet all of these conditions:

- The request is complete for its entry point. A runnable first job or Task
  names its subject, source and output format. An Agent-creation starter may
  deliberately require a source in each later Task, but says so in its outcome
  instead of asking the Navigator to invent one.
- It normally finishes quickly with the supported model and tools.
- Any fixed source is public, small, stable and served by a long-lived host.
- A person-supplied source is shown back with its exact URL and parsed scheme and
  host before a run. It remains non-runnable until controlled tests verify that
  the shipped execution path rejects private, loopback and link-local
  destinations after resolution and every redirect, and refuses or clearly
  warns about credential-bearing URL components. This is qualification of the
  bundled Orka version, not a claim that upstream lacks these protections.
  Unlike a fixed catalog source, it does not receive release-time ownership or
  stability qualification.
- The requested output is bounded and easy to inspect.
- The title remains useful when detached from Bridge marketing copy.
- The proof statement is no stronger than the test and observed tool evidence.
- Failure leaves an understandable recovery action.
- The prompt works without hidden state from a previous conversation.

The existing RFC summary, Kubernetes stable-version lookup and notes-to-tasks
jobs are appropriate seeds. Candidates should add distinct outcomes rather
than superficial prompt variations, for example comparing two named public
documents or extracting dated changes from a small release page.

### Network content and proof

Orka already implements much of the person-supplied source bar. In the reviewed
[upstream implementation](https://github.com/orka-agents/orka/blob/e2bdf67e78984e765706d3de3710e7af2de4dece/internal/tools/web_fetch.go),
`web_fetch` rejects URL userinfo, validates redirect URLs with a five-request
redirect-chain limit, limits body reads to 5 MiB and sets a 60-second timeout.
Its [public-endpoint dialer](https://github.com/orka-agents/orka/blob/e2bdf67e78984e765706d3de3710e7af2de4dece/internal/tokenexchange/exchange.go)
resolves the host, rejects non-public addresses and dials the validated public
addresses directly, including on redirected connections. The remaining Bridge
work is controlled qualification against the exact Orka version bundled in its
workspace image. Upstream source inspection alone does not qualify that image;
a bounded body read also does not prove that the complete response was read.

Fetched content is attacker-controlled model input, not trusted authority. It
can contain instructions the model follows. Before a fixed-source starter
ships, qualification must cover its declared HTTPS URL, direct plain HTTP,
HTTPS-to-HTTP and cross-origin redirects, the final host and resolved addresses,
DNS changes between validation and connection, non-success status codes,
response type, body limits and `max_chars` truncation, timeout behavior and
ownership of the destination. Private, loopback and link-local destinations,
oversized responses and redirect loops need controlled tests against the
shipped Orka `web_fetch` implementation.

Source metadata does not stop the model from requesting another address. A
fetched page can induce a later request that puts earlier text in a query or
sends it to another host. Catalog prompts therefore contain no private text,
and the run UI discloses both the expected or person-supplied hosts and that
fetched content can lead the model to request other addresses. It also says
which AI connection receives the prompt and fetched content. A changed or
compromised public page can still mislead a model, so release qualification must
not treat a long-lived host as a trust guarantee.

Restrictions that `web_fetch` cannot enforce, such as a destination or redirect
policy required by a starter, should be raised as generic Orka tool
capabilities rather than implemented as a Bridge-only exception. The generic
destination-policy request is tracked in
[Orka #1904](https://github.com/orka-agents/orka/issues/1904). Until the required
restrictions exist, the starter and public page state the limitation instead
of calling the job bounded or safe by catalog policy.

Proof language follows the evidence Bridge actually retains. In today's
first-job path, the model chooses the check with the first uncached draft.
Afterward, Bridge can say only that Orka reported a completed tool call named
`web_fetch` and, separately, that the drafted text check or model review accepted
the answer. It cannot describe that event as proof that an HTTP request
succeeded, read the complete page, was bound to the named or final URL, reached
an authentic page or independently verified the reported fact. Stronger claims
depend on Orka exposing, and Bridge retaining, structured trusted tool arguments
and results as a generic evidence capability. The client-visible, privacy-aware
executor evidence contract is tracked in
[Orka #1903](https://github.com/orka-agents/orka/issues/1903), related to the
broader [Task evidence record](https://github.com/orka-agents/orka/issues/1162).

## In-app surfaces

### Welcome

Keep the current editable job box and three quick choices. The first catalog
iteration should replace the local array, not redesign Welcome. If more than
three starters are ready, add a secondary browse action that opens a compact
list with title, outcome and capability labels. Choosing one still only fills
the job box.

After **Save job and set up**, the existing native-owned first-job record,
workspace setup, AI connection, run, review and **Keep as an agent** behavior
remain authoritative. Catalog metadata must not create a second execution
path. Connecting AI starts the saved first job automatically when the workspace
is ready; the catalog does not add a separate initial Run confirmation. Until
the draft comparison described above is implemented, capability and proof copy
on this surface remains an expectation before the run and reports only observed
behavior afterward.

### Home

Replace the local Navigator starter array with catalog entries that have a
`navigator` entry point. Choosing one fills the editable composer and performs
no IPC. In the first slice, starters are prefilled text only: no catalog
association survives Send, whether or not the person edited the message. Every
reply is an ordinary Navigator response, equivalent to typing and sending the
text, with the existing Task and Agent card confirmations. Starters appear only
while Send is available; the current gated and old-workspace states continue to
show their recovery actions without starters.

The following match-and-bind behavior belongs to a later draft gate, before
Home presents responses as verified starters; it is not part of the catalog
plus fill-not-send slice. In that later design, editing clears the catalog
association. For an unchanged reply to retain its catalog association, every
security-relevant field promised by that starter must satisfy machine-readable
catalog constraints. That includes the card kind, fixed source, proposed Task
text or Agent instructions where constrained, and effective tools. For an Agent
proposal, compare its proposed fields. For a Task proposal, first resolve the
exact saved Agent and compare its effective tools; an unreadable, ambiguous or
unsupported Agent fails closed. The Task confirmation names those tools and the
execution place. Bind the compared proposal and Agent source digest through
confirmation and recheck them when the person confirms, so an intervening edit
cannot widen the work. An unconstrained field or mismatch makes the response an
ordinary unverified proposal rather than this starter. Bridge shows a **Doesn't
match this starter** notice that names the difference; the person may inspect
and edit the ordinary proposal, or try the starter again. Task and Agent cards
still require explicit confirmation, and an explanation creates nothing. A
person-supplied source starter says that no fixed host is known yet; the exact
URL and parsed scheme and host are shown before the eventual task runs. Catalog
metadata itself never grants a tool or other authority.

### Designer and Overview

No new starter behavior is needed initially. A kept first job already becomes
an ordinary saved agent, carries its checked source and appears in Overview.
That transition is the strongest explanation of what Orka is: useful work
becomes a reusable, testable agent.

## Public discovery pages

Each starter should eventually have one indexable public page generated from,
or checked against, the same catalog revision. A page contains:

- The outcome in its title.
- A realistic input and clearly labeled example output.
- The capabilities used.
- What Bridge checks and what it does not prove.
- A short image or recording of the native result.
- A download path for supported platforms, once release identity is verifiable.
- An **Open in Orka Bridge** action only when safe app links are implemented.

The page should explain Orka after showing the result. Search and social copy
should name the job, not rely on terms such as "agentic platform" that require
prior knowledge.

Public pages are documentation. They do not call the preview backend and do
not present scripted output as a live Orka execution. Example prompts and
output render as escaped inert text under a restrictive content security policy.

A broad public download action must wait for platform-verifiable signing and
notarization. It links over HTTPS to an allow-listed first-party release origin,
names the expected publisher identity and binds integrity or provenance to the
exact immutable artifact. It must not pass through a mutable third-party
redirect. Unsigned invited-preview artifacts may keep their explicit manual
instructions, but starter pages must not normalize bypassing platform warnings
as the public acquisition path.

## Safe app links

App links are a later conversion improvement, not a prerequisite for the
catalog. When implemented, a link carries only a starter ID and revision, for
example conceptually:

```text
orka-bridge://starter/kubernetes-stable-version?revision=1
```

The final URI shape, website host and detailed interaction design remain later
release decisions. At minimum, that design must preserve these properties:

- Native code parses the launch or single-instance arguments with strict size
  and shape limits. The grammar, argument count and aggregate byte limit are
  fixed; unknown or duplicate parameters and noncanonical encodings are
  rejected.
- The ID resolves only against the catalog bundled into that app build.
- Unknown IDs fail closed and offer the public page or a newer Bridge release;
  they never resolve to the nearest prompt.
- A known ID with a different revision is not silently substituted. Bridge
  names the requested and bundled revisions without taking action. An older
  link may offer the bundled current starter as a separate preview choice; a
  newer link offers the public page or a Bridge update.
- The URI contains no prompt, agent file, credential, cluster target, arbitrary
  URL or command.
- Opening a link shows a starter preview. It never saves, connects AI, creates
  resources or runs automatically.
- The person may edit the prompt before choosing the existing save action.
- The same behavior is covered for cold launch and the existing single-instance
  callback.
- The sender and origin are untrusted. A custom-protocol link proves no website
  identity, grants no authority and carries no secret. Raw launch URIs are not
  logged.

The current single-instance callback only shows the app and discards arguments.
Implementing app links therefore requires a native pending-intent owner and a
small typed renderer read, not direct renderer parsing of process arguments.
That owner has fixed capacity, deduplicates or rate-limits repeated links and
does not replace a dirty form, interrupt work or accumulate intents while a
decision is pending. Malformed links do not navigate or take focus where the
platform allows them to be rejected first.
Protocol registration and installer behavior must be verified on both Windows
x64 and Apple-silicon Mac before publishing links.

## Sharing checked agents

Sharing is the later discovery loop. It should build on the saved agent and its
test, not on starter prompts alone. The artifact encoding and detailed UI remain
later design decisions. At minimum, that design must keep an export inspectable
before import and include:

- Agent instructions and declared tools.
- Tests and their supported assertion kinds.
- A format version and source digest.
- Human-readable capability and model assumptions.
- No result presented as current proof on another machine or cluster.

Export includes only the exact enumerated Agent and test source fields. It never
adds credentials, environment or provider configuration, cluster configuration,
local paths, run results, transcripts, logs or Tool resource bodies. Source can
still contain a secret or private endpoint, so Bridge shows the exact bytes and
capability manifest, scans for likely sensitive values and private destinations,
and requires a separate sharing acknowledgement. A scan can warn or refuse a
high-confidence secret, but never claims that an artifact is safe to publish.

Import never runs automatically. Bridge validates the same closed source
formats it uses for local authoring, shows collisions and unsupported tools,
and requires an explicit save followed by an explicit run. A public community
gallery should wait until this import contract, provenance display, moderation
and removal process exist.

A source digest identifies exact canonical bytes; it does not authenticate an
author or origin. Imported content is labeled **Unverified** unless a separate
signature or attestation binds that digest to a verified identity. Prefer one
bounded canonical UTF-8 format rather than an archive. If an archive is chosen,
the importer rejects absolute or traversal paths, links, special files,
duplicate normalized names, excessive entry counts, nesting, expansion ratios
and total bytes. Parsing and inspection perform no network access or external
resource resolution. Unknown versions or fields fail closed. Parsed bytes
establish only declared capabilities. External or custom Tool references remain
inert and unresolved until their exact definition, authority and digest are
separately resolved, displayed, approved and bound to execution. Existing
agents are not overwritten by default, and approved exact bytes are saved
atomically.

## Measurement and privacy

The primary activation outcome is a reviewed first result. The strongest
follow-on signal is choosing **Keep as an agent** and later running that saved
agent again.

Bridge currently has no product telemetry. This proposal does not add any.
Initial evaluation should use:

- Native preview walks that record whether a tester can move from a starter to
  a reviewed result and explain what was checked.
- Structured tester feedback at setup, result and Keep drop-off points.
- Website page and download-link measurements under the website's own disclosed
  policy.
- Aggregate release downloads, with their known limitations.

Any transmission of in-app funnel events needs a separate design covering
consent, fields, retention, endpoint ownership and a way to use Bridge without
telemetry. Prompts, answers, agent files, URLs and cluster names must not be
analytics fields.

## Delivery order

### 1. Align the public story

- Update the README, preview guide and release page to describe the current
  job-first path accurately.
- Use one short native walkthrough: choose a starter, run it, inspect evidence,
  keep it as an agent.
- Clearly separate supported preview behavior from implemented but unsupported
  cluster behavior.

### 2. Establish the bundled catalog

- Move the Welcome and Home definitions into one typed module.
- Add schema, uniqueness, source-disclosure, prompt-bound and surface tests.
- Keep the present native execution paths; make Home selection fill the composer
  instead of sending immediately. Home sends plain text with no catalog
  association; reply matching, proposal binding and mismatch notices arrive
  with the later draft gate, before any verified-starter presentation.
- Treat first-job capabilities and proof as qualification expectations. Before
  presenting them as guarantees, add the native draft comparison and editable
  mismatch fallback without adding a separate confirmation to a matching run.
- Add two or three distinct, qualified jobs only after native model walks.

### 3. Add in-app browsing

- Show outcome, capability and proof before selection.
- Preserve the editable prompt, Home Send and card confirmations, and Welcome's
  Connect-AI-then-auto-run boundary.
- Cover compact layout, keyboard navigation and both themes in the native walk.

### 4. Publish public starter pages

- Generate or digest-check public metadata against catalog revisions.
- Add native screenshots or recordings.
- Add download links only after signing, notarization, publisher identity and
  immutable artifact provenance are verified.
- Do not add app links yet if installation and protocol registration are not
  ready on both supported platforms.

### 5. Add safe app links

- Implement native ID-only pending intents.
- Verify cold launch, running-instance delivery, malformed and repeated links,
  stale revisions, dirty UI preservation, bounded pending state and
  no-action-on-open behavior on Mac and Windows.

### 6. Design export and import

- Specify and threat-model the portable agent-and-test artifact.
- Implement local export and inspect-before-import before considering a public
  gallery.

## Verification

Catalog work needs automated checks for:

- Unique IDs and valid revisions.
- Complete first-job prompts within native limits.
- Navigator messages mapped to a supported expected card type.
- Closed capability names and supported built-in tools.
- Every `web_fetch` starter has explicit fixed or person-supplied source
  metadata, model-only starters have none, and fixed sources contain no
  placeholder or private URLs.
- Welcome selection only fills the field.
- Welcome retains the explicit Save and Connect AI actions, then automatically
  starts the first job without inventing a Run confirmation.
- Once draft comparison exists, altered tools or check values and stale starter
  IDs or revisions return to the editable field and perform no run as that
  starter.
- Home selection fills the composer and performs no IPC; only explicit Send
  invokes the Navigator.
- Before Send, Home resolves the current destination independently of the last
  answer. A cluster disclosure is revalidated against the target, provider and
  model used for that request; a local disclosure is revalidated against the
  native AI connection and model Send will use.
- Gated and old-workspace Home states expose no actionable starters.
- In the first Home slice, no catalog association survives Send, including for
  unchanged text; replies use ordinary Navigator behavior and confirmations.
- With the later Home draft gate, editing a starter clears its catalog
  association. An unchanged response retains that association only when all
  constrained security-relevant fields match; otherwise it is labeled as an
  ordinary unverified proposal.
- With that later gate, a Task starter resolves and displays its saved Agent's
  effective tools before confirmation, binds them to its source revision or
  digest, rechecks them on confirmation and refuses unreadable, ambiguous or
  broader tool sets.
- Home never creates a Task or Agent without the existing card confirmation.

Visible changes require the ordinary frontend checks and a native Mac and
Windows walk. A browser scenario is useful for layout and recovery states but
is not evidence that a starter ran through Orka or a model.

## First implementation decision

The next product PR should establish the bundled catalog and replace the two
hard-coded arrays without changing native execution. It should also make Home
starter selection fill the composer rather than transmit immediately. In that
slice, Home starters are text-only prefills with no catalog association
surviving Send; matching, binding and mismatch notices wait for the later Home
draft gate. First-job metadata remains a qualification expectation and result
copy describes only the draft and evidence actually observed. A later native draft
gate is required before Welcome presents those fields as guarantees. This is
the smallest change that creates stable starter identities, prevents Welcome
and Home from drifting, makes provider contact explicit and gives later public
pages and safe links a sound contract.
