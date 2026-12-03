import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { useFocusCycle } from './focus-cycle';

// jsdom draws nothing, so every element reports one box: the stops are the ones the shell's DOM order gives.
beforeEach(() => { vi.spyOn(HTMLElement.prototype, 'getClientRects').mockReturnValue([{}] as unknown as DOMRectList); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); });
function Shell() {
  useFocusCycle(() => document.querySelector<HTMLElement>('.app-shell'));
  return <div className="app-shell">
    <header className="title-bar"><button type="button">Collapse sidebar</button></header>
    <nav><button type="button">Home</button></nav>
    <main><h1 tabIndex={-1} id="page-title">Clusters</h1><button type="button">Add a cluster</button></main>
    <footer className="status-bar"><button type="button">This computer</button></footer>
  </div>;
}

test('Tab runs title bar, sidebar, page, status card, and wraps to the title bar with no empty stop', async () => {
  const user = userEvent.setup(); render(<Shell />);
  screen.getByRole('heading', { name: 'Clusters' }).focus();
  const order: string[] = [];
  for (let i = 0; i < 5; i++) { await user.tab(); order.push(document.activeElement?.textContent ?? ''); }
  expect(order).toEqual(['Add a cluster', 'This computer', 'Collapse sidebar', 'Home', 'Add a cluster']);
  screen.getByRole('button', { name: 'Collapse sidebar' }).focus();
  await user.tab({ shift: true });
  expect(document.activeElement?.textContent).toBe('This computer');
  // The window itself takes no stop: Tab from the last control is handled, not left to the engine.
  expect(fireEvent.keyDown(screen.getByRole('button', { name: 'This computer' }), { key: 'Tab' })).toBe(false);
  expect(document.activeElement?.textContent).toBe('Collapse sidebar');
  expect(fireEvent.keyDown(screen.getByRole('button', { name: 'Home' }), { key: 'Tab' })).toBe(true);
});

// A picker as Clusters draws one (ContextPicker.tsx): a non-modal popover in the page, after its trigger.
function PickerShell() {
  useFocusCycle(() => document.querySelector<HTMLElement>('.app-shell'));
  return <div className="app-shell">
    <header className="title-bar"><button type="button">Collapse sidebar</button></header>
    <nav><button type="button">Home</button></nav>
    <main>
      <button type="button" aria-haspopup="dialog">kubectl context</button>
      <div popover="auto" role="dialog" aria-label="Choose a context">
        <button type="button">Close picker</button><input type="search" aria-label="Find a context" />
        <ul><li><button type="button">team-dev</button></li><li><button type="button">kind-scratch</button></li></ul>
      </div>
      <button type="button">Reload kubeconfig</button>
    </main>
    <footer className="status-bar"><button type="button">This computer</button></footer>
  </div>;
}
// jsdom has no popover API: there is no showPopover and nothing matches :popover-open. Show the picker and report it
// open the way the engine does once showPopover() has run.
function openPicker() {
  const picker = document.querySelector<HTMLElement>('[popover]')!;
  picker.style.display = 'block';
  expect(screen.getByRole('dialog', { name: 'Choose a context' })).toBe(picker);
  const query = Document.prototype.querySelector;
  vi.spyOn(document, 'querySelector').mockImplementation(function (this: Document, selectors: string) {
    return selectors.includes(':popover-open') ? picker : query.call(this, selectors);
  } as typeof document.querySelector);
}

test('Tab still wraps at the window\'s ends while a picker is open, so it never stops on the document', async () => {
  const user = userEvent.setup(); render(<PickerShell />); openPicker();
  screen.getByRole('searchbox', { name: 'Find a context' }).focus();
  const order: string[] = [];
  for (let i = 0; i < 5; i++) {
    await user.tab();
    order.push(document.activeElement === document.body ? 'the document' : document.activeElement?.textContent ?? '');
  }
  expect(order).toEqual(['team-dev', 'kind-scratch', 'Reload kubeconfig', 'This computer', 'Collapse sidebar']);
  await user.tab({ shift: true });
  expect(document.activeElement?.textContent).toBe('This computer');
  expect(fireEvent.keyDown(screen.getByRole('button', { name: 'This computer' }), { key: 'Tab' })).toBe(false);
  expect(document.activeElement?.textContent).toBe('Collapse sidebar');
});

test('Tab inside an open picker is left to the engine, never sent to the title bar', () => {
  render(<PickerShell />); openPicker();
  // From the picker's first and last controls the engine moves on through the page; the shell takes over only at its ends.
  for (const name of ['Close picker', 'kind-scratch']) {
    const control = screen.getByRole('button', { name });
    control.focus();
    expect(fireEvent.keyDown(control, { key: 'Tab' })).toBe(true);
    expect(fireEvent.keyDown(control, { key: 'Tab', shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(control);
  }
  // A click inside the picker that WebKit doesn't turn into focus leaves the next Tab to start from the click.
  (document.activeElement as HTMLElement).blur();
  expect(fireEvent.keyDown(document.body, { key: 'Tab' })).toBe(true);
  expect(document.activeElement).toBe(document.body);
});

test('Tab with focus on the document is left to the engine, which continues from a clicked button', () => {
  render(<Shell />);
  screen.getByRole('button', { name: 'Add a cluster' }).focus();
  // WebKit doesn't focus a clicked button: focus goes to the document and the engine starts the next Tab from the button.
  (document.activeElement as HTMLElement).blur();
  expect(document.activeElement).toBe(document.body);
  expect(fireEvent.keyDown(document.body, { key: 'Tab' })).toBe(true);
  expect(fireEvent.keyDown(document.body, { key: 'Tab', shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(document.body);
});
