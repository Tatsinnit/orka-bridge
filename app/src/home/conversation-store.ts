import { createContext, useContext, useSyncExternalStore } from 'react';
import type { AgentProposal, TaskProposal } from './cards';

// What the person did with each card in the current conversation, kept for this run of Bridge so Home can be left
// and reopened. The Navigator's turns themselves stay in native memory; a card stores only the id of what it created.
// `notCreated`: native ended the send before its Task existed, with why when native said ('' when it can't be told).
export type TaskOutcome = { phase: string; answer: string | null; tools: string[]; startedAt: number; finishedAt: number | null; stopped: boolean; reached: number; notCreated?: string; historySaveFailed?: boolean };
// `where` names the cluster a task was created on; absent means this computer. `conversation` is the conversation (and so
// the place) it was created in: the card follows and stops it only there, never on another place.
// `unconfirmed`: the send's reply was lost, so Bridge doesn't know yet whether the Task exists; it is never created again.
// `turn` and `attempt` identify the send in its native conversation, which adds one turn per admitted send, in order, and
// counts every send it receives: its turn is the one at `turn`, the conversation's turn count when it was sent, and the
// count reaches `attempt` with it when no other send arrives first.
export type TaskRun = { documentId: string; agent: string; message: string; requestedAt: number; turn: number; attempt?: number; where?: string; conversation: string; unconfirmed?: true; outcome?: TaskOutcome };
export type CardRecord = {
  status: 'proposed' | 'editing' | 'dismissed' | 'created';
  edited?: TaskProposal | AgentProposal;
  // The saved agent a task card runs, by document id: names can repeat across folders and repositories.
  agentId?: string;
  task?: TaskRun;
  // `unwritten`: the agent file was created but its draft could not be written, so it may still be blank.
  // `model`: the model the file was created with, when the Navigator's model was known.
  agent?: { documentId: string; name: string; unwritten?: true; model?: string };
  // A Create task, Run again or Create agent on its way. It is kept here, not in the card, so a card that remounts
  // before the reply (another place, then back) never offers it again; the action records its result when it settles.
  sending?: true;
};
export type ConversationState = {
  // Versions of the native conversation before this index belong to earlier conversations.
  startVersion: number;
  cards: Record<string, CardRecord>;
};

// One conversation per place, like the native ones: '' is this computer, otherwise the cluster target and AI connection.
const empty: ConversationState = { startVersion: 0, cards: {} };
let places: Record<string, ConversationState> = {};
let selected = '';
const listeners = new Set<() => void>();
const notify = () => { for (const listener of listeners) listener(); };
export function conversationState() { return places[selected] ?? empty; }
// Home shows the conversation of the selected place; switching never changes another place's record.
export function selectConversationPlace(key: string) {
  if (key === selected) return;
  selected = key; notify();
}
// Every change names its conversation: what a card does finishes in the conversation it started in, even when
// another place is selected by then. Cards read theirs from ConversationKey when they act.
export function updateConversation(conversation: string, change: (current: ConversationState) => ConversationState) {
  places = { ...places, [conversation]: change(places[conversation] ?? empty) };
  notify();
}
export function updateCard(conversation: string, key: string, change: (current: CardRecord) => CardRecord) {
  updateConversation(conversation, current => ({ ...current, cards: { ...current.cards, [key]: change(current.cards[key] ?? { status: 'proposed' }) } }));
}
// The conversation the cards on screen belong to; Home provides it for the place it shows.
export const ConversationKey = createContext('');
// Updates one card in the conversation it was rendered in. An action that awaits keeps the update from the render that
// started it, so its result reaches that conversation and never the one selected when it finishes.
export function useCardUpdate(cardKey: string) {
  const conversation = useContext(ConversationKey);
  return (change: (current: CardRecord) => CardRecord) => updateCard(conversation, cardKey, change);
}
// Tests start each case from an empty conversation on this computer.
export function resetConversation() { places = {}; selected = ''; notify(); }
export function useConversation() {
  return useSyncExternalStore(listener => { listeners.add(listener); return () => { listeners.delete(listener); }; }, conversationState);
}
