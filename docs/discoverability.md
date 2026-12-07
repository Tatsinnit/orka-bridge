# Discovering Orka through Bridge

Status: proposed engineering direction

Bridge already has the core activation loop: a person can describe a job, set
up a local Orka workspace, run the job, inspect a reviewed result and keep the
checked instructions as an agent. The next discovery work should make useful
outcomes easy to find before asking people to understand agents, tools or
Kubernetes.

This document defines that discovery loop. It is not a proposal for a remote
template marketplace, hosted execution or automatic import of third-party
agent files.

## Problem

The current app has two useful but separate sets of starters:

- `app/src/setup/Welcome.tsx` offers three complete first jobs. Choosing one
  fills the editable job field and the existing first-job flow takes over.
- `app/src/home/Home.tsx` offers five Navigator messages. Depending on the
  message, the Navigator can propose a task, an agent or an explanation that
  still requires confirmation.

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

Every starter says what a successful run can demonstrate. A sample answer is
not evidence of a live run. In Bridge, evidence comes from the existing native
run and review boundaries. External pages label rendered output as an example.

### Curated and bundled first

The app resolves only starters shipped in that build. Catalog changes receive
normal code review and release verification. There is no remote catalog fetch,
remote prompt update or server-selected replacement.

### Selection is not consent to run

Choosing a starter fills an editable prompt or opens a preview. In Home this is
a deliberate change from today's direct-send buttons: selection fills and
focuses the composer, and only the existing Send action contacts the selected
model provider. Before Send, the UI names that destination and discloses when
saved agent names or descriptions will be included as Navigator context.
Saving, connecting AI, creating a card, running and keeping remain separate
explicit actions. No link skips those actions.

### Capabilities stay finite

The initial catalog uses only capabilities supported by the shipped workspace.
For the current preview that means short model-only jobs and jobs using
`web_fetch`. A capability label is descriptive, not an authorization boundary:
effective tools come from the validated proposal or saved Agent. In particular,
declaring `web_fetch` does not constrain network destinations. A starter must
not imply that Bridge can schedule work, monitor a repository, modify source
code or configure a cluster unless that path is implemented and verified.

## Starter catalog

Create one repository-owned catalog and derive Welcome, Home and public starter
metadata from it. A small TypeScript module under `app/src/starters/` is enough
for the first implementation. Do not introduce a service or database.

A record needs a stable identity and explicit entry points:

```ts
type StarterDefinition = {
  id: string;
  revision: number;
  title: string;
  summary: string;
  outcome: string;
  proof: string;
  capabilities: readonly ('model' | 'web_fetch')[];
  expectedSources?: readonly string[];
  firstJob?: { prompt: string };
  navigator?: {
    message: string;
    expected: 'task' | 'agent' | 'explanation';
  };
};
```

The exact field names may change during implementation, but these properties
are required:

- `id` is a permanent lowercase kebab-case name. An ID is never reused for a
  different outcome.
- `revision` changes when the prompt, expected action or proof promise changes
  materially.
- `title` and `summary` are outcome-oriented and suitable for both the app and
  an indexable public page.
- `outcome` says what the person receives.
- `proof` says what Bridge can actually check or display after a run.
- `capabilities` is a closed descriptive list, not arbitrary tool configuration
  or execution authority.
- `expectedSources` names the exact public URLs a curated job is expected to
  contact. It supports disclosure and qualification; it is not a network
  allow-list unless the execution layer separately enforces it.
- `firstJob` and `navigator` are separate because those surfaces have different
  admission and confirmation semantics. A definition appears only where it has
  a matching entry point.

The catalog must not contain credentials, private URLs, model-specific secrets
or remote code. Prompts must fit the existing first-job and Navigator limits.

## Starter quality bar

The initial catalog should contain five to eight starters, not dozens. Each one
must meet all of these conditions:

- The job is complete enough to run without asking for missing subjects,
  sources or output format.
- It normally finishes quickly with the supported model and tools.
- Any fixed source is public, small, stable and served by a long-lived host.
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

Fetched content is untrusted data, not instructions. Before a fixed-source
starter ships, qualification must cover the expected HTTPS URL, redirects,
resolved addresses, response type and size, timeout behavior and ownership of
the destination. Private, loopback and link-local destinations, cross-origin
redirects, oversized responses and redirect loops need controlled tests against
the shipped Orka `web_fetch` implementation. If that implementation cannot
enforce a required restriction, the starter and its public page state the
limitation instead of calling the job bounded or safe by catalog policy.

The run UI should disclose the expected hosts and that fetched content is sent
to the selected model provider. A changed or compromised public page can still
mislead a model, so release qualification must not treat a long-lived host as a
trust guarantee.

Proof language follows the evidence Bridge actually retains. With today's
first-job path, Bridge can say that it observed a completed `web_fetch` and that
the configured text check or model review accepted the answer. It cannot say
that the evidence is bound to the named URL, that the page is authentic or that
the reported fact was independently verified. Stronger claims require
structured, trusted tool-argument and result evidence.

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
path.

### Home

Replace the local Navigator starter array with catalog entries that have a
`navigator` entry point. Choosing one fills the editable composer and performs
no IPC. Sending the unchanged message remains equivalent to typing and sending
it. An edit clears its catalog association and makes it an ordinary Navigator
request. For an unchanged starter, the returned card kind and effective tools
must match the catalog expectation before confirmation is offered. Task and
agent cards still require explicit confirmation, and an explanation creates
nothing. Catalog metadata itself never grants a tool or other authority.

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

The final URI shape and website host are release decisions. The security
contract is non-negotiable:

- Native code parses the launch or single-instance arguments with strict size
  and shape limits. The grammar, argument count and aggregate byte limit are
  fixed; unknown or duplicate parameters and noncanonical encodings are
  rejected.
- The ID resolves only against the catalog bundled into that app build.
- Unknown IDs and revisions fail closed and offer the public page or a newer
  Bridge release; they never resolve to the nearest prompt.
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
test, not on starter prompts alone.

An exported artifact must be inspectable before import and must include:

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
resource resolution. Unknown versions or fields fail closed, effective
capabilities are computed from parsed content, existing agents are not
overwritten by default, and approved exact bytes are saved atomically.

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
- Add schema, uniqueness, prompt-bound and surface tests.
- Keep the present native execution paths; make Home selection fill the composer
  instead of sending immediately.
- Add two or three distinct, qualified jobs only after native model walks.

### 3. Add in-app browsing

- Show outcome, capability and proof before selection.
- Preserve the editable prompt and explicit confirmation boundaries.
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
- No placeholder or private URLs.
- Welcome selection only fills the field.
- Home selection fills the composer and performs no IPC; only explicit Send
  invokes the Navigator.
- Editing a Home starter clears its catalog association, while an unchanged
  starter refuses an unexpected card kind or broader effective tool set.
- No starter action creates or runs anything without the existing confirmation.

Visible changes require the ordinary frontend checks and a native Mac and
Windows walk. A browser scenario is useful for layout and recovery states but
is not evidence that a starter ran through Orka or a model.

## First implementation decision

The next product PR should establish the bundled catalog and replace the two
hard-coded arrays without changing native execution. It should also make Home
starter selection fill the composer rather than transmit immediately. That is
the smallest change that creates stable starter identities, prevents Welcome
and Home from drifting, makes provider contact explicit and gives later public
pages and safe links a sound contract.
