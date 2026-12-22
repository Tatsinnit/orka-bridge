export type StarterSource =
  | { kind: 'fixed'; urls: readonly [string, ...string[]] }
  | { kind: 'person-supplied' };

type FirstJob<Expected> = { prompt: string; expectedDraft: Expected };
type NavigatorEntry = { message: string; expected: 'task' | 'agent' | 'explanation' };
type EntryPoints<Expected> =
  | { firstJob: FirstJob<Expected>; navigator?: NavigatorEntry }
  | { firstJob?: FirstJob<Expected>; navigator: NavigatorEntry };
type Metadata = {
  id: string;
  revision: number;
  title: string;
  summary: string;
  outcome: string;
  proof: string;
};
type ModelDraft = {
  tools: readonly [];
  check: { kind: 'contains'; value: string };
};
type WebDraft = {
  tools: readonly ['web_fetch'];
  check: { kind: 'toolCalled'; tool: 'web_fetch' };
};

export type StarterDefinition = Metadata & (
  | ({ capabilities: readonly ['model']; source?: never } & EntryPoints<ModelDraft>)
  | ({ capabilities: readonly ['model', 'web_fetch']; source: StarterSource } & EntryPoints<WebDraft>)
);

// These records describe bundled, reviewed entry points. They do not grant tools or prove what a live run contacted.
export const starterCatalog = [
  {
    id: 'rfc-requirement-words',
    revision: 1,
    title: 'Summarize a web page',
    summary: 'Turn the key requirement words in RFC 2119 into a short explanation.',
    outcome: 'Three short points explaining when specifications use MUST, SHOULD and MAY.',
    proof: 'A run can show a completed web_fetch tool call and the review of the resulting answer.',
    capabilities: ['model', 'web_fetch'],
    source: { kind: 'fixed', urls: ['https://www.rfc-editor.org/rfc/rfc2119.txt'] },
    firstJob: {
      prompt: 'Read RFC 2119 at https://www.rfc-editor.org/rfc/rfc2119.txt and explain in three short bullet points when a specification says MUST, SHOULD and MAY.',
      expectedDraft: { tools: ['web_fetch'], check: { kind: 'toolCalled', tool: 'web_fetch' } },
    },
  },
  {
    id: 'kubernetes-stable-version',
    revision: 1,
    title: 'Look up a live fact',
    summary: 'Read the Kubernetes release marker and report the current stable version.',
    outcome: 'The current stable Kubernetes version in one sentence.',
    proof: 'A run can show a completed web_fetch tool call and the review of the resulting answer.',
    capabilities: ['model', 'web_fetch'],
    source: { kind: 'fixed', urls: ['https://dl.k8s.io/release/stable.txt'] },
    firstJob: {
      prompt: 'What is the current stable version of Kubernetes? Read https://dl.k8s.io/release/stable.txt and answer in one sentence, with the version exactly as the page gives it.',
      expectedDraft: { tools: ['web_fetch'], check: { kind: 'toolCalled', tool: 'web_fetch' } },
    },
  },
  {
    id: 'notes-to-tasks',
    revision: 1,
    title: 'Turn notes into a to-do list',
    summary: 'Turn a short set of launch notes into assigned, dated tasks.',
    outcome: 'A to-do list with an owner and due day for every supplied item.',
    proof: 'A run can show the answer, its drafted text check and the model review.',
    capabilities: ['model'],
    firstJob: {
      prompt: 'Turn these notes into a to-do list with an owner and a due day for each item: Priya sends the launch email on Tuesday. Sam fixes the sign-up bug before Monday. Lee books the venue by Friday and shares the budget with Priya.',
      expectedDraft: { tools: [], check: { kind: 'contains', value: 'Priya' } },
    },
  },
  {
    id: 'latest-go-release-task',
    revision: 1,
    title: 'Create a task',
    summary: 'Ask a saved agent to read the Go release marker and report the latest release.',
    outcome: 'A proposed Task that can look up the latest Go release.',
    proof: 'Before creation, Bridge shows the ordinary Task proposal for confirmation.',
    capabilities: ['model', 'web_fetch'],
    source: { kind: 'fixed', urls: ['https://go.dev/VERSION?m=text'] },
    navigator: {
      message: 'Have an agent read https://go.dev/VERSION?m=text and tell me the latest Go release.',
      expected: 'task',
    },
  },
  {
    id: 'github-release-summarizer',
    revision: 1,
    title: 'Summarize releases',
    summary: 'Set up an agent that summarizes the latest release from a repository.',
    outcome: 'A proposed Agent that summarizes release changes in five bullet points.',
    proof: 'Before creation, Bridge shows the ordinary Agent proposal for confirmation.',
    capabilities: ['model', 'web_fetch'],
    source: { kind: 'person-supplied' },
    navigator: {
      message: 'Make me an agent that reads a GitHub repository’s latest release page and sums up what changed in five bullet points.',
      expected: 'agent',
    },
  },
  {
    id: 'page-date-finder',
    revision: 1,
    title: 'Set up an agent',
    summary: 'Set up an agent that finds dates and deadlines on a page supplied with each task.',
    outcome: 'A proposed Agent that lists each date or deadline with its source sentence.',
    proof: 'Before creation, Bridge shows the ordinary Agent proposal for confirmation.',
    capabilities: ['model', 'web_fetch'],
    source: { kind: 'person-supplied' },
    navigator: {
      message: 'Make me an agent that reads a web page I name and lists every date and deadline on it, with the sentence each came from.',
      expected: 'agent',
    },
  },
  {
    id: 'agent-test-explanation',
    revision: 1,
    title: 'How tests work',
    summary: 'Learn how agent tests check answers and tool use.',
    outcome: 'An explanation of agent tests and tool-use assertions.',
    proof: 'The Navigator answer is an explanation and creates nothing.',
    capabilities: ['model'],
    navigator: {
      message: 'How do an agent’s tests work, and how can a test show the agent really used its tools?',
      expected: 'explanation',
    },
  },
  {
    id: 'orka-task-explanation',
    revision: 1,
    title: 'Explain Orka to me',
    summary: 'Learn the difference between a one-time Task and a reusable Agent.',
    outcome: 'An introductory explanation of Tasks and Agents in Orka.',
    proof: 'The Navigator answer is an explanation and creates nothing.',
    capabilities: ['model'],
    navigator: {
      message: 'I’m new to Orka. What is a Task, and how is it different from an agent?',
      expected: 'explanation',
    },
  },
] as const satisfies readonly StarterDefinition[];

export const firstJobStarters = starterCatalog.flatMap(starter => 'firstJob' in starter ? [{
  id: starter.id,
  label: starter.title,
  prompt: starter.firstJob.prompt,
}] : []);

export const navigatorStarters = starterCatalog.flatMap(starter => 'navigator' in starter ? [{
  id: starter.id,
  label: starter.title,
  message: starter.navigator.message,
}] : []);
